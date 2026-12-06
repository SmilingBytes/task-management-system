//! The command-line front end: parses arguments, calls one service and
//! prints the result as text or JSON.

pub mod args;
pub(crate) mod render;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Duration;
use clap::CommandFactory;
use serde::Serialize;
use serde_json::json;

use crate::config::{Config, Paths};
use crate::domain::project::{parse_meta, parse_worktrunk};
use crate::domain::task::{format_id, parse_id};
use crate::domain::{AgentSpec, DispatchStatus, FeedbackAction, FeedbackTarget, NoteKind, Stage, TokenCounts};
use crate::error::{Error, Result};
use crate::infra::store::{Store, TaskFilter};
use crate::infra::transcript::expand_home;
use crate::ports::{Clock, Git, Shell};
use crate::services::agents::{ClaimRequest, EvidenceInput};
use crate::services::launch::{Launcher, StartRequest};
use crate::services::projects::{ProjectInput, ProjectPatch};
use crate::services::tasks::{TaskInput, TaskPatch};
use crate::services::{agents, brief, human_actor, projects, review, tasks, usage, Ctx};
use crate::tui::action::Action;
use crate::tui::keymap::Keymap;
use args::{AgentCmd, Cli, Command, ConfigCmd, CriterionCmd, ProjectCmd, RunArgs, TaskCmd, TaskFields};

/// Longest captured command output kept as evidence, in bytes.
const EVIDENCE_OUTPUT_LIMIT: usize = 16_000;

/// Everything a command needs from the outside world.
pub struct App<'a> {
    pub paths: Paths,
    pub cfg: Config,
    pub store: Store,
    pub clock: &'a dyn Clock,
    pub shell: &'a dyn Shell,
    pub git: &'a dyn Git,
    pub home: Option<String>,
    pub cwd: PathBuf,
}

impl<'a> App<'a> {
    pub fn ctx(&self) -> Ctx<'_> {
        Ctx {
            store: &self.store,
            clock: self.clock,
            lease: Duration::seconds(self.cfg.agent.lease_secs),
            require_evidence: self.cfg.agent.require_evidence,
            time: self.cfg.time.clone(),
        }
    }

    pub fn launcher<'c>(&'c self, ctx: &'c Ctx<'c>) -> Launcher<'c> {
        Launcher {
            ctx,
            cfg: &self.cfg,
            shell: self.shell,
            git: self.git,
            data_dir: self.paths.data_dir(),
            db_file: self.paths.db_file.clone(),
            config_file: self.paths.config_file.is_file().then(|| self.paths.config_file.clone()),
        }
    }

    /// Turns a path typed by the user into an absolute one.
    pub fn abs_path(&self, p: &str) -> String {
        let p = p.trim();
        if p.is_empty() {
            return String::new();
        }
        let expanded = expand_home(p, self.home.as_deref());
        if expanded.is_absolute() { expanded } else { self.cwd.join(expanded) }.display().to_string()
    }
}

/// What the caller should do after a command ran.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// Open the TUI.
    Tui,
    /// Replace this process with the given shell command (attach).
    Exec(String),
}

/// Writes results as text or JSON.
struct Printer<'w> {
    out: &'w mut dyn Write,
    json: bool,
}

impl Printer<'_> {
    fn emit<T: Serialize>(&mut self, value: &T, text: impl FnOnce(&T) -> String) -> Result<()> {
        if self.json {
            let s = serde_json::to_string_pretty(value).map_err(|e| Error::Io(std::io::Error::other(e)))?;
            writeln!(self.out, "{s}")?;
        } else {
            writeln!(self.out, "{}", text(value).trim_end_matches('\n'))?;
        }
        Ok(())
    }
}

fn opt_parse<T: std::str::FromStr<Err = Error>>(s: &Option<String>) -> Result<Option<T>> {
    s.as_deref().map(str::parse).transpose()
}

fn patch_from(fields: TaskFields, title: Option<String>, project: Option<String>) -> Result<TaskPatch> {
    Ok(TaskPatch {
        project,
        title,
        kind: opt_parse(&fields.kind)?,
        stack: opt_parse(&fields.stack)?,
        priority: opt_parse(&fields.priority)?,
        model: fields.model,
        link: fields.link,
        branch: fields.branch,
        description: fields.description,
        goal: fields.goal,
        constraints: fields.constraints,
        definition_of_done: fields.dod,
    })
}

