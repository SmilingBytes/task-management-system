//! What a person does with tasks: create, edit, move, block, annotate.

use serde::Serialize;

use super::{non_empty, Ctx};
use crate::domain::agent::combined_progress;
use crate::domain::naming::{branch_name, check_branch};
use crate::domain::task::{check_progress, check_title, format_id};
use crate::domain::{
    Criterion, Event, Evidence, LogEntry, Note, NoteKind, Priority, Project, Session, Stack, Stage, Task, TaskId,
    TaskType,
};
use crate::error::{Error, Result};
use crate::infra::store::Store;

/// Fields for a new task.
#[derive(Debug, Clone)]
pub struct TaskInput {
    /// Project name or id.
    pub project: String,
    pub title: String,
    pub kind: TaskType,
    pub stack: Stack,
    pub priority: Priority,
    pub model: Option<String>,
    pub link: Option<String>,
    /// Defaults to `<type>/t-<id>-<slug>`.
    pub branch: Option<String>,
    pub description: String,
    pub goal: String,
    pub constraints: String,
    pub definition_of_done: String,
    pub criteria: Vec<String>,
    /// Create directly in Ready instead of Backlog.
    pub ready: bool,
    /// The task this one follows up on.
    pub parent: Option<TaskId>,
}

impl Default for TaskInput {
    fn default() -> Self {
        TaskInput {
            project: String::new(),
            title: String::new(),
            kind: TaskType::Feature,
            stack: Stack::Backend,
            priority: Priority::Normal,
            model: None,
            link: None,
            branch: None,
            description: String::new(),
            goal: String::new(),
            constraints: String::new(),
            definition_of_done: String::new(),
            criteria: Vec::new(),
            ready: false,
            parent: None,
        }
    }
}

/// Changes to a task. `None` leaves a field alone; for `model` and `link`
/// an empty string clears the value.
#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub project: Option<String>,
    pub title: Option<String>,
    pub kind: Option<TaskType>,
    pub stack: Option<Stack>,
    pub priority: Option<Priority>,
    pub model: Option<String>,
    pub link: Option<String>,
    pub branch: Option<String>,
    pub description: Option<String>,
    pub goal: Option<String>,
    pub constraints: Option<String>,
    pub definition_of_done: Option<String>,
}

/// A task with everything attached to it.
#[derive(Debug, Clone, Serialize)]
pub struct TaskDetail {
    pub task: Task,
    pub project: Project,
    pub criteria: Vec<Criterion>,
    pub agents: Vec<Session>,
    pub events: Vec<Event>,
    pub logs: Vec<LogEntry>,
    pub evidence: Vec<Evidence>,
    pub notes: Vec<Note>,
}

fn check_link(link: Option<String>) -> Result<Option<String>> {
    match non_empty(link) {
        Some(l) if l.contains(char::is_whitespace) || !l.contains("://") => {
            Err(Error::Invalid(format!("link '{l}' is not a URL (expected e.g. https://tracker/ISSUE-1)")))
        }
        other => Ok(other),
    }
}

fn check_criterion_text(text: &str) -> Result<String> {
    let t = text.trim();
    if t.is_empty() {
        Err(Error::invalid("an acceptance criterion must not be empty"))
    } else {
        Ok(t.to_string())
    }
}

fn check_branch_free(s: &Store, t: &Task) -> Result<()> {
    if s.branch_in_use(t.project_id, &t.branch, t.id)? {
        return Err(Error::Invalid(format!("branch '{}' is already used by another task of this project", t.branch)));
    }
    Ok(())
}

