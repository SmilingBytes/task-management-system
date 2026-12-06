//! The agent protocol: discover, claim, report, prove, submit, release.
//!
//! An agent is identified by its session name. Every call after the claim
//! checks that the session still holds the task and refreshes its heartbeat,
//! so an agent that lost its claim finds out on its next call.

use std::collections::BTreeMap;

use serde::Serialize;

use super::Ctx;
use crate::domain::agent::{combined_progress, is_paused};
use crate::domain::naming::check_role;
use crate::domain::task::check_progress;
use crate::domain::{
    AgentStack, Evidence, EvidenceKind, LogEntry, LogLevel, Note, NoteKind, ProjectStack, Session, SessionName,
    SessionState, Stage, Task, TaskId, TokenCounts,
};
use crate::error::{Error, Result};
use crate::infra::store::{Store, TaskFilter};

/// How an agent asks for a task.
#[derive(Debug, Clone, Default)]
pub struct ClaimRequest {
    /// Full session name. When absent one is built from `role` and `stack`.
    pub name: Option<String>,
    pub role: String,
    /// May be omitted when the task has a single stack.
    pub stack: Option<AgentStack>,
    pub model: Option<String>,
}

/// Where a launched session runs. Filled in by the launcher.
#[derive(Debug, Clone, Default)]
pub struct LaunchInfo {
    pub runner: Option<String>,
    pub conversation: Option<String>,
    pub workdir: Option<String>,
}

/// A task an agent could pick up.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub task: Task,
    pub project: String,
    /// In progress but nobody is live on it.
    pub paused: bool,
    /// Agent stacks still without a live agent.
    pub open_stacks: Vec<AgentStack>,
}

/// Proof to attach to a task.
#[derive(Debug, Clone)]
pub struct EvidenceInput {
    pub kind: EvidenceKind,
    pub title: String,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub body: String,
    pub passed: Option<bool>,
    /// True only when banai ran the command itself.
    pub verified: bool,
}

/// What happened when an agent submitted.
#[derive(Debug, Clone, Serialize)]
pub struct SubmitOutcome {
    pub task: Task,
    pub session: Session,
    /// False while other agents are still working on the task.
    pub in_review: bool,
    /// Agents that still hold the task.
    pub waiting_on: Vec<String>,
    /// Acceptance criteria not yet ticked.
    pub open_criteria: usize,
}

/// Tasks an agent could start on, most urgent first.
pub fn next(ctx: &Ctx, project: Option<&str>, stack: Option<AgentStack>) -> Result<Vec<Candidate>> {
    let s = ctx.store;
    let project_id = project.map(|p| s.find_project(p).map(|p| p.id)).transpose()?;
    let now = ctx.now();
    let mut out = Vec::new();
    for task in s.tasks(&TaskFilter { project_id, ..Default::default() })? {
        if task.blocked || !matches!(task.stage, Stage::Ready | Stage::InProgress) {
            continue;
        }
        let sessions = s.sessions_for(task.id)?;
        let open_stacks: Vec<AgentStack> = task
            .stack
            .agent_stacks()
            .iter()
            .copied()
            .filter(|st| {
                !sessions
                    .iter()
                    .any(|a| a.stack == *st && (a.is_live(now, ctx.lease) || a.state == SessionState::Submitted))
            })
            .collect();
        let wanted = match stack {
            Some(st) => open_stacks.contains(&st),
            None => !open_stacks.is_empty(),
        };
        if !wanted {
            continue;
        }
        let paused = task.stage == Stage::InProgress && is_paused(&sessions, now, ctx.lease);
        out.push(Candidate { project: s.project(task.project_id)?.name, task, paused, open_stacks });
    }
    out.sort_by_key(|c| (-c.task.priority.weight(), c.task.stage != Stage::Ready, c.task.id));
    Ok(out)
}

fn free_name(s: &Store, task: &Task, role: &str, stack: Option<AgentStack>) -> Result<SessionName> {
    for seq in 1..=99 {
        let name = SessionName::new(role, &task.branch, stack, seq)?;
        match s.find_session(&name.to_string())? {
            None => return Ok(name),
            Some(old) if old.task_id == task.id && old.state == SessionState::Released => return Ok(name),
            Some(_) => {}
        }
    }
    Err(Error::conflict(format!("too many '{role}' agents on {}", task.key())))
}

/// The side an agent takes: the one asked for, or the task's only side.
fn side(task: &Task, asked: Option<AgentStack>) -> Result<AgentStack> {
    match (asked, task.stack.agent_stacks()) {
        (Some(st), _) => Ok(st),
        (None, [only]) => Ok(*only),
        (None, _) => Err(Error::Invalid(format!(
            "{} is full-stack: say which side you take with --stack be or --stack fe",
            task.key()
        ))),
    }
}

/// The session name and the side it works on. Agents of a standalone
/// project have no stack in their name; everyone else has one.
fn resolve_name(s: &Store, task: &Task, standalone: bool, req: &ClaimRequest) -> Result<(SessionName, AgentStack)> {
    let (name, stack) = match &req.name {
        Some(full) => {
            let name = SessionName::parse(full, &task.branch)?;
            if name.stack.is_some() == standalone {
                let example = SessionName { stack: (!standalone).then_some(AgentStack::Be), seq: 1, ..name.clone() };
                return Err(Error::Invalid(format!(
                    "session name '{full}' does not fit {}: its agents are named like {example}",
                    task.key()
                )));
            }
            let stack = side(task, name.stack)?;
            (name, stack)
        }
        None => {
            check_role(&req.role)?;
            let stack = side(task, req.stack)?;
            (free_name(s, task, &req.role, (!standalone).then_some(stack))?, stack)
        }
    };
    if !task.stack.allows(stack) {
        return Err(Error::NotAllowed(format!(
            "{} is a {} task; a '{}' agent cannot work on it",
            task.key(),
            task.stack,
            stack
        )));
    }
    Ok((name, stack))
}