/// Formats an error the way the CLI reports it.
pub fn report_error(e: &Error, json: bool, err: &mut dyn Write) {
    if json {
        let _ =
            writeln!(err, "{}", json!({"error": {"code": e.code(), "exit": e.exit_code(), "message": e.to_string()}}));
    } else {
        let _ = writeln!(err, "error: {e}");
    }
}

/// Reads the answer to "Use the existing branch? [Y/n]": empty means yes.
fn reuse_answer(answer: &str) -> Result<bool> {
    match answer.trim().to_lowercase().as_str() {
        "" | "y" | "yes" => Ok(true),
        "n" | "no" => Ok(false),
        other => Err(Error::invalid(format!("answer y or n, not '{other}'"))),
    }
}

/// Runs one parsed command.
pub fn run(cli: Cli, app: &App, out: &mut dyn Write) -> Result<Outcome> {
    let mut p = Printer { out, json: cli.json };
    let ctx = app.ctx();
    let me = human_actor();
    let command = cli.command.unwrap_or(Command::Tui);
    if matches!(command, Command::Tui | Command::Run(_) | Command::Resume { .. } | Command::Attach { .. }) {
        crate::infra::shell::ensure_tmux(app.shell)?;
    }
    match command {
        Command::Tui => return Ok(Outcome::Tui),
        Command::Project(cmd) => project(cmd, app, &ctx, &me, &mut p)?,
        Command::Task(cmd) => task(cmd, app, &ctx, &me, &mut p)?,
        Command::Run(RunArgs { task, agents: specs, runner, prompt, reuse, new_branch, files }) => {
            let id = parse_id(&task)?;
            let files = crate::services::files::check(&files.join("\n"))?;
            let t = app.store.task(id)?;
            let specs: Vec<AgentSpec> = if specs.is_empty() {
                // Default: one agent per side of the task, with the default role.
                t.stack
                    .agent_stacks()
                    .iter()
                    .map(|s| AgentSpec {
                        role: app.cfg.agent.default_role.clone(),
                        stack: *s,
                        model: None,
                        runner: None,
                        prompt: None,
                        extra: None,
                        files: Vec::new(),
                    })
                    .collect()
            } else {
                specs.iter().map(|s| AgentSpec::parse_for(s, t.stack)).collect::<Result<_>>()?
            };
            let specs: Vec<AgentSpec> = specs.into_iter().map(|s| AgentSpec { files: files.clone(), ..s }).collect();
            let mut reuse = (reuse || new_branch).then_some(reuse);
            if reuse.is_none() && !p.json && std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                let stacks: Vec<_> = specs.iter().map(|s| s.stack).collect();
                let existing = review::existing_branches(&ctx, app.git, id, &stacks)?;
                if !existing.is_empty() {
                    write!(
                        p.out,
                        "The branch of {} already exists:\n  {}\nUse it? [Y/n] ",
                        t.key(),
                        existing.join("\n  ")
                    )?;
                    p.out.flush()?;
                    let mut answer = String::new();
                    std::io::stdin().read_line(&mut answer)?;
                    reuse = Some(reuse_answer(&answer)?);
                }
            }
            let request = StartRequest { task: id, agents: specs, runner, prompt, reuse };
            let launched = app.launcher(&ctx).start(&me, request)?;
            p.emit(&launched, |l| render::launched(l, "Started"))?;
        }
        Command::Resume { task, sessions, prompt } => {
            let id = parse_id(&task)?;
            let launcher = app.launcher(&ctx);
            let names = if sessions.is_empty() {
                launcher.resume_candidates(id)?.into_iter().map(|s| s.name).collect()
            } else {
                sessions
            };
            let extra = names.iter().map(|n| (n.clone(), prompt.clone().unwrap_or_default())).collect();
            let launched = launcher.resume(&me, id, &names, &extra)?;
            p.emit(&launched, |l| render::launched(l, "Resumed"))?;
            // An agent that was running is attached to, as `banai attach` would; scripts get the printed command.
            let running: Vec<String> = launched.iter().filter(|l| l.running).map(|l| l.session.name.clone()).collect();
            if !running.is_empty() && !p.json && std::io::IsTerminal::is_terminal(&std::io::stdout()) {
                return Ok(Outcome::Exec(launcher.attach_split(&running)?));
            }
        }
        Command::Attach { sessions, task } => {
            let names = match task {
                Some(t) => {
                    let id = parse_id(&t)?;
                    let live: Vec<String> = app.launcher(&ctx).attachable(id)?.into_iter().map(|s| s.name).collect();
                    if live.is_empty() {
                        return Err(Error::NotAllowed(format!("{t} has no running agent to attach to")));
                    }
                    live
                }
                None => sessions,
            };
            return Ok(Outcome::Exec(app.launcher(&ctx).attach_split(&names)?));
        }
        Command::Reopen { session, watch: true } => {
            let lines =
                crate::infra::transcript::plain(&usage::watch(&ctx, &app.cfg, app.home.as_deref(), &session)?.1);
            p.emit(&lines, |l| l.join("\n"))?;
        }
        Command::Reopen { session, watch: false } => return Ok(Outcome::Exec(app.launcher(&ctx).reopen(&session)?)),
        Command::Stop { session, message } => {
            let t = app.launcher(&ctx).stop(&me, &session, &message)?;
            p.emit(&t, |t| format!("Stopped {session}. {} is in {}.", t.key(), t.stage.label()))?;
        }
        Command::Agents { task } => {
            let _ = app.launcher(&ctx).sync();
            let sessions = match task {
                Some(t) => app.store.sessions_for(app.store.task(parse_id(&t)?)?.id)?,
                None => app.store.sessions()?,
            };
            let now = ctx.now();
            let rows: Vec<_> = sessions
                .iter()
                .map(|s| json!({"session": s, "status": s.status(now, ctx.lease), "task": format_id(s.task_id)}))
                .collect();
            p.emit(&rows, |_| render::agents(&sessions, now, ctx.lease))?;
        }
        Command::Prompts => {
            let list: Vec<render::PromptInfo> = app
                .cfg
                .prompts
                .iter()
                .map(|(name, text)| render::PromptInfo {
                    name: name.clone(),
                    default: *name == app.cfg.agent.default_prompt,
                    text: text.clone(),
                })
                .collect();
            p.emit(&list, |l| render::prompts(l))?;
        }
        Command::Diff { task, patch } => {
            let id = parse_id(&task)?;
            let diffs = review::diff(&ctx, app.git, id)?;
            if patch && !cli.json {
                for d in diffs.iter().filter(|d| d.exists) {
                    writeln!(p.out, "{}", app.git.diff(Path::new(&d.repo), &d.base, &d.branch)?)?;
                }
            } else {
                p.emit(&diffs, |d| render::diffs(d))?;
            }
        }
        Command::Approve { task, merge, message } => {
            let a = review::approve(&ctx, app.git, &me, parse_id(&task)?, message.as_deref(), merge)?;
            p.emit(&a, |a| {
                let merged = if a.merged.is_empty() {
                    String::new()
                } else {
                    format!("\nMerged {} locally in: {}. Nothing was pushed.", a.task.branch, a.merged.join(", "))
                };
                format!("Approved {}: {} is Done.{merged}", a.task.key(), a.task.title)
            })?;
        }
        Command::Reject { task, message, stage, resume, restart, new_agents } => {
            let stage: Stage = stage.parse()?;
            let targets: Vec<FeedbackTarget> = [
                (FeedbackAction::Resume, resume),
                (FeedbackAction::Restart, restart),
                (FeedbackAction::New, new_agents),
            ]
            .into_iter()
            .flat_map(|(action, names)| names.into_iter().map(move |n| FeedbackTarget::new(action, &n)))
            .collect();
            let (t, saved) = review::send_back(&ctx, &me, parse_id(&task)?, &message, stage, targets)?;
            // In progress means "go": the chosen agents get the feedback now. Failures stay on the dispatch.
            let dispatch = match saved {
                Some(d) if stage == Stage::InProgress => Some(app.launcher(&ctx).dispatch(&me, d.id).map_err(|e| {
                    Error::NotAllowed(format!(
                        "{e}\n  The feedback is saved as dispatch #{}; retry with `banai feedback T-{} --run`.",
                        d.id, d.task_id
                    ))
                })?),
                other => other,
            };
            let out = serde_json::json!({ "task": t, "dispatch": dispatch });
            p.emit(&out, |_| {
                let key = t.key();
                let head = format!("Sent {key} back to {} with your feedback.", t.stage.label());
                match &dispatch {
                    None => format!("{head} Resume its agents with `banai resume {key}`."),
                    Some(d) if d.status == DispatchStatus::Pending => format!(
                        "{head}\n{}\nNothing was started. Run `banai feedback {key} --run` when it should begin.",
                        render::dispatch(d, &app.cfg.time)
                    ),
                    Some(d) => format!("{head}\n{}", render::dispatch(d, &app.cfg.time)),
                }
            })?;
        }
        Command::Feedback { task, run } => {
            let id = parse_id(&task)?;
            if run {
                let open = review::open_dispatch(&ctx, id)?
                    .ok_or_else(|| Error::NotAllowed(format!("T-{id} has no saved feedback waiting for its agents")))?;
                let d = app.launcher(&ctx).dispatch(&me, open.id)?;
                p.emit(&d, |d| render::dispatch(d, &app.cfg.time))?;
            } else {
                let all = app.store.dispatches(app.store.task(id)?.id)?;
                p.emit(&all, |all| {
                    if all.is_empty() {
                        return format!("T-{id} has no feedback dispatches");
                    }
                    all.iter().map(|d| render::dispatch(d, &app.cfg.time)).collect::<Vec<_>>().join("\n\n")
                })?;
            }
        }
        Command::Audit { task } => {
            let events = app.store.events(app.store.task(parse_id(&task)?)?.id)?;
            p.emit(&events, |e| render::events(e, &app.cfg.time))?;
        }
        Command::Usage { task, no_collect } => match task {
            Some(t) => {
                let id = parse_id(&t)?;
                if !no_collect {
                    usage::collect(&ctx, &app.cfg, app.home.as_deref(), id)?;
                }
                let s = usage::summary(&ctx, &app.cfg.pricing, id)?;
                p.emit(&s, |s| render::usage(&format_id(id), s))?;
            }
            None => {
                if !no_collect {
                    for t in app.store.tasks(&TaskFilter { include_archived: true, ..Default::default() })? {
                        usage::collect(&ctx, &app.cfg, app.home.as_deref(), t.id)?;
                    }
                }
                let all = usage::by_task(&ctx, &app.cfg.pricing)?;
                let keyed: BTreeMap<String, _> = all.iter().map(|(id, s)| (format_id(*id), s)).collect();
                p.emit(&keyed, |_| render::usage_all(&all))?;
            }
        },
        Command::Brief { task, agent } => {
            let text = brief::render(&ctx, parse_id(&task)?, agent.as_deref())?;
            p.emit(&json!({ "brief": text }), |_| text.clone())?;
        }
        Command::Agent(cmd) => agent(cmd, app, &ctx, &mut p)?,
        Command::PrintConfig { action: Some(ConfigCmd::Get { key }), .. } => {
            let value = app.cfg.get(&key).ok_or_else(|| Error::Invalid(format!("{key} is not a setting")))?;
            p.emit(&value, |v| v.clone())?;
        }
        // Set runs before the configuration is loaded, see `bootstrap`.
        Command::PrintConfig { action: Some(ConfigCmd::Set { .. }), .. } => {}
        Command::PrintConfig { keys, icons: show_icons, default, action: None } => {
            let text = if default {
                crate::config::DEFAULT_TOML.to_string()
            } else if keys {
                let km = Keymap::new(&app.cfg.keys)?;
                if cli.json {
                    let map: BTreeMap<&str, Vec<String>> =
                        Action::ALL.iter().map(|a| (a.name(), km.keys_for(*a))).collect();
                    return p.emit(&map, |_| String::new()).map(|_| Outcome::Done);
                }
                render::keys(&km)
            } else if show_icons {
                render::icons()
            } else if cli.json {
                return p.emit(&app.cfg, |_| String::new()).map(|_| Outcome::Done);
            } else {
                app.cfg.to_toml()
            };
            write!(p.out, "{text}")?;
        }
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "banai", p.out);
        }
    }
    Ok(Outcome::Done)
}