pub fn create(ctx: &Ctx, actor: &str, input: TaskInput) -> Result<Task> {
    let title = check_title(&input.title)?;
    let link = check_link(input.link)?;
    let custom_branch = non_empty(input.branch);
    if let Some(b) = &custom_branch {
        check_branch(b)?;
    }
    let criteria = input.criteria.iter().map(|c| check_criterion_text(c)).collect::<Result<Vec<_>>>()?;
    let now = ctx.now();
    ctx.store.tx(|s| {
        let project = s.find_project(&input.project)?;
        if project.archived {
            return Err(Error::NotAllowed(format!("project '{}' is archived", project.name)));
        }
        if let Some(p) = input.parent {
            s.task(p)?;
        }
        let mut t = Task {
            id: 0,
            project_id: project.id,
            title,
            kind: input.kind,
            stage: if input.ready { Stage::Ready } else { Stage::Backlog },
            priority: input.priority,
            stack: project.stack.task_stack().unwrap_or(input.stack),
            progress: 0,
            blocked: false,
            blocked_reason: None,
            model: non_empty(input.model),
            link,
            branch: custom_branch.clone().unwrap_or_else(|| "pending".to_string()),
            branch_locked: false,
            runner: None,
            description: input.description.trim().to_string(),
            goal: input.goal.trim().to_string(),
            constraints: input.constraints.trim().to_string(),
            definition_of_done: input.definition_of_done.trim().to_string(),
            parent_id: input.parent,
            archived: false,
            created_at: now,
            updated_at: now,
        };
        t.id = s.insert_task(&t)?;
        if custom_branch.is_none() {
            t.branch = branch_name(t.kind, t.id, &t.title);
        }
        check_branch_free(s, &t)?;
        s.update_task(&t)?;
        for c in &criteria {
            s.add_criterion(t.id, c)?;
        }
        let follow = t.parent_id.map(|p| format!(", follow-up of {}", format_id(p))).unwrap_or_default();
        ctx.audit(Some(t.id), actor, "task.created", format!("{} [{}] on {}{follow}", t.title, t.stage, t.branch))?;
        Ok(t)
    })
}

pub fn edit(ctx: &Ctx, actor: &str, id: TaskId, patch: TaskPatch) -> Result<Task> {
    ctx.store.tx(|s| {
        let mut t = s.task(id)?;
        let before = t.clone();
        let auto_branch = t.branch == branch_name(t.kind, t.id, &t.title);
        let mut stack = patch.stack;
        if let Some(p) = &patch.project {
            let project = s.find_project(p)?;
            if project.id != t.project_id && t.branch_locked {
                return Err(Error::not_allowed("agents have already started on this task; it cannot change project"));
            }
            if project.id != t.project_id {
                t.project_id = project.id;
                check_branch_free(s, &t)?;
            }
        }
        if let Some(title) = &patch.title {
            t.title = check_title(title)?;
        }
        if let Some(k) = patch.kind {
            t.kind = k;
        }
        // Only full-stack projects let a task choose its stack.
        if stack.is_some() || patch.project.is_some() {
            stack = s.project(t.project_id)?.stack.task_stack().or(stack);
        }
        if let Some(stack) = stack {
            if let Some(bad) = s.sessions_for(id)?.iter().find(|a| a.state.is_engaged() && !stack.allows(a.stack)) {
                return Err(Error::NotAllowed(format!(
                    "agent {} is working on the {} side; stop it before changing the stack to {stack}",
                    bad.name, bad.stack
                )));
            }
            t.stack = stack;
        }
        if let Some(p) = patch.priority {
            t.priority = p;
        }
        if patch.model.is_some() {
            t.model = non_empty(patch.model.clone());
        }
        if patch.link.is_some() {
            t.link = check_link(patch.link.clone())?;
        }
        let text = |field: &mut String, value: &Option<String>| {
            if let Some(v) = value {
                *field = v.trim().to_string();
            }
        };
        text(&mut t.description, &patch.description);
        text(&mut t.goal, &patch.goal);
        text(&mut t.constraints, &patch.constraints);
        text(&mut t.definition_of_done, &patch.definition_of_done);

        let wanted_branch = match non_empty(patch.branch.clone()) {
            Some(b) => Some(b),
            None if auto_branch && !t.branch_locked => Some(branch_name(t.kind, t.id, &t.title)),
            None => None,
        };
        if let Some(b) = wanted_branch.filter(|b| *b != t.branch) {
            if t.branch_locked {
                return Err(Error::NotAllowed(format!(
                    "branch '{}' is locked because agents have started on it; it cannot be renamed",
                    t.branch
                )));
            }
            check_branch(&b)?;
            t.branch = b;
            check_branch_free(s, &t)?;
        }
        if t != before {
            t.updated_at = ctx.now();
            s.update_task(&t)?;
            ctx.audit(Some(id), actor, "task.edited", changed_fields(&before, &t))?;
        }
        Ok(t)
    })
}