/// Creates or revives the session row and moves the task to In progress.
/// Must run inside a transaction.
fn engage(
    ctx: &Ctx,
    s: &Store,
    task_id: TaskId,
    req: &ClaimRequest,
    launch: Option<&LaunchInfo>,
    actor: Option<&str>,
) -> Result<Session> {
    let mut task = s.task(task_id)?;
    task.check_claimable()?;
    let project = s.project(task.project_id)?;
    if project.archived {
        return Err(Error::NotAllowed(format!(
            "project '{}' is archived; restore it before working on {}",
            project.name,
            task.key()
        )));
    }
    let (name, stack) = resolve_name(s, &task, project.stack == ProjectStack::Standalone, req)?;
    let full = name.to_string();
    let now = ctx.now();
    let launched = launch.is_some();
    let state = if launched { SessionState::Starting } else { SessionState::Active };

    let mut event = if launched { "agent.started" } else { "agent.claimed" };
    let session = match s.find_session(&full)? {
        None => {
            let mut new = Session {
                id: 0,
                task_id,
                name: full.clone(),
                role: name.role.clone(),
                stack,
                seq: name.seq,
                model: req.model.clone().or_else(|| task.model.clone()),
                runner: None,
                conversation: None,
                workdir: None,
                state,
                progress: 0,
                note: None,
                created_at: now,
                claimed_at: (!launched).then_some(now),
                heartbeat_at: Some(now),
                ended_at: None,
            };
            if let Some(l) = launch {
                new.runner = l.runner.clone();
                (new.conversation, new.workdir) = (l.conversation.clone(), l.workdir.clone());
            }
            new.id = s.insert_session(&new)?;
            new
        }
        Some(old) if old.task_id != task_id => {
            return Err(Error::Conflict(format!("session '{full}' belongs to T-{}", old.task_id)));
        }
        Some(mut old) => {
            match old.state {
                // Launched by banai and now checking in: the normal hand-over.
                SessionState::Starting if !launched => {}
                SessionState::Starting | SessionState::Active if old.is_live(now, ctx.lease) => {
                    return Err(Error::Conflict(format!(
                        "'{full}' is already claimed by a live agent (last seen {} {}); pick another role, stack or number",
                        ctx.time.stamp(old.last_seen()),
                        ctx.time.zone(old.last_seen())
                    )));
                }
                SessionState::Starting | SessionState::Active => event = "agent.reclaimed",
                SessionState::Submitted => {
                    return Err(Error::NotAllowed(format!("'{full}' has already submitted its work for review")));
                }
                SessionState::Released | SessionState::Stopped => {
                    event = if launched { "agent.resumed" } else { "agent.reclaimed" };
                }
            }
            // An agent coming back cannot be done yet; a session that ended at 100% (submitted
            // work sent back before progress was reset) restarts from zero. Partial progress stays.
            if old.progress == 100 {
                old.progress = 0;
            }
            old.state = state;
            old.heartbeat_at = Some(now);
            old.ended_at = None;
            old.note = None;
            if !launched {
                old.claimed_at = Some(now);
            }
            if req.model.is_some() {
                old.model = req.model.clone();
            }
            if let Some(l) = launch {
                old.runner = l.runner.clone().or(old.runner);
                old.conversation = l.conversation.clone().or(old.conversation);
                old.workdir = l.workdir.clone().or(old.workdir);
            }
            s.update_session(&old)?;
            old
        }
    };

    let who = actor.unwrap_or(&full);
    let model = session.model.as_deref().map(|m| format!(" using {m}")).unwrap_or_default();
    ctx.audit(Some(task_id), who, event, format!("{full}{model}"))?;
    if task.stage == Stage::Ready {
        task.stage = Stage::InProgress;
        ctx.audit(Some(task_id), who, "task.moved", "ready -> in-progress")?;
    }
    task.branch_locked = true;
    refresh_progress(s, &mut task)?;
    task.updated_at = now;
    s.update_task(&task)?;
    Ok(session)
}

fn refresh_progress(s: &Store, task: &mut Task) -> Result<()> {
    if let Some(p) = combined_progress(&s.sessions_for(task.id)?) {
        task.progress = p;
    }
    Ok(())
}

/// An agent takes a task. Fails with a conflict when a live agent already
/// uses the same session name.
pub fn claim(ctx: &Ctx, task_id: TaskId, req: ClaimRequest) -> Result<Session> {
    ctx.store.tx(|s| engage(ctx, s, task_id, &req, None, None))
}

/// Registers a session that banai is about to launch (or relaunch) on behalf
/// of `actor`. The agent turns it into a full claim when it checks in.
pub fn register_launch(
    ctx: &Ctx,
    actor: &str,
    task_id: TaskId,
    req: ClaimRequest,
    launch: LaunchInfo,
) -> Result<Session> {
    ctx.store.tx(|s| engage(ctx, s, task_id, &req, Some(&launch), Some(actor)))
}

/// Loads the caller's session, checks it still holds its task and refreshes
/// the heartbeat. Must run inside a transaction.
fn holder(ctx: &Ctx, s: &Store, name: &str) -> Result<(Session, Task)> {
    let mut session = s.session(name)?;
    let task = s.task(session.task_id)?;
    if !session.state.holds_claim() {
        return Err(Error::Conflict(format!(
            "claim lost: session '{name}' is {} on {}; claim the task again before continuing",
            session.state,
            task.key()
        )));
    }
    if task.archived || task.stage != Stage::InProgress {
        let state = if task.archived { "archived".to_string() } else { format!("in {}", task.stage.label()) };
        return Err(Error::NotAllowed(format!("{} is {state}; stop working on it", task.key())));
    }
    let now = ctx.now();
    if session.state == SessionState::Starting {
        session.state = SessionState::Active;
        session.claimed_at = Some(now);
        ctx.audit(Some(task.id), name, "agent.claimed", name)?;
    }
    session.heartbeat_at = Some(now);
    Ok((session, task))
}

