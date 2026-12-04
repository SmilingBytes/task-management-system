//! Starting, resuming, attaching to and stopping agents in a session host.
//!
//! tms does not bundle a terminal multiplexer or an agent. Both are command
//! templates in the configuration; this module fills them in and runs them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Duration;
use serde::Serialize;

/// How long a session that tms is starting may be without a terminal
/// before a sync treats it as ended.
const STARTING_GRACE_SECS: i64 = 30;
use super::agents::{self, ClaimRequest, LaunchInfo};
use super::review::Checkout;
use super::template::{fill_text, render, sanitize, shell_quote};
use super::{brief, review, Ctx};
use crate::config::{Config, HostConfig, RunnerConfig};
use crate::domain::{
    AgentSpec, AgentStack, Dispatch, DispatchStatus, FeedbackAction, FeedbackTarget, NoteKind, Project, Session,
    SessionState, Task, TaskId,
};
use crate::error::{Error, Result};
use crate::ports::{Git, Shell};

/// Everything the launcher needs besides the service context.
pub struct Launcher<'a> {
    pub ctx: &'a Ctx<'a>,
    pub cfg: &'a Config,
    pub shell: &'a dyn Shell,
    pub git: &'a dyn Git,
    /// Where brief files are written.
    pub data_dir: PathBuf,
    /// Environment handed to the agent so its `tms` talks to the same data.
    pub db_file: PathBuf,
    pub config_file: Option<PathBuf>,
}

/// What to start.
#[derive(Debug, Clone, Default)]
pub struct StartRequest {
    pub task: TaskId,
    pub agents: Vec<AgentSpec>,
    /// Falls back to the task's saved host, then the configured default.
    pub host: Option<String>,
    pub runner: Option<String>,
    /// Entry of `[prompts]` the agents start with; falls back to
    /// `agent.default_prompt`.
    pub prompt: Option<String>,
}

/// One agent that was started.
#[derive(Debug, Clone, Serialize)]
pub struct Launched {
    pub session: Session,
    /// Command to attach a terminal to the agent.
    pub attach: String,
    pub brief: String,
}

/// A configured session host and whether it can be used right now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostStatus {
    pub name: String,
    pub installed: bool,
    pub untested: bool,
}

impl<'a> Launcher<'a> {
    /// Every configured host, installed ones first.
    pub fn hosts(&self) -> Vec<HostStatus> {
        let mut all: Vec<HostStatus> = self
            .cfg
            .hosts
            .iter()
            .map(|(name, h)| HostStatus { name: name.clone(), installed: self.shell.has(&h.bin), untested: h.untested })
            .collect();
        all.sort_by_key(|h| (!h.installed, h.name.clone()));
        all
    }