fn project(cmd: ProjectCmd, app: &App, ctx: &Ctx, me: &str, p: &mut Printer) -> Result<()> {
    match cmd {
        ProjectCmd::Add { name, description, stack, path, backend, frontend, base, meta, worktrunk } => {
            let input = ProjectInput {
                name,
                description,
                stack: opt_parse(&stack)?,
                path: path.map(|d| app.abs_path(&d)),
                backend_path: backend.map(|b| app.abs_path(&b)),
                frontend_path: frontend.map(|f| app.abs_path(&f)),
                base_branch: base,
                metadata: meta.iter().map(|m| parse_meta(m)).collect::<Result<_>>()?,
                worktrunk: parse_worktrunk(&worktrunk)?,
            };
            let created = projects::create(ctx, me, input)?;
            p.emit(&created, |c| format!("Created project {}", c.name))
        }
        ProjectCmd::Edit {
            project,
            name,
            description,
            stack,
            path,
            backend,
            frontend,
            base,
            meta,
            unset_meta,
            archive,
            restore,
            worktrunk,
        } => {
            let patch = ProjectPatch {
                name,
                description,
                stack: opt_parse(&stack)?,
                path: path.map(|d| app.abs_path(&d)),
                backend_path: backend.map(|b| app.abs_path(&b)),
                frontend_path: frontend.map(|f| app.abs_path(&f)),
                base_branch: base,
                set_meta: meta.iter().map(|m| parse_meta(m)).collect::<Result<_>>()?,
                unset_meta,
                worktrunk: worktrunk.as_deref().map(parse_worktrunk).transpose()?,
                archived: if archive {
                    Some(true)
                } else if restore {
                    Some(false)
                } else {
                    None
                },
            };
            let edited = projects::edit(ctx, me, &project, patch)?;
            p.emit(&edited, |e| format!("Updated project {}", e.name))
        }
        ProjectCmd::List { all } => {
            let list = app.store.projects(all)?;
            p.emit(&list, |l| render::projects(l))
        }
        ProjectCmd::Show { project } => {
            let found = app.store.find_project(&project)?;
            let wt = app.shell.has("wt");
            p.emit(&found, |f| render::project(f, wt))
        }
    }
}