fn changed_fields(a: &Task, b: &Task) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut short = |label: &str, from: String, to: String| {
        if from != to {
            out.push(format!("{label}: {from} -> {to}"));
        }
    };
    let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".into());
    short("title", a.title.clone(), b.title.clone());
    short("project", format!("#{}", a.project_id), format!("#{}", b.project_id));
    short("type", a.kind.to_string(), b.kind.to_string());
    short("stack", a.stack.to_string(), b.stack.to_string());
    short("priority", a.priority.to_string(), b.priority.to_string());
    short("model", opt(&a.model), opt(&b.model));
    short("link", opt(&a.link), opt(&b.link));
    short("branch", a.branch.clone(), b.branch.clone());
    for (label, from, to) in [
        ("description", &a.description, &b.description),
        ("goal", &a.goal, &b.goal),
        ("constraints", &a.constraints, &b.constraints),
        ("definition of done", &a.definition_of_done, &b.definition_of_done),
    ] {
        if from != to {
            out.push(format!("{label} rewritten"));
        }
    }
    out.join("; ")
}

/// Moves a task between stages on a person's say-so. Done is only reachable
/// through [`super::review::approve`].
pub fn move_to(ctx: &Ctx, actor: &str, id: TaskId, to: Stage) -> Result<Task> {
    ctx.store.tx(|s| {
        let mut t = s.task(id)?;
        if t.archived {
            return Err(Error::NotAllowed(format!("{} is archived", t.key())));
        }
        let holding = s.sessions_for(id)?.iter().filter(|a| a.state.holds_claim()).count();
        t.stage.check_human_move(to, holding)?;
        if to == Stage::Review {
            crate::services::agents::check_criteria_met(s, &t)?;
        }
        let from = t.stage;
        t.stage = to;
        t.updated_at = ctx.now();
        s.update_task(&t)?;
        ctx.audit(Some(id), actor, "task.moved", format!("{from} -> {to}"))?;
        Ok(t)
    })
}

/// Sets or clears the blocked flag. Blocking needs a reason.
pub fn set_blocked(ctx: &Ctx, actor: &str, id: TaskId, reason: Option<&str>) -> Result<Task> {
    ctx.store.tx(|s| {
        let mut t = s.task(id)?;
        match reason.map(str::trim) {
            Some("") => return Err(Error::invalid("say why the task is blocked")),
            Some(r) => {
                t.blocked = true;
                t.blocked_reason = Some(r.to_string());
                ctx.audit(Some(id), actor, "task.blocked", r)?;
            }
            None if !t.blocked => return Err(Error::NotAllowed(format!("{} is not blocked", t.key()))),
            None => {
                t.blocked = false;
                t.blocked_reason = None;
                ctx.audit(Some(id), actor, "task.unblocked", "")?;
            }
        }
        t.updated_at = ctx.now();
        s.update_task(&t)?;
        Ok(t)
    })
}

/// Sets progress by hand. Refused while agents report their own progress.
pub fn set_progress(ctx: &Ctx, actor: &str, id: TaskId, pct: i64) -> Result<Task> {
    let pct = check_progress(pct)?;
    ctx.store.tx(|s| {
        let mut t = s.task(id)?;
        if combined_progress(&s.sessions_for(id)?).is_some() {
            return Err(Error::not_allowed("progress of this task is reported by its agents"));
        }
        t.progress = pct;
        t.updated_at = ctx.now();
        s.update_task(&t)?;
        ctx.audit(Some(id), actor, "task.progress", format!("{pct}%"))?;
        Ok(t)
    })
}

/// Archives (cancels) or restores a task. Nothing is ever deleted.
pub fn set_archived(ctx: &Ctx, actor: &str, id: TaskId, archived: bool) -> Result<Task> {
    ctx.store.tx(|s| {
        let mut t = s.task(id)?;
        if t.archived == archived {
            let state = if archived { "already archived" } else { "not archived" };
            return Err(Error::NotAllowed(format!("{} is {state}", t.key())));
        }
        if archived {
            if let Some(a) = s.sessions_for(id)?.iter().find(|a| a.state.holds_claim()) {
                return Err(Error::NotAllowed(format!("agent {} still holds this task; stop it first", a.name)));
            }
        }
        if !archived {
            check_branch_free(s, &t)?;
        }
        t.archived = archived;
        t.updated_at = ctx.now();
        s.update_task(&t)?;
        ctx.audit(Some(id), actor, if archived { "task.archived" } else { "task.restored" }, "")?;
        Ok(t)
    })
}

