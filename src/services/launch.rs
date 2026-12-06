//! Starting, resuming, attaching to and stopping agents in tmux.
//!
//! Agents run in tmux sessions; the agent program is a command template in
//! the configuration. This module fills the templates in and runs them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Duration;
use serde::Serialize;

/// How long a session that banai is starting may be without a terminal
/// before a sync treats it as ended.
const STARTING_GRACE_SECS: i64 = 30;
use super::agents::{self, ClaimRequest, LaunchInfo};
use super::review::Checkout;
use super::template::{fill_text, render, shell_quote};
use super::{brief, review, Ctx};
use crate::config::{Config, RunnerConfig};
use crate::domain::{
    AgentSpec, AgentStack, Dispatch, DispatchStatus, FeedbackAction, FeedbackTarget, NoteKind, Project, Session,
    SessionState, Task, TaskId,
};
use crate::error::{Error, Result};
use crate::ports::{Git, Shell};

/// The tmux command lines banai runs. {session} is a tmux session name, {dir}
/// the agent's work tree, {command} one shell word, {text} typed input.
mod tmux {
    pub const START: &str = "tmux new-session -d -s {session} -c {dir} {command}";
    /// Inside tmux, switch the current client instead of nesting a second one.
    pub const ATTACH: &str =
        "if test -n \"$TMUX\"; then tmux switch-client -t ={session}; else tmux attach-session -t ={session}; fi";
    pub const ALIVE: &str = "tmux has-session -t ={session}";
    pub const STOP: &str = "tmux kill-session -t ={session}";
    /// A view session whose first pane runs {command}; `SPLIT_ADD` adds the others.
    pub const SPLIT_START: &str = "tmux new-session -d -s {session} -x 240 -y 60 {command}";
    pub const SPLIT_ADD: &str =
        "tmux split-window -h -t ={session}: {command} && tmux select-layout -t ={session}: even-horizontal";
    /// One pane's visible screen with its colours, then a marker line with
    /// its cursor. Several are joined into one tmux call with `\;`. {format}
    /// is tmux's own, passed as a value since templates read braces.
    pub const CAPTURE: &str = r"capture-pane -p -e -t ={session}: \; display-message -p -t ={session}: {format}";
    pub const CURSOR: &str = "@@banai-cursor #{cursor_x} #{cursor_y} #{cursor_flag}";
    /// The agent's window takes the size of the pane banai draws it in.
    pub const RESIZE: &str = "tmux resize-window -t ={session}: -x {width} -y {height}";
    /// Back to the size of the terminals attached to it, once banai no longer draws it.
    pub const UNSIZE: &str = "tmux set-option -w -t ={session}: window-size latest";
    /// {keys} is a tmux key name such as `Enter` or `C-c`; `TEXT` types {text} as it is.
    pub const KEYS: &str = "tmux send-keys -t ={session}: {keys}";
    pub const TEXT: &str = "tmux send-keys -t ={session}: -l {text}";
    /// Pasted text arrives as one paste (bracketed, when the program asks
    /// for it), so its lines are not each sent with Enter.
    pub const PASTE: &str =
        "tmux set-buffer -b banai-paste -- {text} && tmux paste-buffer -p -d -b banai-paste -t ={session}:";
    pub const SEND: &str =
        "tmux send-keys -t ={session}: -l {text} && sleep 0.3 && tmux send-keys -t ={session}: Enter";
    /// Run after a session starts; {session} is filled in as one shell word.
    /// Back to banai from an agent: Ctrl-q, or click the button in the status
    /// bar. It switches back to the session banai runs in, or detaches when banai
    /// is not inside tmux. The bindings act only in sessions banai marked
    /// (@banai); anywhere else Ctrl-q reaches the program and a status click
    /// selects the window.
    pub const SETUP: &[&str] = &[
        "tmux set -t ={session}: @banai 1",
        "tmux set -t ={session}: mouse on",
        "tmux set -t ={session}: status-right-length 60",
        "tmux set -t ={session}: status-right '#[range=user|banai-back,reverse] ⏎ back to banai: Ctrl-q or click #[norange default] '",
        r##"tmux bind -n C-q if -F '#{@banai}' 'if -F "#{client_last_session}" "switch-client -l" detach-client' 'send-keys C-q'"##,
        r##"tmux bind -n MouseDown1Status if -F '#{==:#{mouse_status_range},banai-back}' 'if -F "#{client_last_session}" "switch-client -l" detach-client' 'switch-client -t ='"##,
    ];
}

pub use crate::infra::control::Screen;

/// The tmux session of an agent or shell: tmux reads `.` and `:` in a name as separators.
pub fn tmux_session(name: &str) -> String {
    name.replace(['.', ':'], "_")
}

/// Everything the launcher needs besides the service context.
pub struct Launcher<'a> {
    pub ctx: &'a Ctx<'a>,
    pub cfg: &'a Config,
    pub shell: &'a dyn Shell,
    pub git: &'a dyn Git,
    /// Where brief files are written.
    pub data_dir: PathBuf,
    /// Environment handed to the agent so its `banai` talks to the same data.
    pub db_file: PathBuf,
    pub config_file: Option<PathBuf>,
}

/// What to start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartRequest {
    pub task: TaskId,
    pub agents: Vec<AgentSpec>,
    pub runner: Option<String>,
    /// Entry of `[prompts]` the agents start with; falls back to
    /// `agent.default_prompt`.
    pub prompt: Option<String>,
    /// The user's answer when the task branch already exists: `true` reuses
    /// it, `false` moves the task to a new branch. Unanswered, such a start fails.
    pub reuse: Option<bool>,
}

/// One agent that was started.
#[derive(Debug, Clone, Serialize)]
pub struct Launched {
    pub session: Session,
    /// Command to attach a terminal to the agent.
    pub attach: String,
    pub brief: String,
    /// It was already running in tmux: nothing restarted, any prompt was typed into its terminal.
    pub running: bool,
}

impl<'a> Launcher<'a> {
    /// Checks that tmux is installed; explains what to do when it is not.
    pub fn require_tmux(&self) -> Result<()> {
        if self.shell.has("tmux") {
            return Ok(());
        }
        Err(Error::MissingTool(format!(
            "tmux is not installed and could not be installed automatically.\n  To install it: {}\n  Nothing was started.",
            crate::infra::shell::TMUX_INSTALL_HINT
        )))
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

    /// tmux takes neither `.` nor `:` in a session name.
    fn tmux_vars(&self, name: &str) -> BTreeMap<&'static str, String> {
        BTreeMap::from([("session", tmux_session(name))])
    }

    /// The `tmux::START` line that runs `command` in `dir`. The command
    /// changes into `dir` itself too: a tmux server whose own directory was
    /// deleted (a removed work tree) starts panes there despite `-c`.
    fn start_line(&self, name: &str, dir: &str, command: &str) -> Result<String> {
        let mut vars = self.tmux_vars(name);
        vars.insert("dir", dir.to_string());
        vars.insert("command", format!("cd {} && exec {command}", shell_quote(dir)));
        render(tmux::START, &vars)
    }

    /// Runs a tmux command line for the session `name`.
    fn tmux(&self, template: &str, name: &str) -> Result<crate::ports::CmdOutput> {
        self.shell.run(&render(template, &self.tmux_vars(name))?, None, &BTreeMap::new())
    }