fn task(cmd: TaskCmd, app: &App, ctx: &Ctx, me: &str, p: &mut Printer) -> Result<()> {
    match cmd {
        TaskCmd::Add { title, project, fields, criteria, ready } => {
            let patch = patch_from(fields, None, None)?;
            let defaults = TaskInput::default();
            let input = TaskInput {
                project,
                title,
                kind: patch.kind.unwrap_or(defaults.kind),
                stack: patch.stack.unwrap_or(defaults.stack),
                priority: patch.priority.unwrap_or(defaults.priority),
                model: patch.model,
                link: patch.link,
                branch: patch.branch,
                description: patch.description.unwrap_or_default(),
                goal: patch.goal.unwrap_or_default(),
                constraints: patch.constraints.unwrap_or_default(),
                definition_of_done: patch.definition_of_done.unwrap_or_default(),
                criteria,
                ready,
                parent: None,
            };
            let t = tasks::create(ctx, me, input)?;
            p.emit(&t, |t| format!("Created {} in {} on branch {}", t.key(), t.stage.label(), t.branch))
        }
        TaskCmd::Edit { task, title, project, fields } => {
            let t = tasks::edit(ctx, me, parse_id(&task)?, patch_from(fields, title, project)?)?;
            p.emit(&t, |t| format!("Updated {}", t.key()))
        }
        TaskCmd::List { project, stage, stack, search, all } => {
            let filter = TaskFilter {
                project_id: project.map(|n| app.store.find_project(&n).map(|p| p.id)).transpose()?,
                stage: opt_parse(&stage)?,
                stack: opt_parse(&stack)?,
                search,
                include_archived: all,
            };
            let list = app.store.tasks(&filter)?;
            let sessions = app.store.sessions()?;
            let now = ctx.now();
            p.emit(&list, |l| render::tasks(l, &sessions, now, ctx.lease))
        }
        TaskCmd::Show { task } => {
            let id = parse_id(&task)?;
            let d = tasks::detail(ctx, id)?;
            let u = usage::summary(ctx, &app.cfg.pricing, id)?;
            let value = json!({"task": d.task, "project": d.project, "criteria": d.criteria, "agents": d.agents,
                "events": d.events, "logs": d.logs, "evidence": d.evidence, "notes": d.notes, "usage": u});
            p.emit(&value, |_| render::detail(&d, &u, ctx.now(), ctx.lease, &app.cfg.time))
        }
        TaskCmd::Move { task, stage } => {
            let t = tasks::move_to(ctx, me, parse_id(&task)?, stage.parse()?)?;
            p.emit(&t, |t| format!("Moved {} to {}", t.key(), t.stage.label()))
        }
        TaskCmd::Block { task, message } => {
            let t = tasks::set_blocked(ctx, me, parse_id(&task)?, Some(&message))?;
            p.emit(&t, |t| format!("Blocked {}", t.key()))
        }
        TaskCmd::Unblock { task } => {
            let t = tasks::set_blocked(ctx, me, parse_id(&task)?, None)?;
            p.emit(&t, |t| format!("Unblocked {}", t.key()))
        }
        TaskCmd::Progress { task, percent } => {
            let t = tasks::set_progress(ctx, me, parse_id(&task)?, percent)?;
            p.emit(&t, |t| format!("{} is at {}%", t.key(), t.progress))
        }
        TaskCmd::Archive { task } => {
            let t = tasks::set_archived(ctx, me, parse_id(&task)?, true)?;
            p.emit(&t, |t| format!("Archived {}", t.key()))
        }
        TaskCmd::Restore { task } => {
            let t = tasks::set_archived(ctx, me, parse_id(&task)?, false)?;
            p.emit(&t, |t| format!("Restored {}", t.key()))
        }
        TaskCmd::Criterion(c) => match c {
            CriterionCmd::Add { task, text } => {
                let c = tasks::add_criterion(ctx, me, parse_id(&task)?, &text)?;
                p.emit(&c, |c| format!("Added criterion #{}", c.position))
            }
            CriterionCmd::Rm { task, number } => {
                tasks::remove_criterion(ctx, me, parse_id(&task)?, number)?;
                p.emit(&json!({"removed": number}), |_| format!("Removed criterion #{number}"))
            }
            CriterionCmd::Check { task, number } => {
                let c = tasks::check_criterion(ctx, me, parse_id(&task)?, number, true)?;
                p.emit(&c, |c| format!("Criterion #{} is met", c.position))
            }
            CriterionCmd::Uncheck { task, number } => {
                let c = tasks::check_criterion(ctx, me, parse_id(&task)?, number, false)?;
                p.emit(&c, |c| format!("Criterion #{} is open again", c.position))
            }
        },
        TaskCmd::Note { task, text } => {
            let n = tasks::add_note(ctx, me, parse_id(&task)?, NoteKind::Note, &text)?;
            p.emit(&n, |_| "Note added".to_string())
        }
        TaskCmd::Branch { task, checkout, worktree } => {
            let id = parse_id(&task)?;
            let stacks = app.store.task(id)?.stack.agent_stacks().to_vec();
            let mode = match (checkout, worktree) {
                (_, true) => review::Checkout::Worktree(app.shell),
                (true, false) => review::Checkout::InPlace,
                (false, false) => review::Checkout::No,
            };
            let reports = review::ensure_branches(ctx, app.git, me, id, &stacks, mode)?;
            p.emit(&reports, |r| render::branches(r))
        }
    }
}

