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
use super::template::{render, sanitize, shell_quote};
use super::{brief, review, Ctx};
use crate::config::{Config, HostConfig, RunnerConfig};
use crate::domain::{AgentSpec, AgentStack, Session, SessionState, Task, TaskId};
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

    /// Runs the runner inside the host. `resume` picks the runner's resume
    /// template when it has one.
    fn spawn(
        &self,
        host: &HostConfig,
        runner: &RunnerConfig,
        task: &Task,
        session: &Session,
        resume: bool,
    ) -> Result<Launched> {
        let brief_file = self.write_brief(task, &session.name)?;
        let key = task.key();
        let prompt = if resume {
            format!(
                "You are resuming work on task {key} as agent {name}. Run `tms brief {key}` to see the current state and any review feedback, run `tms agent claim {key}` to take the task again, then continue. Report progress with the tms CLI as described in the brief.",
                name = session.name
            )
        } else {
            format!(
                "You are agent {name} working on task {key}. Read your brief at {brief_file} and follow it exactly. Start by running `tms agent claim {key}`.",
                name = session.name
            )
        };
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
        Ok(Launched {
            session: session.clone(),
            attach: render(&host.attach, &self.host_vars(host, &session.name))?,
            brief: brief_file,
        })
    }

    /// Starts one agent per spec: creates the branch, registers the session,
    /// writes the brief and launches the runner inside the host.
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

        let project = ctx.store.project(task.project_id)?;
        let mut stacks: Vec<AgentStack> = req.agents.iter().map(|a| a.stack).collect();
        stacks.sort();
        stacks.dedup();
        review::ensure_branches(ctx, self.git, actor, task.id, &stacks, true)?;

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

        let mut started: Vec<Launched> = Vec::new();
        for spec in &req.agents {
            let info = LaunchInfo {
                host: Some(host_name.clone()),
                runner: Some(runner_name.clone()),
                conversation: Some(uuid::Uuid::new_v4().to_string()),
                workdir: Some(project.repo_for(spec.stack)?.to_string()),
            };
            let claim = ClaimRequest {
                name: None,
                role: spec.role.clone(),
                stack: Some(spec.stack),
                model: spec.model.clone(),
            };
            let session = agents::register_launch(ctx, actor, task.id, claim, info)?;
            match self.spawn(host, runner, &task, &session, false) {
                Ok(l) => started.push(l),
                Err(e) => {
                    let _ = agents::launch_failed(ctx, &session.name);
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
    pub fn resume(&self, actor: &str, task_id: TaskId, names: &[String]) -> Result<Vec<Launched>> {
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
        let mut resumed = Vec::new();
        for old in targets {
            let host_name =
                old.host.clone().or(task.host.clone()).unwrap_or_else(|| self.cfg.agent.default_host.clone());
            let runner_name =
                old.runner.clone().or(task.runner.clone()).unwrap_or_else(|| self.cfg.agent.default_runner.clone());
            let host = self.require_host(&host_name)?;
            let runner = self.require_runner(&runner_name)?;
            if self.alive(host, &old.name)? == Some(true) {
                return Err(Error::NotAllowed(format!(
                    "'{}' is still running in {host_name}; attach to it instead (tms attach '{}')",
                    old.name, old.name
                )));
            }
            let project = ctx.store.project(task.project_id)?;
            review::ensure_branches(ctx, self.git, actor, task.id, &[old.stack], true)?;
            // Keep the conversation when the runner can resume it; otherwise start a fresh one.
            let keep = runner.resume.is_some() && old.conversation.is_some();
            let info = LaunchInfo {
                host: Some(host_name),
                runner: Some(runner_name),
                conversation: if keep { old.conversation.clone() } else { Some(uuid::Uuid::new_v4().to_string()) },
                workdir: Some(project.repo_for(old.stack)?.to_string()),
            };
            let claim = ClaimRequest { name: Some(old.name.clone()), ..Default::default() };
            let session = agents::register_launch(ctx, actor, task.id, claim, info)?;
            match self.spawn(host, runner, &task, &session, keep) {
                Ok(l) => resumed.push(l),
                Err(e) => {
                    let _ = agents::stop(ctx, "system", &session.name, "failed to resume");
                    return Err(e);
                }
            }
        }
        Ok(resumed)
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
    use crate::domain::{SessionState, Stack, Stage};
    use crate::infra::git::tests::repo;
    use crate::infra::git::GitCli;
    use crate::ports::{Clock, CmdOutput};
    use crate::services::projects::{self, ProjectInput};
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
    }

    impl FakeShell {
        pub(crate) fn with(bins: &[&str]) -> Self {
            FakeShell { bins: bins.iter().map(|b| b.to_string()).collect(), ..Default::default() }
        }
        pub(crate) fn lines(&self) -> Vec<String> {
            self.lines.borrow().clone()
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
            let ctx = self.w.ctx();
            let launcher = Launcher {
                ctx: &ctx,
                cfg: &self.cfg,
                shell: &self.shell,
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

        // Same branch in both repositories, checked out.
        assert_eq!(GitCli.current_branch(f.be.path()).unwrap(), "feat/t-1-coupon-codes");
        assert_eq!(GitCli.current_branch(f.fe.path()).unwrap(), "feat/t-1-coupon-codes");

        let starts: Vec<String> = f.shell.lines().into_iter().filter(|l| l.contains("new-session")).collect();
        assert_eq!(starts.len(), 3);
        let be_line = &starts[0];
        assert!(be_line.starts_with("tmux new-session -d -s dev@feat/t-1-coupon-codes-be -c "), "{be_line}");
        assert!(be_line.contains(&f.be.path().display().to_string()));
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
        assert!(starts[1].contains(&f.fe.path().display().to_string()));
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
        assert_eq!(kinds.iter().filter(|k| *k == "agent.started").count(), 3);
        assert_eq!(kinds.iter().filter(|k| *k == "task.host").count(), 1);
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
                    StartRequest { task: t.id, agents: agents.clone(), host: Some("herdr".into()), runner: None },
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

        let unknown =
            f.with(|l| l.start(ME, StartRequest { task: t.id, agents, host: Some("screen".into()), runner: None }));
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
    fn resume_reuses_the_name_host_and_conversation() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be:opus", "dev:fe"]).unwrap();
        let (be, fe) = (l[0].session.clone(), l[1].session.clone());

        let nothing = f.with(|l| l.resume(ME, t.id, &[])).unwrap_err();
        assert!(nothing.to_string().contains("no stopped or stale agent to resume"));
        let running = f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&be.name))).unwrap_err();
        assert!(running.to_string().contains("cannot be resumed"), "{running}");

        f.with(|l| l.stop(ME, &be.name, "")).unwrap();
        assert_eq!(f.with(|l| l.resumable(t.id)).unwrap().len(), 1);
        let resumed = f.with(|l| l.resume(ME, t.id, &[])).unwrap();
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
        let still = f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&fe.name))).unwrap_err();
        assert!(still.to_string().contains("is still running in tmux; attach to it instead"), "{still}");
        // Once the terminal is gone the stale session resumes.
        f.shell.sessions.borrow_mut().remove(&fe.name);
        assert_eq!(f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&fe.name))).unwrap()[0].session.name, fe.name);

        assert_eq!(f.with(|l| l.resume(ME, t.id, &["ghost".into()])).unwrap_err().exit_code(), 3);
        assert_eq!(f.with(|l| l.resume(ME, 99, &[])).unwrap_err().exit_code(), 3);
        let other = f.task(Stack::Backend);
        let foreign = f.with(|l| l.resume(ME, other.id, std::slice::from_ref(&be.name))).unwrap_err();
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
        assert!(f.with(|l| l.resume(ME, t.id, &[])).is_err());
        assert_eq!(f.w.store.session(&first.name).unwrap().note.as_deref(), Some("failed to resume"));
        *f.shell.fail_start.borrow_mut() = None;
        let again = f.with(|l| l.resume(ME, t.id, &[])).unwrap().remove(0).session;
        assert_ne!(again.conversation, first.conversation);
        let line = f.shell.lines().into_iter().rev().find(|l| l.contains("new-session")).unwrap();
        assert!(line.contains("--session-id") && line.contains("Read your brief at"), "{line}");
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
