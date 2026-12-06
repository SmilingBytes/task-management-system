//! The human side of the hand-over: branches, diff, approve, request changes.

use std::path::Path;

use serde::Serialize;

use super::template::shell_quote;
use super::Ctx;
use crate::domain::{
    AgentSpec, AgentStack, Dispatch, DispatchStatus, FeedbackAction, FeedbackTarget, Note, NoteKind, Project,
    SessionState, Stage, Task, TaskId,
};
use crate::error::{Error, Result};
use crate::ports::{Git, Shell};

/// What happened to the task branch in one repository.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BranchReport {
    pub stack: AgentStack,
    pub repo: String,
    pub branch: String,
    /// The branch did not exist and was created from the base branch.
    pub created: bool,
    /// The work tree now has the branch checked out.
    pub checked_out: bool,
    /// Directory of the work tree that has the branch, with [`Checkout::Worktree`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// Where the task branch ends up checked out.
#[derive(Clone, Copy)]
pub enum Checkout<'a> {
    /// Nowhere: the branch only has to exist.
    No,
    /// In the repository's own work tree.
    InPlace,
    /// In a work tree of its own, made by Worktrunk when the project uses
    /// it and by `git worktree` otherwise. The shell runs `wt`.
    Worktree(&'a dyn Shell),
}

/// Whether the project's task worktrees are made by Worktrunk.
pub fn uses_worktrunk(project: &Project, shell: &dyn Shell) -> bool {
    project.worktrunk.unwrap_or_else(|| shell.has("wt"))
}

/// Where `git worktree` puts a branch: next to the repository, named like
/// Worktrunk's default (`<repo>.<branch with / as ->`).
/// The folder where the task's branch is checked out for one side: its worktree,
/// or the repository itself when the branch is checked out there.
pub fn workdir(ctx: &Ctx, git: &dyn Git, id: TaskId, stack: AgentStack) -> Result<String> {
    let task = ctx.store.task(id)?;
    let side = if stack == AgentStack::Be { "backend" } else { "frontend" };
    if !task.stack.allows(stack) {
        return Err(Error::NotAllowed(format!("{} is a {} task and has no {side} side", task.key(), task.stack)));
    }
    let project = ctx.store.project(task.project_id)?;
    git.worktree_of(Path::new(project.repo_for(stack)?), &task.branch)?.ok_or_else(|| {
        Error::NotFound(format!(
            "{} has no {side} worktree on {} yet; start an agent to create it",
            task.key(),
            task.branch
        ))
    })
}

fn sibling_dir(repo: &Path, branch: &str) -> std::path::PathBuf {
    let name = repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
    repo.with_file_name(format!("{name}.{}", branch.replace('/', "-")))
}

/// Runs `wt switch` so Worktrunk creates the work tree (and the branch,
/// when `create`) and runs its hooks. `--yes` approves the project's hooks
/// up front because there is no terminal to ask in.
fn worktrunk_switch(shell: &dyn Shell, repo: &Path, branch: &str, base: &str, create: bool) -> Result<()> {
    let repo_q = shell_quote(&repo.display().to_string());
    let create = if create { format!(" --create --base {}", shell_quote(base)) } else { String::new() };
    let line = format!("wt -C {repo_q} switch {}{create} --no-cd --yes", shell_quote(branch));
    let out = shell.run(&line, Some(repo), &Default::default())?;
    if out.ok() {
        return Ok(());
    }
    let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
    Err(Error::Git(format!(
        "Worktrunk could not create a work tree for {branch} (exit {}): {why}\n  command: {line}\n  Turn Worktrunk off for this project to use plain git worktrees.",
        out.code
    )))
}

/// What the task branch changes in one repository.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepoDiff {
    pub stack: AgentStack,
    pub repo: String,
    pub base: String,
    pub branch: String,
    /// False when the repository has no such branch (nothing was done there).
    pub exists: bool,
    pub commits: Vec<String>,
    pub stat: String,
}

/// Result of an approval.
#[derive(Debug, Clone, Serialize)]
pub struct Approval {
    pub task: Task,
    /// Repositories whose base branch now contains the task branch.
    pub merged: Vec<String>,
}