/// "Still here." Optionally updates the one-line status.
pub fn heartbeat(ctx: &Ctx, name: &str, note: Option<&str>) -> Result<Session> {
    ctx.store.tx(|s| {
        let (mut session, _) = holder(ctx, s, name)?;
        if let Some(n) = note.map(str::trim).filter(|n| !n.is_empty()) {
            session.note = Some(n.to_string());
        }
        s.update_session(&session)?;
        Ok(session)
    })
}

/// Reports how far the agent is. The task shows the mean of its agents.
pub fn progress(ctx: &Ctx, name: &str, pct: i64, note: Option<&str>) -> Result<Task> {
    let pct = check_progress(pct)?;
    ctx.store.tx(|s| {
        let (mut session, mut task) = holder(ctx, s, name)?;
        session.progress = pct;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = note {
            session.note = Some(n.to_string());
        }
        s.update_session(&session)?;
        refresh_progress(s, &mut task)?;
        task.updated_at = ctx.now();
        s.update_task(&task)?;
        let detail = note.map(|n| format!("{pct}% — {n}")).unwrap_or_else(|| format!("{pct}%"));
        ctx.audit(Some(task.id), name, "agent.progress", detail)?;
        Ok(task)
    })
}

/// Appends a line to the execution log.
pub fn log(ctx: &Ctx, name: &str, level: LogLevel, message: &str) -> Result<LogEntry> {
    let message = message.trim_end();
    if message.trim().is_empty() {
        return Err(Error::invalid("the log message is empty"));
    }
    ctx.store.tx(|s| {
        let (session, task) = holder(ctx, s, name)?;
        s.update_session(&session)?;
        let mut entry = LogEntry {
            id: 0,
            task_id: task.id,
            session: name.to_string(),
            at: ctx.now(),
            level,
            message: message.to_string(),
        };
        entry.id = s.add_log(&entry)?;
        Ok(entry)
    })
}

/// Records a decision and the reasoning behind it.
pub fn decide(ctx: &Ctx, name: &str, text: &str) -> Result<Note> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::invalid("the decision is empty"));
    }
    ctx.store.tx(|s| {
        let (session, task) = holder(ctx, s, name)?;
        s.update_session(&session)?;
        let mut note = Note {
            id: 0,
            task_id: task.id,
            at: ctx.now(),
            author: name.to_string(),
            kind: NoteKind::Decision,
            body: text.to_string(),
        };
        note.id = s.add_note(&note)?;
        ctx.audit(Some(task.id), name, "agent.decision", text.lines().next().unwrap_or_default())?;
        Ok(note)
    })
}

/// Attaches proof of completion or a verification result.
pub fn add_evidence(ctx: &Ctx, name: &str, input: EvidenceInput) -> Result<Evidence> {
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err(Error::invalid("evidence needs a title"));
    }
    ctx.store.tx(|s| {
        let (session, task) = holder(ctx, s, name)?;
        s.update_session(&session)?;
        let mut ev = Evidence {
            id: 0,
            task_id: task.id,
            session: name.to_string(),
            at: ctx.now(),
            kind: input.kind,
            title,
            command: input.command.clone(),
            exit_code: input.exit_code,
            body: input.body.clone(),
            passed: input.passed,
            verified: input.verified,
        };
        ev.id = s.add_evidence(&ev)?;
        let result = match ev.passed {
            Some(true) => " — passed",
            Some(false) => " — FAILED",
            None => "",
        };
        ctx.audit(Some(task.id), name, "agent.evidence", format!("{}: {}{result}", ev.kind, ev.title))?;
        Ok(ev)
    })
}

/// Ticks or unticks an acceptance criterion as the agent.
pub fn check_criterion(ctx: &Ctx, name: &str, position: u32, done: bool) -> Result<crate::domain::Criterion> {
    let task_id = ctx.store.tx(|s| {
        let (session, task) = holder(ctx, s, name)?;
        s.update_session(&session)?;
        Ok(task.id)
    })?;
    super::tasks::check_criterion(ctx, name, task_id, position, done)
}

/// Records token usage reported by the agent itself. `message_id` makes the
/// report idempotent; without one every call adds to the total.
pub fn report_usage(ctx: &Ctx, name: &str, model: &str, tokens: TokenCounts, message_id: Option<&str>) -> Result<()> {
    let model = model.trim();
    if model.is_empty() {
        return Err(Error::invalid("usage needs a model name"));
    }
    if tokens.is_zero() {
        return Err(Error::invalid("usage report has no tokens"));
    }
    let session = ctx.store.session(name)?;
    let id = message_id.map(str::to_string).unwrap_or_else(|| format!("report-{}", uuid::Uuid::new_v4()));
    ctx.store.upsert_usage(session.task_id, name, model, &id, &tokens, ctx.now())
}

/// The evidence gate: the agent must have attached evidence in this round
/// of work (since the last review feedback), and the latest record under
/// each title must not be a failure.
fn check_evidence(s: &Store, task: &Task, name: &str) -> Result<()> {
    let since = s.notes(task.id)?.iter().filter(|n| n.kind == NoteKind::Feedback).map(|n| n.at).max();
    let all = s.evidence(task.id)?;
    let mine: Vec<&Evidence> = all.iter().filter(|e| e.session == name && since.is_none_or(|at| e.at > at)).collect();
    if mine.is_empty() {
        let when = if since.is_some() { "new evidence for the requested changes" } else { "evidence" };
        return Err(Error::NotAllowed(format!(
            "attach {when} before submitting, e.g. `banai agent evidence --kind test --title \"unit tests\" --run \"<test command>\"`"
        )));
    }
    let mut latest: BTreeMap<&str, &Evidence> = BTreeMap::new();
    for e in mine {
        latest.insert(e.title.as_str(), e);
    }
    if let Some(failed) = latest.values().find(|e| e.passed == Some(false)) {
        return Err(Error::NotAllowed(format!(
            "evidence '{}' failed; fix it and record a passing run under the same title before submitting",
            failed.title
        )));
    }
    Ok(())
}