pub fn add_criterion(ctx: &Ctx, actor: &str, id: TaskId, text: &str) -> Result<Criterion> {
    let text = check_criterion_text(text)?;
    ctx.store.tx(|s| {
        s.task(id)?;
        let c = s.add_criterion(id, &text)?;
        ctx.audit(Some(id), actor, "criterion.added", format!("#{} {}", c.position, c.text))?;
        Ok(c)
    })
}

/// Replaces the task's criteria with `lines` (blank lines dropped). A line
/// whose text was already a criterion keeps its tick.
pub fn set_criteria(ctx: &Ctx, actor: &str, id: TaskId, lines: &[&str]) -> Result<()> {
    let lines: Vec<&str> = lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    ctx.store.tx(|s| {
        s.task(id)?;
        let old = s.criteria(id)?;
        if old.iter().map(|c| c.text.as_str()).eq(lines.iter().copied()) {
            return Ok(());
        }
        let mut left: Vec<Option<Criterion>> = old.iter().cloned().map(Some).collect();
        let kept: Vec<Option<Criterion>> = lines
            .iter()
            .map(|l| left.iter_mut().find(|c| c.as_ref().is_some_and(|c| c.text == *l)).and_then(Option::take))
            .collect();
        for c in left.iter().flatten() {
            ctx.audit(Some(id), actor, "criterion.removed", format!("#{} {}", c.position, c.text))?;
        }
        // Last first, so no renumbering happens under the rows still to delete.
        for c in old.iter().rev() {
            s.delete_criterion(c)?;
        }
        for (line, kept) in lines.iter().zip(kept) {
            let mut c = s.add_criterion(id, line)?;
            match kept {
                Some(k) if k.done => {
                    (c.done, c.done_by, c.done_at) = (true, k.done_by, k.done_at);
                    s.update_criterion(&c)?;
                }
                Some(_) => {}
                None => ctx.audit(Some(id), actor, "criterion.added", format!("#{} {}", c.position, c.text))?,
            }
        }
        Ok(())
    })
}

fn criterion_at(s: &Store, id: TaskId, position: u32) -> Result<Criterion> {
    s.criteria(id)?
        .into_iter()
        .find(|c| c.position == position)
        .ok_or_else(|| Error::NotFound(format!("acceptance criterion #{position} of T-{id}")))
}

pub fn remove_criterion(ctx: &Ctx, actor: &str, id: TaskId, position: u32) -> Result<()> {
    ctx.store.tx(|s| {
        let c = criterion_at(s, id, position)?;
        s.delete_criterion(&c)?;
        ctx.audit(Some(id), actor, "criterion.removed", format!("#{} {}", c.position, c.text))
    })
}

/// Ticks or unticks a criterion. Shared by people and agents; the caller
/// has already established that `actor` may touch the task.
pub fn check_criterion(ctx: &Ctx, actor: &str, id: TaskId, position: u32, done: bool) -> Result<Criterion> {
    ctx.store.tx(|s| {
        let mut c = criterion_at(s, id, position)?;
        if c.done != done {
            c.done = done;
            c.done_by = done.then(|| actor.to_string());
            c.done_at = done.then(|| ctx.now());
            s.update_criterion(&c)?;
            let kind = if done { "criterion.met" } else { "criterion.reopened" };
            ctx.audit(Some(id), actor, kind, format!("#{} {}", c.position, c.text))?;
        }
        Ok(c)
    })
}

/// Adds a note, decision or piece of feedback to a task.
pub fn add_note(ctx: &Ctx, author: &str, id: TaskId, kind: NoteKind, body: &str) -> Result<Note> {
    let body = body.trim();
    if body.is_empty() {
        return Err(Error::invalid("the note is empty"));
    }
    ctx.store.tx(|s| {
        s.task(id)?;
        let mut n =
            Note { id: 0, task_id: id, at: ctx.now(), author: author.to_string(), kind, body: body.to_string() };
        n.id = s.add_note(&n)?;
        let first_line = body.lines().next().unwrap_or_default();
        ctx.audit(Some(id), author, &format!("{kind}.added"), first_line)?;
        Ok(n)
    })
}