/// Repositories where the task branch already exists although banai has not
/// started on it yet (the branch is not locked), one line each, so the user
/// can be asked before it is reused. Empty when there is nothing to ask.
pub fn existing_branches(ctx: &Ctx, git: &dyn Git, id: TaskId, stacks: &[AgentStack]) -> Result<Vec<String>> {
    let task = ctx.store.task(id)?;
    if task.branch_locked {
        return Ok(Vec::new());
    }
    let project = ctx.store.project(task.project_id)?;
    let mut out = Vec::new();
    for &stack in stacks {
        let Ok(repo) = project.repo_for(stack) else { continue };
        let path = Path::new(repo);
        if !git.is_repo(path) || !git.branch_exists(path, &task.branch)? {
            continue;
        }
        out.push(match git.worktree_of(path, &task.branch)? {
            Some(dir) => format!("{} in {repo}, worktree {dir}", task.branch),
            None => format!("{} in {repo}", task.branch),
        });
    }
    Ok(out)
}

/// Moves the task to the first `<branch>-<n>` (n from 2) that no repository,
/// worktree folder or other task has, so a fresh branch is made for it. The
/// existing branch and its worktree are left as they are.
pub fn use_new_branch(ctx: &Ctx, git: &dyn Git, actor: &str, id: TaskId, stacks: &[AgentStack]) -> Result<Task> {
    let task = ctx.store.task(id)?;
    let project = ctx.store.project(task.project_id)?;
    let repos: Vec<&Path> = stacks.iter().filter_map(|s| project.repo_for(*s).ok()).map(Path::new).collect();
    let mut n = 2;
    let branch = loop {
        let b = format!("{}-{n}", task.branch);
        let mut free = !ctx.store.branch_in_use(task.project_id, &b, id)?;
        for repo in &repos {
            free = free && !git.branch_exists(repo, &b)? && !sibling_dir(repo, &b).exists();
        }
        if free {
            break b;
        }
        n += 1;
    };
    super::tasks::edit(ctx, actor, id, super::tasks::TaskPatch { branch: Some(branch), ..Default::default() })
}

/// Makes sure the task branch exists in the repository of each given stack,
/// creating it from the project's base branch, and checks it out as asked.
pub fn ensure_branches(
    ctx: &Ctx,
    git: &dyn Git,
    actor: &str,
    id: TaskId,
    stacks: &[AgentStack],
    checkout: Checkout,
) -> Result<Vec<BranchReport>> {
    let mut task = ctx.store.task(id)?;
    let project = ctx.store.project(task.project_id)?;
    let mut reports = Vec::new();
    let mut new_worktrees: Vec<String> = Vec::new();
    for &stack in stacks {
        if !task.stack.allows(stack) {
            return Err(Error::NotAllowed(format!(
                "{} is a {} task and has no '{stack}' side",
                task.key(),
                task.stack
            )));
        }
        let repo_str = project.repo_for(stack)?.to_string();
        let repo = Path::new(&repo_str);
        if !git.is_repo(repo) {
            return Err(Error::Git(format!(
                "{repo_str} is not a git repository (it is the {stack} path of project '{}')",
                project.name
            )));
        }
        let created = !git.branch_exists(repo, &task.branch)?;
        if created && !git.branch_exists(repo, &project.base_branch)? {
            return Err(Error::Git(format!(
                "base branch '{}' does not exist in {repo_str}; set the right one with `banai project edit {} --base <branch>`",
                project.base_branch, project.name
            )));
        }
        let worktrunk = match checkout {
            Checkout::Worktree(shell) => uses_worktrunk(&project, shell),
            _ => false,
        };
        // Worktrunk creates a missing branch itself, so its hooks see it.
        if created && !worktrunk {
            git.create_branch(repo, &task.branch, &project.base_branch)?;
        }
        let mut worktree = None;
        match checkout {
            Checkout::No => {}
            Checkout::InPlace => {
                if git.current_branch(repo)? != task.branch {
                    if !git.is_clean(repo)? {
                        return Err(Error::NotAllowed(format!(
                            "{repo_str} has uncommitted changes; commit or stash them before switching to {}",
                            task.branch
                        )));
                    }
                    git.checkout(repo, &task.branch)?;
                }
            }
            Checkout::Worktree(shell) => {
                let mut via = None;
                if git.worktree_of(repo, &task.branch)?.is_none() {
                    if worktrunk {
                        worktrunk_switch(shell, repo, &task.branch, &project.base_branch, created)?;
                        via = Some("worktrunk");
                    } else {
                        git.add_worktree(repo, &sibling_dir(repo, &task.branch), &task.branch)?;
                        via = Some("git worktree");
                    }
                }
                let dir = git.worktree_of(repo, &task.branch)?.ok_or_else(|| {
                    Error::Git(format!("no work tree of {repo_str} has {} checked out after creating one", task.branch))
                })?;
                if let Some(via) = via {
                    new_worktrees.push(format!("{} at {dir} ({via})", task.branch));
                }
                worktree = Some(dir);
            }
        }
        let checked_out = !matches!(checkout, Checkout::No);
        reports.push(BranchReport {
            stack,
            repo: repo_str,
            branch: task.branch.clone(),
            created,
            checked_out,
            worktree,
        });
    }
    ctx.store.tx(|s| {
        for r in reports.iter().filter(|r| r.created) {
            ctx.audit(
                Some(id),
                actor,
                "branch.created",
                format!("{} from {} in {}", r.branch, project.base_branch, r.repo),
            )?;
        }
        for detail in &new_worktrees {
            ctx.audit(Some(id), actor, "worktree.created", detail)?;
        }
        if !task.branch_locked && !reports.is_empty() {
            task = s.task(id)?;
            task.branch_locked = true;
            s.update_task(&task)?;
        }
        Ok(())
    })?;
    Ok(reports)
}