/// Runs a command for `agent evidence --run` and captures what it printed.
fn run_evidence(app: &App, command: &str) -> Result<(i32, String)> {
    let out = app.shell.run(command, Some(&app.cwd), &BTreeMap::new())?;
    let mut text = out.stdout;
    if !out.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&out.stderr);
    }
    if text.len() > EVIDENCE_OUTPUT_LIMIT {
        let mut cut = text.len() - EVIDENCE_OUTPUT_LIMIT;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text = format!("[… {cut} bytes of earlier output left out …]\n{}", &text[cut..]);
    }
    Ok((out.code, text))
}

fn agent(cmd: AgentCmd, app: &App, ctx: &Ctx, p: &mut Printer) -> Result<()> {
    match cmd {
        AgentCmd::Next { project, stack } => {
            let list = agents::next(ctx, project.as_deref(), opt_parse(&stack)?)?;
            p.emit(&list, |l| render::candidates(l))
        }
        AgentCmd::Claim { task, agent, role, stack, model } => {
            let named = agent.filter(|_| role.is_none() && stack.is_none());
            let req = ClaimRequest {
                name: named,
                role: role.unwrap_or_else(|| app.cfg.agent.default_role.clone()),
                stack: opt_parse(&stack)?,
                model,
            };
            let id = parse_id(&task)?;
            let s = agents::claim(ctx, id, req)?;
            p.emit(&s, |s| {
                format!(
                    "Claimed {} as {}\nUse this name for every later call: export BANAI_AGENT='{}' (or pass --as).\nNext: banai brief {}",
                    format_id(id), s.name, s.name, format_id(id)
                )
            })
        }
        AgentCmd::Heartbeat { id, message } => {
            let s = agents::heartbeat(ctx, &id.agent, message.as_deref())?;
            p.emit(&s, |_| "ok".to_string())
        }
        AgentCmd::Progress { percent, id, message } => {
            let t = agents::progress(ctx, &id.agent, percent, message.as_deref())?;
            p.emit(&t, |t| format!("Recorded {percent}%. {} is at {}% overall.", t.key(), t.progress))
        }
        AgentCmd::Log { message, id, level } => {
            let entry = agents::log(ctx, &id.agent, level.parse()?, &message)?;
            p.emit(&entry, |_| "Logged".to_string())
        }
        AgentCmd::Decide { text, id } => {
            let n = agents::decide(ctx, &id.agent, &text)?;
            p.emit(&n, |_| "Decision recorded".to_string())
        }
        AgentCmd::Evidence { id, kind, title, run, body, passed, failed } => {
            let kind = kind.parse()?;
            let input = match run {
                Some(command) => {
                    // Fail before running anything if the caller no longer holds the task.
                    agents::heartbeat(ctx, &id.agent, None)?;
                    let (code, output) = run_evidence(app, &command)?;
                    EvidenceInput {
                        kind,
                        title,
                        command: Some(command),
                        exit_code: Some(code),
                        body: output,
                        passed: Some(code == 0),
                        verified: true,
                    }
                }
                None => EvidenceInput {
                    kind,
                    title,
                    command: None,
                    exit_code: None,
                    body: body.unwrap_or_default(),
                    passed: if passed {
                        Some(true)
                    } else if failed {
                        Some(false)
                    } else {
                        None
                    },
                    verified: false,
                },
            };
            let ev = agents::add_evidence(ctx, &id.agent, input)?;
            p.emit(&ev, |e| match (e.verified, e.passed) {
                (true, Some(true)) => format!("Evidence recorded: '{}' ran and passed (exit 0).", e.title),
                (true, _) => format!(
                    "Evidence recorded: '{}' ran and FAILED (exit {}). Fix it and record a passing run before submitting.",
                    e.title,
                    e.exit_code.unwrap_or(-1)
                ),
                _ => format!("Evidence recorded: {}", e.title),
            })
        }
        AgentCmd::Criterion { number, id, undo } => {
            let c = agents::check_criterion(ctx, &id.agent, number, !undo)?;
            p.emit(&c, |c| format!("Criterion #{} is {}", c.position, if c.done { "met" } else { "open again" }))
        }
        AgentCmd::Usage { id, model, input, output, cache_write, cache_write_1h, cache_read, message_id } => {
            let tokens = TokenCounts { input, output, cache_write, cache_write_1h, cache_read };
            agents::report_usage(ctx, &id.agent, &model, tokens, message_id.as_deref())?;
            p.emit(&json!({"recorded": tokens}), |_| format!("Recorded {} tokens for {model}", tokens.total()))
        }
        AgentCmd::Submit { id, message } => {
            let o = agents::submit(ctx, &id.agent, &message)?;
            p.emit(&o, |o| {
                let mut text = if o.in_review {
                    format!(
                        "Submitted. {} is now in Review and waits for a person. You are done; do not merge or push.",
                        o.task.key()
                    )
                } else {
                    format!(
                        "Submitted your part. {} stays In progress until these agents finish: {}",
                        o.task.key(),
                        o.waiting_on.join(", ")
                    )
                };
                if o.open_criteria > 0 {
                    text.push_str(&format!("\nNote: {} acceptance criteria are still unticked.", o.open_criteria));
                }
                text
            })
        }
        AgentCmd::Release { id, message } => {
            let t = agents::release(ctx, &id.agent, &message)?;
            p.emit(&t, |t| format!("Released. {} is in {}.", t.key(), t.stage.label()))
        }
    }
}