/// A task enters Review only with every acceptance criterion met.
pub(crate) fn check_criteria_met(s: &Store, task: &Task) -> Result<()> {
    let all = s.criteria(task.id)?;
    let open: Vec<String> = all.iter().filter(|c| !c.done).map(|c| format!("{}. {}", c.position, c.text)).collect();
    if open.is_empty() {
        return Ok(());
    }
    Err(Error::NotAllowed(format!(
        "{} cannot go to review: {} of {} acceptance criteria are not met ({}). Tick each one once it is met: `banai agent criterion <n>`",
        task.key(),
        open.len(),
        all.len(),
        open.join("; ")
    )))
}

/// How an agent's submit note starts; review feedback after it is open.
pub(crate) const SUBMIT_NOTE: &str = "Submitted for review:";

/// The agent is done with its part. The task moves to Review once no other
/// agent still holds it.
pub fn submit(ctx: &Ctx, name: &str, summary: &str) -> Result<SubmitOutcome> {
    let summary = summary.trim();
    if summary.is_empty() {
        return Err(Error::invalid("say what was done: submit needs a summary"));
    }
    ctx.store.tx(|s| {
        let (mut session, mut task) = holder(ctx, s, name)?;
        if ctx.require_evidence {
            check_evidence(s, &task, name)?;
        }
        let now = ctx.now();
        session.state = SessionState::Submitted;
        session.progress = 100;
        session.ended_at = Some(now);
        session.note = Some(summary.lines().next().unwrap_or_default().to_string());
        s.update_session(&session)?;
        s.add_note(&Note {
            id: 0,
            task_id: task.id,
            at: now,
            author: name.to_string(),
            kind: NoteKind::Note,
            body: format!("{SUBMIT_NOTE} {summary}"),
        })?;
        ctx.audit(Some(task.id), name, "agent.submitted", summary.lines().next().unwrap_or_default())?;

        let waiting_on: Vec<String> =
            s.sessions_for(task.id)?.into_iter().filter(|a| a.state.holds_claim()).map(|a| a.name).collect();
        let in_review = waiting_on.is_empty();
        if in_review {
            check_criteria_met(s, &task)?;
            task.stage = Stage::Review;
            ctx.audit(Some(task.id), name, "task.moved", "in-progress -> review")?;
        }
        refresh_progress(s, &mut task)?;
        task.updated_at = now;
        s.update_task(&task)?;
        let open_criteria = s.criteria(task.id)?.iter().filter(|c| !c.done).count();
        Ok(SubmitOutcome { task, session, in_review, waiting_on, open_criteria })
    })
}

/// Ends a session without submitting and settles the task's stage: back to
/// Ready when nobody is left, on to Review when only submitted work remains.
fn end_session(
    ctx: &Ctx,
    s: &Store,
    mut session: Session,
    state: SessionState,
    actor: &str,
    kind: &str,
    why: &str,
) -> Result<Task> {
    let mut task = s.task(session.task_id)?;
    let now = ctx.now();
    session.state = state;
    session.ended_at = Some(now);
    session.note = Some(why.to_string()).filter(|w| !w.is_empty());
    s.update_session(&session)?;
    ctx.audit(Some(task.id), actor, kind, format!("{} {why}", session.name).trim_end())?;

    if task.stage == Stage::InProgress {
        let rest = s.sessions_for(task.id)?;
        let holding = rest.iter().any(|a| a.state.holds_claim());
        let submitted = rest.iter().any(|a| a.state == SessionState::Submitted);
        let paused = rest.iter().any(|a| a.state == SessionState::Stopped);
        if !holding && submitted && !paused && check_criteria_met(s, &task).is_ok() {
            task.stage = Stage::Review;
            ctx.audit(Some(task.id), actor, "task.moved", "in-progress -> review")?;
        } else if !holding && !submitted && !paused {
            task.stage = Stage::Ready;
            ctx.audit(Some(task.id), actor, "task.moved", "in-progress -> ready")?;
        }
    }
    refresh_progress(s, &mut task)?;
    task.updated_at = now;
    s.update_task(&task)?;
    Ok(task)
}

/// The agent gives the task back.
pub fn release(ctx: &Ctx, name: &str, reason: &str) -> Result<Task> {
    ctx.store.tx(|s| {
        let session = s.session(name)?;
        if !session.state.holds_claim() {
            return Err(Error::Conflict(format!("session '{name}' is {} and holds no claim", session.state)));
        }
        end_session(ctx, s, session, SessionState::Released, name, "agent.released", reason.trim())
    })
}

/// A session that banai registered but could not start gives its claim back,
/// so the task returns to where it was and the name is free for a retry.
pub fn launch_failed(ctx: &Ctx, name: &str) -> Result<Task> {
    ctx.store.tx(|s| {
        let session = s.session(name)?;
        end_session(ctx, s, session, SessionState::Released, "system", "agent.released", "failed to start")
    })
}