/// Summarises what the task branch changes in each of its repositories.
pub fn diff(ctx: &Ctx, git: &dyn Git, id: TaskId) -> Result<Vec<RepoDiff>> {
    let task = ctx.store.task(id)?;
    let project = ctx.store.project(task.project_id)?;
    let mut out = Vec::new();
    for &stack in task.stack.agent_stacks() {
        let Ok(repo_str) = project.repo_for(stack) else { continue };
        let repo = Path::new(repo_str);
        let exists = git.is_repo(repo) && git.branch_exists(repo, &task.branch)?;
        let (commits, stat) = if exists {
            (
                git.commits(repo, &project.base_branch, &task.branch)?,
                git.diff_stat(repo, &project.base_branch, &task.branch)?,
            )
        } else {
            (Vec::new(), String::new())
        };
        out.push(RepoDiff {
            stack,
            repo: repo_str.to_string(),
            base: project.base_branch.clone(),
            branch: task.branch.clone(),
            exists,
            commits,
            stat,
        });
    }
    Ok(out)
}

/// A person accepts the work: the task moves to Done. With `merge`, the
/// task branch is first merged into the base branch of every repository
/// that has it. Nothing is ever pushed.
pub fn approve(
    ctx: &Ctx,
    git: &dyn Git,
    actor: &str,
    id: TaskId,
    comment: Option<&str>,
    merge: bool,
) -> Result<Approval> {
    let task = ctx.store.task(id)?;
    if task.stage != Stage::Review {
        return Err(Error::NotAllowed(format!(
            "{} is in {}; only tasks in Review can be approved",
            task.key(),
            task.stage.label()
        )));
    }
    let mut merged = Vec::new();
    if merge {
        let project = ctx.store.project(task.project_id)?;
        let mut targets = Vec::new();
        for &stack in task.stack.agent_stacks() {
            let Ok(repo_str) = project.repo_for(stack) else { continue };
            let repo = Path::new(repo_str);
            if !git.is_repo(repo) || !git.branch_exists(repo, &task.branch)? {
                continue;
            }
            if !git.is_clean(repo)? {
                return Err(Error::NotAllowed(format!(
                    "{repo_str} has uncommitted changes; commit or stash them, then approve again"
                )));
            }
            targets.push(repo_str.to_string());
        }
        if targets.is_empty() {
            return Err(Error::NotAllowed(format!(
                "branch '{}' was not found in any repository of project '{}'; approve without merging instead",
                task.branch, project.name
            )));
        }
        let message = format!("Merge {} ({}): {}", task.branch, task.key(), task.title);
        for repo_str in targets {
            git.merge(Path::new(&repo_str), &task.branch, &project.base_branch, &message).map_err(|e| {
                let done =
                    if merged.is_empty() { String::new() } else { format!(" (already merged: {})", merged.join(", ")) };
                Error::Git(format!("{e}{done}. The task stays in Review."))
            })?;
            ctx.audit(
                Some(id),
                actor,
                "branch.merged",
                format!("{} into {} in {repo_str}", task.branch, project.base_branch),
            )?;
            merged.push(repo_str);
        }
    }
    let task = ctx.store.tx(|s| {
        let mut task = s.task(id)?;
        task.stage = Stage::Done;
        task.progress = 100;
        task.updated_at = ctx.now();
        s.update_task(&task)?;
        ctx.audit(Some(id), actor, "task.approved", comment.map(str::trim).unwrap_or_default())?;
        ctx.audit(Some(id), actor, "task.moved", "review -> done")?;
        Ok(task)
    })?;
    Ok(Approval { task, merged })
}