    /// Runs `tmux::SETUP` for a session banai just opened. The commands only
    /// add conveniences, so a failing one does not stop the agent.
    fn setup(&self, name: &str) {
        let session = shell_quote(&self.tmux_vars(name)["session"]);
        // With the mouse off in banai, a real tmux terminal leaves it to the terminal too.
        let off = self.cfg.ui.mouse == "off";
        for cmd in tmux::SETUP.iter().filter(|c| !(off && c.ends_with("mouse on"))) {
            let _ = self.shell.run(&cmd.replace("{session}", &session), None, &BTreeMap::new());
        }
    }

    /// Whether tmux still has the session.
    fn alive(&self, name: &str) -> Result<bool> {
        Ok(self.tmux(tmux::ALIVE, name)?.ok())
    }

    fn write_brief(&self, task: &Task, session: &str) -> Result<String> {
        let dir = self.data_dir.join("briefs");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}-{}.md", task.key(), session.replace(['/', '@'], "_")));
        std::fs::write(&file, brief::render(self.ctx, task.id, Some(session))?)?;
        Ok(file.display().to_string())
    }

    /// Where a session's attached files are kept, one path per line, so a
    /// resumed agent gets the same files and read grant.
    fn files_file(&self, session: &str) -> std::path::PathBuf {
        self.data_dir.join("files").join(format!("{}.txt", session.replace(['/', '@'], "_")))
    }

    /// Saves the files attached to a starting agent; none clears an old list.
    fn keep_files(&self, session: &str, files: &[String]) -> Result<()> {
        let file = self.files_file(session);
        if files.is_empty() {
            let _ = std::fs::remove_file(file);
            return Ok(());
        }
        std::fs::create_dir_all(self.data_dir.join("files"))?;
        std::fs::write(file, files.join("\n"))?;
        Ok(())
    }

    /// The files a session was started with; none when it had none.
    fn kept_files(&self, session: &str) -> Vec<String> {
        std::fs::read_to_string(self.files_file(session)).unwrap_or_default().lines().map(String::from).collect()
    }

    /// Runs the runner inside tmux. `start_prompt` is the template a new
    /// agent starts with; `None` resumes, with the runner's resume template
    /// when it has one.
    fn spawn(
        &self,
        runner: &RunnerConfig,
        task: &Task,
        session: &Session,
        start_prompt: Option<&str>,
        extra: &str,
        files: &[String],
    ) -> Result<Launched> {
        let allow_read = crate::services::files::allow_read(files);
        let files = crate::services::files::section(files);
        let resume = start_prompt.is_none();
        let brief_file = self.write_brief(task, &session.name)?;
        let key = task.key();
        let project = self.ctx.store.project(task.project_id)?;
        let known = self.prompt_vars(task, &project, session, &brief_file);
        let mut prompt = match start_prompt {
            Some(template) => fill_text(template, &known)?,
            None => format!(
                "You are resuming work on task {key} as agent {name}. Run `banai brief {key}` to see the current state and any review feedback, run `banai agent claim {key}` to take the task again, then continue. Report progress with the banai CLI as described in the brief.",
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
        prompt.push_str(&files);
        let prompt = prompt.trim_start().to_string();
        let vars = BTreeMap::from([
            ("model", session.model.clone().unwrap_or_default()),
            ("conversation", session.conversation.clone().unwrap_or_default()),
            ("session", session.name.clone()),
            ("prompt", prompt),
            ("brief", brief_file.clone()),
            ("task", key.clone()),
            ("allow_read", allow_read),
        ]);
        let template = match (&runner.resume, resume) {
            (Some(r), true) => r,
            _ => &runner.start,
        };
        let mut env = vec![
            ("BANAI_AGENT", session.name.clone()),
            ("BANAI_TASK", key),
            ("BANAI_DB", self.db_file.display().to_string()),
        ];
        if let Some(c) = &self.config_file {
            env.push(("BANAI_CONFIG", c.display().to_string()));
        }
        let env_prefix: Vec<String> = env.iter().map(|(k, v)| format!("{k}={}", shell_quote(v))).collect();
        let command = format!("env {} {}", env_prefix.join(" "), render(template, &vars)?);

        let dir = session.workdir.clone().unwrap_or_else(|| ".".to_string());
        let line = self.start_line(&session.name, &dir, &command)?;
        let out = self.shell.run(&line, None, &BTreeMap::new())?;
        if !out.ok() {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            return Err(Error::Io(std::io::Error::other(format!(
                "tmux refused to start '{}' (exit {}): {why}\n  command: {line}",
                session.name, out.code
            ))));
        }
        self.setup(&session.name);
        Ok(Launched {
            session: session.clone(),
            attach: render(tmux::ATTACH, &self.tmux_vars(&session.name))?,
            brief: brief_file,
            running: false,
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
    /// runner inside tmux with the chosen starting prompt.
    pub fn start(&self, actor: &str, req: StartRequest) -> Result<Vec<Launched>> {
        let ctx = self.ctx;
        let mut task = ctx.store.task(req.task)?;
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
        // Each agent may name its own runner; the rest use the run's, the task's
        // (while it is still configured) or the default.
        let fallback = req
            .runner
            .or(task.runner.clone().filter(|r| self.cfg.runners.contains_key(r)))
            .unwrap_or_else(|| self.cfg.agent.default_runner.clone());
        let runner_names: Vec<String> =
            req.agents.iter().map(|a| a.runner.clone().unwrap_or_else(|| fallback.clone())).collect();
        self.require_tmux()?;
        let runners: Vec<&RunnerConfig> = runner_names.iter().map(|r| self.require_runner(r)).collect::<Result<_>>()?;
        let runner_name = &runner_names[0];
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
        let existing = review::existing_branches(ctx, self.git, task.id, &stacks)?;
        if !existing.is_empty() {
            match req.reuse {
                Some(true) => {}
                Some(false) => task = review::use_new_branch(ctx, self.git, actor, task.id, &stacks)?,
                None => {
                    return Err(Error::NotAllowed(format!(
                        "the branch of {} already exists:\n  {}\n  Answer whether to reuse it: `banai run {} --reuse` or `--new-branch`",
                        task.key(),
                        existing.join("\n  "),
                        task.key()
                    )))
                }
            }
        }
        let trees = review::ensure_branches(ctx, self.git, actor, task.id, &stacks, Checkout::Worktree(self.shell))?;
        let workdir = |stack: AgentStack| trees.iter().find(|r| r.stack == stack).and_then(|r| r.worktree.clone());

        // Remember the choice on the task so resume, attach and stop use it.
        ctx.store.tx(|s| {
            let mut t = s.task(task.id)?;
            if t.runner.as_ref() != Some(runner_name) {
                t.runner = Some(runner_name.clone());
                s.update_task(&t)?;
                ctx.audit(Some(t.id), actor, "task.runner", format!("runner {runner_name}"))?;
            }
            Ok(())
        })?;

        // Register every session first so each prompt's {agents} names the whole team.
        let mut sessions = Vec::new();
        for (spec, runner_name) in req.agents.iter().zip(&runner_names) {
            let info = LaunchInfo {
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
        for (i, (((session, prompt), spec), runner)) in
            sessions.iter().zip(prompts).zip(&req.agents).zip(runners).enumerate()
        {
            let spawned = self.keep_files(&session.name, &spec.files).and_then(|_| {
                self.spawn(runner, &task, session, Some(prompt), spec.extra.as_deref().unwrap_or(""), &spec.files)
            });
            match spawned {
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

    /// What `resume` with no names acts on: every resumable session and
    /// every one still running in tmux.
    pub fn resume_candidates(&self, task: TaskId) -> Result<Vec<Session>> {
        let mut out = self.resumable(task)?;
        for s in self.attachable(task)? {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// Restarts stopped, released or stale sessions with their saved runner
    /// and conversation; one still running in tmux is left running and gets
    /// its extra text typed in. With no names, acts on every candidate.
    /// `extra` holds text for one agent, by session name: added after a
    /// restarted agent's prompt, typed into a running one.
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
        let candidates = self.resume_candidates(task_id)?;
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
            return Err(Error::NotAllowed(format!("{} has no agent to resume; start one instead", task.key())));
        }
        targets
            .iter()
            .map(|old| {
                let text = extra.get(&old.name).map_or("", String::as_str);
                if old.launched() && self.alive(&old.name)? {
                    self.continue_running(actor, &task, old, text)
                } else {
                    self.relaunch(actor, &task, old, false, text)
                }
            })
            .collect()
    }

    /// Resumes an agent whose terminal is still open: `text`, when there is
    /// any, is typed into it and the session counts as starting again so its
    /// next `banai agent claim` takes over. Without text it is just attached to.
    fn continue_running(&self, actor: &str, task: &Task, old: &Session, text: &str) -> Result<Launched> {
        let text = text.trim();
        if !text.is_empty() {
            if !old.state.holds_claim() || !old.is_live(self.ctx.now(), self.ctx.lease) {
                let info = LaunchInfo {
                    runner: old.runner.clone(),
                    conversation: old.conversation.clone(),
                    workdir: old.workdir.clone(),
                };
                let claim = ClaimRequest { name: Some(old.name.clone()), ..Default::default() };
                agents::register_launch(self.ctx, actor, task.id, claim, info)?;
            }
            self.type_into(&old.name, text)?;
        }
        self.setup(&old.name);
        Ok(Launched {
            session: self.ctx.store.session(&old.name)?,
            attach: render(tmux::ATTACH, &self.tmux_vars(&old.name))?,
            brief: self.write_brief(task, &old.name)?,
            running: true,
        })
    }

    /// Types `text` into an agent's terminal and presses Enter.
    fn type_into(&self, name: &str, text: &str) -> Result<()> {
        let mut vars = self.tmux_vars(name);
        vars.insert("text", text.to_string());
        let line = render(tmux::SEND, &vars)?;
        let out = self.shell.run(&line, None, &BTreeMap::new())?;
        if !out.ok() {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            return Err(Error::Io(std::io::Error::other(format!(
                "could not type into '{name}' (exit {}): {why}",
                out.code
            ))));
        }
        Ok(())
    }

    /// The runner a session ran with, falling back to the task's and then
    /// the configured default.
    fn runner_of(&self, task: &Task, s: &Session) -> String {
        s.runner.clone().or(task.runner.clone()).unwrap_or_else(|| self.cfg.agent.default_runner.clone())
    }

    /// Starts a stopped session again under its own name. It keeps its
    /// conversation when the runner can resume it, unless `fresh`.
    fn relaunch(&self, actor: &str, task: &Task, old: &Session, fresh: bool, extra: &str) -> Result<Launched> {
        let ctx = self.ctx;
        let runner_name = self.runner_of(task, old);
        self.require_tmux()?;
        let runner = self.require_runner(&runner_name)?;
        if self.alive(&old.name)? {
            return Err(Error::NotAllowed(format!(
                "'{}' is still running in tmux; attach to it instead (banai attach '{}')",
                old.name, old.name
            )));
        }
        let trees =
            review::ensure_branches(ctx, self.git, actor, task.id, &[old.stack], Checkout::Worktree(self.shell))?;
        // Keep the conversation when the runner can resume it; otherwise start a fresh one.
        let keep = !fresh && runner.resume.is_some() && old.conversation.is_some();
        let info = LaunchInfo {
            runner: Some(runner_name),
            conversation: if keep { old.conversation.clone() } else { Some(uuid::Uuid::new_v4().to_string()) },
            workdir: trees.into_iter().next().and_then(|r| r.worktree),
        };
        let claim = ClaimRequest { name: Some(old.name.clone()), ..Default::default() };
        let session = agents::register_launch(ctx, actor, task.id, claim, info)?;
        // A fresh conversation is a new agent: it gets the default starting prompt.
        let start = if keep { None } else { Some(self.cfg.prompt(&self.cfg.agent.default_prompt)?) };
        self.spawn(runner, task, &session, start, extra, &self.kept_files(&session.name)).inspect_err(|_| {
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
            let spec = AgentSpec::parse_for(&target.agent, task.stack)?;
            let l = self.start(actor, StartRequest { task: task.id, agents: vec![spec], ..Default::default() })?;
            return Ok(l.iter().map(|l| format!("started {}", l.session.name)).collect::<Vec<_>>().join(", "));
        }
        let old = self.ctx.store.session(&target.agent)?;
        if old.task_id != task.id {
            return Err(Error::Invalid(format!("session '{}' does not belong to {}", old.name, task.key())));
        }
        self.require_tmux()?;
        let running = self.alive(&old.name)?;
        // Typing into a terminal cannot be confirmed (a dialog or half-typed input eats it), so it is
        // only used for an agent that is mid-work. An idle agent (submitted or stopped) is resumed
        // instead: the feedback becomes its prompt.
        let busy = old.is_live(self.ctx.now(), self.ctx.lease);
        if running && target.action == FeedbackAction::Resume && busy {
            return self.send_feedback(actor, task, &old);
        }
        if running {
            // Restart or an idle agent: end its terminal first.
            self.tmux(tmux::STOP, &old.name)?;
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
    /// session as starting again, so its next `banai agent claim` takes over.
    fn send_feedback(&self, actor: &str, task: &Task, old: &Session) -> Result<String> {
        let key = task.key();
        let feedback = self.open_feedback(task.id)?.unwrap_or_default();
        let text = format!(
            "Review feedback on {key}: {} -- Run `banai agent claim {key}` to take the task again, address the feedback (`banai brief {key}` has it in full), then submit again.",
            feedback.split_whitespace().collect::<Vec<_>>().join(" ")
        );
        if !old.is_live(self.ctx.now(), self.ctx.lease) {
            let info = LaunchInfo {
                runner: old.runner.clone(),
                conversation: old.conversation.clone(),
                workdir: old.workdir.clone(),
            };
            let claim = ClaimRequest { name: Some(old.name.clone()), ..Default::default() };
            agents::register_launch(self.ctx, actor, task.id, claim, info)?;
        }
        self.type_into(&old.name, &text)?;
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
    /// tmux with one pane per agent, each pane a nested attach. One name is a
    /// plain attach. Returns the command that attaches to the view.
    pub fn attach_split(&self, names: &[String]) -> Result<String> {
        let [first, rest @ ..] = names else { return Err(Error::invalid("name at least one agent to attach to")) };
        if rest.is_empty() {
            return self.attach_command(first);
        }
        for name in names {
            let s = self.ctx.store.session(name)?;
            if !s.launched() {
                return Err(Error::NotAllowed(format!(
                    "'{name}' was not started by banai, so there is no terminal session to attach to"
                )));
            }
        }
        self.require_tmux()?;
        for name in names {
            if !self.alive(name)? {
                return Err(Error::NotAllowed(format!("'{name}' is not running in tmux")));
            }
        }
        const VIEW: &str = "banai-view";
        // A view left over from last time is replaced; ending it only ends nested clients.
        let _ = self.tmux(tmux::STOP, VIEW);
        for (i, name) in names.iter().enumerate() {
            // Unset the outer client's variable so the pane attaches instead of switching.
            let pane = format!("env -u TMUX sh -c {}", shell_quote(&render(tmux::ATTACH, &self.tmux_vars(name))?));
            let mut vars = self.tmux_vars(VIEW);
            vars.insert("command", pane);
            let line = render(if i == 0 { tmux::SPLIT_START } else { tmux::SPLIT_ADD }, &vars)?;
            let out = self.shell.run(&line, None, &BTreeMap::new())?;
            if !out.ok() {
                let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
                return Err(Error::Io(std::io::Error::other(format!(
                    "tmux could not open a pane for '{name}' (exit {}): {why}\n  command: {line}",
                    out.code
                ))));
            }
        }
        self.setup(VIEW);
        render(tmux::ATTACH, &self.tmux_vars(VIEW))
    }

    /// Agents of a task that a terminal can attach to: started by banai and
    /// with their terminal still open, whatever their state (working,
    /// submitted or stopped).
    pub fn attachable(&self, task: TaskId) -> Result<Vec<Session>> {
        let mut out = Vec::new();
        if !self.shell.has("tmux") {
            return Ok(out);
        }
        for s in self.ctx.store.sessions_for(task)? {
            if s.launched() && self.alive(&s.name)? {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// A running agent's screen, drawn inside banai: its lines with their
    /// colour codes, and the cursor when it is shown.
    pub fn screen(&self, name: &str) -> Result<Screen> {
        self.screens(&[name.to_string()])?
            .pop()
            .flatten()
            .ok_or_else(|| Error::NotAllowed(format!("'{name}' is not running in tmux")))
    }

    /// Several running terminals' screens from one tmux call, in order;
    /// `None` for one whose session has ended. tmux stops at a missing
    /// session, so the ones after it are read again in another call.
    pub fn screens(&self, names: &[String]) -> Result<Vec<Option<Screen>>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut parts = Vec::new();
        for name in names {
            let mut vars = self.tmux_vars(name);
            vars.insert("format", tmux::CURSOR.into());
            parts.push(render(tmux::CAPTURE, &vars)?);
        }
        let out = self.shell.run(&format!("tmux {}", parts.join(r" \; ")), None, &BTreeMap::new())?;
        let mut screens: Vec<Option<Screen>> = Vec::new();
        let mut lines = Vec::new();
        for line in out.stdout.lines() {
            match line.strip_prefix("@@banai-cursor ") {
                Some(at) => {
                    let n: Vec<Option<u16>> = at.split_whitespace().map(|w| w.parse().ok()).collect();
                    let cursor = match n[..] {
                        [Some(x), Some(y), Some(1)] => Some((x, y)),
                        _ => None,
                    };
                    screens.push(Some((std::mem::take(&mut lines), cursor)));
                }
                None => lines.push(line.to_string()),
            }
        }
        if screens.len() < names.len() {
            screens.push(None);
            screens.extend(self.screens(&names[screens.len()..])?);
        }
        Ok(screens)
    }

    /// Sizes a running agent's window to the pane it is drawn in, or, with
    /// `None`, gives it back to the terminals attached to it.
    pub fn resize(&self, name: &str, size: Option<(u16, u16)>) -> Result<()> {
        let line = match size {
            Some((w, h)) => {
                let mut vars = self.tmux_vars(name);
                vars.insert("width", w.to_string());
                vars.insert("height", h.to_string());
                render(tmux::RESIZE, &vars)?
            }
            None => render(tmux::UNSIZE, &self.tmux_vars(name))?,
        };
        self.shell.run(&line, None, &BTreeMap::new())?;
        Ok(())
    }

    /// Pastes text into a running agent or shell as one paste.
    pub fn paste(&self, name: &str, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let mut vars = self.tmux_vars(name);
        vars.insert("text", text.to_string());
        self.shell.run(&render(tmux::PASTE, &vars)?, None, &BTreeMap::new())?;
        Ok(())
    }

    /// Types into a running agent: tmux key names, or literal text.
    pub fn send_keys(&self, name: &str, keys: &str, literal: bool) -> Result<()> {
        let mut vars = self.tmux_vars(name);
        vars.insert(if literal { "text" } else { "keys" }, keys.to_string());
        let line = render(if literal { tmux::TEXT } else { tmux::KEYS }, &vars)?;
        self.shell.run(&line, None, &BTreeMap::new())?;
        Ok(())
    }

    /// A shell in `dir`, the task's work tree for one side, in its own tmux
    /// session (`shell-T-1-be`). It keeps running when you leave it, so
    /// opening it again later finds it as it was. Returns the session name.
    pub fn shell_session(&self, task: &Task, stack: AgentStack, dir: &str) -> Result<String> {
        self.require_tmux()?;
        let name = format!("shell-{}-{stack}", task.key());
        if !self.alive(&name)? {
            let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "sh".into());
            let line = self.start_line(&name, dir, &shell_quote(&shell))?;
            let out = self.shell.run(&line, None, &BTreeMap::new())?;
            if !out.ok() {
                return Err(Error::Io(std::io::Error::other(format!(
                    "tmux could not open a shell in {dir} (exit {}): {}\n  command: {line}",
                    out.code,
                    out.stderr.trim()
                ))));
            }
            self.setup(&name);
        }
        Ok(name)
    }

    /// The command that attaches a real terminal to any running banai tmux
    /// session, an agent's or a shell's.
    pub fn attach_tmux(&self, name: &str) -> Result<String> {
        self.require_tmux()?;
        if !self.alive(name)? {
            return Err(Error::NotAllowed(format!("'{name}' is not running in tmux")));
        }
        render(tmux::ATTACH, &self.tmux_vars(name))
    }

    /// The command that attaches a terminal to a running agent.
    pub fn attach_command(&self, name: &str) -> Result<String> {
        let session = self.ctx.store.session(name)?;
        if !session.launched() {
            return Err(Error::NotAllowed(format!(
                "'{name}' was not started by banai, so there is no terminal session to attach to"
            )));
        }
        self.require_tmux()?;
        if !self.alive(name)? {
            return Err(Error::NotAllowed(format!(
                "'{name}' is not running in tmux; resume it with `banai resume T-{}`",
                session.task_id
            )));
        }
        // Agents started before `setup` existed get the "back to banai" key too.
        self.setup(name);
        render(tmux::ATTACH, &self.tmux_vars(name))
    }

    /// Opens any past agent's conversation, whatever its state or its task's
    /// stage, and returns the command that attaches to it. A running terminal
    /// is attached as is; otherwise the runner's `reopen` command starts in a
    /// new terminal under the agent's name. The task and the session record
    /// stay as they are; the agent is not claimed or given a prompt.
    pub fn reopen(&self, name: &str) -> Result<String> {
        let session = self.ctx.store.session(name)?;
        if !session.launched() {
            return Err(Error::NotAllowed(format!(
                "'{name}' was not started by banai, so there is no terminal or conversation to open"
            )));
        }
        let task = self.ctx.store.task(session.task_id)?;
        let runner_name = self.runner_of(&task, &session);
        self.require_tmux()?;
        if self.alive(name)? {
            self.setup(name);
            return render(tmux::ATTACH, &self.tmux_vars(name));
        }
        let runner = self.require_runner(&runner_name)?;
        let Some(template) = &runner.reopen else {
            return Err(Error::NotAllowed(format!(
                "runner '{runner_name}' has no `reopen` command, so banai cannot open a past conversation"
            )));
        };
        let Some(conversation) = &session.conversation else {
            return Err(Error::NotAllowed(format!("'{name}' has no saved conversation to reopen")));
        };
        let dir = session.workdir.clone().unwrap_or_else(|| ".".to_string());
        // The runner finds a conversation by the folder it ran in; banai does not recreate a removed one.
        if !Path::new(&dir).is_dir() {
            return Err(Error::NotAllowed(format!(
                "'{name}' ran in {dir}, which is gone, so its conversation cannot be resumed; watch it read-only with `banai reopen '{name}' --watch`"
            )));
        }
        let command = render(template, &BTreeMap::from([("conversation", conversation.clone())]))?;
        let line = self.start_line(name, &dir, &command)?;
        let out = self.shell.run(&line, None, &BTreeMap::new())?;
        if !out.ok() {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            return Err(Error::Io(std::io::Error::other(format!(
                "tmux refused to reopen '{name}' (exit {}): {why}\n  command: {line}",
                out.code
            ))));
        }
        self.setup(name);
        render(tmux::ATTACH, &self.tmux_vars(name))
    }

    /// Stops an agent: ends its tmux session (when it has one) and
    /// marks it stopped so it can be resumed later.
    pub fn stop(&self, actor: &str, name: &str, why: &str) -> Result<Task> {
        let session = self.ctx.store.session(name)?;
        if !session.state.holds_claim() {
            return Err(Error::NotAllowed(format!("session '{name}' is already {}", session.state)));
        }
        if session.launched() && self.shell.has("tmux") {
            let _ = self.tmux(tmux::STOP, name);
        }
        agents::stop(self.ctx, actor, name, why)
    }

    /// Marks sessions whose terminal session has ended as stopped. Returns
    /// the names that changed.
    pub fn sync(&self) -> Result<Vec<String>> {
        let mut ended = Vec::new();
        // Without tmux, banai cannot ask; it changes nothing.
        if !self.shell.has("tmux") {
            return Ok(ended);
        }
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
            if session.launched()
                && !self.alive(&session.name)?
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
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;

    /// A shell that records what it is asked to run and pretends to be a
    /// tmux server: `has-session` succeeds only for sessions it "started".
    #[derive(Default)]
    pub(crate) struct FakeShell {
        bins: BTreeSet<String>,
        // Shared with the control-mode server threads it plays.
        lines: Arc<Mutex<Vec<String>>>,
        sessions: Arc<Mutex<BTreeSet<String>>>,
        /// Control-mode connections by session, told `%exit` when it ends.
        clients: Mutex<Vec<(String, std::io::PipeWriter)>>,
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
            self.lines.lock().unwrap().clone()
        }
        /// Plays `tmux -C attach-session` for `session` over in-process pipes,
        /// speaking control mode like tmux: a block per command, `%output`
        /// when keys are sent, errors once the session is gone. Commands are
        /// logged as `tmux-control <session>: <line>`. Typed text shows on the
        /// screen's second line.
        pub(crate) fn control(&self, session: &str) -> std::io::Result<crate::infra::control::Control> {
            use std::io::{BufRead, Write};
            let (commands, to_tmux) = std::io::pipe()?;
            let (from_tmux, mut out) = std::io::pipe()?;
            self.clients.lock().unwrap().push((session.to_string(), out.try_clone()?));
            let (sessions, lines, name) = (self.sessions.clone(), self.lines.clone(), session.to_string());
            std::thread::spawn(move || {
                let mut n = 0;
                let mut typed = String::new();
                let mut block = |out: &mut std::io::PipeWriter, body: &[String], ok: bool| {
                    n += 1;
                    let mut text = format!("%begin {n} {n} 1\n");
                    body.iter().for_each(|l| text.push_str(&format!("{l}\n")));
                    text.push_str(&format!("%{} {n} {n} 1\n", if ok { "end" } else { "error" }));
                    out.write_all(text.as_bytes())
                };
                if block(&mut out, &[], true).is_err() {
                    return;
                }
                for line in std::io::BufReader::new(commands).lines() {
                    let Ok(line) = line else { break };
                    lines.lock().unwrap().push(format!("tmux-control {name}: {line}"));
                    for cmd in line.split(" ; ") {
                        let written = if !sessions.lock().unwrap().contains(&name) {
                            block(&mut out, &["can't find session".into()], false)
                        } else if cmd.starts_with("capture-pane") {
                            block(&mut out, &[format!("\x1b[1;32m❯\x1b[0m screen of {name}"), typed.clone()], true)
                        } else if cmd.starts_with("display-message") {
                            block(&mut out, &["@@banai-cursor 2 0 1".into()], true)
                        } else if cmd.starts_with("send-keys") {
                            if let Some((_, text)) = cmd.split_once(" -l '") {
                                typed.push_str(text.trim_end_matches('\''));
                            }
                            // The pane's output is told before the reply, so a settled client has seen it.
                            out.write_all(b"%output %0 x\n").and_then(|_| block(&mut out, &[], true))
                        } else {
                            block(&mut out, &[], true)
                        };
                        if written.is_err() {
                            return;
                        }
                    }
                }
            });
            crate::infra::control::Control::over(Box::new(to_tmux), from_tmux, None, &tmux_session(session))
        }

        /// Tells the control-mode clients of sessions that ended, as tmux does.
        fn exit(&self, ended: impl Fn(&str) -> bool) {
            use std::io::Write;
            for (_, out) in self.clients.lock().unwrap().iter_mut().filter(|(s, _)| ended(s)) {
                let _ = out.write_all(b"%exit\n");
            }
        }

        /// Every terminal session ends, as if tmux was restarted.
        pub(crate) fn end_all(&self) {
            self.sessions.lock().unwrap().clear();
            self.exit(|_| true);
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
            self.lines.lock().unwrap().push(line.to_string());
            if line.starts_with("claude -p") {
                return Ok(self.answer.borrow().clone());
            }
            // A running agent's screen: a coloured prompt line, then the cursor.
            // Plays tmux: commands joined by `\;` run in turn and stop at a missing session.
            if line.contains("capture-pane") {
                let mut stdout = String::new();
                for part in line.split(r" \; ") {
                    let session = Self::word_after(part, "-t").trim_end_matches(':').trim_matches('\'');
                    if !self.sessions.lock().unwrap().contains(session) {
                        return Ok(CmdOutput { code: 1, stdout, ..Default::default() });
                    }
                    if part.contains("capture-pane") {
                        stdout.push_str(&format!("\x1b[1;32m❯\x1b[0m screen of {session}\n\n"));
                    } else {
                        stdout.push_str("@@banai-cursor 2 0 1\n");
                    }
                }
                return Ok(CmdOutput { code: 0, stdout, ..Default::default() });
            }
            let code = if line.contains("new-session") {
                if self.fail_start.borrow().as_deref().is_some_and(|needle| line.contains(needle)) {
                    return Ok(CmdOutput { code: 1, stdout: String::new(), stderr: "duplicate session".into() });
                }
                self.sessions.lock().unwrap().insert(Self::word_after(line, "-s").to_string());
                0
            } else if line.contains("has-session") {
                i32::from(!self.sessions.lock().unwrap().contains(Self::word_after(line, "-t")))
            } else if line.contains("kill-session") {
                let gone = Self::word_after(line, "-t").to_string();
                self.sessions.lock().unwrap().remove(&gone);
                self.exit(|s| s == gone);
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

    #[test]
    fn a_running_agents_screen_is_read_sized_and_typed_into() {
        let f = fixture(&["tmux", "claude"]);
        f.shell.sessions.lock().unwrap().insert("dev".into());
        f.with(|l| {
            let (lines, cursor) = l.screen("dev").unwrap();
            assert_eq!((lines.len(), cursor), (2, Some((2, 0))));
            assert!(lines[0].contains("screen of dev"));
            assert!(l.screen("gone").is_err());
            // One tmux call for every pane; a pane whose session ended does not hide the others.
            f.shell.sessions.lock().unwrap().insert("qa".into());
            let before = f.shell.lines().len();
            let all = l.screens(&["dev".into(), "gone".into(), "qa".into()]).unwrap();
            assert_eq!(all.iter().map(Option::is_some).collect::<Vec<_>>(), [true, false, true]);
            assert!(all[2].as_ref().unwrap().0[0].contains("screen of qa"));
            assert_eq!(f.shell.lines().len() - before, 2, "one call, and one more after the ended session");
            l.resize("dev", Some((80, 20))).unwrap();
            l.resize("dev", None).unwrap();
            l.send_keys("dev", "it's", true).unwrap();
            l.send_keys("dev", "C-c", false).unwrap();
            l.paste("dev", "one\ntwo").unwrap();
        });
        let lines = f.shell.lines();
        assert!(
            lines.iter().any(|l| l
                .contains(r"\; display-message -p -t =dev: '@@banai-cursor #{cursor_x} #{cursor_y} #{cursor_flag}'")),
            "{lines:#?}"
        );
        assert!(lines.iter().any(|l| l == "tmux resize-window -t =dev: -x 80 -y 20"), "{lines:#?}");
        assert!(lines.iter().any(|l| l == "tmux set-option -w -t =dev: window-size latest"));
        assert!(lines.iter().any(|l| l.starts_with("tmux send-keys -t =dev: -l ") && l.contains("it")), "{lines:#?}");
        assert!(lines.iter().any(|l| l == "tmux send-keys -t =dev: C-c"));
        assert!(
            lines.iter().any(|l| l.contains("set-buffer -b banai-paste -- 'one\ntwo' && tmux paste-buffer -p")),
            "{lines:#?}"
        );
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
                db_file: self.data.path().join("banai.db"),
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
            vec!["dev-feat-t-1-coupon-codes-be", "dev-feat-t-1-coupon-codes-fe", "qa-feat-t-1-coupon-codes-be"]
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
        assert!(be_line.starts_with("tmux new-session -d -s dev-feat-t-1-coupon-codes-be -c "), "{be_line}");
        assert!(be_line.contains(&be_tree));
        // The default starting prompt, with the task filled in.
        assert!(be_line.contains("working on task T-1 (Coupon codes) in project shop"), "{be_line}");
        for part in [
            "&& exec env BANAI_AGENT=dev-feat-t-1-coupon-codes-be",
            "BANAI_TASK=T-1",
            "BANAI_DB=",
            "BANAI_CONFIG=",
            "claude --model opus --session-id",
            "--name dev-feat-t-1-coupon-codes-be",
        ] {
            assert!(be_line.contains(part), "{part} missing in {be_line}");
        }
        assert!(starts[1].contains(&format!("{}.feat-t-1-coupon-codes", f.fe.path().display())));
        assert!(!starts[1].contains("--model"), "no model chosen: the optional group is dropped");

        // The session is registered, waiting for the agent to check in.
        let s = &launched[0].session;
        assert_eq!(
            (s.state, s.runner.as_deref(), s.model.as_deref()),
            (SessionState::Starting, Some("claude"), Some("opus"))
        );
        assert!(be_line.contains(s.conversation.as_deref().unwrap()));
        assert_eq!(launched[0].attach, "if test -n \"$TMUX\"; then tmux switch-client -t =dev-feat-t-1-coupon-codes-be; else tmux attach-session -t =dev-feat-t-1-coupon-codes-be; fi");

        // The brief was written and names the agent.
        let brief = std::fs::read_to_string(&launched[0].brief).unwrap();
        assert!(brief.contains("You are: `dev-feat-t-1-coupon-codes-be`"));
        assert!(launched[0].brief.ends_with("briefs/T-1-dev-feat-t-1-coupon-codes-be.md"));
        assert_eq!(f.with(|l| l.brief_dir()), f.data.path().join("briefs"));

        // The runner is saved on the task and audited.
        let t = f.w.store.task(t.id).unwrap();
        assert_eq!((t.stage, t.runner.as_deref()), (Stage::InProgress, Some("claude")));
        let kinds = f.w.kinds(t.id);
        assert!(kinds.contains(&"task.runner".to_string()) && kinds.contains(&"branch.created".to_string()));
        assert_eq!(kinds.iter().filter(|k| *k == "worktree.created").count(), 2, "one per repository");
        assert_eq!(kinds.iter().filter(|k| *k == "agent.started").count(), 3);
        assert_eq!(kinds.iter().filter(|k| *k == "task.runner").count(), 1);
    }

    /// A task whose branch and worktree were made outside banai.
    fn premade(f: &Fixture) -> (Task, String) {
        let t = f.task(Stack::Backend);
        let tree = format!("{}.feat-t-1-coupon-codes", f.be.path().display());
        GitCli.create_branch(f.be.path(), &t.branch, "main").unwrap();
        GitCli.add_worktree(f.be.path(), Path::new(&tree), &t.branch).unwrap();
        (t, tree)
    }

    fn start_answering(f: &Fixture, task: TaskId, reuse: Option<bool>) -> Result<Vec<Launched>> {
        let agents = vec![AgentSpec::parse("dev:be").unwrap()];
        f.with(|l| l.start(ME, StartRequest { task, agents, reuse, ..Default::default() }))
    }

    #[test]
    fn an_existing_branch_is_only_used_after_the_user_says_so() {
        let f = fixture(&["tmux", "claude"]);
        let (t, tree) = premade(&f);

        // Unanswered: nothing happens and the user is told how to answer.
        let err = start_answering(&f, t.id, None).unwrap_err();
        assert_eq!(err.exit_code(), 4);
        assert!(
            err.to_string().contains(&format!("feat/t-1-coupon-codes in {}, worktree", f.be.path().display())),
            "{err}"
        );
        assert!(err.to_string().contains("--reuse") && err.to_string().contains("--new-branch"), "{err}");
        assert!(f.w.store.sessions().unwrap().is_empty());
        assert!(!f.w.store.task(t.id).unwrap().branch_locked);

        // Yes: the existing worktree is used, nothing new is made, the branch field stays.
        let launched = start_answering(&f, t.id, Some(true)).unwrap();
        assert_eq!(launched[0].session.workdir.as_deref(), Some(tree.as_str()));
        let after = f.w.store.task(t.id).unwrap();
        assert_eq!(after.branch, "feat/t-1-coupon-codes");
        let kinds = f.w.kinds(t.id);
        assert!(!kinds.iter().any(|k| k == "branch.created" || k == "worktree.created"), "{kinds:?}");
        assert!(!GitCli.branch_exists(f.be.path(), "feat/t-1-coupon-codes-2").unwrap());

        // Once banai has started on the branch it is the task's own: no more asking.
        assert!(f.with(|l| review::existing_branches(l.ctx, l.git, t.id, &[AgentStack::Be])).unwrap().is_empty());
    }

    #[test]
    fn declining_an_existing_branch_starts_on_a_new_one_and_leaves_the_old_alone() {
        let f = fixture(&["tmux", "claude"]);
        let (t, tree) = premade(&f);
        crate::infra::git::tests::commit(Path::new(&tree), "old.txt", "keep\n", "old work");
        let old_head = GitCli.commits(f.be.path(), "main", &t.branch).unwrap();

        let launched = start_answering(&f, t.id, Some(false)).unwrap();
        let after = f.w.store.task(t.id).unwrap();
        assert_eq!(after.branch, "feat/t-1-coupon-codes-2");
        let new_tree = format!("{tree}-2");
        assert_eq!(launched[0].session.workdir.as_deref(), Some(new_tree.as_str()));
        assert_eq!(GitCli.current_branch(Path::new(&new_tree)).unwrap(), "feat/t-1-coupon-codes-2");
        assert!(GitCli.commits(f.be.path(), "main", &after.branch).unwrap().is_empty(), "fresh from main");

        // The old branch and worktree are untouched.
        assert_eq!(GitCli.commits(f.be.path(), "main", &t.branch).unwrap(), old_head);
        assert_eq!(GitCli.worktree_of(f.be.path(), &t.branch).unwrap().as_deref(), Some(tree.as_str()));
        assert!(Path::new(&tree).join("old.txt").exists());
        let _ = std::fs::remove_dir_all(&tree);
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
        let (be, fe) = ("dev-feat-t-1-coupon-codes-be", "dev-feat-t-1-coupon-codes-fe");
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
    fn attached_files_reach_the_first_prompt_even_an_empty_one() {
        let mut f = fixture(&["tmux", "claude"]);
        f.cfg.prompts.insert("blank".into(), String::new());
        let t = f.task(Stack::FullStack);
        let mut agents = vec![AgentSpec::parse("dev:be").unwrap(), AgentSpec::parse("dev:fe#blank").unwrap()];
        agents[0].files = vec!["/docs/spec.pdf".into()];
        agents[1].files = vec!["/docs/a.png".into(), "/docs/b.md".into()];
        f.with(|l| l.start(ME, StartRequest { task: t.id, agents, ..Default::default() })).unwrap();
        let lines: Vec<String> = f.shell.lines().into_iter().filter(|l| l.contains("new-session")).collect();
        assert!(lines[0].contains("## Attached files") && lines[0].contains("- /docs/spec.pdf"), "{}", lines[0]);
        assert!(!lines[0].contains("a.png"), "each agent gets only its own files");
        assert!(
            lines[0].contains(r#"--settings '\''{"permissions":{"allow":["Read(//docs/spec.pdf)"]}}'\''"#),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains(r"-fe '\''## Attached files") && lines[1].contains("- /docs/a.png\n- /docs/b.md"),
            "{}",
            lines[1]
        );
    }

    #[test]
    fn a_resumed_agent_keeps_its_attached_files_and_read_grant() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let mut agents = vec![AgentSpec::parse("dev:be").unwrap(), AgentSpec::parse("dev:fe").unwrap()];
        agents[0].files = vec!["/docs/spec.pdf".into()];
        let l = f.with(|l| l.start(ME, StartRequest { task: t.id, agents, ..Default::default() })).unwrap();
        let names: Vec<String> = l.iter().map(|l| l.session.name.clone()).collect();
        for name in &names {
            f.with(|l| l.stop(ME, name, "")).unwrap();
        }
        let before = f.shell.lines().len();
        f.with(|l| l.resume(ME, t.id, &names, &BTreeMap::new())).unwrap();
        let lines: Vec<String> =
            f.shell.lines()[before..].iter().filter(|l| l.contains("new-session")).cloned().collect();
        assert!(lines[0].contains("claude --resume") && lines[0].contains("--settings"), "{}", lines[0]);
        assert!(lines[0].contains("Read(//docs/spec.pdf)") && lines[0].contains("- /docs/spec.pdf"), "{}", lines[0]);
        assert!(!lines[1].contains("--settings") && !lines[1].contains("Attached files"), "{}", lines[1]);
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
        assert!(cmd.contains("tmux attach-session -t =banai-view"), "{cmd}");
        let lines = f.shell.lines();
        let view: Vec<&String> = lines.iter().filter(|x| x.contains("banai-view")).collect();
        assert!(view[0].starts_with("tmux kill-session -t =banai-view"), "an old view is replaced");
        assert!(view[1].starts_with("tmux new-session -d -s banai-view") && view[1].contains(&names[0]), "{}", view[1]);
        assert!(
            view[2].starts_with("tmux split-window -h -t =banai-view: ") && view[2].contains(&names[1]),
            "{}",
            view[2]
        );
        assert!(view[1].contains("env -u TMUX sh -c"));
        // One name is a plain attach.
        assert!(f.with(|l| l.attach_split(&names[..1])).unwrap().contains(&names[0]));
        assert_eq!(f.with(|l| l.attach_split(&[])).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn missing_tmux_is_explained_and_nothing_starts() {
        let f = fixture(&["claude"]);
        let t = f.task(Stack::Backend);
        let err = f.start(t.id, &["dev:be"]).unwrap_err();
        assert_eq!(err.exit_code(), 6);
        let msg = err.to_string();
        for part in ["tmux is not installed", "brew install tmux", "Nothing was started."] {
            assert!(msg.contains(part), "{part:?} missing in:\n{msg}");
        }
        assert!(f.shell.lines().is_empty());
        assert!(f.w.store.sessions().unwrap().is_empty());
        assert_eq!(f.w.store.task(t.id).unwrap().stage, Stage::Ready);
        assert_eq!(GitCli.current_branch(f.be.path()).unwrap(), "main");
    }

    #[test]
    fn each_agent_runs_its_own_runner() {
        let mut f = fixture(&["tmux", "claude", "pi"]);
        let pi = RunnerConfig { bin: "pi".into(), start: "pi {prompt}".into(), ..f.cfg.runners["claude"].clone() };
        f.cfg.runners.insert("pi".into(), RunnerConfig { resume: None, reopen: None, print: None, usage: None, ..pi });
        let t = f.task(Stack::FullStack);
        let launched = f.start(t.id, &["dev:be@claude", "dev:fe@pi"]).unwrap();
        let runners: Vec<_> = launched.iter().map(|l| l.session.runner.as_deref()).collect();
        assert_eq!(runners, [Some("claude"), Some("pi")]);
        let starts: Vec<String> = f.shell.lines().into_iter().filter(|l| l.contains("new-session")).collect();
        assert!(starts[0].contains("claude --session-id") && starts[1].contains(" pi "), "{starts:#?}");
        assert_eq!(f.w.store.task(t.id).unwrap().runner.as_deref(), Some("claude"), "the first agent's runner");

        // An unknown runner stops everything before it starts.
        let t2 = f.task(Stack::Backend);
        assert!(f.start(t2.id, &["dev:be@nope"]).unwrap_err().to_string().contains("'nope' is not configured"));
        assert!(f.w.store.sessions_for(t2.id).unwrap().is_empty());

        // A task's saved runner that was removed from the config falls back to the default.
        f.cfg.runners.remove("pi");
        let mut saved = f.w.store.task(t2.id).unwrap();
        saved.runner = Some("pi".into());
        f.w.store.update_task(&saved).unwrap();
        let l = f.start(t2.id, &["dev:be"]).unwrap();
        assert_eq!(l[0].session.runner.as_deref(), Some("claude"));
    }

    #[test]
    fn missing_runner() {
        let f = fixture(&["tmux"]);
        let t = f.task(Stack::Backend);
        let err = f.start(t.id, &["dev:be"]).unwrap_err();
        assert_eq!(err.exit_code(), 6);
        assert!(err.to_string().contains("Agent runner 'claude' is not installed"));
        assert!(err.to_string().contains("npm install -g @anthropic-ai/claude-code"));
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
    fn a_tmux_failure_stops_that_session_and_reports_the_rest() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        *f.shell.fail_start.borrow_mut() = Some("coupon-codes-fe".into());
        let err = f.start(t.id, &["dev:be", "dev:fe"]).unwrap_err().to_string();
        assert!(err.contains("refused to start 'dev-feat-t-1-coupon-codes-fe' (exit 1): duplicate session"), "{err}");
        assert!(err.contains("Already running: dev-feat-t-1-coupon-codes-be"));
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
        // Starting again with the same runner does not record it a second time.
        *f.shell.fail_start.borrow_mut() = None;
        f.start(t.id, &["qa:be"]).unwrap();
        let saved = f.w.kinds(t.id).iter().filter(|k| *k == "task.runner").count();
        assert_eq!(saved, 1);
    }

    #[test]
    fn sync_leaves_sessions_alone_when_tmux_is_gone() {
        let mut f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::Backend);
        f.start(t.id, &["dev:be"]).unwrap();
        // tmux was uninstalled: banai cannot ask it, so it changes nothing.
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

        // A person stops one: the tmux session is killed and the agent is resumable.
        let after = f.with(|l| l.stop(ME, &be, "pausing")).unwrap();
        assert_eq!(after.stage, Stage::InProgress);
        assert!(f.shell.lines().iter().any(|l| l == &format!("tmux kill-session -t ={be}")));
        assert_eq!(f.w.store.session(&be).unwrap().state, SessionState::Stopped);
        let gone = f.with(|l| l.attach_command(&be)).unwrap_err();
        assert!(gone.to_string().contains("is not running in tmux; resume it with `banai resume T-1`"), "{gone}");

        // The other one's terminal dies on its own: sync notices.
        // Not while it may still be starting, though.
        f.shell.sessions.lock().unwrap().clear();
        assert!(f.with(|l| l.sync()).unwrap().is_empty(), "a session being launched is left alone");
        f.w.clock.advance(Duration::seconds(STARTING_GRACE_SECS + 1));
        assert_eq!(f.with(|l| l.sync()).unwrap(), vec![fe.clone()]);
        let s = f.w.store.session(&fe).unwrap();
        assert_eq!((s.state, s.note.as_deref()), (SessionState::Stopped, Some("terminal session ended")));
        assert_eq!(f.w.store.events(t.id).unwrap().pop().unwrap().actor, "system");
        assert!(f.with(|l| l.sync()).unwrap().is_empty());

        // Sessions that were claimed by hand have nothing to attach to or sync.
        let manual = f.w.claim(t.id, AgentStack::Be);
        assert!(f.with(|l| l.attach_command(&manual)).unwrap_err().to_string().contains("was not started by banai"));
        assert!(f.with(|l| l.sync()).unwrap().is_empty());
        f.with(|l| l.stop(ME, &manual, "")).unwrap();

        // Stopping twice is refused before tmux is asked to kill anything.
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
        // The new terminal gets the "back to banai" key and button.
        assert!(f.shell.lines().iter().any(|l| l == &format!("tmux set -t ={name}: @banai 1")));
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
    fn resume_reuses_the_name_and_conversation() {
        let f = fixture(&["tmux", "claude"]);
        let t = f.task(Stack::FullStack);
        let l = f.start(t.id, &["dev:be:opus", "dev:fe"]).unwrap();
        let (be, fe) = (l[0].session.clone(), l[1].session.clone());

        // Still running: nothing restarts; without text it is only attached to.
        let lines = f.shell.lines().len();
        let running = f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap();
        assert_eq!(running.len(), 2);
        assert!(running.iter().all(|l| l.running && l.attach.contains("attach-session")));
        assert!(!f.shell.lines()[lines..].iter().any(|l| l.contains("new-session") || l.contains("send-keys -t")));
        // With text, it is typed into the running terminal.
        let extra = BTreeMap::from([(be.name.clone(), "Rebase on main".to_string())]);
        let typed = f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&be.name), &extra)).unwrap();
        assert!(typed[0].running);
        assert!(f.shell.lines()[lines..].iter().any(|l| l.contains("send-keys") && l.contains("Rebase on main")));
        assert!(!f.shell.lines()[lines..].iter().any(|l| l.contains("new-session")));

        f.with(|l| l.stop(ME, &be.name, "")).unwrap();
        assert_eq!(f.with(|l| l.resumable(t.id)).unwrap().len(), 1);
        let resumed = f.with(|l| l.resume(ME, t.id, &[], &BTreeMap::new())).unwrap();
        assert_eq!(resumed.len(), 2, "the stopped one restarts, the running one is attached to");
        assert!(!resumed[0].running && resumed[1].running);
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

        // A stale session whose terminal is still there is attached to, not doubled.
        f.w.clock.advance(chrono::Duration::seconds(120));
        let starts = f.shell.lines().iter().filter(|l| l.contains("new-session")).count();
        let still = f.with(|l| l.resume(ME, t.id, std::slice::from_ref(&fe.name), &BTreeMap::new())).unwrap();
        assert!(still[0].running);
        assert_eq!(f.shell.lines().iter().filter(|l| l.contains("new-session")).count(), starts);
        // Once the terminal is gone the stale session resumes.
        f.shell.sessions.lock().unwrap().remove(&fe.name);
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
        assert!(started[0].contains("-s dev-feat-t-1-coupon-codes-be-2 "), "a new name: {}", started[0]);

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
        assert!(line.contains("banai agent claim T-1"), "{line}");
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
        // What an older banai left behind: stopped, still at 100%.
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
            sent[0].contains("Expired codes still apply") && sent[0].contains("banai agent claim T-1"),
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
        *f.shell.fail_start.borrow_mut() = Some("qa-feat".into());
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
        assert!(retried.targets[0].outcome.as_deref().unwrap().starts_with("started qa-feat"));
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
        f.shell.sessions.lock().unwrap().clear();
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
        // An agent that only claimed (no terminal from banai) is never offered.
        let qa = ClaimRequest { role: "qa".into(), stack: Some(AgentStack::Be), ..Default::default() };
        agents::claim(&f.w.ctx(), t.id, qa).unwrap();
        assert_eq!(f.w.store.session(&be).unwrap().state, SessionState::Stopped);
        assert_eq!(names(), vec![be.clone(), fe.clone()], "stopped, terminal still open");
        f.with(|l| l.stop(ME, &be, "")).unwrap_err(); // already stopped: its terminal stays
        f.shell.sessions.lock().unwrap().remove(&be);
        assert_eq!(names(), vec![fe.clone()], "a closed terminal cannot be attached to");
        f.end_all_and_check_empty(t.id);
    }

    impl Fixture {
        fn end_all_and_check_empty(&self, task: TaskId) {
            self.shell.end_all();
            assert!(self.with(|l| l.attachable(task)).unwrap().is_empty());
        }
    }
}