/// Loads a task with everything attached to it.
pub fn detail(ctx: &Ctx, id: TaskId) -> Result<TaskDetail> {
    let s = ctx.store;
    let task = s.task(id)?;
    Ok(TaskDetail {
        project: s.project(task.project_id)?,
        criteria: s.criteria(id)?,
        agents: s.sessions_for(id)?,
        events: s.events(id)?,
        logs: s.logs(id)?,
        evidence: s.evidence(id)?,
        notes: s.notes(id)?,
        task,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AgentStack;
    use crate::services::agents;
    use crate::services::testing::{World, ME};

    fn input(title: &str) -> TaskInput {
        TaskInput { project: "shop".into(), title: title.into(), ..Default::default() }
    }

    #[test]
    fn create_names_the_branch_and_audits() {
        let w = World::new();
        w.project();
        let t = create(
            &w.ctx(),
            ME,
            TaskInput {
                model: Some(" sonnet ".into()),
                link: Some("https://tracker/SHOP-1".into()),
                goal: " Customers can redeem coupons ".into(),
                criteria: vec!["valid code applies".into(), " expired code is refused ".into()],
                ..input("Coupon codes")
            },
        )
        .unwrap();
        assert_eq!(t.key(), "T-1");
        assert_eq!(t.branch, "feat/t-1-coupon-codes");
        assert_eq!((t.stage, t.progress, t.model.as_deref()), (Stage::Backlog, 0, Some("sonnet")));
        assert_eq!(t.goal, "Customers can redeem coupons");
        let d = detail(&w.ctx(), t.id).unwrap();
        assert_eq!(d.project.name, "shop");
        assert_eq!(
            d.criteria.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["valid code applies", "expired code is refused"]
        );
        assert_eq!(d.events.len(), 1);
        assert_eq!(d.events[0].detail, "Coupon codes [backlog] on feat/t-1-coupon-codes");

        let ready = create(&w.ctx(), ME, TaskInput { ready: true, kind: TaskType::Hotfix, ..input("Crash!") }).unwrap();
        assert_eq!((ready.stage, ready.branch.as_str()), (Stage::Ready, "hotfix/t-2-crash"));
        let custom =
            create(&w.ctx(), ME, TaskInput { branch: Some("spike/coupons".into()), ..input("Spike") }).unwrap();
        assert_eq!(custom.branch, "spike/coupons");
    }

    #[test]
    fn only_full_stack_projects_let_tasks_choose_a_stack() {
        use crate::domain::ProjectStack;
        use crate::services::projects::{self, ProjectInput, ProjectPatch};
        let w = World::new();
        w.project();
        let full = create(&w.ctx(), ME, TaskInput { stack: Stack::Frontend, ..input("a") }).unwrap();
        assert_eq!(full.stack, Stack::Frontend);
        for (name, stack, want) in [
            ("api", ProjectStack::Backend, Stack::Backend),
            ("web", ProjectStack::Frontend, Stack::Frontend),
            ("mono", ProjectStack::Standalone, Stack::Backend),
        ] {
            let p = ProjectInput { name: name.into(), stack: Some(stack), ..Default::default() };
            projects::create(&w.ctx(), ME, p).unwrap();
            let t = create(&w.ctx(), ME, TaskInput { project: name.into(), stack: Stack::FullStack, ..input("b") })
                .unwrap();
            assert_eq!(t.stack, want, "{name}");
            let t =
                edit(&w.ctx(), ME, t.id, TaskPatch { stack: Some(Stack::FullStack), ..Default::default() }).unwrap();
            assert_eq!(t.stack, want, "{name} after edit");
        }
        let moved =
            edit(&w.ctx(), ME, full.id, TaskPatch { project: Some("api".into()), ..Default::default() }).unwrap();
        assert_eq!(moved.stack, Stack::Backend, "moving to a backend project makes the task backend");
        let p = ProjectPatch { stack: Some(ProjectStack::FullStack), ..Default::default() };
        projects::edit(&w.ctx(), ME, "api", p).unwrap();
        let t =
            edit(&w.ctx(), ME, moved.id, TaskPatch { stack: Some(Stack::FullStack), ..Default::default() }).unwrap();
        assert_eq!(t.stack, Stack::FullStack);
    }

    #[test]
    fn create_rejects_bad_input_atomically() {
        let w = World::new();
        w.project();
        let cases = [
            TaskInput { title: "  ".into(), ..input("x") },
            TaskInput { link: Some("not a url".into()), ..input("x") },
            TaskInput { link: Some("tracker/1".into()), ..input("x") },
            TaskInput { branch: Some("bad branch".into()), ..input("x") },
            TaskInput { criteria: vec!["ok".into(), " ".into()], ..input("x") },
        ];
        for c in cases {
            assert_eq!(create(&w.ctx(), ME, c).unwrap_err().exit_code(), 2);
        }
        assert_eq!(
            create(&w.ctx(), ME, TaskInput { project: "nope".into(), ..input("x") }).unwrap_err().exit_code(),
            3
        );
        create(&w.ctx(), ME, TaskInput { branch: Some("shared".into()), ..input("one") }).unwrap();
        let dup = create(&w.ctx(), ME, TaskInput { branch: Some("shared".into()), ..input("two") }).unwrap_err();
        assert!(dup.to_string().contains("already used"));
        assert_eq!(w.store.tasks(&Default::default()).unwrap().len(), 1, "the failed insert was rolled back");

        projects_archive(&w);
        assert_eq!(create(&w.ctx(), ME, input("late")).unwrap_err().exit_code(), 4);
    }

    fn projects_archive(w: &World) {
        use crate::services::projects::{edit, ProjectPatch};
        edit(&w.ctx(), ME, "shop", ProjectPatch { archived: Some(true), ..Default::default() }).unwrap();
    }

    #[test]
    fn edit_follows_title_with_the_branch_until_locked() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        let t = edit(
            &w.ctx(),
            ME,
            t.id,
            TaskPatch { title: Some("Discount codes".into()), kind: Some(TaskType::Fix), ..Default::default() },
        )
        .unwrap();
        assert_eq!(t.branch, "fix/t-1-discount-codes");
        let ev = w.store.events(t.id).unwrap().pop().unwrap();
        assert_eq!(ev.kind, "task.edited");
        assert!(ev.detail.contains("title: Coupon codes -> Discount codes"), "{}", ev.detail);
        assert!(ev.detail.contains("branch: feat/t-1-coupon-codes -> fix/t-1-discount-codes"));

        // Once an agent has started, the branch is frozen even if the title changes.
        w.claim(t.id, AgentStack::Be);
        let t2 =
            edit(&w.ctx(), ME, t.id, TaskPatch { title: Some("Promo codes".into()), ..Default::default() }).unwrap();
        assert_eq!(t2.branch, "fix/t-1-discount-codes");
        let locked = edit(&w.ctx(), ME, t.id, TaskPatch { branch: Some("other".into()), ..Default::default() });
        assert_eq!(locked.unwrap_err().exit_code(), 4);
        let same = edit(&w.ctx(), ME, t.id, TaskPatch { branch: Some(t2.branch.clone()), ..Default::default() });
        assert!(same.is_ok(), "re-stating the current branch is not a rename");
    }

    #[test]
    fn edit_updates_every_field_and_clears_optionals() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Backlog);
        crate::services::projects::create(
            &w.ctx(),
            ME,
            crate::services::projects::ProjectInput {
                name: "blog".into(),
                stack: Some(crate::domain::ProjectStack::FullStack),
                ..Default::default()
            },
        )
        .unwrap();
        let t = edit(
            &w.ctx(),
            ME,
            t.id,
            TaskPatch {
                project: Some("blog".into()),
                stack: Some(Stack::Frontend),
                priority: Some(Priority::Urgent),
                model: Some("opus".into()),
                link: Some("https://x/1".into()),
                branch: Some("custom/name".into()),
                description: Some(" d ".into()),
                goal: Some("g".into()),
                constraints: Some("c".into()),
                definition_of_done: Some("dod".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(t.project_id, 2);
        assert_eq!((t.stack, t.priority, t.branch.as_str()), (Stack::Frontend, Priority::Urgent, "custom/name"));
        assert_eq!(
            (t.description.as_str(), t.goal.as_str(), t.constraints.as_str(), t.definition_of_done.as_str()),
            ("d", "g", "c", "dod")
        );
        let detail_text = w.store.events(t.id).unwrap().pop().unwrap().detail;
        for part in [
            "project: #1 -> #2",
            "stack: backend -> frontend",
            "priority: normal -> urgent",
            "model: none -> opus",
            "goal rewritten",
            "definition of done rewritten",
        ] {
            assert!(detail_text.contains(part), "{part} missing in {detail_text}");
        }
        // A custom branch does not follow the title.
        let t = edit(
            &w.ctx(),
            ME,
            t.id,
            TaskPatch {
                title: Some("Renamed".into()),
                model: Some(String::new()),
                link: Some(" ".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((t.branch.as_str(), t.model, t.link), ("custom/name", None, None));

        let n = w.store.events(t.id).unwrap().len();
        edit(&w.ctx(), ME, t.id, TaskPatch::default()).unwrap();
        assert_eq!(w.store.events(t.id).unwrap().len(), n);
        assert!(edit(&w.ctx(), ME, t.id, TaskPatch { link: Some("nope".into()), ..Default::default() }).is_err());
        assert!(edit(&w.ctx(), ME, t.id, TaskPatch { title: Some(String::new()), ..Default::default() }).is_err());
        assert!(edit(&w.ctx(), ME, t.id, TaskPatch { branch: Some("a b".into()), ..Default::default() }).is_err());
        assert!(edit(&w.ctx(), ME, t.id, TaskPatch { project: Some("zzz".into()), ..Default::default() }).is_err());
        assert_eq!(edit(&w.ctx(), ME, 99, TaskPatch::default()).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn edit_protects_running_agents() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        w.claim(t.id, AgentStack::Fe);
        let narrowed = edit(&w.ctx(), ME, t.id, TaskPatch { stack: Some(Stack::Backend), ..Default::default() });
        assert!(narrowed.unwrap_err().to_string().contains("fe side"));
        edit(&w.ctx(), ME, t.id, TaskPatch { stack: Some(Stack::Frontend), ..Default::default() }).unwrap();
        crate::services::projects::create(
            &w.ctx(),
            ME,
            crate::services::projects::ProjectInput {
                name: "blog".into(),
                stack: Some(crate::domain::ProjectStack::FullStack),
                ..Default::default()
            },
        )
        .unwrap();
        let moved = edit(&w.ctx(), ME, t.id, TaskPatch { project: Some("blog".into()), ..Default::default() });
        assert_eq!(moved.unwrap_err().exit_code(), 4);
        edit(&w.ctx(), ME, t.id, TaskPatch { project: Some("shop".into()), ..Default::default() }).unwrap();
    }

    #[test]
    fn moving_respects_the_rules() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Backlog);
        let t = move_to(&w.ctx(), ME, t.id, Stage::Ready).unwrap();
        assert_eq!(t.stage, Stage::Ready);
        assert_eq!(w.store.events(t.id).unwrap().pop().unwrap().detail, "backlog -> ready");
        assert_eq!(move_to(&w.ctx(), ME, t.id, Stage::Done).unwrap_err().exit_code(), 4);
        assert_eq!(move_to(&w.ctx(), ME, t.id, Stage::Ready).unwrap_err().exit_code(), 4);

        w.claim(t.id, AgentStack::Be);
        let held = move_to(&w.ctx(), ME, t.id, Stage::Backlog).unwrap_err();
        assert!(held.to_string().contains("1 agent(s)"));
        assert_eq!(set_archived(&w.ctx(), ME, t.id, true).unwrap_err().exit_code(), 4);
    }

    #[test]
    fn block_progress_and_archive() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        assert_eq!(set_blocked(&w.ctx(), ME, t.id, None).unwrap_err().exit_code(), 4);
        assert_eq!(set_blocked(&w.ctx(), ME, t.id, Some(" ")).unwrap_err().exit_code(), 2);
        let b = set_blocked(&w.ctx(), ME, t.id, Some("waiting for keys")).unwrap();
        assert!(b.blocked && b.blocked_reason.as_deref() == Some("waiting for keys"));
        let u = set_blocked(&w.ctx(), ME, t.id, None).unwrap();
        assert!(!u.blocked && u.blocked_reason.is_none());

        assert_eq!(set_progress(&w.ctx(), ME, t.id, 30).unwrap().progress, 30);
        assert!(set_progress(&w.ctx(), ME, t.id, 130).is_err());

        let a = set_archived(&w.ctx(), ME, t.id, true).unwrap();
        assert!(a.archived);
        assert_eq!(set_archived(&w.ctx(), ME, t.id, true).unwrap_err().exit_code(), 4);
        assert_eq!(move_to(&w.ctx(), ME, t.id, Stage::Backlog).unwrap_err().exit_code(), 4);
        assert!(!set_archived(&w.ctx(), ME, t.id, false).unwrap().archived);
        assert!(set_archived(&w.ctx(), ME, t.id, false).unwrap_err().to_string().contains("not archived"));
        assert_eq!(
            w.kinds(t.id)[2..],
            ["task.blocked", "task.unblocked", "task.progress", "task.archived", "task.restored"]
        );

        let name = w.claim(t.id, AgentStack::Be);
        agents::progress(&w.ctx(), &name, 10, None).unwrap();
        assert_eq!(set_progress(&w.ctx(), ME, t.id, 50).unwrap_err().exit_code(), 4);
    }

    #[test]
    fn criteria_and_notes() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        add_criterion(&w.ctx(), ME, t.id, "first").unwrap();
        let c2 = add_criterion(&w.ctx(), ME, t.id, " second ").unwrap();
        assert_eq!((c2.position, c2.text.as_str()), (2, "second"));
        assert!(add_criterion(&w.ctx(), ME, t.id, " ").is_err());
        assert_eq!(add_criterion(&w.ctx(), ME, 99, "x").unwrap_err().exit_code(), 3);

        let met = check_criterion(&w.ctx(), ME, t.id, 2, true).unwrap();
        assert!(met.done && met.done_by.as_deref() == Some(ME) && met.done_at.is_some());
        let n = w.store.events(t.id).unwrap().len();
        check_criterion(&w.ctx(), ME, t.id, 2, true).unwrap();
        assert_eq!(w.store.events(t.id).unwrap().len(), n, "ticking twice is a no-op");
        let reopened = check_criterion(&w.ctx(), ME, t.id, 2, false).unwrap();
        assert!(!reopened.done && reopened.done_by.is_none());
        assert_eq!(check_criterion(&w.ctx(), ME, t.id, 9, true).unwrap_err().exit_code(), 3);

        // Rewriting the list keeps ticks on lines that stay, wherever they move.
        check_criterion(&w.ctx(), ME, t.id, 2, true).unwrap();
        set_criteria(&w.ctx(), ME, t.id, &["new", "second", " ", "first"]).unwrap();
        let got: Vec<_> = w.store.criteria(t.id).unwrap().into_iter().map(|c| (c.position, c.text, c.done)).collect();
        assert_eq!(got, [(1, "new".into(), false), (2, "second".into(), true), (3, "first".into(), false)]);
        let n = w.store.events(t.id).unwrap().len();
        set_criteria(&w.ctx(), ME, t.id, &["new", "second", "first"]).unwrap();
        assert_eq!(w.store.events(t.id).unwrap().len(), n, "no change, no events");
        set_criteria(&w.ctx(), ME, t.id, &["first", "second"]).unwrap();
        assert!(w.store.criteria(t.id).unwrap()[1].done);
        check_criterion(&w.ctx(), ME, t.id, 2, false).unwrap();

        remove_criterion(&w.ctx(), ME, t.id, 1).unwrap();
        assert_eq!(remove_criterion(&w.ctx(), ME, t.id, 2).unwrap_err().exit_code(), 3);
        assert_eq!(w.store.criteria(t.id).unwrap()[0].text, "second");

        let note = add_note(&w.ctx(), ME, t.id, NoteKind::Note, " check the\nedge cases ").unwrap();
        assert_eq!(note.body, "check the\nedge cases");
        assert!(add_note(&w.ctx(), ME, t.id, NoteKind::Note, "  ").is_err());
        assert_eq!(add_note(&w.ctx(), ME, 99, NoteKind::Note, "x").unwrap_err().exit_code(), 3);
        let last = w.store.events(t.id).unwrap().pop().unwrap();
        assert_eq!((last.kind.as_str(), last.detail.as_str()), ("note.added", "check the"));
        assert_eq!(detail(&w.ctx(), t.id).unwrap().notes.len(), 1);
        assert_eq!(detail(&w.ctx(), 99).unwrap_err().exit_code(), 3);
    }
}