/// A person sends the work back. Feedback is mandatory; the agents that
/// submitted become resumable and the task returns to In progress.
pub fn request_changes(ctx: &Ctx, actor: &str, id: TaskId, feedback: &str) -> Result<Task> {
    send_back(ctx, actor, id, feedback, Stage::InProgress, Vec::new()).map(|(t, _)| t)
}

/// Checks the agents chosen to act on feedback: sessions must belong to the
/// task, new agents must fit its stack, and nobody is named twice.
fn check_targets(ctx: &Ctx, task: &Task, targets: &[FeedbackTarget]) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for t in targets {
        if t.action == FeedbackAction::New {
            let spec = AgentSpec::parse_for(&t.agent, task.stack)?;
            if !task.stack.allows(spec.stack) {
                return Err(Error::NotAllowed(format!(
                    "{} is a {} task; it has no '{}' side to start an agent on",
                    task.key(),
                    task.stack,
                    spec.stack
                )));
            }
            continue;
        }
        let session = ctx.store.session(&t.agent)?;
        if session.task_id != task.id {
            return Err(Error::Invalid(format!("session '{}' does not belong to {}", t.agent, task.key())));
        }
        if !seen.insert(t.agent.as_str()) {
            return Err(Error::Invalid(format!("session '{}' is chosen twice", t.agent)));
        }
    }
    Ok(())
}

/// Sends the work back to `stage` (In progress, Ready or Backlog) with
/// feedback. When agents are chosen, the choice is saved as a pending
/// dispatch: In progress runs it right away (the caller does, with the
/// launcher), Ready and Backlog keep it for a person or a script to run.
pub fn send_back(
    ctx: &Ctx,
    actor: &str,
    id: TaskId,
    feedback: &str,
    stage: Stage,
    targets: Vec<FeedbackTarget>,
) -> Result<(Task, Option<Dispatch>)> {
    let feedback = feedback.trim();
    if feedback.is_empty() {
        return Err(Error::invalid("say what needs to change: feedback is required"));
    }
    if !matches!(stage, Stage::InProgress | Stage::Ready | Stage::Backlog) {
        return Err(Error::Invalid(format!(
            "send the task back to In progress, Ready or Backlog, not {}",
            stage.label()
        )));
    }
    check_targets(ctx, &ctx.store.task(id)?, &targets)?;
    ctx.store.tx(|s| {
        let mut task = s.task(id)?;
        if task.stage != Stage::Review {
            return Err(Error::NotAllowed(format!(
                "{} is in {}; changes can only be requested on tasks in Review",
                task.key(),
                task.stage.label()
            )));
        }
        let now = ctx.now();
        let note_id = s.add_note(&Note {
            id: 0,
            task_id: id,
            at: now,
            author: actor.to_string(),
            kind: NoteKind::Feedback,
            body: feedback.to_string(),
        })?;
        for mut session in s.sessions_for(id)?.into_iter().filter(|a| a.state == SessionState::Submitted) {
            session.state = SessionState::Stopped;
            session.note = Some("changes requested".to_string());
            // The submitted work was not accepted: the next round starts from nothing.
            session.progress = 0;
            s.update_session(&session)?;
        }
        task.stage = stage;
        task.progress = 0;
        task.updated_at = now;
        s.update_task(&task)?;
        ctx.audit(Some(id), actor, "task.changes_requested", feedback.lines().next().unwrap_or_default())?;
        ctx.audit(Some(id), actor, "task.moved", format!("review -> {stage}"))?;
        if targets.is_empty() {
            return Ok((task, None));
        }
        let mut d = Dispatch {
            id: 0,
            task_id: id,
            note_id,
            author: actor.to_string(),
            created_at: now,
            targets,
            status: DispatchStatus::Pending,
            finished_at: None,
        };
        d.id = s.insert_dispatch(&d)?;
        let who: Vec<String> = d.targets.iter().map(|t| format!("{} {}", t.action, t.agent)).collect();
        ctx.audit(Some(id), actor, "feedback.saved", format!("dispatch #{}: {}", d.id, who.join(", ")))?;
        Ok((task, Some(d)))
    })
}