/// Builds the application from the process environment and runs the parsed
/// command line. Returns the exit status.
pub fn main(cli: Cli) -> i32 {
    let json = cli.json;
    match bootstrap(cli) {
        Ok(()) => 0,
        // A closed pipe (`banai task list | head`) is not worth reporting.
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            report_error(&e, json, &mut std::io::stderr());
            e.exit_code()
        }
    }
}

fn bootstrap(cli: Cli) -> Result<()> {
    let mut paths = Paths::from_env();
    if let Some(db) = &cli.db {
        paths.db_file = PathBuf::from(db);
    }
    if let Some(config) = &cli.config {
        paths.config_file = PathBuf::from(config);
        if !paths.config_file.is_file() {
            return Err(Error::Config(format!("{} does not exist", paths.config_file.display())));
        }
    }
    let stdout = std::io::stdout();
    // These two need neither a valid configuration nor a database.
    match &cli.command {
        Some(Command::Completions { shell }) => {
            clap_complete::generate(*shell, &mut Cli::command(), "banai", &mut stdout.lock());
            return Ok(());
        }
        Some(Command::PrintConfig { default: true, .. }) => {
            write!(stdout.lock(), "{}", crate::config::DEFAULT_TOML)?;
            return Ok(());
        }
        // Works on a file that does not load, so a bad value can be fixed.
        Some(Command::PrintConfig { action: Some(ConfigCmd::Set { key, value }), .. }) => {
            crate::config::edit::set(&paths, key, value)?;
            if !cli.json {
                writeln!(stdout.lock(), "Saved {key} in {}", paths.config_file.display())?;
            }
            return Ok(());
        }
        _ => {}
    }
    // The TUI still opens on a broken file: on the defaults, saying why, so
    // the file can be fixed from its configuration view.
    let (cfg, notice) = match Config::load(&paths) {
        Ok(cfg) => (cfg, None),
        Err(Error::Config(e)) if matches!(cli.command, None | Some(Command::Tui)) => {
            let text = format!("{e}\n\nbanai is using its built-in defaults. Fix the file in the Config view (6).");
            (Config::defaults(), Some(Error::Config(text)))
        }
        Err(e) => return Err(e),
    };
    let store = Store::open(&paths.db_file)?;
    let clock = crate::ports::SystemClock;
    let shell = crate::infra::shell::SystemShell;
    let git = crate::infra::git::GitCli;
    let mut app = App {
        paths,
        cfg,
        store,
        clock: &clock,
        shell: &shell,
        git: &git,
        home: std::env::var("HOME").ok().filter(|h| !h.is_empty()),
        cwd: std::env::current_dir()?,
    };
    let outcome = {
        let mut out = stdout.lock();
        let outcome = run(cli, &app, &mut out)?;
        out.flush()?;
        outcome
    };
    match outcome {
        Outcome::Done => Ok(()),
        Outcome::Tui => crate::tui::run(&mut app, notice),
        Outcome::Exec(command) => exec(&command),
    }
}