    /// Checks that the host is installed; explains what to do when it is not.
    pub fn require_host(&self, name: &str) -> Result<&'a HostConfig> {
        let host = self.cfg.host(name)?;
        if self.shell.has(&host.bin) {
            return Ok(host);
        }
        let installed: Vec<String> = self.hosts().into_iter().filter(|h| h.installed).map(|h| h.name).collect();
        let mut msg =
            format!("Session host '{name}' is not installed: the `{}` command was not found on your PATH.", host.bin);
        if !host.install_hint.is_empty() {
            msg.push_str(&format!("\n  To install it: {}", host.install_hint));
        }
        if installed.is_empty() {
            msg.push_str("\n  No other configured session host is installed either.");
        } else {
            msg.push_str(&format!("\n  Or pick a host you already have: {}", installed.join(", ")));
        }
        msg.push_str("\n  Nothing was started.");
        Err(Error::MissingTool(msg))
    }

    /// Checks that the agent runner is installed.
    pub fn require_runner(&self, name: &str) -> Result<&'a RunnerConfig> {
        let runner = self.cfg.runner(name)?;
        if self.shell.has(&runner.bin) {
            return Ok(runner);
        }
        let mut msg =
            format!("Agent runner '{name}' is not installed: the `{}` command was not found on your PATH.", runner.bin);
        if !runner.install_hint.is_empty() {
            msg.push_str(&format!("\n  To install it: {}", runner.install_hint));
        }
        msg.push_str("\n  Nothing was started.");
        Err(Error::MissingTool(msg))
    }

    fn host_session(&self, host: &HostConfig, name: &str) -> String {
        sanitize(name, &host.replace)
    }

    fn host_vars(&self, host: &HostConfig, name: &str) -> BTreeMap<&'static str, String> {
        BTreeMap::from([("session", self.host_session(host, name))])
    }

    /// Runs the host's `setup` commands for a session it just opened. They
    /// only add conveniences, so a failing one does not stop the agent.
    fn setup(&self, host: &HostConfig, name: &str) {
        let session = shell_quote(&self.host_session(host, name));
        for cmd in &host.setup {
            let _ = self.shell.run(&cmd.replace("{session}", &session), None, &BTreeMap::new());
        }
    }

    /// Whether the host still has the session. `None` when the host cannot say.
    fn alive(&self, host: &HostConfig, name: &str) -> Result<Option<bool>> {
        let Some(template) = &host.alive else { return Ok(None) };
        let line = render(template, &self.host_vars(host, name))?;
        Ok(Some(self.shell.run(&line, None, &BTreeMap::new())?.ok()))
    }

    fn write_brief(&self, task: &Task, session: &str) -> Result<String> {
        let dir = self.data_dir.join("briefs");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}-{}.md", task.key(), session.replace(['/', '@'], "_")));
        std::fs::write(&file, brief::render(self.ctx, task.id, Some(session))?)?;
        Ok(file.display().to_string())
    }

    /// Runs the runner inside the host. `start_prompt` is the template a new
    /// agent starts with; `None` resumes, with the runner's resume template
    /// when it has one.
    fn spawn(
        &self,
        host: &HostConfig,
        runner: &RunnerConfig,
        task: &Task,
        session: &Session,
        start_prompt: Option<&str>,
        extra: &str,
    ) -> Result<Launched> {
        let resume = start_prompt.is_none();
        let brief_file = self.write_brief(task, &session.name)?;
        let key = task.key();
        let project = self.ctx.store.project(task.project_id)?;
        let known = self.prompt_vars(task, &project, session, &brief_file);
        let mut prompt = match start_prompt {
            Some(template) => fill_text(template, &known)?,
            None => format!(
                "You are resuming work on task {key} as agent {name}. Run `tms brief {key}` to see the current state and any review feedback, run `tms agent claim {key}` to take the task again, then continue. Report progress with the tms CLI as described in the brief.",
                name = session.name
            ),
        };
        if let Some(feedback) = self.open_feedback(task.id)? {
            prompt.push_str(&format!(
                "\n\n## Review feedback to address\n\nThe reviewer sent the work back. Start by addressing this feedback, then submit again:\n\n{feedback}\n"
            ));
        }
        if !extra.trim().is_empty() {
            prompt.push_str(&format!("\n\n{}", fill_text(extra, &known)?));
        }
        let vars = BTreeMap::from([
            ("model", session.model.clone().unwrap_or_default()),
            ("conversation", session.conversation.clone().unwrap_or_default()),
            ("session", session.name.clone()),
            ("prompt", prompt),
            ("brief", brief_file.clone()),
            ("task", key.clone()),
        ]);
        let template = match (&runner.resume, resume) {
            (Some(r), true) => r,
            _ => &runner.start,
        };
        let mut env = vec![
            ("TMS_AGENT", session.name.clone()),
            ("TMS_TASK", key),
            ("TMS_DB", self.db_file.display().to_string()),
        ];
        if let Some(c) = &self.config_file {
            env.push(("TMS_CONFIG", c.display().to_string()));
        }
        let env_prefix: Vec<String> = env.iter().map(|(k, v)| format!("{k}={}", shell_quote(v))).collect();
        let command = format!("env {} {}", env_prefix.join(" "), render(template, &vars)?);

        let dir = session.workdir.clone().unwrap_or_else(|| ".".to_string());
        let mut host_vars = self.host_vars(host, &session.name);
        host_vars.insert("dir", dir);
        host_vars.insert("command", command);
        let line = render(&host.start, &host_vars)?;
        let out = self.shell.run(&line, None, &BTreeMap::new())?;
        if !out.ok() {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            return Err(Error::Io(std::io::Error::other(format!(
                "the session host refused to start '{}' (exit {}): {why}\n  command: {line}",
                session.name, out.code
            ))));
        }
        self.setup(host, &session.name);
        Ok(Launched {
            session: session.clone(),
            attach: render(&host.attach, &self.host_vars(host, &session.name))?,
            brief: brief_file,
        })
    }

    /// Every agent on the task as `@session-name`, for `{agents}`.
    fn team(&self, task: TaskId) -> String {
        let sessions = self.ctx.store.sessions_for(task).unwrap_or_default();
        let names: Vec<String> =
            sessions.iter().filter(|s| s.state.is_engaged()).map(|s| format!("@{}", s.name)).collect();
        names.join(", ")
    }

    /// What a starting prompt can mention about the agent and its task.
    fn prompt_vars(
        &self,
        task: &Task,
        project: &Project,
        session: &Session,
        brief: &str,
    ) -> BTreeMap<&'static str, String> {
        BTreeMap::from([
            ("session", session.name.clone()),
            ("task", task.key()),
            ("title", task.title.clone()),
            ("project", project.name.clone()),
            ("branch", task.branch.clone()),
            ("base", project.base_branch.clone()),
            ("brief", brief.to_string()),
            ("workdir", session.workdir.clone().unwrap_or_default()),
            ("role", session.role.clone()),
            ("stack", session.stack.as_str().to_string()),
            ("agents", self.team(task.id)),
        ])
    }

    /// Starts one agent per spec: gives the task branch a work tree in each
    /// repository, registers the session, writes the brief and launches the
    /// runner inside the host with the chosen starting prompt.
    pub fn start(&self, actor: &str, req: StartRequest) -> Result<Vec<Launched>> {
        let ctx = self.ctx;
        let task = ctx.store.task(req.task)?;
        task.check_claimable()?;
        if req.agents.is_empty() {
            return Err(Error::invalid("name at least one agent to start, e.g. --agent dev:be"));
        }
        for spec in &req.agents {
            if !task.stack.allows(spec.stack) {
                return Err(Error::NotAllowed(format!(
                    "{} is a {} task; it has no '{}' side to start an agent on",
                    task.key(),
                    task.stack,
                    spec.stack
                )));
            }
        }
        let host_name = req.host.or(task.host.clone()).unwrap_or_else(|| self.cfg.agent.default_host.clone());
        let runner_name = req.runner.or(task.runner.clone()).unwrap_or_else(|| self.cfg.agent.default_runner.clone());
        let host = self.require_host(&host_name)?;
        let runner = self.require_runner(&runner_name)?;
        // Every agent's prompt is checked before anything starts.
        let run_prompt = req.prompt.as_deref().unwrap_or(&self.cfg.agent.default_prompt);
        let prompts: Vec<&str> = req
            .agents
            .iter()
            .map(|a| self.cfg.prompt(a.prompt.as_deref().unwrap_or(run_prompt)))
            .collect::<Result<_>>()?;

        let mut stacks: Vec<AgentStack> = req.agents.iter().map(|a| a.stack).collect();
        stacks.sort();
        stacks.dedup();
        let trees = review::ensure_branches(ctx, self.git, actor, task.id, &stacks, Checkout::Worktree(self.shell))?;
        let workdir = |stack: AgentStack| trees.iter().find(|r| r.stack == stack).and_then(|r| r.worktree.clone());

        // Remember the choice on the task so resume, attach and stop use it.
        ctx.store.tx(|s| {
            let mut t = s.task(task.id)?;
            if t.host.as_deref() != Some(&host_name) || t.runner.as_deref() != Some(&runner_name) {
                t.host = Some(host_name.clone());
                t.runner = Some(runner_name.clone());
                s.update_task(&t)?;
                ctx.audit(Some(t.id), actor, "task.host", format!("host {host_name}, runner {runner_name}"))?;
            }
            Ok(())
        })?;

        // Register every session first so each prompt's {agents} names the whole team.
        let mut sessions = Vec::new();
        for spec in &req.agents {
            let info = LaunchInfo {
                host: Some(host_name.clone()),
                runner: Some(runner_name.clone()),
                conversation: Some(uuid::Uuid::new_v4().to_string()),
                workdir: workdir(spec.stack),
            };
            let claim = ClaimRequest {
                name: None,
                role: spec.role.clone(),
                stack: Some(spec.stack),
                model: spec.model.clone(),
            };
            match agents::register_launch(ctx, actor, task.id, claim, info) {
                Ok(session) => sessions.push(session),
                Err(e) => {
                    for s in &sessions {
                        let _ = agents::launch_failed(ctx, &s.name);
                    }
                    return Err(e);
                }
            }
        }
        let mut started: Vec<Launched> = Vec::new();
        for (i, ((session, prompt), spec)) in sessions.iter().zip(prompts).zip(&req.agents).enumerate() {
            match self.spawn(host, runner, &task, session, Some(prompt), spec.extra.as_deref().unwrap_or("")) {
                Ok(l) => started.push(l),
                Err(e) => {
                    for s in &sessions[i..] {
                        let _ = agents::launch_failed(ctx, &s.name);
                    }
                    let done: Vec<&str> = started.iter().map(|l| l.session.name.as_str()).collect();
                    let note = if done.is_empty() {
                        String::new()
                    } else {
                        format!("\n  Already running: {}", done.join(", "))
                    };
                    return Err(Error::Io(std::io::Error::other(format!("{e}{note}"))));
                }
            }
        }
        Ok(started)
    }

    /// Sessions of a task that can be resumed right now.
    pub fn resumable(&self, task: TaskId) -> Result<Vec<Session>> {
        let now = self.ctx.now();
        Ok(self.ctx.store.sessions_for(task)?.into_iter().filter(|s| s.can_resume(now, self.ctx.lease)).collect())
    }

    /// Restarts stopped, released or stale sessions with their saved host,
    /// runner and conversation. With no names, resumes every resumable one.
    /// `extra` holds text typed for one agent, by session name, added after its prompt.
    pub fn resume(
        &self,
        actor: &str,
        task_id: TaskId,
        names: &[String],
        extra: &BTreeMap<String, String>,
    ) -> Result<Vec<Launched>> {
        let ctx = self.ctx;
        let task = ctx.store.task(task_id)?;
        task.check_claimable()?;
        let candidates = self.resumable(task_id)?;
        let targets: Vec<Session> = if names.is_empty() {
            candidates
        } else {
            names
                .iter()
                .map(|n| {
                    let s = ctx.store.session(n)?;
                    if s.task_id != task_id {
                        return Err(Error::Invalid(format!("session '{n}' does not belong to {}", task.key())));
                    }
                    if !candidates.iter().any(|c| c.name == *n) {
                        return Err(Error::NotAllowed(format!(
                            "session '{n}' is {} and cannot be resumed",
                            s.status(ctx.now(), ctx.lease)
                        )));
                    }
                    Ok(s)
                })
                .collect::<Result<_>>()?
        };
        if targets.is_empty() {
            return Err(Error::NotAllowed(format!(
                "{} has no stopped or stale agent to resume; start one instead",
                task.key()
            )));
        }
        targets
            .iter()
            .map(|old| self.relaunch(actor, &task, old, false, extra.get(&old.name).map_or("", String::as_str)))
            .collect()
    }

    /// The host and runner a session ran with, falling back to the task's
    /// and then the configured defaults.
    fn host_runner_of(&self, task: &Task, s: &Session) -> (String, String) {
        let host = s.host.clone().or(task.host.clone()).unwrap_or_else(|| self.cfg.agent.default_host.clone());
        let runner = s.runner.clone().or(task.runner.clone()).unwrap_or_else(|| self.cfg.agent.default_runner.clone());
        (host, runner)
    }

    /// Starts a stopped session again under its own name. It keeps its
    /// conversation when the runner can resume it, unless `fresh`.
    fn relaunch(&self, actor: &str, task: &Task, old: &Session, fresh: bool, extra: &str) -> Result<Launched> {
        let ctx = self.ctx;
        let (host_name, runner_name) = self.host_runner_of(task, old);
        let host = self.require_host(&host_name)?;
        let runner = self.require_runner(&runner_name)?;
        if self.alive(host, &old.name)? == Some(true) {
            return Err(Error::NotAllowed(format!(
                "'{}' is still running in {host_name}; attach to it instead (tms attach '{}')",
                old.name, old.name
            )));
        }
        let trees =
            review::ensure_branches(ctx, self.git, actor, task.id, &[old.stack], Checkout::Worktree(self.shell))?;
        // Keep the conversation when the runner can resume it; otherwise start a fresh one.
        let keep = !fresh && runner.resume.is_some() && old.conversation.is_some();
        let info = LaunchInfo {
            host: Some(host_name),
            runner: Some(runner_name),
            conversation: if keep { old.conversation.clone() } else { Some(uuid::Uuid::new_v4().to_string()) },
            workdir: trees.into_iter().next().and_then(|r| r.worktree),
        };
        let claim = ClaimRequest { name: Some(old.name.clone()), ..Default::default() };
        let session = agents::register_launch(ctx, actor, task.id, claim, info)?;
        // A fresh conversation is a new agent: it gets the default starting prompt.
        let start = if keep { None } else { Some(self.cfg.prompt(&self.cfg.agent.default_prompt)?) };
        self.spawn(host, runner, task, &session, start, extra).inspect_err(|_| {
            let _ = agents::stop(ctx, "system", &session.name, "failed to resume");
        })
    }

    /// Review feedback the agents have not handed work in for yet: every
    /// feedback note after the latest submit, oldest first.
    pub fn open_feedback(&self, task: TaskId) -> Result<Option<String>> {
        let notes = self.ctx.store.notes(task)?;
        let since = notes.iter().rposition(|n| n.kind == NoteKind::Note && n.body.starts_with(agents::SUBMIT_NOTE));
        let open: Vec<&str> = notes[since.map_or(0, |i| i + 1)..]
            .iter()
            .filter(|n| n.kind == NoteKind::Feedback)
            .map(|n| n.body.as_str())
            .collect();
        Ok((!open.is_empty()).then(|| open.join("\n\n")))
    }

    /// Hands the feedback to one agent. Returns what was done.
    fn deliver(&self, actor: &str, task: &Task, target: &FeedbackTarget) -> Result<String> {
        if target.action == FeedbackAction::New {
            let spec = AgentSpec::parse(&target.agent)?;
            let l = self.start(actor, StartRequest { task: task.id, agents: vec![spec], ..Default::default() })?;
            return Ok(l.iter().map(|l| format!("started {}", l.session.name)).collect::<Vec<_>>().join(", "));
        }
        let old = self.ctx.store.session(&target.agent)?;
        if old.task_id != task.id {
            return Err(Error::Invalid(format!("session '{}' does not belong to {}", old.name, task.key())));
        }
        let (host_name, _) = self.host_runner_of(task, &old);
        let host = self.require_host(&host_name)?;
        let running = self.alive(host, &old.name)? == Some(true);
        // Typing into a terminal cannot be confirmed (a dialog or half-typed input eats it), so it is
        // only used for an agent that is mid-work, or when the host cannot end the terminal. An idle
        // agent (submitted or stopped) is resumed instead: the feedback becomes its prompt.
        let busy = old.is_live(self.ctx.now(), self.ctx.lease);
        if running && target.action == FeedbackAction::Resume && (busy || host.stop.is_none()) {
            if let Some(send) = &host.send {
                return self.send_feedback(actor, task, &old, host, send);
            }
        }
        if running {
            // Restart, an idle agent, or a host that cannot type into the session: end it first.
            let stop = host.stop.as_ref().ok_or_else(|| {
                Error::NotAllowed(format!(
                    "'{}' is still running and {host_name} cannot stop it; stop it by hand",
                    old.name
                ))
            })?;
            self.shell.run(&render(stop, &self.host_vars(host, &old.name))?, None, &BTreeMap::new())?;
        }
        if old.state.holds_claim() {
            agents::stop(self.ctx, actor, &old.name, "restarted with review feedback")?;
        }
        let old = self.ctx.store.session(&old.name)?;
        let l = self.relaunch(actor, task, &old, target.action == FeedbackAction::Restart, "")?;
        let verb = if target.action == FeedbackAction::Restart { "restarted" } else { "resumed" };
        Ok(format!("{verb} {}", l.session.name))
    }

    /// Types the feedback into an agent's open terminal and registers the
    /// session as starting again, so its next `tms agent claim` takes over.
    fn send_feedback(&self, actor: &str, task: &Task, old: &Session, host: &HostConfig, send: &str) -> Result<String> {
        let key = task.key();
        let feedback = self.open_feedback(task.id)?.unwrap_or_default();
        let text = format!(
            "Review feedback on {key}: {} -- Run `tms agent claim {key}` to take the task again, address the feedback (`tms brief {key}` has it in full), then submit again.",
            feedback.split_whitespace().collect::<Vec<_>>().join(" ")
        );
        if !old.is_live(self.ctx.now(), self.ctx.lease) {
            let info = LaunchInfo {
                host: old.host.clone(),
                runner: old.runner.clone(),
                conversation: old.conversation.clone(),
                workdir: old.workdir.clone(),
            };
            let claim = ClaimRequest { name: Some(old.name.clone()), ..Default::default() };
            agents::register_launch(self.ctx, actor, task.id, claim, info)?;
        }
        let mut vars = self.host_vars(host, &old.name);
        vars.insert("text", text);
        let line = render(send, &vars)?;
        let out = self.shell.run(&line, None, &BTreeMap::new())?;
        if !out.ok() {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            return Err(Error::Io(std::io::Error::other(format!(
                "could not type the feedback into '{}' (exit {}): {why}",
                old.name, out.code
            ))));
        }
        Ok(format!("sent to the running session {}", old.name))
    }

    /// Runs a saved feedback dispatch: every agent not yet reached gets the
    /// feedback. Failures are recorded per agent and leave the dispatch
    /// `failed`, so running it again retries only those.
    pub fn dispatch(&self, actor: &str, id: i64) -> Result<Dispatch> {
        let ctx = self.ctx;
        self.sync()?;
        // shortcut: a process killed mid-run leaves the dispatch `running`; add a reset command if that happens.
        let mut d = ctx.store.tx(|s| {
            let mut d = s.dispatch(id)?;
            if !matches!(d.status, DispatchStatus::Pending | DispatchStatus::Failed) {
                return Err(Error::NotAllowed(format!("feedback dispatch #{id} is already {}", d.status)));
            }
            s.task(d.task_id)?.check_claimable()?;
            d.status = DispatchStatus::Running;
            s.update_dispatch(&d)?;
            Ok(d)
        })?;
        let task = ctx.store.task(d.task_id)?;
        for t in d.targets.iter_mut().filter(|t| !t.ok) {
            let (kind, outcome) = match self.deliver(actor, &task, t) {
                Ok(done) => {
                    t.ok = true;
                    ("feedback.delivered", done)
                }
                Err(e) => ("feedback.failed", e.to_string()),
            };
            ctx.audit(Some(task.id), actor, kind, format!("#{id} {} {}: {outcome}", t.action, t.agent))?;
            t.outcome = Some(outcome);
        }
        d.status = if d.targets.iter().all(|t| t.ok) { DispatchStatus::Done } else { DispatchStatus::Failed };
        d.finished_at = Some(ctx.now());
        ctx.store.update_dispatch(&d)?;
        Ok(d)
    }

    /// Attaches to several running agents at once: a view session of the
    /// host with one pane per agent, each pane a nested attach. One name is a
    /// plain attach. Returns the command that attaches to the view.
    pub fn attach_split(&self, names: &[String]) -> Result<String> {
        let [first, rest @ ..] = names else { return Err(Error::invalid("name at least one agent to attach to")) };
        if rest.is_empty() {
            return self.attach_command(first);
        }
        let mut host_name: Option<String> = None;
        for name in names {
            let s = self.ctx.store.session(name)?;
            let h = s.host.ok_or_else(|| {
                Error::NotAllowed(format!(
                    "'{name}' was not started by tms, so there is no terminal session to attach to"
                ))
            })?;
            match &host_name {
                Some(other) if *other != h => {
                    return Err(Error::NotAllowed(format!(
                        "the agents run in different session hosts ({other} and {h}); attach to them one at a time"
                    )))
                }
                _ => host_name = Some(h),
            }
        }
        let host_name = host_name.unwrap_or_default();
        let host = self.require_host(&host_name)?;
        let (Some(start), Some(add)) = (&host.split_start, &host.split_add) else {
            return Err(Error::NotAllowed(format!(
                "session host '{host_name}' cannot show agents side by side (it has no split_start/split_add); attach to them one at a time"
            )));
        };
        for name in names {
            if self.alive(host, name)? == Some(false) {
                return Err(Error::NotAllowed(format!("'{name}' is not running in {host_name}")));
            }
        }
        const VIEW: &str = "tms-view";
        // A view left over from last time is replaced; ending it only ends nested clients.
        if let Some(stop) = &host.stop {
            let _ = self.shell.run(&render(stop, &self.host_vars(host, VIEW))?, None, &BTreeMap::new());
        }
        for (i, name) in names.iter().enumerate() {
            // Unset the outer client's variable so the pane attaches instead of switching.
            let pane =
                format!("env -u TMUX sh -c {}", shell_quote(&render(&host.attach, &self.host_vars(host, name))?));
            let mut vars = self.host_vars(host, VIEW);
            vars.insert("command", pane);
            let line = render(if i == 0 { start } else { add }, &vars)?;
            let out = self.shell.run(&line, None, &BTreeMap::new())?;
            if !out.ok() {
                let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
                return Err(Error::Io(std::io::Error::other(format!(
                    "{host_name} could not open a pane for '{name}' (exit {}): {why}\n  command: {line}",
                    out.code
                ))));
            }
        }
        self.setup(host, VIEW);
        render(&host.attach, &self.host_vars(host, VIEW))
    }

    /// Agents of a task that a terminal can attach to: started by tms and
    /// with their terminal still open, whatever their state (working,
    /// submitted or stopped). A host that cannot tell is trusted for agents
    /// that still count towards the task.
    pub fn attachable(&self, task: TaskId) -> Result<Vec<Session>> {
        let mut out = Vec::new();
        for s in self.ctx.store.sessions_for(task)? {
            let Some(host) = s.host.as_deref().and_then(|h| self.cfg.hosts.get(h)) else { continue };
            if !self.shell.has(&host.bin) {
                continue;
            }
            let open = match self.alive(host, &s.name)? {
                Some(alive) => alive,
                None => s.state.is_engaged(),
            };
            if open {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// The command that attaches a terminal to a running agent.
    pub fn attach_command(&self, name: &str) -> Result<String> {
        let session = self.ctx.store.session(name)?;
        let host_name = session.host.clone().ok_or_else(|| {
            Error::NotAllowed(format!("'{name}' was not started by tms, so there is no terminal session to attach to"))
        })?;
        let host = self.require_host(&host_name)?;
        if self.alive(host, name)? == Some(false) {
            return Err(Error::NotAllowed(format!(
                "'{name}' is not running in {host_name}; resume it with `tms resume T-{}`",
                session.task_id
            )));
        }
        // Agents started before `setup` existed get the "back to tms" key too.
        self.setup(host, name);
        render(&host.attach, &self.host_vars(host, name))
    }

    /// Opens any past agent's conversation, whatever its state or its task's
    /// stage, and returns the command that attaches to it. A running terminal
    /// is attached as is; otherwise the runner's `reopen` command starts in a
    /// new terminal under the agent's name. The task and the session record
    /// stay as they are; the agent is not claimed or given a prompt.
    pub fn reopen(&self, name: &str) -> Result<String> {
        let session = self.ctx.store.session(name)?;
        if session.host.is_none() {
            return Err(Error::NotAllowed(format!(
                "'{name}' was not started by tms, so there is no terminal or conversation to open"
            )));
        }
        let task = self.ctx.store.task(session.task_id)?;
        let (host_name, runner_name) = self.host_runner_of(&task, &session);
        let host = self.require_host(&host_name)?;
        if self.alive(host, name)? == Some(true) {
            self.setup(host, name);
            return render(&host.attach, &self.host_vars(host, name));
        }
        let runner = self.require_runner(&runner_name)?;
        let Some(template) = &runner.reopen else {
            return Err(Error::NotAllowed(format!(
                "runner '{runner_name}' has no `reopen` command, so tms cannot open a past conversation"
            )));
        };
        let Some(conversation) = &session.conversation else {
            return Err(Error::NotAllowed(format!("'{name}' has no saved conversation to reopen")));
        };
        let dir = session.workdir.clone().unwrap_or_else(|| ".".to_string());
        // The runner finds a conversation by the folder it ran in; tms does not recreate a removed one.
        if !Path::new(&dir).is_dir() {
            return Err(Error::NotAllowed(format!(
                "'{name}' ran in {dir}, which is gone, so its conversation cannot be resumed; watch it read-only with `tms reopen '{name}' --watch`"
            )));
        }
        let command = render(template, &BTreeMap::from([("conversation", conversation.clone())]))?;
        let mut vars = self.host_vars(host, name);
        vars.insert("dir", dir);
        vars.insert("command", command);
        let line = render(&host.start, &vars)?;
        let out = self.shell.run(&line, None, &BTreeMap::new())?;
        if !out.ok() {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            return Err(Error::Io(std::io::Error::other(format!(
                "the session host refused to reopen '{name}' (exit {}): {why}\n  command: {line}",
                out.code
            ))));
        }
        self.setup(host, name);
        render(&host.attach, &self.host_vars(host, name))
    }

    /// Stops an agent: ends its terminal session (when the host can) and
    /// marks it stopped so it can be resumed later.
    pub fn stop(&self, actor: &str, name: &str, why: &str) -> Result<Task> {
        let session = self.ctx.store.session(name)?;
        if !session.state.holds_claim() {
            return Err(Error::NotAllowed(format!("session '{name}' is already {}", session.state)));
        }
        if let Some(host) = session.host.as_deref().and_then(|h| self.cfg.hosts.get(h)) {
            if let (true, Some(template)) = (self.shell.has(&host.bin), &host.stop) {
                let line = render(template, &self.host_vars(host, name))?;
                let _ = self.shell.run(&line, None, &BTreeMap::new());
            }
        }
        agents::stop(self.ctx, actor, name, why)
    }

    /// Marks sessions whose terminal session has ended as stopped. Returns
    /// the names that changed.
    pub fn sync(&self) -> Result<Vec<String>> {
        let mut ended = Vec::new();
        let now = self.ctx.now();
        for session in self.ctx.store.sessions()? {
            if !session.state.holds_claim() {
                continue;
            }
            // A session being launched right now has no terminal yet.
            if session.state == SessionState::Starting
                && now - session.last_seen() < Duration::seconds(STARTING_GRACE_SECS)
            {
                continue;
            }
            let Some(host) = session.host.as_deref().and_then(|h| self.cfg.hosts.get(h)) else { continue };
            if !self.shell.has(&host.bin) {
                continue;
            }
            if self.alive(host, &session.name)? == Some(false)
                && agents::stop(self.ctx, "system", &session.name, "terminal session ended").is_ok()
            {
                ended.push(session.name);
            }
        }
        Ok(ended)
    }

    /// Directory that holds the brief files handed to agents.
    pub fn brief_dir(&self) -> PathBuf {
        Path::new(&self.data_dir).join("briefs")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::domain::{AgentStatus, NoteKind, SessionState, Stack, Stage};
    use crate::infra::git::tests::repo;
    use crate::infra::git::GitCli;
    use crate::ports::{Clock, CmdOutput};
    use crate::services::projects::{self, ProjectInput, ProjectPatch};
    use crate::services::tasks::{self, TaskInput};
    use crate::services::testing::{World, ME};
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use tempfile::TempDir;

    /// A shell that records what it is asked to run and pretends to be a
    /// session host: `has-session` succeeds only for sessions it "started".
    #[derive(Default)]
    pub(crate) struct FakeShell {
        bins: BTreeSet<String>,
        lines: RefCell<Vec<String>>,
        sessions: RefCell<BTreeSet<String>>,
        fail_start: RefCell<Option<String>>,
        /// What a one-shot `claude -p` run answers.
        answer: RefCell<CmdOutput>,
    }

    impl FakeShell {
        pub(crate) fn with(bins: &[&str]) -> Self {
            FakeShell { bins: bins.iter().map(|b| b.to_string()).collect(), ..Default::default() }
        }
        pub(crate) fn answer(&self, code: i32, stdout: &str, stderr: &str) {
            *self.answer.borrow_mut() = CmdOutput { code, stdout: stdout.into(), stderr: stderr.into() };
        }
        pub(crate) fn lines(&self) -> Vec<String> {
            self.lines.borrow().clone()
        }
        /// Every terminal session ends, as if the host was restarted.
        pub(crate) fn end_all(&self) {
            self.sessions.borrow_mut().clear();
        }
        fn word_after<'l>(line: &'l str, flag: &str) -> &'l str {
            line.split_whitespace().skip_while(|w| *w != flag).nth(1).unwrap_or_default().trim_start_matches('=')
        }
    }

    impl Shell for FakeShell {
        fn has(&self, bin: &str) -> bool {
            self.bins.contains(bin)
        }
        fn run(&self, line: &str, _dir: Option<&Path>, _env: &BTreeMap<String, String>) -> Result<CmdOutput> {
            self.lines.borrow_mut().push(line.to_string());
            if line.starts_with("claude -p") {
                return Ok(self.answer.borrow().clone());
            }
            let code = if line.contains("new-session") {
                if self.fail_start.borrow().as_deref().is_some_and(|needle| line.contains(needle)) {
                    return Ok(CmdOutput { code: 1, stdout: String::new(), stderr: "duplicate session".into() });
                }
                self.sessions.borrow_mut().insert(Self::word_after(line, "-s").to_string());
                0
            } else if line.contains("has-session") {
                i32::from(!self.sessions.borrow().contains(Self::word_after(line, "-t")))
            } else if line.contains("kill-session") {
                self.sessions.borrow_mut().remove(Self::word_after(line, "-t"));
                0
            } else if let (true, Some(repo)) = (line.starts_with("wt "), _dir) {
                // Plays Worktrunk: a sibling work tree, a new branch with --create.
                let branch = Self::word_after(line, "switch");
                let dir = format!("{}.{}", repo.display(), branch.replace('/', "-"));
                let mut args = vec!["-C".to_string(), repo.display().to_string(), "worktree".into(), "add".into()];
                if line.contains("--create") {
                    args.extend(["-b".into(), branch.into(), dir, Self::word_after(line, "--base").into()]);
                } else {
                    args.extend([dir, branch.into()]);
                }
                std::process::Command::new("git").args(&args).output().unwrap().status.code().unwrap_or(1)
            } else {
                0
            };
            Ok(CmdOutput { code, ..Default::default() })
        }
    }

    struct Fixture {
        w: World,
        cfg: Config,
        shell: FakeShell,
        be: TempDir,
        fe: TempDir,
        data: TempDir,
    }

    fn fixture(bins: &[&str]) -> Fixture {
        let w = World::new();
        let (be, fe, data) = (repo(), repo(), tempfile::tempdir().unwrap());
        projects::create(
            &w.ctx(),
            ME,
            ProjectInput {
                name: "shop".into(),
                backend_path: Some(be.path().display().to_string()),
                frontend_path: Some(fe.path().display().to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        Fixture { w, cfg: Config::defaults(), shell: FakeShell::with(bins), be, fe, data }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // Work trees live next to the repositories, outside the temp dirs.
            for s in self.w.store.sessions().unwrap_or_default() {
                if let Some(dir) = s.workdir.filter(|d| d.contains(".feat-")) {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
        }
    }

    impl Fixture {
        fn task(&self, stack: Stack) -> Task {
            let input = TaskInput {
                project: "shop".into(),
                title: "Coupon codes".into(),
                stack,
                ready: true,
                ..Default::default()
            };
            tasks::create(&self.w.ctx(), ME, input).unwrap()
        }

        fn with<T>(&self, f: impl FnOnce(&Launcher) -> T) -> T {
            self.with_shell(&self.shell, f)
        }

        fn with_shell<T>(&self, shell: &dyn Shell, f: impl FnOnce(&Launcher) -> T) -> T {
            let ctx = self.w.ctx();
            let launcher = Launcher {
                ctx: &ctx,
                cfg: &self.cfg,
                shell,
                git: &GitCli,
                data_dir: self.data.path().to_path_buf(),
                db_file: self.data.path().join("tms.db"),
                config_file: Some(self.data.path().join("config.toml")),
            };
            f(&launcher)
        }

        fn start(&self, task: TaskId, specs: &[&str]) -> Result<Vec<Launched>> {
            let agents = specs.iter().map(|s| AgentSpec::parse(s).unwrap()).collect();
            self.with(|l| l.start(ME, StartRequest { task, agents, ..Default::default() }))
        }
    }

    #[test]
    fn start_launches_one_session_per_agent_with_the_shared_names() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let launched = f.start(t.id, &["dev:be:opus", "dev:fe", "qa:be"]).unwrap();
        let names: Vec<&str> = launched.iter().map(|l| l.session.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["dev@feat/t-1-coupon-codes-be", "dev@feat/t-1-coupon-codes-fe", "qa@feat/t-1-coupon-codes-be"]
        );

        // Same branch in both repositories, each in a work tree of its own
        // (git worktree: wt is not installed); the repositories stay on main.
        assert_eq!(GitCli.current_branch(f.be.path()).unwrap(), "main");
        assert_eq!(GitCli.current_branch(f.fe.path()).unwrap(), "main");
        let be_tree = launched[0].session.workdir.clone().unwrap();
        assert_eq!(be_tree, format!("{}.feat-t-1-coupon-codes", f.be.path().display()));
        assert_eq!(launched[2].session.workdir.as_deref(), Some(be_tree.as_str()), "agents on one side share it");
        assert_eq!(GitCli.current_branch(Path::new(&be_tree)).unwrap(), "feat/t-1-coupon-codes");
        assert!(f.shell.lines().iter().all(|l| !l.starts_with("wt ")));

        let starts: Vec<String> = f.shell.lines().into_iter().filter(|l| l.contains("new-session")).collect();
        assert_eq!(starts.len(), 3);
        let be_line = &starts[0];
        assert!(be_line.starts_with("tmux new-session -d -s dev@feat/t-1-coupon-codes-be -c "), "{be_line}");
        assert!(be_line.contains(&be_tree));
        // The default starting prompt, with the task filled in.
        assert!(be_line.contains("working on task T-1 (Coupon codes) in project shop"), "{be_line}");
        for part in [
            "TMS_AGENT=dev@feat/t-1-coupon-codes-be",
            "TMS_TASK=T-1",
            "TMS_DB=",
            "TMS_CONFIG=",
            "claude --model opus --session-id",
            "--name dev@feat/t-1-coupon-codes-be",
        ] {
            assert!(be_line.contains(part), "{part} missing in {be_line}");
        }
        assert!(starts[1].contains(&format!("{}.feat-t-1-coupon-codes", f.fe.path().display())));
        assert!(!starts[1].contains("--model"), "no model chosen: the optional group is dropped");

        // The session is registered, waiting for the agent to check in.
        let s = &launched[0].session;
        assert_eq!(
            (s.state, s.host.as_deref(), s.runner.as_deref(), s.model.as_deref()),
            (SessionState::Starting, Some("tmux"), Some("claude"), Some("opus"))
        );
        assert!(be_line.contains(s.conversation.as_deref().unwrap()));
        assert_eq!(launched[0].attach, "if test -n \"$TMUX\"; then tmux switch-client -t =dev@feat/t-1-coupon-codes-be; else tmux attach-session -t =dev@feat/t-1-coupon-codes-be; fi");

        // The brief was written and names the agent.
        let brief = std::fs::read_to_string(&launched[0].brief).unwrap();
        assert!(brief.contains("You are: `dev@feat/t-1-coupon-codes-be`"));
        assert!(launched[0].brief.ends_with("briefs/T-1-dev_feat_t-1-coupon-codes-be.md"));
        assert_eq!(f.with(|l| l.brief_dir()), f.data.path().join("briefs"));

        // The host and runner are saved on the task and audited.
        let t = f.w.store.task(t.id).unwrap();
        assert_eq!(
            (t.stage, t.host.as_deref(), t.runner.as_deref()),
            (Stage::InProgress, Some("tmux"), Some("claude"))
        );
        let kinds = f.w.kinds(t.id);
        assert!(kinds.contains(&"task.host".to_string()) && kinds.contains(&"branch.created".to_string()));
        assert_eq!(kinds.iter().filter(|k| *k == "worktree.created").count(), 2, "one per repository");
        assert_eq!(kinds.iter().filter(|k| *k == "agent.started").count(), 3);
        assert_eq!(kinds.iter().filter(|k| *k == "task.host").count(), 1);
    }

    #[test]
    fn worktrunk_makes_the_work_tree_and_branch_when_the_project_uses_it() {
        // auto: wt is installed, so Worktrunk is used.
        let f = fixture(&["tmux", "claude", "wt"]);
        let t = f.task(Stack::Backend);
        let launched = f.start(t.id, &["dev:be"]).unwrap();
        let repo = f.be.path().display().to_string();
        let wt: Vec<String> = f.shell.lines().into_iter().filter(|l| l.starts_with("wt ")).collect();
        assert_eq!(wt, vec![format!("wt -C {repo} switch feat/t-1-coupon-codes --create --base main --no-cd --yes")]);
        let tree = launched[0].session.workdir.clone().unwrap();
        assert_eq!(tree, format!("{repo}.feat-t-1-coupon-codes"));
        assert!(f.w.kinds(t.id).contains(&"branch.created".to_string()), "a new branch is audited whoever made it");
        let ev = f.w.store.events(t.id).unwrap();
        let made = ev.iter().find(|e| e.kind == "worktree.created").unwrap();
        assert!(made.detail.ends_with("(worktrunk)"), "{}", made.detail);

        // Turned off, the project falls back to git worktree even with wt installed.
        let t2 = f.task(Stack::Backend);
        projects::edit(&f.w.ctx(), ME, "shop", ProjectPatch { worktrunk: Some(Some(false)), ..Default::default() })
            .unwrap();
        f.start(t2.id, &["dev:be"]).unwrap();
        assert_eq!(f.shell.lines().iter().filter(|l| l.starts_with("wt ")).count(), 1);
        let ev = f.w.store.events(t2.id).unwrap();
        assert!(ev.iter().any(|e| e.kind == "worktree.created" && e.detail.ends_with("(git worktree)")));
    }

    #[test]
    fn a_failing_worktrunk_is_explained_and_nothing_starts() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        projects::edit(&f.w.ctx(), ME, "shop", ProjectPatch { worktrunk: Some(Some(true)), ..Default::default() })
            .unwrap();
        let agents = vec![AgentSpec::parse("dev:be").unwrap()];
        let err = f.with_shell(&FailingWt, |l| l.start(ME, StartRequest { task: t.id, agents, ..Default::default() }));
        let msg = err.unwrap_err().to_string();
        assert!(msg.contains("Worktrunk could not create a work tree") && msg.contains("Turn Worktrunk off"), "{msg}");
        assert!(f.w.store.sessions_for(t.id).unwrap().is_empty());
    }

    /// Has every tool, and `wt` always fails.
    struct FailingWt;
    impl Shell for FailingWt {
        fn has(&self, _bin: &str) -> bool {
            true
        }
        fn run(&self, line: &str, _dir: Option<&Path>, _env: &BTreeMap<String, String>) -> Result<CmdOutput> {
            let code = i32::from(line.starts_with("wt "));
            Ok(CmdOutput {
                code,
                stderr: if code == 1 { "hook failed".into() } else { String::new() },
                ..Default::default()
            })
        }
    }

    #[test]
    fn the_chosen_starting_prompt_is_what_the_agent_reads_first() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let agents = vec![AgentSpec::parse("dev:be").unwrap()];
        let bad = f.with(|l| {
            l.start(
                ME,
                StartRequest { task: t.id, agents: agents.clone(), prompt: Some("nope".into()), ..Default::default() },
            )
        });
        let e = bad.unwrap_err();
        assert_eq!(e.exit_code(), 2);
        assert!(
            e.to_string()
                .contains("starting prompt 'nope' is not configured (configured: bugfix, default, plan-first, small-steps, tests-first)"),
            "{e}"
        );
        assert!(f.shell.lines().is_empty(), "nothing ran");

        let l = f
            .with(|l| {
                l.start(
                    ME,
                    StartRequest { task: t.id, agents, prompt: Some("plan-first".into()), ..Default::default() },
                )
            })
            .unwrap();
        let line = f.shell.lines().into_iter().find(|l| l.contains("new-session")).unwrap();
        let tree = l[0].session.workdir.clone().unwrap();
        for part in [
            "in the work tree",
            tree.as_str(),
            "on branch feat/t-1-coupon-codes",
            "Post your plan",
            l[0].brief.as_str(),
        ] {
            assert!(line.contains(part), "{part:?} missing in {line}");
        }
    }

    #[test]
    fn prompts_name_the_whole_team_and_tagged_agents() {
        let mut f = fixture(&["tmux", "claude"]);
        f.cfg.prompts.insert("team".into(), "I am {session}. Team: {agents}. Ask {@dev-fe} about the UI.".into());
        let t = f.task(Stack::FullStack);
        let mut agents = vec![AgentSpec::parse("dev:be").unwrap(), AgentSpec::parse("dev:fe").unwrap()];
        agents[1].extra = Some("Show {@dev-be} the UI first.".into());
        f.with(|l| l.start(ME, StartRequest { task: t.id, agents, prompt: Some("team".into()), ..Default::default() }))
            .unwrap();
        let lines: Vec<String> = f.shell.lines().into_iter().filter(|l| l.contains("new-session")).collect();
        assert_eq!(lines.len(), 2);
        let (be, fe) = ("dev@feat/t-1-coupon-codes-be", "dev@feat/t-1-coupon-codes-fe");
        for line in &lines {
            // The first agent's prompt already names the second one.
            assert!(line.contains(&format!("Team: @{be}, @{fe}.")), "{line}");
            assert!(line.contains(&format!("Ask @{fe} about the UI.")), "{line}");
        }
        assert!(
            !lines[0].contains("UI first") && lines[1].contains(&format!("Show @{be} the UI first.")),
            "{lines:#?}"
        );
    }

    #[test]
    fn several_agents_open_side_by_side_in_one_view() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be#bugfix", "dev:fe"]).unwrap();
        let names: Vec<String> = l.iter().map(|x| x.session.name.clone()).collect();
        let starts: Vec<String> = f.shell.lines().into_iter().filter(|x| x.contains("new-session")).collect();
        assert!(
            starts[0].contains("Reproduce the bug") && !starts[1].contains("Reproduce the bug"),
            "per-agent prompt"
        );

        let cmd = f.with(|l| l.attach_split(&names)).unwrap();
        assert!(cmd.contains("tmux attach-session -t =tms-view"), "{cmd}");
        let lines = f.shell.lines();
        let view: Vec<&String> = lines.iter().filter(|x| x.contains("tms-view")).collect();
        assert!(view[0].starts_with("tmux kill-session -t =tms-view"), "an old view is replaced");
        assert!(view[1].starts_with("tmux new-session -d -s tms-view") && view[1].contains(&names[0]), "{}", view[1]);
        assert!(
            view[2].starts_with("tmux split-window -h -t =tms-view: ") && view[2].contains(&names[1]),
            "{}",
            view[2]
        );
        assert!(view[1].contains("env -u TMUX sh -c"));
        // One name is a plain attach; a host without split templates says so.
        assert!(f.with(|l| l.attach_split(&names[..1])).unwrap().contains(&names[0]));
        assert_eq!(f.with(|l| l.attach_split(&[])).unwrap_err().exit_code(), 2);
        let mut cfg = f.cfg.clone();
        cfg.hosts.get_mut("tmux").unwrap().split_add = None;
        cfg.hosts.get_mut("tmux").unwrap().split_start = None;
        let ctx = f.w.ctx();
        let plain = Launcher { cfg: &cfg, ..launcher(&f, &ctx) };
        assert!(plain.attach_split(&names).unwrap_err().to_string().contains("cannot show agents side by side"));
    }

    fn launcher<'a>(f: &'a Fixture, ctx: &'a Ctx<'a>) -> Launcher<'a> {
        Launcher {
            ctx,
            cfg: &f.cfg,
            shell: &f.shell,
            git: &GitCli,
            data_dir: f.data.path().to_path_buf(),
            db_file: f.data.path().join("tms.db"),
            config_file: None,
        }
    }

    #[test]
    fn a_missing_host_is_explained_and_nothing_starts() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let agents = vec![AgentSpec::parse("dev:be").unwrap()];
        let err = f
            .with(|l| {
                l.start(
                    ME,
                    StartRequest {
                        task: t.id,
                        agents: agents.clone(),
                        host: Some("herdr".into()),
                        runner: None,
                        prompt: None,
                    },
                )
            })
            .unwrap_err();
        assert_eq!(err.exit_code(), 6);
        let msg = err.to_string();
        for part in [
            "Session host 'herdr' is not installed",
            "`herdr` command was not found on your PATH",
            "To install it: curl -fsSL https://herdr.dev/install.sh",
            "Or pick a host you already have: tmux",
            "Nothing was started.",
        ] {
            assert!(msg.contains(part), "{part:?} missing in:\n{msg}");
        }
        assert!(f.shell.lines().is_empty());
        assert!(f.w.store.sessions().unwrap().is_empty());
        assert_eq!(f.w.store.task(t.id).unwrap().stage, Stage::Ready);
        assert_eq!(GitCli.current_branch(f.be.path()).unwrap(), "main");

        let unknown = f.with(|l| {
            l.start(ME, StartRequest { task: t.id, agents, host: Some("screen".into()), runner: None, prompt: None })
        });
        assert_eq!(unknown.unwrap_err().exit_code(), 2);
    }

    #[test]
    fn missing_everything_and_missing_runner() {
        let none = fixture(&[]);
        let t = none.task(Stack::Backend);
        let msg = none.start(t.id, &["dev:be"]).unwrap_err().to_string();
        assert!(msg.contains("No other configured session host is installed either."), "{msg}");
        assert!(none.with(|l| l.hosts()).iter().all(|h| !h.installed));

        let f = fixture(&["tmux"]);
        let t = f.task(Stack::Backend);
        let err = f.start(t.id, &["dev:be"]).unwrap_err();
        assert_eq!(err.exit_code(), 6);
        assert!(err.to_string().contains("Agent runner 'claude' is not installed"));
        assert!(err.to_string().contains("npm install -g @anthropic-ai/claude-code"));
        let hosts = f.with(|l| l.hosts());
        assert_eq!((hosts[0].name.as_str(), hosts[0].installed, hosts[0].untested), ("tmux", true, false));
        assert!(hosts[1..].iter().all(|h| !h.installed && h.untested));
    }

    #[test]
    fn start_validates_the_request() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        assert_eq!(f.start(t.id, &[]).unwrap_err().exit_code(), 2);
        assert_eq!(f.start(t.id, &["dev:fe"]).unwrap_err().exit_code(), 4);
        assert_eq!(f.start(99, &["dev:be"]).unwrap_err().exit_code(), 3);
        tasks::set_blocked(&f.w.ctx(), ME, t.id, Some("x")).unwrap();
        assert_eq!(f.start(t.id, &["dev:be"]).unwrap_err().exit_code(), 4);
        assert!(f.shell.lines().is_empty());
    }

    #[test]
    fn a_host_failure_stops_that_session_and_reports_the_rest() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        *f.shell.fail_start.borrow_mut() = Some("coupon-codes-fe".into());
        let err = f.start(t.id, &["dev:be", "dev:fe"]).unwrap_err().to_string();
        assert!(err.contains("refused to start 'dev@feat/t-1-coupon-codes-fe' (exit 1): duplicate session"), "{err}");
        assert!(err.contains("Already running: dev@feat/t-1-coupon-codes-be"));
        let sessions = f.w.store.sessions_for(t.id).unwrap();
        assert_eq!(
            sessions.iter().map(|s| s.state).collect::<Vec<_>>(),
            vec![SessionState::Starting, SessionState::Released]
        );
        assert_eq!(sessions[1].note.as_deref(), Some("failed to start"));
    }

    #[test]
    fn a_failure_of_the_first_session_has_nothing_else_to_report() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        *f.shell.fail_start.borrow_mut() = Some("coupon-codes-be".into());
        let err = f.start(t.id, &["dev:be"]).unwrap_err().to_string();
        assert!(err.contains("refused to start") && !err.contains("Already running"), "{err}");
        // Starting again on the same host does not record the host a second time.
        *f.shell.fail_start.borrow_mut() = None;
        f.start(t.id, &["qa:be"]).unwrap();
        let hosts = f.w.kinds(t.id).iter().filter(|k| *k == "task.host").count();
        assert_eq!(hosts, 1);
    }

    #[test]
    fn sync_leaves_sessions_alone_when_their_host_is_gone() {
        let mut f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        f.start(t.id, &["dev:be"]).unwrap();
        // The host was uninstalled: tms cannot ask it, so it changes nothing.
        f.shell = FakeShell::with(&["claude"]);
        assert!(f.with(|l| l.sync()).unwrap().is_empty());
        assert_eq!(f.w.store.sessions_for(t.id).unwrap()[0].state, SessionState::Starting);
    }

    #[test]
    fn attach_stop_and_sync() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be", "dev:fe"]).unwrap();
        let (be, fe) = (l[0].session.name.clone(), l[1].session.name.clone());

        assert_eq!(
            f.with(|l| l.attach_command(&be)).unwrap(),
            format!("if test -n \"$TMUX\"; then tmux switch-client -t ={be}; else tmux attach-session -t ={be}; fi")
        );
        assert!(f.with(|l| l.sync()).unwrap().is_empty(), "both sessions are alive");

        // A person stops one: the host session is killed and the agent is resumable.
        let after = f.with(|l| l.stop(ME, &be, "pausing")).unwrap();
        assert_eq!(after.stage, Stage::InProgress);
        assert!(f.shell.lines().iter().any(|l| l == &format!("tmux kill-session -t ={be}")));
        assert_eq!(f.w.store.session(&be).unwrap().state, SessionState::Stopped);
        let gone = f.with(|l| l.attach_command(&be)).unwrap_err();
        assert!(gone.to_string().contains("is not running in tmux; resume it with `tms resume T-1`"), "{gone}");

        // The other one's terminal dies on its own: sync notices.
        // Not while it may still be starting, though.
        f.shell.sessions.borrow_mut().clear();
        assert!(f.with(|l| l.sync()).unwrap().is_empty(), "a session being launched is left alone");
        f.w.clock.advance(Duration::seconds(STARTING_GRACE_SECS + 1));
        assert_eq!(f.with(|l| l.sync()).unwrap(), vec![fe.clone()]);
        let s = f.w.store.session(&fe).unwrap();
        assert_eq!((s.state, s.note.as_deref()), (SessionState::Stopped, Some("terminal session ended")));
        assert_eq!(f.w.store.events(t.id).unwrap().pop().unwrap().actor, "system");
        assert!(f.with(|l| l.sync()).unwrap().is_empty());

        // Sessions that were claimed by hand have nothing to attach to or sync.
        let manual = f.w.claim(t.id, AgentStack::Be);
        assert!(f.with(|l| l.attach_command(&manual)).unwrap_err().to_string().contains("was not started by tms"));
        assert!(f.with(|l| l.sync()).unwrap().is_empty());
        f.with(|l| l.stop(ME, &manual, "")).unwrap();

        // Stopping twice is refused before the host is asked to kill anything.
        let kills = f.shell.lines().len();
        assert_eq!(f.with(|l| l.stop(ME, &be, "")).unwrap_err().exit_code(), 4);
        assert_eq!(f.shell.lines().len(), kills);
        assert_eq!(f.with(|l| l.attach_command("ghost")).unwrap_err().exit_code(), 3);
        assert_eq!(f.with(|l| l.stop(ME, "ghost", "")).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn reopen_opens_any_past_agent_in_its_own_conversation() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let name = f.start(t.id, &["dev:be"]).unwrap()[0].session.name.clone();
        agents::stop(&f.w.ctx(), ME, &name, "done").unwrap();
        let before = f.w.store.session(&name).unwrap();
        let conv = before.conversation.clone().unwrap();
        let attach = f.with(|l| l.attach_command(&name)).unwrap();

        // Still running: reopen just attaches.
        let starts = |f: &Fixture| f.shell.lines().iter().filter(|l| l.contains("new-session")).count();
        assert_eq!(f.with(|l| l.reopen(&name)).unwrap(), attach);
        assert_eq!(starts(&f), 1);

        // After a restart it opens in a new terminal.
        f.shell.end_all();
        assert_eq!(f.with(|l| l.reopen(&name)).unwrap(), attach);
        let line = f.shell.lines().into_iter().rfind(|l| l.contains("new-session")).unwrap();
        assert!(line.ends_with(&format!("claude --resume {conv}'")), "{line}");
        // The new terminal gets the "back to tms" key and button.
        assert!(f.shell.lines().iter().any(|l| l == &format!("tmux set -t ={name}: @tms 1")));
        assert_eq!(f.w.store.session(&name).unwrap(), before, "the session record is untouched");

        // With its work tree gone it is refused and nothing is created: watch it instead.
        f.shell.end_all();
        let dir = before.workdir.clone().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let gone = f.with(|l| l.reopen(&name)).unwrap_err();
        assert!(gone.to_string().contains("--watch"), "{gone}");
        assert!(!Path::new(&dir).exists());
        assert_eq!(starts(&f), 2);

        // A runner with no way to open a past conversation is refused.
        let mut f = f;
        f.shell.end_all();
        f.cfg.runners.get_mut("claude").unwrap().reopen = None;
        assert_eq!(f.with(|l| l.reopen(&name)).unwrap_err().exit_code(), 4);
        assert_eq!(f.with(|l| l.reopen("ghost")).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn resume_reuses_the_name_host_and_conversation() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be:opus", "dev:fe"]).unwrap();
        let (be, fe) = (l[0].session.clone(), l[1].session.clone());

        let nothing = f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap_err();
        assert!(nothing.to_string().contains("no stopped or stale agent to resume"));
        let running = f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&be.name), &BTreeMap::new())).unwrap_err();
        assert!(running.to_string().contains("cannot be resumed"), "{running}");

        f.with(|l| l.stop(ME, &be.name, "")).unwrap();
        assert_eq!(f.with(|l| l.resumable(t.id)).unwrap().len(), 1);
        let resumed = f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap();
        assert_eq!(resumed.len(), 1);
        let s = &resumed[0].session;
        assert_eq!(
            (s.name.as_str(), s.state, s.model.as_deref()),
            (be.name.as_str(), SessionState::Starting, Some("opus"))
        );
        assert_eq!(s.conversation, be.conversation, "the conversation is kept");
        let line = f.shell.lines().into_iter().rev().find(|l| l.contains("new-session")).unwrap();
        assert!(line.contains(&format!("claude --resume {}", be.conversation.as_deref().unwrap())), "{line}");
        assert!(line.contains("You are resuming work on task T-1"));
        assert_eq!(f.w.kinds(t.id).last().unwrap(), "agent.resumed");

        // A stale session whose terminal is still there must be attached to, not doubled.
        f.w.clock.advance(chrono::Duration::seconds(120));
        let still = f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&fe.name), &BTreeMap::new())).unwrap_err();
        assert!(still.to_string().contains("is still running in tmux; attach to it instead"), "{still}");
        // Once the terminal is gone the stale session resumes.
        f.shell.sessions.borrow_mut().remove(&fe.name);
        assert_eq!(
            f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&fe.name), &BTreeMap::new())).unwrap()[0].session.name,
            fe.name
        );

        assert_eq!(f.with(|l| l.resume(ME, t.id, &["ghost".into()], &BTreeMap::new())).unwrap_err().exit_code(), 3);
        assert_eq!(f.with(|l| l.resume(ME, 99, &[], &BTreeMap::new())).unwrap_err().exit_code(), 3);
        let other = f.task(Stack::Backend);
        let foreign = f.with(|l| l.resume(ME, other.id, std::slice::from_ref(&be.name), &BTreeMap::new())).unwrap_err();
        assert!(foreign.to_string().contains("does not belong to T-2"));
    }

    #[test]
    fn resume_without_a_resume_template_starts_a_fresh_conversation() {
        let mut f = fixture(&["tmux", "claude"]);
        f.cfg.runners.get_mut("claude").unwrap().resume = None;
        let t = f.task(Stack::Backend);
        let first = f.start(t.id, &["dev:be"]).unwrap().remove(0).session;
        f.with(|l| l.stop(ME, &first.name, "")).unwrap();
        *f.shell.fail_start.borrow_mut() = Some("coupon".into());
        assert!(f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).is_err());
        assert_eq!(f.w.store.session(&first.name).unwrap().note.as_deref(), Some("failed to resume"));
        *f.shell.fail_start.borrow_mut() = None;
        let again = f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap().remove(0).session;
        assert_ne!(again.conversation, first.conversation);
        let line = f.shell.lines().into_iter().rev().find(|l| l.contains("new-session")).unwrap();
        assert!(line.contains("--session-id") && line.contains("Read your brief at"), "{line}");
    }

    impl Fixture {
        /// Every session of the task checks in, attaches evidence and submits.
        fn submit_all(&self, task: TaskId) {
            let ctx = self.w.ctx();
            for s in self.w.store.sessions_for(task).unwrap() {
                agents::claim(&ctx, task, ClaimRequest { name: Some(s.name.clone()), ..Default::default() }).unwrap();
                let ev = agents::EvidenceInput {
                    kind: crate::domain::EvidenceKind::Note,
                    title: "checked by hand".into(),
                    command: None,
                    exit_code: None,
                    body: String::new(),
                    passed: None,
                    verified: false,
                };
                agents::add_evidence(&ctx, &s.name, ev).unwrap();
                agents::submit(&ctx, &s.name, "done").unwrap();
            }
            assert_eq!(self.w.store.task(task).unwrap().stage, Stage::Review);
        }

        fn reject(&self, task: TaskId, stage: Stage, targets: &[(FeedbackAction, &str)]) -> Dispatch {
            let targets = targets.iter().map(|(a, n)| FeedbackTarget::new(*a, n)).collect();
            review::send_back(&self.w.ctx(), ME, task, "Expired codes still apply", stage, targets).unwrap().1.unwrap()
        }

        fn dispatch(&self, id: i64) -> Result<Dispatch> {
            self.with(|l| l.dispatch(ME, id))
        }
    }

    #[test]
    fn feedback_reaches_each_chosen_agent_in_its_own_way() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be", "dev:fe", "qa:be"]).unwrap();
        let (be, fe, qa) = (&l[0].session, &l[1].session, &l[2].session);
        f.submit_all(t.id);
        // The terminals are still open after the submit.
        let d = f.reject(
            t.id,
            Stage::InProgress,
            &[(FeedbackAction::Resume, &be.name), (FeedbackAction::Restart, &fe.name), (FeedbackAction::New, "dev:be")],
        );
        assert_eq!(d.status, DispatchStatus::Pending);
        let before = f.shell.lines().len();
        let d = f.dispatch(d.id).unwrap();
        assert_eq!(d.status, DispatchStatus::Done, "{:?}", d.targets);
        assert!(d.targets.iter().all(|t| t.ok));
        let lines = f.shell.lines()[before..].to_vec();

        // Resume an idle agent whose terminal is still open: the terminal ends and its own
        // conversation resumes with the feedback as the prompt. Nothing is typed into a terminal.
        assert!(!lines.iter().any(|l| l.contains("send-keys -t")), "{lines:#?}");
        assert_resumed_with_feedback(&lines, be);
        let be_now = f.w.store.session(&be.name).unwrap();
        assert_eq!((be_now.state, &be_now.conversation), (SessionState::Starting, &be.conversation));

        // Restart: the old terminal ends and a fresh conversation starts with the feedback.
        let fe_kill = lines.iter().position(|l| l.contains("kill-session") && l.contains(&fe.name)).unwrap();
        let fe_start = lines.iter().position(|l| l.contains("new-session") && l.contains(&fe.name)).unwrap();
        assert!(fe_kill < fe_start);
        assert!(
            lines[fe_start].contains("Expired codes still apply") && lines[fe_start].contains("Read your brief at")
        );
        assert_ne!(f.w.store.session(&fe.name).unwrap().conversation, fe.conversation);

        // New agent: the configured prompt template plus the feedback.
        let started: Vec<&String> = lines
            .iter()
            .filter(|l| {
                l.contains("new-session")
                    && !l.contains(&format!("-s {} ", fe.name))
                    && !l.contains(&format!("-s {} ", be.name))
            })
            .collect();
        assert_eq!(started.len(), 1, "{lines:#?}");
        assert!(started[0].contains("working on task T-1 (Coupon codes)"), "{}", started[0]);
        assert!(started[0].contains("Review feedback to address") && started[0].contains("Expired codes still apply"));
        assert!(started[0].contains("-s dev@feat/t-1-coupon-codes-be-2 "), "a new name: {}", started[0]);

        // The agent nobody chose is left alone.
        assert!(!lines.iter().any(|l| l.contains(&qa.name)));
        assert_eq!(f.w.store.session(&qa.name).unwrap().state, SessionState::Stopped);

        // Traceable, and never run twice.
        let kinds = f.w.kinds(t.id);
        assert_eq!(kinds.iter().filter(|k| *k == "feedback.delivered").count(), 3);
        assert!(kinds.contains(&"feedback.saved".to_string()));
        let again = f.dispatch(d.id).unwrap_err();
        assert!(again.to_string().contains("already done"), "{again}");
        assert_eq!(f.w.store.dispatch(d.id).unwrap().status, DispatchStatus::Done);
    }

    #[test]
    fn ready_saves_the_choice_and_runs_only_by_hand() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let be = f.start(t.id, &["dev:be"]).unwrap().remove(0).session;
        f.submit_all(t.id);
        // The agent's terminal stays open after the submit, as with a real runner.
        let before = f.shell.lines().len();
        let d = f.reject(t.id, Stage::Ready, &[(FeedbackAction::Resume, &be.name)]);
        assert_eq!(f.shell.lines().len(), before, "nothing runs for Ready");
        assert_eq!(f.w.store.task(t.id).unwrap().stage, Stage::Ready);
        assert_eq!(review::open_dispatch(&f.w.ctx(), t.id).unwrap().map(|d| d.id), Some(d.id));

        let d = f.dispatch(d.id).unwrap();
        assert_eq!(d.status, DispatchStatus::Done, "{:?}", d.targets);
        assert_eq!(d.targets[0].outcome.as_deref(), Some(format!("resumed {}", be.name).as_str()));
        let lines = f.shell.lines()[before..].to_vec();
        assert_resumed_with_feedback(&lines, &be);
        assert!(!lines.iter().any(|l| l.contains("send-keys -t")), "{lines:#?}");
        assert_eq!(f.w.store.task(t.id).unwrap().stage, Stage::InProgress);
        assert_eq!(f.w.store.session(&be.name).unwrap().state, SessionState::Starting);
        assert_eq!(review::open_dispatch(&f.w.ctx(), t.id).unwrap(), None);

        // A plain resume later still carries the open feedback.
        f.with(|l| l.stop(ME, &be.name, "")).unwrap();
        f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap();
        let line = f.shell.lines().into_iter().rev().find(|l| l.contains("new-session")).unwrap();
        assert!(line.contains("Expired codes still apply"), "{line}");
    }

    /// The session's terminal was ended once, then restarted exactly once with its own
    /// conversation and a prompt that leads with the review feedback.
    fn assert_resumed_with_feedback(lines: &[String], s: &Session) {
        let kill = lines.iter().position(|l| l.contains("kill-session") && l.contains(&s.name));
        let starts: Vec<usize> =
            (0..lines.len()).filter(|i| lines[*i].contains(&format!("new-session -d -s {} ", s.name))).collect();
        assert_eq!(starts.len(), 1, "started once: {lines:#?}");
        assert!(kill.is_some_and(|k| k < starts[0]), "the open terminal ends first: {lines:#?}");
        let line = &lines[starts[0]];
        let conv = s.conversation.as_deref().unwrap();
        assert!(line.contains(&format!("claude --resume {conv}")), "the conversation is kept: {line}");
        assert!(
            line.contains("Start by addressing this feedback") && line.contains("Expired codes still apply"),
            "{line}"
        );
        assert!(line.contains("tms agent claim T-1"), "{line}");
    }

    #[test]
    fn a_resumed_agent_starts_over_instead_of_showing_its_submitted_100() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let be = f.start(t.id, &["dev:be"]).unwrap().remove(0).session;
        f.submit_all(t.id);
        assert_eq!(f.w.store.session(&be.name).unwrap().progress, 100);
        assert_eq!(f.w.store.task(t.id).unwrap().progress, 100);
        for stage in [Stage::InProgress, Stage::Ready] {
            let d = f.reject(t.id, stage, &[(FeedbackAction::Resume, &be.name)]);
            assert_eq!(f.w.store.task(t.id).unwrap().progress, 0, "{stage}: sent back");
            assert_eq!(f.dispatch(d.id).unwrap().status, DispatchStatus::Done);
            let s = f.w.store.session(&be.name).unwrap();
            assert_eq!((s.status(f.w.clock.now(), f.w.ctx().lease), s.progress), (AgentStatus::Starting, 0), "{stage}");
            assert_eq!(f.w.store.task(t.id).unwrap().progress, 0, "{stage}");
            // Working on it again, progress is the agent's own.
            agents::claim(&f.w.ctx(), t.id, ClaimRequest { name: Some(be.name.clone()), ..Default::default() })
                .unwrap();
            agents::progress(&f.w.ctx(), &be.name, 40, None).unwrap();
            assert_eq!(f.w.store.task(t.id).unwrap().progress, 40);
            f.w.clock.advance(chrono::Duration::seconds(5));
            let ev = agents::EvidenceInput {
                kind: crate::domain::EvidenceKind::Note,
                title: "checked again".into(),
                command: None,
                exit_code: None,
                body: String::new(),
                passed: None,
                verified: false,
            };
            agents::add_evidence(&f.w.ctx(), &be.name, ev).unwrap();
            agents::submit(&f.w.ctx(), &be.name, "fixed").unwrap();
            assert_eq!(f.w.store.task(t.id).unwrap().progress, 100);
            f.w.clock.advance(chrono::Duration::seconds(5));
        }
    }

    #[test]
    fn a_session_left_at_100_by_an_older_version_restarts_from_zero() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let be = f.start(t.id, &["dev:be"]).unwrap().remove(0).session;
        f.submit_all(t.id);
        review::request_changes(&f.w.ctx(), ME, t.id, "Again").unwrap();
        // What an older tms left behind: stopped, still at 100%.
        let mut old = f.w.store.session(&be.name).unwrap();
        old.progress = 100;
        f.w.store.update_session(&old).unwrap();
        f.shell.end_all();
        let s = f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap().remove(0).session;
        assert_eq!((s.state, s.progress), (SessionState::Starting, 0));
        // Partial progress of a paused agent is kept.
        agents::claim(&f.w.ctx(), t.id, ClaimRequest { name: Some(be.name.clone()), ..Default::default() }).unwrap();
        agents::progress(&f.w.ctx(), &be.name, 60, None).unwrap();
        f.with(|l| l.stop(ME, &be.name, "")).unwrap();
        assert_eq!(f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap()[0].session.progress, 60);
    }

    #[test]
    fn manual_run_resumes_an_agent_whose_terminal_has_ended() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let be = f.start(t.id, &["dev:be"]).unwrap().remove(0).session;
        f.submit_all(t.id);
        let d = f.reject(t.id, Stage::Ready, &[(FeedbackAction::Resume, &be.name)]);
        f.shell.end_all();
        let before = f.shell.lines().len();
        assert_eq!(f.dispatch(d.id).unwrap().status, DispatchStatus::Done);
        let lines = f.shell.lines()[before..].to_vec();
        assert!(!lines.iter().any(|l| l.contains("kill-session")), "nothing to end: {lines:#?}");
        let line = lines.iter().find(|l| l.contains("new-session")).unwrap();
        assert!(line.contains(&format!("claude --resume {}", be.conversation.as_deref().unwrap())), "{line}");
        assert!(line.contains("Expired codes still apply"), "{line}");
    }

    #[test]
    fn an_agent_mid_work_gets_the_feedback_typed_in_not_restarted() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        let be = f.start(t.id, &["dev:be"]).unwrap().remove(0).session;
        f.submit_all(t.id);
        let d = f.reject(t.id, Stage::Ready, &[(FeedbackAction::Resume, &be.name)]);
        // Before the saved feedback runs, the agent picks the task up again and is working.
        agents::claim(&f.w.ctx(), t.id, ClaimRequest { name: Some(be.name.clone()), ..Default::default() }).unwrap();
        let before = f.shell.lines().len();
        let d = f.dispatch(d.id).unwrap();
        assert_eq!(d.targets[0].outcome.as_deref(), Some(format!("sent to the running session {}", be.name).as_str()));
        let lines = f.shell.lines()[before..].to_vec();
        assert!(!lines.iter().any(|l| l.contains("kill-session") || l.contains("new-session")), "{lines:#?}");
        let sent: Vec<&String> = lines.iter().filter(|l| l.contains("send-keys")).collect();
        assert_eq!(sent.len(), 1, "{lines:#?}");
        assert!(
            sent[0].contains("Expired codes still apply") && sent[0].contains("tms agent claim T-1"),
            "{}",
            sent[0]
        );
        assert_eq!(f.w.store.session(&be.name).unwrap().state, SessionState::Active, "still its claim");
    }

    #[test]
    fn backlog_waits_and_failures_keep_the_feedback() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        f.start(t.id, &["dev:be"]).unwrap();
        f.submit_all(t.id);
        let d = f.reject(t.id, Stage::Backlog, &[(FeedbackAction::New, "qa:be")]);
        let refused = f.dispatch(d.id).unwrap_err();
        assert!(refused.to_string().contains("in Backlog"), "{refused}");
        assert_eq!(f.w.store.dispatch(d.id).unwrap().status, DispatchStatus::Pending, "still waiting");

        tasks::move_to(&f.w.ctx(), ME, t.id, Stage::Ready).unwrap();
        *f.shell.fail_start.borrow_mut() = Some("qa@".into());
        let failed = f.dispatch(d.id).unwrap();
        assert_eq!(failed.status, DispatchStatus::Failed);
        assert!(!failed.targets[0].ok);
        assert!(failed.targets[0].outcome.as_deref().unwrap().contains("refused to start"), "{failed:?}");
        assert!(f.w.kinds(t.id).contains(&"feedback.failed".to_string()));
        let notes = f.w.store.notes(t.id).unwrap();
        assert!(notes.iter().any(|n| n.kind == NoteKind::Feedback && n.body == "Expired codes still apply"));

        *f.shell.fail_start.borrow_mut() = None;
        let retried = f.dispatch(d.id).unwrap();
        assert_eq!(retried.status, DispatchStatus::Done);
        assert!(retried.targets[0].outcome.as_deref().unwrap().starts_with("started qa@"));
    }

    #[test]
    fn open_feedback_ends_with_the_next_submit() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        f.start(t.id, &["dev:be"]).unwrap();
        assert_eq!(f.with(|l| l.open_feedback(t.id)).unwrap(), None);
        f.submit_all(t.id);
        review::request_changes(&f.w.ctx(), ME, t.id, "One").unwrap();
        assert_eq!(f.with(|l| l.open_feedback(t.id)).unwrap().as_deref(), Some("One"));
        f.shell.sessions.borrow_mut().clear();
        f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap();
        f.w.clock.advance(chrono::Duration::seconds(5));
        f.submit_all(t.id);
        assert_eq!(f.with(|l| l.open_feedback(t.id)).unwrap(), None, "addressed by the new submit");
    }

    #[test]
    fn attachable_means_an_open_terminal_whatever_the_state() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be", "dev:fe"]).unwrap();
        let (be, fe) = (l[0].session.name.clone(), l[1].session.name.clone());
        let names = || f.with(|l| l.attachable(t.id)).unwrap().into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names(), vec![be.clone(), fe.clone()], "starting");
        f.submit_all(t.id);
        assert_eq!(names(), vec![be.clone(), fe.clone()], "submitted, task in Review");
        review::request_changes(&f.w.ctx(), ME, t.id, "Again").unwrap();
        // An agent that only claimed (no terminal from tms) is never offered.
        let qa = ClaimRequest { role: "qa".into(), stack: Some(AgentStack::Be), ..Default::default() };
        agents::claim(&f.w.ctx(), t.id, qa).unwrap();
        assert_eq!(f.w.store.session(&be).unwrap().state, SessionState::Stopped);
        assert_eq!(names(), vec![be.clone(), fe.clone()], "stopped, terminal still open");
        f.with(|l| l.stop(ME, &be, "")).unwrap_err(); // already stopped: its terminal stays
        f.shell.sessions.borrow_mut().remove(&be);
        assert_eq!(names(), vec![fe.clone()], "a closed terminal cannot be attached to");
        f.end_all_and_check_empty(t.id);
    }

    impl Fixture {
        fn end_all_and_check_empty(&self, task: TaskId) {
            self.shell.end_all();
            assert!(self.with(|l| l.attachable(task)).unwrap().is_empty());
        }
    }

    #[test]
    fn attachable_without_a_liveness_check_trusts_engaged_agents() {
        let mut f = fixture(&["tmux", "claude"]);
        f.cfg.hosts.get_mut("tmux").unwrap().alive = None;
        let t = f.task(Stack::Backend);
        let name = f.start(t.id, &["dev:be"]).unwrap().remove(0).session.name;
        f.submit_all(t.id);
        assert_eq!(f.with(|l| l.attachable(t.id)).unwrap().len(), 1, "submitted counts");
        review::request_changes(&f.w.ctx(), ME, t.id, "Again").unwrap();
        assert!(f.with(|l| l.attachable(t.id)).unwrap().is_empty(), "{name} stopped: cannot tell, so not offered");
    }

    #[test]
    fn hosts_without_a_liveness_check_are_trusted() {
        let mut f = fixture(&["tmux", "claude"]);
        let tmux = f.cfg.hosts.get_mut("tmux").unwrap();
        tmux.alive = None;
        tmux.stop = None;
        tmux.replace = BTreeMap::from([("/".to_string(), "_".to_string())]);
        let t = f.task(Stack::Backend);
        let l = f.start(t.id, &["dev:be"]).unwrap().remove(0);
        assert_eq!(
            l.attach, "if test -n \"$TMUX\"; then tmux switch-client -t =dev@feat_t-1-coupon-codes-be; else tmux attach-session -t =dev@feat_t-1-coupon-codes-be; fi",
            "session name is sanitised for the host"
        );
        assert!(f.with(|l| l.sync()).unwrap().is_empty());
        assert!(f.with(|la| la.attach_command(&l.session.name)).is_ok());
        f.with(|la| la.stop(ME, &l.session.name, "")).unwrap();
        assert!(!f.shell.lines().iter().any(|l| l.contains("kill-session")));
        let _ = f.w.clock.now();
    }
}