/// The task's latest dispatch that still has agents to reach.
pub fn open_dispatch(ctx: &Ctx, id: TaskId) -> Result<Option<Dispatch>> {
    Ok(ctx
        .store
        .dispatches(id)?
        .into_iter()
        .rev()
        .find(|d| matches!(d.status, DispatchStatus::Pending | DispatchStatus::Failed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::FeedbackAction::{New, Restart, Resume};
    use crate::domain::{EvidenceKind, Stack};
    use crate::infra::git::tests::{commit, repo};
    use crate::infra::git::GitCli;
    use crate::services::agents::{self, ClaimRequest, EvidenceInput};
    use crate::services::projects::{self, ProjectInput, ProjectPatch};
    use crate::services::tasks::{self, TaskInput};
    use crate::services::testing::{World, ME};
    use tempfile::TempDir;

    /// A world whose project points at two real repositories.
    fn world() -> (World, TempDir, TempDir) {
        let w = World::new();
        let (be, fe) = (repo(), repo());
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
        (w, be, fe)
    }

    fn task(w: &World, stack: Stack) -> Task {
        tasks::create(
            &w.ctx(),
            ME,
            TaskInput {
                project: "shop".into(),
                title: "Coupon codes".into(),
                stack,
                ready: true,
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn evidence(w: &World, name: &str) {
        let ev = EvidenceInput {
            kind: EvidenceKind::Note,
            title: "checked by hand".into(),
            command: None,
            exit_code: None,
            body: String::new(),
            passed: None,
            verified: false,
        };
        agents::add_evidence(&w.ctx(), name, ev).unwrap();
    }

    fn submit(w: &World, id: TaskId, stack: AgentStack) -> String {
        let name =
            agents::claim(&w.ctx(), id, ClaimRequest { role: "dev".into(), stack: Some(stack), ..Default::default() })
                .unwrap()
                .name;
        evidence(w, &name);
        agents::submit(&w.ctx(), &name, "done").unwrap();
        name
    }

    #[test]
    fn branches_are_created_once_from_the_base_and_lock_the_name() {
        let (w, be, fe) = world();
        let t = task(&w, Stack::FullStack);
        let r =
            ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be, AgentStack::Fe], Checkout::InPlace).unwrap();
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|b| b.created && b.checked_out && b.branch == "feat/t-1-coupon-codes"));
        assert_eq!(GitCli.current_branch(be.path()).unwrap(), "feat/t-1-coupon-codes");
        assert_eq!(GitCli.current_branch(fe.path()).unwrap(), "feat/t-1-coupon-codes");
        assert!(w.store.task(t.id).unwrap().branch_locked);
        assert_eq!(w.kinds(t.id)[1..], ["branch.created", "branch.created"]);

        // Running it again changes nothing and writes no audit rows.
        let again = ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be], Checkout::No).unwrap();
        assert!(!again[0].created && !again[0].checked_out);
        assert_eq!(w.kinds(t.id).len(), 3);
    }

    #[test]
    fn workdir_finds_the_checked_out_branch_per_side() {
        let (w, be, _fe) = world();
        let t = task(&w, Stack::FullStack);
        ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be], Checkout::InPlace).unwrap();
        let dir = workdir(&w.ctx(), &GitCli, t.id, AgentStack::Be).unwrap();
        assert_eq!(std::fs::canonicalize(dir).unwrap(), std::fs::canonicalize(be.path()).unwrap());
        let none = workdir(&w.ctx(), &GitCli, t.id, AgentStack::Fe).unwrap_err().to_string();
        assert!(none.contains("no frontend worktree") && none.contains("start an agent"), "{none}");
        let be_only = task(&w, Stack::Backend);
        let side = workdir(&w.ctx(), &GitCli, be_only.id, AgentStack::Fe).unwrap_err().to_string();
        assert!(side.contains("no frontend side"), "{side}");
    }

    #[test]
    fn branch_setup_explains_what_is_wrong() {
        let (w, be, _fe) = world();
        let t = task(&w, Stack::Backend);
        let wrong_side = ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Fe], Checkout::No).unwrap_err();
        assert_eq!(wrong_side.exit_code(), 4);

        // Uncommitted work is never switched away from.
        std::fs::write(be.path().join("README.md"), "dirty\n").unwrap();
        let dirty = ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be], Checkout::InPlace).unwrap_err();
        assert!(dirty.to_string().contains("uncommitted changes"), "{dirty}");
        assert_eq!(GitCli.current_branch(be.path()).unwrap(), "main");

        projects::edit(
            &w.ctx(),
            ME,
            "shop",
            ProjectPatch { base_branch: Some("develop".into()), ..Default::default() },
        )
        .unwrap();
        let t2 = tasks::create(
            &w.ctx(),
            ME,
            TaskInput { project: "shop".into(), title: "Other".into(), ..Default::default() },
        )
        .unwrap();
        let no_base = ensure_branches(&w.ctx(), &GitCli, ME, t2.id, &[AgentStack::Be], Checkout::No).unwrap_err();
        assert!(no_base.to_string().contains("base branch 'develop' does not exist"), "{no_base}");

        let plain = tempfile::tempdir().unwrap();
        projects::edit(
            &w.ctx(),
            ME,
            "shop",
            ProjectPatch { backend_path: Some(plain.path().display().to_string()), ..Default::default() },
        )
        .unwrap();
        let not_repo = ensure_branches(&w.ctx(), &GitCli, ME, t2.id, &[AgentStack::Be], Checkout::No).unwrap_err();
        assert!(not_repo.to_string().contains("is not a git repository"));

        projects::edit(&w.ctx(), ME, "shop", ProjectPatch { backend_path: Some(String::new()), ..Default::default() })
            .unwrap();
        let no_path = ensure_branches(&w.ctx(), &GitCli, ME, t2.id, &[AgentStack::Be], Checkout::No).unwrap_err();
        assert!(no_path.to_string().contains("no backend repository path"));
        assert_eq!(
            ensure_branches(&w.ctx(), &GitCli, ME, 99, &[AgentStack::Be], Checkout::No).unwrap_err().exit_code(),
            3
        );
    }

    #[test]
    fn diff_reports_each_repository() {
        let (w, be, _fe) = world();
        let t = task(&w, Stack::FullStack);
        ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be], Checkout::InPlace).unwrap();
        commit(be.path(), "coupon.rs", "fn coupon() {}\n", "add coupons");
        let d = diff(&w.ctx(), &GitCli, t.id).unwrap();
        assert_eq!(d.len(), 2);
        assert!(d[0].exists && d[0].commits.len() == 1 && d[0].stat.contains("coupon.rs"));
        assert_eq!((d[0].base.as_str(), d[0].branch.as_str()), ("main", "feat/t-1-coupon-codes"));
        assert!(!d[1].exists && d[1].commits.is_empty() && d[1].stat.is_empty());

        // A side without a configured path is simply left out.
        projects::edit(&w.ctx(), ME, "shop", ProjectPatch { frontend_path: Some(String::new()), ..Default::default() })
            .unwrap();
        assert_eq!(diff(&w.ctx(), &GitCli, t.id).unwrap().len(), 1);
    }

    #[test]
    fn approve_without_merge_just_closes_the_task() {
        let (w, be, _fe) = world();
        let t = task(&w, Stack::Backend);
        let early = approve(&w.ctx(), &GitCli, ME, t.id, None, false).unwrap_err();
        assert_eq!(early.exit_code(), 4);
        assert!(early.to_string().contains("only tasks in Review"));

        submit(&w, t.id, AgentStack::Be);
        let a = approve(&w.ctx(), &GitCli, ME, t.id, Some(" nice work "), false).unwrap();
        assert_eq!((a.task.stage, a.task.progress), (Stage::Done, 100));
        assert!(a.merged.is_empty());
        let ev = w.store.events(t.id).unwrap();
        let approved = &ev[ev.len() - 2];
        assert_eq!(
            (approved.kind.as_str(), approved.actor.as_str(), approved.detail.as_str()),
            ("task.approved", ME, "nice work")
        );
        assert_eq!(ev.last().unwrap().detail, "review -> done");
        assert_eq!(GitCli.current_branch(be.path()).unwrap(), "main", "git was not touched");
        assert_eq!(approve(&w.ctx(), &GitCli, ME, t.id, None, false).unwrap_err().exit_code(), 4);
        assert_eq!(approve(&w.ctx(), &GitCli, ME, 99, None, false).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn approve_and_merge_merges_every_repository_that_has_the_branch() {
        let (w, be, fe) = world();
        let t = task(&w, Stack::FullStack);
        ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be], Checkout::InPlace).unwrap();
        commit(be.path(), "coupon.rs", "fn coupon() {}\n", "add coupons");
        submit(&w, t.id, AgentStack::Be);

        let a = approve(&w.ctx(), &GitCli, ME, t.id, None, true).unwrap();
        assert_eq!(a.merged, vec![be.path().display().to_string()]);
        assert_eq!(GitCli.current_branch(be.path()).unwrap(), "main");
        assert!(be.path().join("coupon.rs").exists());
        assert_eq!(GitCli.current_branch(fe.path()).unwrap(), "main");
        let kinds = w.kinds(t.id);
        assert_eq!(kinds[kinds.len() - 3..], ["branch.merged", "task.approved", "task.moved"]);
    }

    #[test]
    fn a_failed_merge_leaves_the_task_in_review() {
        let (w, be, _fe) = world();
        let t = task(&w, Stack::Backend);
        ensure_branches(&w.ctx(), &GitCli, ME, t.id, &[AgentStack::Be], Checkout::No).unwrap();
        commit(be.path(), "README.md", "main side\n", "main change");
        GitCli.checkout(be.path(), &t.branch).unwrap();
        commit(be.path(), "README.md", "feature side\n", "feature change");
        submit(&w, t.id, AgentStack::Be);

        let err = approve(&w.ctx(), &GitCli, ME, t.id, None, true).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("The task stays in Review"), "{err}");
        assert_eq!(w.store.task(t.id).unwrap().stage, Stage::Review);

        std::fs::write(be.path().join("README.md"), "dirty\n").unwrap();
        let dirty = approve(&w.ctx(), &GitCli, ME, t.id, None, true).unwrap_err();
        assert!(dirty.to_string().contains("uncommitted changes"));
    }

    #[test]
    fn merge_needs_a_branch_somewhere() {
        let (w, _be, _fe) = world();
        let t = task(&w, Stack::Backend);
        submit(&w, t.id, AgentStack::Be);
        let err = approve(&w.ctx(), &GitCli, ME, t.id, None, true).unwrap_err();
        assert!(err.to_string().contains("approve without merging"), "{err}");
        assert_eq!(w.store.task(t.id).unwrap().stage, Stage::Review);
    }

    #[test]
    fn request_changes_needs_feedback_and_makes_agents_resumable() {
        let (w, _be, _fe) = world();
        let t = task(&w, Stack::Backend);
        assert_eq!(request_changes(&w.ctx(), ME, t.id, "x").unwrap_err().exit_code(), 4);
        let name = submit(&w, t.id, AgentStack::Be);
        assert_eq!(request_changes(&w.ctx(), ME, t.id, "  ").unwrap_err().exit_code(), 2);

        let back = request_changes(&w.ctx(), ME, t.id, "Expired codes still apply\nSee test X").unwrap();
        assert_eq!(back.stage, Stage::InProgress);
        let s = w.store.session(&name).unwrap();
        assert_eq!((s.state, s.note.as_deref()), (SessionState::Stopped, Some("changes requested")));
        let notes = w.store.notes(t.id).unwrap();
        let fb = notes.last().unwrap();
        assert_eq!((fb.kind, fb.author.as_str()), (NoteKind::Feedback, ME));
        let ev = w.store.events(t.id).unwrap();
        assert_eq!(ev[ev.len() - 2].detail, "Expired codes still apply");
        assert_eq!(ev.last().unwrap().detail, "review -> in-progress");

        // The same agent picks the task up again and can resubmit.
        let again =
            agents::claim(&w.ctx(), t.id, ClaimRequest { name: Some(name.clone()), ..Default::default() }).unwrap();
        assert_eq!(again.state, SessionState::Active);
        // Evidence from before the feedback does not count for the new round.
        let stale = agents::submit(&w.ctx(), &name, "fixed").unwrap_err();
        assert_eq!(stale.exit_code(), 4);
        assert!(stale.to_string().contains("new evidence for the requested changes"), "{stale}");
        w.clock.advance(chrono::Duration::seconds(60));
        evidence(&w, &name);
        assert!(agents::submit(&w.ctx(), &name, "fixed").unwrap().in_review);
        assert_eq!(request_changes(&w.ctx(), ME, 99, "x").unwrap_err().exit_code(), 3);
    }

    #[test]
    fn send_back_checks_the_stage_and_the_chosen_agents() {
        let (w, _be, _fe) = world();
        let t = task(&w, Stack::Backend);
        let mine = submit(&w, t.id, AgentStack::Be);
        let other = task(&w, Stack::Backend);
        let theirs =
            agents::claim(&w.ctx(), other.id, ClaimRequest { role: "qa".into(), ..Default::default() }).unwrap().name;
        let back = |stage, targets: &[(FeedbackAction, &str)]| {
            let targets = targets.iter().map(|(a, n)| FeedbackTarget::new(*a, n)).collect();
            send_back(&w.ctx(), ME, t.id, "Fix it", stage, targets)
        };
        let err = |stage, targets: &[(FeedbackAction, &str)]| back(stage, targets).unwrap_err().to_string();
        assert!(err(Stage::Done, &[]).contains("not Done"));
        assert!(err(Stage::InProgress, &[(Resume, &theirs)]).contains("does not belong to T-1"));
        assert!(err(Stage::InProgress, &[(Resume, &mine), (Restart, &mine)]).contains("chosen twice"));
        assert!(err(Stage::InProgress, &[(New, "dev:fe")]).contains("no 'fe' side"));
        assert!(err(Stage::InProgress, &[(New, "Dev")]).contains("role 'Dev' is not valid"));
        assert_eq!(back(Stage::InProgress, &[(Resume, "ghost")]).unwrap_err().exit_code(), 3);
        assert_eq!(w.store.task(t.id).unwrap().stage, Stage::Review, "nothing changed");
        assert!(w.store.notes(t.id).unwrap().iter().all(|n| n.kind != NoteKind::Feedback));

        let (sent, d) = back(Stage::Backlog, &[(Resume, &mine), (New, "qa:be#bugfix")]).unwrap();
        let d = d.unwrap();
        assert_eq!((sent.stage, d.status, d.targets.len()), (Stage::Backlog, DispatchStatus::Pending, 2));
        let stopped = w.store.session(&mine).unwrap();
        assert_eq!((stopped.state, stopped.progress), (SessionState::Stopped, 0), "submitted work was sent back");
        assert_eq!(sent.progress, 0, "the task is not 100% done any more");
        assert_eq!(w.store.dispatches(t.id).unwrap(), vec![d.clone()]);
        assert_eq!(open_dispatch(&w.ctx(), t.id).unwrap(), Some(d));
        assert!(w.kinds(t.id).contains(&"feedback.saved".to_string()));
        // Without agents nothing is saved, as before.
        let t2 = task(&w, Stack::Backend);
        submit(&w, t2.id, AgentStack::Be);
        assert_eq!(request_changes(&w.ctx(), ME, t2.id, "Again").unwrap().stage, Stage::InProgress);
        assert!(w.store.dispatches(t2.id).unwrap().is_empty());
    }
}