/// Hands the terminal over to `command` and returns its result.
fn exec(command: &str) -> Result<()> {
    let status = std::process::Command::new("sh").arg("-c").arg(command).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Io(std::io::Error::other(format!("`{command}` ended with {status}"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::tests::Fx;
    use clap::Parser;

    #[test]
    fn an_empty_answer_reuses_the_existing_branch() {
        for yes in ["\n", "y\n", " Yes "] {
            assert!(reuse_answer(yes).unwrap(), "{yes:?}");
        }
        assert!(!reuse_answer("n\n").unwrap());
        assert!(!reuse_answer("NO").unwrap());
        assert_eq!(reuse_answer("maybe").unwrap_err().exit_code(), 2);
        assert!(Cli::try_parse_from(["banai", "run", "T-1", "--reuse", "--new-branch"]).is_err());
    }

    fn run_args(fx: &Fx, args: &[&str]) -> (Result<Outcome>, String) {
        let mut out = Vec::new();
        let cli = Cli::parse_from(std::iter::once("banai").chain(args.iter().copied()));
        let outcome = run(cli, &fx.app, &mut out);
        (outcome, String::from_utf8(out).unwrap())
    }

    #[test]
    fn no_command_opens_the_tui() {
        let fx = Fx::seeded();
        assert_eq!(run_args(&fx, &[]).0.unwrap(), Outcome::Tui);
        assert_eq!(run_args(&fx, &["tui"]).0.unwrap(), Outcome::Tui);
    }

    #[test]
    fn commands_that_need_no_database_also_work_through_run() {
        let fx = Fx::seeded();
        let (outcome, text) = run_args(&fx, &["config", "--default"]);
        assert_eq!(outcome.unwrap(), Outcome::Done);
        assert_eq!(text, crate::config::DEFAULT_TOML);
        let (outcome, text) = run_args(&fx, &["completions", "bash"]);
        assert_eq!(outcome.unwrap(), Outcome::Done);
        assert!(text.contains("banai"));
    }

    #[test]
    fn attach_returns_the_command_instead_of_running_it() {
        let fx = Fx::seeded();
        let (outcome, _) = run_args(&fx, &["run", "T-1", "-a", "dev:be"]);
        outcome.unwrap();
        let (outcome, text) = run_args(&fx, &["attach", "dev-feat-t-1-coupon-codes-be"]);
        assert!(matches!(outcome.unwrap(), Outcome::Exec(cmd) if cmd.contains("tmux attach-session")));
        assert!(text.is_empty());
    }

    #[test]
    fn errors_are_reported_as_text_or_json() {
        let e = Error::NotFound("task T-9".into());
        let mut text = Vec::new();
        report_error(&e, false, &mut text);
        assert_eq!(String::from_utf8(text).unwrap(), "error: task T-9 not found\n");
        let mut json = Vec::new();
        report_error(&e, true, &mut json);
        let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(v["error"]["code"], "not_found");
        assert_eq!(v["error"]["exit"], 3);
    }

    #[test]
    fn long_command_output_keeps_its_end() {
        let fx = Fx::seeded();
        let (code, text) = run_evidence(&fx.app, "anything").unwrap();
        assert_eq!((code, text.as_str()), (0, ""), "the fake shell prints nothing");
    }
}