/// A person (or the system, when the terminal session died) stops an agent.
/// The session stays resumable.
pub fn stop(ctx: &Ctx, actor: &str, name: &str, why: &str) -> Result<Task> {
    ctx.store.tx(|s| {
        let session = s.session(name)?;
        if !session.state.holds_claim() {
            return Err(Error::NotAllowed(format!("session '{name}' is already {}", session.state)));
        }
        end_session(ctx, s, session, SessionState::Stopped, actor, "agent.stopped", why.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Priority, Stack};
    use crate::ports::Clock;
    use crate::services::tasks::{self, TaskPatch};
    use crate::services::testing::{World, ME};
    use chrono::Duration;

    fn by_name(name: &str) -> ClaimRequest {
        ClaimRequest { name: Some(name.into()), ..Default::default() }
    }

    fn by_role(role: &str, stack: Option<AgentStack>) -> ClaimRequest {
        ClaimRequest { role: role.into(), stack, ..Default::default() }
    }

    fn evidence(title: &str) -> EvidenceInput {
        EvidenceInput {
            kind: EvidenceKind::Test,
            title: title.into(),
            command: Some("cargo test".into()),
            exit_code: Some(0),
            body: "ok".into(),
            passed: Some(true),
            verified: true,
        }
    }

    #[test]
    fn claim_names_the_session_and_starts_the_task() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let s = claim(&w.ctx(), t.id, ClaimRequest { model: Some("opus".into()), ..by_role("dev", None) }).unwrap();
        assert_eq!(s.name, "dev-feat-t-1-coupon-codes-be");
        assert_eq!((s.state, s.seq, s.model.as_deref()), (SessionState::Active, 1, Some("opus")));
        assert!(s.claimed_at.is_some());
        let t = w.store.task(t.id).unwrap();
        assert_eq!(t.stage, Stage::InProgress);
        assert!(t.branch_locked);
        assert_eq!(w.kinds(t.id)[2..], ["agent.claimed", "task.moved"]);
        let ev = &w.store.events(t.id).unwrap()[2];
        assert_eq!(ev.actor, s.name);
        assert_eq!(ev.detail, "dev-feat-t-1-coupon-codes-be using opus");
    }

    #[test]
    fn standalone_agents_have_no_stack_in_their_name() {
        use crate::services::projects::{self, ProjectInput};
        let w = World::new();
        let input = ProjectInput {
            name: "mono".into(),
            stack: Some(ProjectStack::Standalone),
            path: Some("/srv/mono".into()),
            ..Default::default()
        };
        projects::create(&w.ctx(), ME, input).unwrap();
        let input = tasks::TaskInput { project: "mono".into(), title: "Coupon codes".into(), ..Default::default() };
        let t = tasks::create(&w.ctx(), ME, input).unwrap();
        let t = tasks::move_to(&w.ctx(), ME, t.id, Stage::Ready).unwrap();
        let a = claim(&w.ctx(), t.id, by_role("dev", None)).unwrap();
        assert_eq!((a.name.as_str(), a.stack), ("dev-feat-t-1-coupon-codes", AgentStack::Be));
        assert_eq!(claim(&w.ctx(), t.id, by_role("dev", None)).unwrap().name, "dev-feat-t-1-coupon-codes-2");
        let e = claim(&w.ctx(), t.id, by_name("qa-feat-t-1-coupon-codes-be")).unwrap_err();
        assert!(e.to_string().contains("named like qa-feat-t-1-coupon-codes"), "{e}");
        assert_eq!(
            claim(&w.ctx(), t.id, by_name("qa-feat-t-1-coupon-codes")).unwrap().name,
            "qa-feat-t-1-coupon-codes"
        );

        // A project with two repositories keeps the stack in every name.
        let s = w.task("Other", Stack::Backend, Stage::Ready);
        let e = claim(&w.ctx(), s.id, by_name("dev-feat-t-2-other")).unwrap_err();
        assert!(e.to_string().contains("named like dev-feat-t-2-other-be"), "{e}");
    }

    #[test]
    fn a_second_agent_with_the_same_role_gets_a_number() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        let a = w.claim(t.id, AgentStack::Be);
        let b = w.claim(t.id, AgentStack::Be);
        let c = w.claim(t.id, AgentStack::Fe);
        assert_eq!(a, "dev-feat-t-1-coupon-codes-be");
        assert_eq!(b, "dev-feat-t-1-coupon-codes-be-2");
        assert_eq!(c, "dev-feat-t-1-coupon-codes-fe");
        // A released name is handed out again; a stopped one is kept for resume.
        release(&w.ctx(), &a, "").unwrap();
        stop(&w.ctx(), ME, &b, "").unwrap();
        assert_eq!(w.claim(t.id, AgentStack::Be), a);
        assert_eq!(w.claim(t.id, AgentStack::Be), "dev-feat-t-1-coupon-codes-be-3");
    }

    #[test]
    fn claim_checks_stage_stack_and_name() {
        let w = World::new();
        let backlog = w.task("Later", Stack::Backend, Stage::Backlog);
        assert_eq!(claim(&w.ctx(), backlog.id, by_role("dev", None)).unwrap_err().exit_code(), 4);
        assert_eq!(claim(&w.ctx(), 99, by_role("dev", None)).unwrap_err().exit_code(), 3);

        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        assert_eq!(claim(&w.ctx(), t.id, by_role("dev", Some(AgentStack::Fe))).unwrap_err().exit_code(), 4);
        assert_eq!(claim(&w.ctx(), t.id, by_role("Dev", None)).unwrap_err().exit_code(), 2);
        assert_eq!(claim(&w.ctx(), t.id, by_name("garbage")).unwrap_err().exit_code(), 2);
        let wrong_branch = claim(&w.ctx(), t.id, by_name("dev-feat-other-be")).unwrap_err();
        assert!(wrong_branch.to_string().contains("not an agent session name for branch"));
        assert_eq!(claim(&w.ctx(), t.id, by_name("dev-feat-t-2-coupon-codes-fe")).unwrap_err().exit_code(), 4);

        let full = w.task("Checkout", Stack::FullStack, Stage::Ready);
        let e = claim(&w.ctx(), full.id, by_role("dev", None)).unwrap_err();
        assert!(e.to_string().contains("--stack be or --stack fe"));
        tasks::set_blocked(&w.ctx(), ME, full.id, Some("legal")).unwrap();
        assert_eq!(claim(&w.ctx(), full.id, by_role("dev", Some(AgentStack::Be))).unwrap_err().exit_code(), 4);
        assert_eq!(w.store.sessions().unwrap().len(), 0, "failed claims leave nothing behind");
    }

    #[test]
    fn a_live_claim_blocks_the_same_name_until_it_goes_stale() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        let conflict = claim(&w.ctx(), t.id, by_name(&name)).unwrap_err();
        assert_eq!(conflict.exit_code(), 5);
        assert!(conflict.to_string().contains("already claimed by a live agent"));
        let mut tokyo = w.ctx();
        tokyo.time.timezone = "Asia/Tokyo".into();
        let e = claim(&tokyo, t.id, by_name(&name)).unwrap_err().to_string();
        assert!(e.contains("last seen 2026-01-01 09:00 JST"), "{e}");

        w.clock.advance(Duration::seconds(61));
        let taken = claim(&w.ctx(), t.id, by_name(&name)).unwrap();
        assert_eq!(taken.state, SessionState::Active);
        assert_eq!(w.kinds(t.id).last().unwrap(), "agent.reclaimed");
    }

    #[test]
    fn sessions_cannot_cross_tasks() {
        let w = World::new();
        let a = w.task("One", Stack::Backend, Stage::Ready);
        let b = w.task("Two", Stack::Backend, Stage::Ready);
        tasks::edit(&w.ctx(), ME, a.id, TaskPatch { branch: Some("shared".into()), ..Default::default() }).unwrap();
        let name = claim(&w.ctx(), a.id, by_name("dev-shared-be")).unwrap().name;
        tasks::set_archived(&w.ctx(), ME, a.id, false).unwrap_err();
        stop(&w.ctx(), ME, &name, "").unwrap();
        tasks::set_archived(&w.ctx(), ME, a.id, true).unwrap();
        tasks::edit(&w.ctx(), ME, b.id, TaskPatch { branch: Some("shared".into()), ..Default::default() }).unwrap();
        let e = claim(&w.ctx(), b.id, by_name("dev-shared-be")).unwrap_err();
        assert_eq!(e.exit_code(), 5);
        assert!(e.to_string().contains("belongs to T-1"));
        // Auto-naming skips the foreign name.
        assert_eq!(claim(&w.ctx(), b.id, by_role("dev", None)).unwrap().name, "dev-shared-be-2");
    }

    #[test]
    fn launched_sessions_are_adopted_by_the_agent() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let info = LaunchInfo {
            runner: Some("claude".into()),
            conversation: Some("conv-1".into()),
            workdir: Some("/srv/shop-api".into()),
        };
        let s = register_launch(&w.ctx(), ME, t.id, by_role("dev", None), info.clone()).unwrap();
        assert_eq!(s.state, SessionState::Starting);
        assert_eq!(
            (s.runner.as_deref(), s.conversation.as_deref(), s.claimed_at),
            (Some("claude"), Some("conv-1"), None)
        );
        assert_eq!(w.store.task(t.id).unwrap().stage, Stage::InProgress);
        let ev = &w.store.events(t.id).unwrap()[2];
        assert_eq!((ev.kind.as_str(), ev.actor.as_str()), ("agent.started", ME));

        // Launching the same live session twice is refused.
        assert_eq!(register_launch(&w.ctx(), ME, t.id, by_name(&s.name), info.clone()).unwrap_err().exit_code(), 5);

        // The agent checks in with an explicit claim …
        let adopted = claim(&w.ctx(), t.id, by_name(&s.name)).unwrap();
        assert_eq!(adopted.state, SessionState::Active);
        assert_eq!(adopted.conversation.as_deref(), Some("conv-1"));
        // … and a second claim on the now active session conflicts.
        assert_eq!(claim(&w.ctx(), t.id, by_name(&s.name)).unwrap_err().exit_code(), 5);

        // Resume after a stop keeps the conversation and records it as a resume.
        stop(&w.ctx(), ME, &s.name, "lunch").unwrap();
        let resumed = register_launch(&w.ctx(), ME, t.id, by_name(&s.name), LaunchInfo::default()).unwrap();
        assert_eq!(resumed.state, SessionState::Starting);
        assert_eq!(resumed.conversation.as_deref(), Some("conv-1"));
        assert_eq!(resumed.workdir.as_deref(), Some("/srv/shop-api"));
        assert_eq!(w.kinds(t.id).last().unwrap(), "agent.resumed");

        // … or the agent may skip the claim and just start reporting.
        let after = heartbeat(&w.ctx(), &s.name, Some("reading the code")).unwrap();
        assert_eq!(after.state, SessionState::Active);
        assert!(after.claimed_at.is_some());
        assert_eq!(after.note.as_deref(), Some("reading the code"));
        assert_eq!(w.kinds(t.id).last().unwrap(), "agent.claimed");
    }

    #[test]
    fn progress_is_averaged_over_agents() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        let be = w.claim(t.id, AgentStack::Be);
        let fe = w.claim(t.id, AgentStack::Fe);
        assert_eq!(progress(&w.ctx(), &be, 60, Some(" endpoints done ")).unwrap().progress, 30);
        assert_eq!(progress(&w.ctx(), &fe, 20, None).unwrap().progress, 40);
        let ev = w.store.events(t.id).unwrap();
        assert_eq!(ev[ev.len() - 2].detail, "60% — endpoints done");
        assert_eq!(ev[ev.len() - 1].detail, "20%");
        assert_eq!(w.store.session(&be).unwrap().note.as_deref(), Some("endpoints done"));
        assert_eq!(progress(&w.ctx(), &be, 101, None).unwrap_err().exit_code(), 2);
        assert_eq!(progress(&w.ctx(), "ghost", 10, None).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn every_call_refreshes_the_heartbeat() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        let t0 = w.clock.now();
        w.clock.advance(Duration::seconds(30));
        log(&w.ctx(), &name, LogLevel::Info, "ran migrations\n").unwrap();
        assert_eq!(w.store.session(&name).unwrap().heartbeat_at, Some(t0 + Duration::seconds(30)));
        w.clock.advance(Duration::seconds(50));
        assert!(w.store.session(&name).unwrap().is_live(w.clock.now(), w.ctx().lease));
        heartbeat(&w.ctx(), &name, None).unwrap();
        decide(&w.ctx(), &name, "Use a join table\nbecause codes are many-to-many").unwrap();
        add_evidence(&w.ctx(), &name, evidence("unit tests")).unwrap();
        assert_eq!(w.store.session(&name).unwrap().heartbeat_at, Some(t0 + Duration::seconds(80)));

        assert_eq!(w.store.logs(t.id).unwrap()[0].message, "ran migrations");
        let notes = w.store.notes(t.id).unwrap();
        assert_eq!((notes[0].kind, notes[0].author.as_str()), (NoteKind::Decision, name.as_str()));
        let kinds = w.kinds(t.id);
        assert_eq!(kinds[kinds.len() - 2..], ["agent.decision", "agent.evidence"]);
        let ev = w.store.events(t.id).unwrap();
        assert_eq!(ev[ev.len() - 2].detail, "Use a join table");
        assert_eq!(ev[ev.len() - 1].detail, "test: unit tests — passed");
    }

    #[test]
    fn input_validation() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        assert_eq!(log(&w.ctx(), &name, LogLevel::Info, " \n").unwrap_err().exit_code(), 2);
        assert_eq!(decide(&w.ctx(), &name, " ").unwrap_err().exit_code(), 2);
        assert_eq!(add_evidence(&w.ctx(), &name, evidence(" ")).unwrap_err().exit_code(), 2);
        assert_eq!(submit(&w.ctx(), &name, " ").unwrap_err().exit_code(), 2);
        let failed = EvidenceInput { passed: Some(false), exit_code: Some(1), ..evidence("lint") };
        add_evidence(&w.ctx(), &name, failed).unwrap();
        assert!(w.store.events(t.id).unwrap().pop().unwrap().detail.ends_with("FAILED"));
        let plain =
            EvidenceInput { kind: EvidenceKind::Link, passed: None, command: None, exit_code: None, ..evidence("PR") };
        add_evidence(&w.ctx(), &name, plain).unwrap();
        assert_eq!(w.store.events(t.id).unwrap().pop().unwrap().detail, "link: PR");
    }

    #[test]
    fn criteria_can_be_ticked_by_the_agent() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        tasks::add_criterion(&w.ctx(), ME, t.id, "valid code applies").unwrap();
        let name = w.claim(t.id, AgentStack::Be);
        let c = check_criterion(&w.ctx(), &name, 1, true).unwrap();
        assert_eq!(c.done_by.as_deref(), Some(name.as_str()));
        assert_eq!(check_criterion(&w.ctx(), &name, 5, true).unwrap_err().exit_code(), 3);
        assert_eq!(check_criterion(&w.ctx(), "ghost", 1, true).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn usage_reports_add_up_and_dedupe_by_message() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        let tok = TokenCounts { input: 100, output: 10, cache_write: 5, cache_read: 50, cache_write_1h: 0 };
        report_usage(&w.ctx(), &name, "m", tok, None).unwrap();
        report_usage(&w.ctx(), &name, "m", tok, None).unwrap();
        report_usage(&w.ctx(), &name, "m", tok, Some("msg-1")).unwrap();
        report_usage(&w.ctx(), &name, "m", tok, Some("msg-1")).unwrap();
        let rows = w.store.usage_totals(Some(t.id), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].3.input, 300);
        assert_eq!(report_usage(&w.ctx(), &name, " ", tok, None).unwrap_err().exit_code(), 2);
        assert_eq!(report_usage(&w.ctx(), &name, "m", TokenCounts::default(), None).unwrap_err().exit_code(), 2);
        assert_eq!(report_usage(&w.ctx(), "ghost", "m", tok, None).unwrap_err().exit_code(), 3);
        // Usage may still be reported after the session ended.
        release(&w.ctx(), &name, "").unwrap();
        report_usage(&w.ctx(), &name, "m", tok, Some("late")).unwrap();
    }

    #[test]
    fn submit_needs_evidence_and_waits_for_the_other_agents() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        tasks::add_criterion(&w.ctx(), ME, t.id, "valid code applies").unwrap();
        let be = w.claim(t.id, AgentStack::Be);
        let fe = w.claim(t.id, AgentStack::Fe);

        let no_proof = submit(&w.ctx(), &be, "API done").unwrap_err();
        assert_eq!(no_proof.exit_code(), 4);
        assert!(no_proof.to_string().contains("attach evidence"));

        add_evidence(&w.ctx(), &be, evidence("api tests")).unwrap();
        // Evidence from one agent does not cover the other.
        assert_eq!(submit(&w.ctx(), &fe, "UI done").unwrap_err().exit_code(), 4);

        let first = submit(&w.ctx(), &be, "API done\nwith details").unwrap();
        assert!(!first.in_review);
        assert_eq!(first.waiting_on, vec![fe.clone()]);
        assert_eq!(first.open_criteria, 1);
        assert_eq!((first.task.stage, first.task.progress), (Stage::InProgress, 50));
        assert_eq!((first.session.state, first.session.progress), (SessionState::Submitted, 100));
        assert_eq!(first.session.note.as_deref(), Some("API done"));

        // A submitted agent can neither report nor claim again.
        assert_eq!(heartbeat(&w.ctx(), &be, None).unwrap_err().exit_code(), 5);
        assert_eq!(claim(&w.ctx(), t.id, by_name(&be)).unwrap_err().exit_code(), 4);
        assert_eq!(release(&w.ctx(), &be, "").unwrap_err().exit_code(), 5);
        assert_eq!(stop(&w.ctx(), ME, &be, "").unwrap_err().exit_code(), 4);

        add_evidence(&w.ctx(), &fe, evidence("ui tests")).unwrap();
        check_criterion(&w.ctx(), &fe, 1, true).unwrap();
        let second = submit(&w.ctx(), &fe, "UI done").unwrap();
        assert!(second.in_review && second.waiting_on.is_empty());
        assert_eq!((second.task.stage, second.task.progress, second.open_criteria), (Stage::Review, 100, 0));
        let kinds = w.kinds(t.id);
        assert_eq!(kinds[kinds.len() - 2..], ["agent.submitted", "task.moved"]);
        assert!(w.store.notes(t.id).unwrap().iter().any(|n| n.body == "Submitted for review: UI done"));
    }

    #[test]
    fn evidence_requirement_can_be_switched_off() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        let mut ctx = w.ctx();
        ctx.require_evidence = false;
        assert!(submit(&ctx, &name, "done").unwrap().in_review);
    }

    #[test]
    fn release_and_stop_settle_the_stage() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        let be = w.claim(t.id, AgentStack::Be);
        let fe = w.claim(t.id, AgentStack::Fe);
        progress(&w.ctx(), &be, 80, None).unwrap();

        // One of two releases: the task stays in progress with the other.
        let after = release(&w.ctx(), &be, " not my area ").unwrap();
        assert_eq!((after.stage, after.progress), (Stage::InProgress, 0));
        let s = w.store.session(&be).unwrap();
        assert_eq!((s.state, s.note.as_deref()), (SessionState::Released, Some("not my area")));
        assert!(s.ended_at.is_some());
        assert_eq!(w.store.events(t.id).unwrap().pop().unwrap().detail, format!("{be} not my area"));

        // The last one releases: back to Ready for someone else.
        assert_eq!(release(&w.ctx(), &fe, "").unwrap().stage, Stage::Ready);
        assert_eq!(w.kinds(t.id).last().unwrap(), "task.moved");
        assert_eq!(release(&w.ctx(), &fe, "").unwrap_err().exit_code(), 5);
        assert_eq!(release(&w.ctx(), "ghost", "").unwrap_err().exit_code(), 3);

        // Stopped agents keep the task in progress (paused), ready to resume.
        let be = w.claim(t.id, AgentStack::Be);
        let stopped = stop(&w.ctx(), ME, &be, "pausing for today").unwrap();
        assert_eq!(stopped.stage, Stage::InProgress);
        assert_eq!(w.store.session(&be).unwrap().state, SessionState::Stopped);
        assert_eq!(stop(&w.ctx(), ME, &be, "").unwrap_err().exit_code(), 4);
        assert_eq!(heartbeat(&w.ctx(), &be, None).unwrap_err().exit_code(), 5);
    }

    #[test]
    fn release_after_a_submit_sends_the_rest_to_review() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        let be = w.claim(t.id, AgentStack::Be);
        let fe = w.claim(t.id, AgentStack::Fe);
        add_evidence(&w.ctx(), &be, evidence("api tests")).unwrap();
        submit(&w.ctx(), &be, "API done").unwrap();
        let after = release(&w.ctx(), &fe, "no UI change needed").unwrap();
        assert_eq!((after.stage, after.progress), (Stage::Review, 100));
    }

    #[test]
    fn agents_are_told_when_the_task_moved_under_them() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        tasks::move_to(&w.ctx(), ME, t.id, Stage::Review).unwrap();
        let e = heartbeat(&w.ctx(), &name, None).unwrap_err();
        assert_eq!(e.exit_code(), 4);
        assert!(e.to_string().contains("in Review; stop working"));
    }

    #[test]
    fn next_lists_open_work_most_urgent_first() {
        let w = World::new();
        let low = w.task("Low", Stack::Backend, Stage::Ready);
        let urgent = w.task("Urgent", Stack::Frontend, Stage::Ready);
        tasks::edit(&w.ctx(), ME, urgent.id, TaskPatch { priority: Some(Priority::Urgent), ..Default::default() })
            .unwrap();
        let full = w.task("Full", Stack::FullStack, Stage::Ready);
        w.task("Backlog", Stack::Backend, Stage::Backlog);
        let blocked = w.task("Blocked", Stack::Backend, Stage::Ready);
        tasks::set_blocked(&w.ctx(), ME, blocked.id, Some("x")).unwrap();

        let ids = |stack| next(&w.ctx(), None, stack).unwrap().iter().map(|c| c.task.id).collect::<Vec<_>>();
        assert_eq!(ids(None), vec![urgent.id, low.id, full.id]);
        assert_eq!(ids(Some(AgentStack::Be)), vec![low.id, full.id]);
        assert_eq!(ids(Some(AgentStack::Fe)), vec![urgent.id, full.id]);

        // A live backend agent closes the backend side of the full-stack task.
        let be = w.claim(full.id, AgentStack::Be);
        assert_eq!(ids(Some(AgentStack::Be)), vec![low.id]);
        let c = next(&w.ctx(), Some("shop"), Some(AgentStack::Fe)).unwrap().pop().unwrap();
        assert_eq!(
            (c.task.id, c.paused, c.open_stacks.clone(), c.project.as_str()),
            (full.id, false, vec![AgentStack::Fe], "shop")
        );

        // Once it goes stale the task is paused and open again, after Ready work.
        w.clock.advance(Duration::seconds(120));
        let list = next(&w.ctx(), None, Some(AgentStack::Be)).unwrap();
        assert_eq!(
            list.iter().map(|c| (c.task.id, c.paused)).collect::<Vec<_>>(),
            vec![(low.id, false), (full.id, true)]
        );
        let _ = be;
        assert_eq!(next(&w.ctx(), Some("nope"), None).unwrap_err().exit_code(), 3);
    }
}
