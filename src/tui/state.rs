//! Everything the TUI knows and every reaction to a key. No terminal code:
//! `handle_key` changes state and may return an [`Effect`] for the terminal
//! loop to carry out, which keeps this module testable without a screen.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use super::action::Action;
use super::draw::fit;
use super::form::{Field, Form, FormEvent, TextInput};
use super::keymap::{seq_to_string, Key, Keymap, Lookup};
use super::live::{needs_you, tmux_key, Live, Term};
use super::transcript::{Kind, Transcript};
use crate::cli::{render, App};
use crate::config::edit::{self as config_edit, Setting};
use crate::config::icons::{IconSet, Icons};
use crate::config::theme::Theme;
use crate::config::{Config, State as Remembered};
use crate::domain::naming::short_name;
use crate::domain::project::{parse_meta, parse_worktrunk, worktrunk_label};
use crate::domain::task::format_id;
use crate::domain::AgentStatus;
use crate::domain::{
    AgentSpec, Dispatch, FeedbackAction, FeedbackTarget, NoteKind, Priority, Project, ProjectStack, Session, Stack,
    Stage, Task, TaskId, TaskType, UsageSummary,
};
use crate::error::{Error, Result};
use crate::infra::control::{self, Control};
use crate::infra::store::TaskFilter;
use crate::services::launch::tmux_session;
use crate::services::launch::StartRequest;
use crate::services::projects::{ProjectInput, ProjectPatch};
use crate::services::review::RepoDiff;
use crate::services::tasks::{TaskDetail, TaskInput, TaskPatch};
use crate::services::{files, human_actor, projects, review, rewrite, tasks, usage};

fn started_message(started: &[crate::services::launch::Launched]) -> String {
    format!("Started {}", started.iter().map(|l| l.session.name.as_str()).collect::<Vec<_>>().join(", "))
}

/// One line about a dispatch run, for a toast.
fn dispatch_summary(d: &Dispatch) -> String {
    let ok = d.targets.iter().filter(|t| t.ok).count();
    let mut text = format!("feedback #{} {}: {ok}/{} agents reached", d.id, d.status, d.targets.len());
    if let Some(e) = d.targets.iter().find(|t| !t.ok).and_then(|t| t.outcome.as_deref()) {
        text.push_str(&format!(" ({e})"));
    }
    text
}

macro_rules! str_enum_local {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn label(self) -> &'static str {
                match self { $($name::$variant => $label),+ }
            }

            pub fn index(self) -> usize {
                Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
            }

            pub fn step(self, by: isize) -> $name {
                let n = Self::ALL.len() as isize;
                Self::ALL[((self.index() as isize + by).rem_euclid(n)) as usize]
            }
        }
    };
}

str_enum_local! {
    View { Board => "Board", List => "List", Review => "Review", Agents => "Agents", Projects => "Projects", Config => "Config" }
}
str_enum_local! {
    Tab { Overview => "Overview", Agent => "Agent", Activity => "Activity", Logs => "Logs", Evidence => "Evidence", Notes => "Notes" }
}
str_enum_local! {
    Sort { Priority => "priority", Updated => "last updated", Id => "id", Progress => "progress" }
}
str_enum_local! {
    AgentSort {
        Activity => "activity", Seen => "last seen", Progress => "progress", Tokens => "tokens", Cost => "cost",
        Name => "session", Task => "task",
    }
}

/// Something on screen the mouse can point at, recorded while drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    View(View),
    Tab(Tab),
    /// A board column; the wheel scrolls it.
    Column(usize),
    /// A card: column and row.
    Card(usize, usize),
    /// A row of the current view's list or table.
    Row(usize),
    Criterion(usize),
    /// An agent in the task details sidebar, by position; a click attaches to it.
    Agent(usize),
    /// A footer hint.
    Action(Action),
    /// Anywhere inside a dialog.
    Dialog,
    /// A picker item, by position in the visible list.
    Item(usize),
    /// A form field, by index.
    Field(usize),
    /// One option of a choice field: field index and option index.
    Choice(usize, usize),
    /// A pane of the watch view or the live terminals, by position on screen.
    Pane(usize),
    /// A key cap or button: acts as if the key was pressed.
    Press(Key),
}

/// Something only the terminal loop can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Quit,
    /// Leave the UI, run this command with the terminal, come back.
    Attach(String),
    OpenLink(String),
    Copy(String),
    /// Edit this text in `$EDITOR`; the result goes to [`Ui::editor_done`].
    Editor(String),
    /// The configuration file changed: load it again and say this.
    Reload(String),
    /// Run the rewrite agent on the open new-task form; see [`Ui::rewrite_task`].
    Rewrite,
    /// Open the desktop file chooser; the files go to [`Ui::files_picked`].
    PickFiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormPurpose {
    NewTask,
    EditTask(TaskId),
    /// A new task that follows up on this one.
    FollowUp(TaskId),
    NewProject,
    EditProject(String),
    Start(TaskId),
    Feedback(TaskId),
    Block(TaskId),
    Criterion(TaskId),
    Note(TaskId),
    Search,
    AgentSearch,
    ConfigSearch,
    /// A search of the watched conversation.
    TranscriptSearch,
    /// One of the settings in `config::edit::SETTINGS`.
    Setting(String),
    /// A starting prompt template: a new one, or the named one.
    Template(Option<String>),
    /// A new rewrite template; an existing one is edited as the setting it is.
    RewriteTemplate,
    /// An agent runner: a new one, or the named one.
    Runner(Option<String>),
    /// A model's prices: a new model, or the named one.
    Price(Option<String>),
    /// The whole configuration file.
    ConfigFile,
    /// Resume these sessions, each with an optional extra prompt.
    Resume(TaskId, Vec<String>),
}

/// How the agents view groups its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentGroup {
    #[default]
    None,
    Task,
    Status,
}

impl AgentGroup {
    pub const ALL: [AgentGroup; 3] = [AgentGroup::None, AgentGroup::Task, AgentGroup::Status];

    pub fn label(self) -> &'static str {
        match self {
            AgentGroup::None => "no grouping",
            AgentGroup::Task => "task",
            AgentGroup::Status => "status",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickPurpose {
    Project,
    MoveTo(TaskId),
    Palette,
    /// The leader menu: actions by key, run by their own key or enter.
    Leader,
    /// The time range of the footer's usage total.
    UsageRange,
    Resume(TaskId),
    Attach,
    Stop,
    Sort,
    Filter,
    Icons,
    AgentFilter,
    AgentGroup,
    ConfigFilter,
    /// What to do with one agent: `watch:<name>`, `attach:<name>`, `stop:<name>`, `resume:<name>` or `task:<name>`.
    Reopen,
    /// A task's agents whose conversations to watch side by side; values are session names.
    Watch,
    /// The watched conversation's prompts, tool calls and summaries; values are entry indices.
    Outline,
    /// The entries that match the watched conversation's search.
    Matches,
    /// Kinds of entries the watched conversation shows.
    TranscriptFilter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickItem {
    pub label: String,
    pub detail: String,
    pub value: String,
}

impl PickItem {
    fn new(label: impl Into<String>, detail: impl Into<String>, value: impl Into<String>) -> PickItem {
        PickItem { label: label.into(), detail: detail.into(), value: value.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    pub title: String,
    pub purpose: PickPurpose,
    pub items: Vec<PickItem>,
    pub selected: usize,
    /// Present when typing narrows the list.
    pub filter: Option<TextInput>,
    /// Present when several items can be marked (space) and chosen together (enter).
    pub marks: Option<BTreeSet<String>>,
}

impl Picker {
    pub fn visible(&self) -> Vec<&PickItem> {
        let needle = self.filter.as_ref().map(|f| f.value().to_lowercase()).unwrap_or_default();
        self.items
            .iter()
            .filter(|i| {
                needle.is_empty()
                    || i.label.to_lowercase().contains(&needle)
                    || i.detail.to_lowercase().contains(&needle)
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmPurpose {
    Approve(TaskId),
    Archive(TaskId),
    Stop(String),
    StopAll(Vec<String>),
    ArchiveProject(String),
    RemoveRunner(String),
    RemovePrice(String),
    /// The rewrite template with this setting key.
    RemoveRewrite(String),
    /// The task branch already exists: y uses it, n starts on a new branch.
    Reuse(StartRequest),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    pub purpose: ConfirmPurpose,
    /// For approvals: also merge the branch locally.
    pub merge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextView {
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: usize,
    /// Colour lines like a patch.
    pub diff: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Form { purpose: FormPurpose, form: Form },
    Picker(Picker),
    Confirm(Confirm),
    Text(TextView),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    ticks: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub task: TaskId,
    pub tab: Tab,
    pub scroll: usize,
    /// Selected acceptance criterion on the overview tab.
    pub criterion: usize,
    /// Keep the log tab pinned to its newest line.
    pub follow: bool,
}

/// The task selected in the review queue: its record and what git says.
pub struct Preview {
    pub task: TaskId,
    pub detail: Option<TaskDetail>,
    pub diffs: Vec<RepoDiff>,
}

/// Key of the configuration view's row for the whole file.
pub const CONFIG_FILE_ROW: &str = "config.toml";

/// With "Rewrite task details" on, the title and five section fields give way to one
/// free-text field; their values are kept for when it is turned off again.
/// Also applies the project stack: a project form asks only for the paths its
/// stack needs, and a task form offers a stack only on full-stack projects.
/// Hidden values are kept.
fn sync_form(form: &mut Form, projects: &[Project]) {
    sync_rewrite(form);
    sync_attach(form);
    let task_form = form.fields.iter().any(|f| f.key == "project");
    let stack = if task_form {
        let name = form.get("project");
        projects.iter().find(|p| p.name == name).map_or(ProjectStack::FullStack, |p| p.stack)
    } else {
        form.get("stack").parse().unwrap_or(ProjectStack::FullStack)
    };
    use ProjectStack::*;
    for f in &mut form.fields {
        f.hidden = match (task_form, f.key.as_str()) {
            (true, "stack") => stack != FullStack,
            (false, "path") => stack != Standalone,
            (false, "backend") => !matches!(stack, Backend | FullStack),
            (false, "frontend") => !matches!(stack, Frontend | FullStack),
            _ => continue,
        };
    }
}

/// The new-task form's `files` and the start dialog's `files.<n>`.
pub(super) fn is_files(key: &str) -> bool {
    key == "files" || key.starts_with("files.")
}

/// The start dialog's file fields show only while "Attach files" is on; their text is kept.
fn sync_attach(form: &mut Form) {
    let on = form.get("attach") == "on";
    for f in form.fields.iter_mut().filter(|f| f.key.starts_with("files.")) {
        f.hidden = !on;
    }
}

fn sync_rewrite(form: &mut Form) {
    let on = form.get("rewrite") == "on";
    for f in &mut form.fields {
        match f.key.as_str() {
            "title" | "goal" | "description" | "constraints" | "dod" | "criteria" => f.hidden = on,
            "request" | "files" | "template" => f.hidden = !on,
            _ => {}
        }
    }
}

const REWRITE_HINT: &str =
    "ctrl-e opens your editor · {request} is the task as written · the answer must keep the six # sections";

fn template_hint() -> String {
    let vars: Vec<String> = crate::services::template::PROMPT_VARS.iter().map(|v| format!("{{{v}}}")).collect();
    format!("ctrl-e opens your editor · placeholders: {} · {{@dev-be}} names that agent as @session", vars.join(" "))
}

/// How far a task in review is checked: criteria met of total, evidence
/// attached and evidence that failed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Checks {
    pub met: usize,
    pub total: usize,
    pub evidence: usize,
    pub failed: usize,
}

/// What is on screen, loaded from the store.
#[derive(Default)]
pub struct Data {
    pub projects: Vec<Project>,
    /// Tasks after the project, stack and search filters.
    pub tasks: Vec<Task>,
    /// Open and finished task counts per project id.
    pub counts: BTreeMap<i64, (usize, usize)>,
    pub sessions: Vec<Session>,
    pub usage: BTreeMap<TaskId, UsageSummary>,
    /// Every task's usage within `ui.usages`, for the footer.
    pub usage_total: UsageSummary,
    /// Criteria and evidence counts of the tasks in review.
    pub checks: BTreeMap<TaskId, Checks>,
    pub detail: Option<TaskDetail>,
    /// Branch summary of the task selected in the review queue.
    pub preview: Option<Preview>,
}

/// How many ticks pass between checks of tmux and the transcripts.
const SYNC_EVERY: u64 = 10;
const TOAST_TICKS: u8 = 8;
/// How many ticks pass between readings of a watched conversation.
const WATCH_EVERY: u64 = 2;

pub struct Ui<'a> {
    pub app: &'a App<'a>,
    pub keymap: Keymap,
    pub theme: Theme,
    pub theme_name: String,
    pub icons: Icons,
    pub view: View,
    pub project: Option<i64>,
    pub search: String,
    pub stack: Option<Stack>,
    pub show_archived: bool,
    pub sort: Sort,
    /// Largest first: highest priority, newest, highest id, most progress.
    pub sort_desc: bool,
    pub column: usize,
    pub rows: [usize; 5],
    pub list_row: usize,
    pub review_row: usize,
    pub agent_row: usize,
    /// Agents view: text search, status and task filters, grouping, and the
    /// sessions marked for a side-by-side attach.
    pub agent_search: String,
    pub agent_status: Option<AgentStatus>,
    pub agent_task: Option<TaskId>,
    pub agent_group: AgentGroup,
    pub agent_sort: AgentSort,
    /// Largest first: live and recent, most progress, most tokens, z to a.
    pub agent_sort_desc: bool,
    pub agent_marks: BTreeSet<String>,
    /// Agents view style: only the agents that need you (`!` switches it).
    pub agent_needs: bool,
    /// Agents view: only working agents and those that need you (`v` switches it).
    pub agent_active: bool,
    /// Running agents whose screen shows a question or a permission prompt, read at each sync.
    pub needs_you: BTreeSet<String>,
    pub project_row: usize,
    pub config_row: usize,
    /// Configuration view: fuzzy search, and a filter that is a category
    /// name or `changed` (settings that differ from the default).
    pub config_search: String,
    pub config_filter: Option<String>,
    pub detail: Option<Detail>,
    /// An agent's conversation, watched read-only over the views; dialogs open on top of it.
    pub transcript: Option<Transcript>,
    /// Conversations watched side by side with `transcript`, the focused one,
    /// which is drawn at `watch_focus` among them.
    pub panes: Vec<Transcript>,
    pub watch_focus: usize,
    /// Only the focused conversation is drawn.
    pub watch_zoom: bool,
    /// The watch view fills the screen instead of a window.
    pub watch_full: bool,
    /// Running agents' terminals, drawn here like the watch view (and with
    /// its zoom and fullscreen); typing goes to the focused one.
    pub live: Option<Live>,
    /// Reads of the live terminals in a row that found nothing new; the
    /// longer they are quiet, the less often they are read.
    live_quiet: u32,
    /// tmux control-mode clients of the live terminals, by name: a terminal
    /// with one is read only when it writes; one without is polled.
    controls: BTreeMap<String, Control>,
    /// Opens a live terminal's control-mode connection, given its tmux
    /// session: `tmux -C`, or tmux as tests play it. An error leaves the
    /// terminal to polling.
    pub connect: Connect,
    /// The live terminals the watch view was switched to from (alt-W), to
    /// switch back to; empty when it was opened on its own.
    pub from_live: Vec<String>,
    pub dialog: Option<Dialog>,
    pub pending: Vec<Key>,
    pub toast: Option<Toast>,
    pub data: Data,
    /// Height of the scrolling area and its furthest offset, set while drawing.
    pub page: Cell<usize>,
    pub max_scroll: Cell<usize>,
    /// What the mouse can click, refilled on every draw. Later entries are on top.
    pub hits: RefCell<Vec<(Rect, Hit)>>,
    /// Text selected by dragging the mouse: anchor and current cell.
    pub selection: Option<(Position, Position)>,
    /// The selected text as drawn, filled in while drawing.
    pub selected_text: RefCell<String>,
    drag_from: Option<Position>,
    me: String,
    version: i64,
    ticks: u64,
}

/// Opens a control-mode connection to a tmux session.
pub type Connect = Box<dyn Fn(&str) -> std::io::Result<Control>>;

/// Whether an agent is starting or working (stale counts: it still holds its task).
fn agent_working(app: &App, name: &str) -> bool {
    let ctx = app.ctx();
    app.store.session(name).is_ok_and(|s| {
        matches!(s.status(ctx.now(), ctx.lease), AgentStatus::Starting | AgentStatus::Working | AgentStatus::Stale)
    })
}

fn clamp(index: &mut usize, len: usize) {
    *index = (*index).min(len.saturating_sub(1));
}

fn move_by(index: &mut usize, len: usize, by: isize) {
    let max = len.saturating_sub(1) as isize;
    *index = (*index as isize + by).clamp(0, max) as usize;
}

impl<'a> Ui<'a> {
    /// Builds the UI. `ask_icons` opens the first-run icon question.
    pub fn new(app: &'a App<'a>, icon_set: IconSet, ask_icons: bool) -> Result<Ui<'a>> {
        let remembered = Remembered::load(&app.paths.state_file());
        let theme_name =
            remembered.theme.filter(|t| app.cfg.themes.contains_key(t)).unwrap_or_else(|| app.cfg.ui.theme.clone());
        let mut ui = Ui {
            app,
            keymap: Keymap::new(&app.cfg.keys)?,
            theme: app.cfg.theme(&theme_name)?,
            theme_name,
            icons: Icons::new(icon_set, &app.cfg.icons)?,
            view: View::Board,
            project: None,
            search: String::new(),
            stack: None,
            show_archived: false,
            sort: Sort::Priority,
            sort_desc: true,
            column: 0,
            rows: [0; 5],
            list_row: 0,
            review_row: 0,
            agent_row: 0,
            agent_search: String::new(),
            agent_status: None,
            agent_task: None,
            agent_group: AgentGroup::None,
            agent_sort: AgentSort::Activity,
            agent_sort_desc: true,
            agent_marks: BTreeSet::new(),
            agent_needs: false,
            agent_active: false,
            needs_you: BTreeSet::new(),
            project_row: 0,
            config_row: 0,
            config_search: String::new(),
            config_filter: None,
            detail: None,
            transcript: None,
            panes: Vec::new(),
            watch_focus: 0,
            watch_zoom: false,
            watch_full: false,
            live: None,
            live_quiet: 0,
            controls: BTreeMap::new(),
            connect: Box::new(|session| Control::start(None, session)),
            from_live: Vec::new(),
            dialog: None,
            pending: Vec::new(),
            toast: None,
            data: Data::default(),
            page: Cell::new(10),
            max_scroll: Cell::new(0),
            hits: RefCell::new(Vec::new()),
            selection: None,
            selected_text: RefCell::new(String::new()),
            drag_from: None,
            me: human_actor(),
            version: 0,
            ticks: 0,
        };
        ui.sync();
        ui.reload();
        // Start on the first column that has something in it.
        ui.column = Stage::ALL.iter().position(|s| !ui.column_tasks(*s).is_empty()).unwrap_or(0);
        if ask_icons {
            ui.dialog = Some(Dialog::Picker(Picker {
                marks: None,
                title: "Which line shows three clear symbols?".to_string(),
                purpose: PickPurpose::Icons,
                items: [IconSet::Nerd, IconSet::Unicode, IconSet::Ascii]
                    .iter()
                    .map(|set| {
                        let icons = Icons::new(*set, &BTreeMap::new()).unwrap_or_else(|_| Icons::ascii());
                        let sample = ["branch", "agent", "done"].map(|n| icons.get(n).to_string()).join("  ");
                        PickItem::new(sample, set.as_str(), set.as_str())
                    })
                    .collect(),
                selected: 1,
                filter: None,
            }));
        }
        Ok(ui)
    }

    // ---- data ------------------------------------------------------------

    /// Reloads everything on screen from the store.
    pub fn reload(&mut self) {
        if let Err(e) = self.try_reload() {
            self.say_error(format!("Could not load: {e}"));
        }
    }

    fn try_reload(&mut self) -> Result<()> {
        let app = self.app;
        let ctx = app.ctx();
        let store = &app.store;
        // The selection follows its task when something else moves or reorders it.
        let selected = self.selected_task_id().filter(|_| matches!(self.view, View::Board | View::List));
        self.data.projects = store.projects(false)?;
        if self.project.is_some_and(|id| !self.data.projects.iter().any(|p| p.id == id)) {
            self.project = None;
        }
        let everything = store.tasks(&TaskFilter::default())?;
        self.data.counts.clear();
        for t in &everything {
            let c = self.data.counts.entry(t.project_id).or_default();
            if t.stage == Stage::Done {
                c.1 += 1;
            } else {
                c.0 += 1;
            }
        }
        self.data.tasks = store.tasks(&TaskFilter {
            project_id: self.project,
            stage: None,
            stack: self.stack,
            search: Some(self.search.trim().to_string()).filter(|s| !s.is_empty()),
            include_archived: self.show_archived,
        })?;
        self.data.sessions = store.sessions()?;
        self.data.checks.clear();
        for t in self.data.tasks.iter().filter(|t| t.stage == Stage::Review) {
            let criteria = store.criteria(t.id)?;
            let evidence = store.evidence(t.id)?;
            self.data.checks.insert(
                t.id,
                Checks {
                    met: criteria.iter().filter(|c| c.done).count(),
                    total: criteria.len(),
                    evidence: evidence.len(),
                    failed: evidence.iter().filter(|e| e.passed == Some(false)).count(),
                },
            );
        }
        self.data.usage = usage::by_task(&ctx, &app.cfg.pricing)?;
        let since = app.cfg.time.range_start(&app.cfg.ui.usages, ctx.now()).map_err(Error::Config)?;
        self.data.usage_total = usage::total_since(&ctx, &app.cfg.pricing, since)?;
        self.data.detail = match &self.detail {
            Some(d) => match tasks::detail(&ctx, d.task) {
                Ok(detail) => Some(detail),
                Err(Error::NotFound(_)) => None,
                Err(e) => return Err(e),
            },
            None => None,
        };
        if self.data.detail.is_none() {
            self.detail = None;
        }
        self.version = store.data_version()?;
        if let Some(id) = selected {
            self.select_task(id);
        }
        self.clamp_selection();
        self.data.preview = None;
        self.load_preview();
        Ok(())
    }

    fn clamp_selection(&mut self) {
        for (i, stage) in Stage::ALL.iter().enumerate() {
            let len = self.column_tasks(*stage).len();
            clamp(&mut self.rows[i], len);
        }
        let (list, review, agents, projects) =
            (self.list_tasks().len(), self.review_tasks().len(), self.agent_rows().len(), self.data.projects.len());
        clamp(&mut self.list_row, list);
        clamp(&mut self.review_row, review);
        clamp(&mut self.agent_row, agents);
        clamp(&mut self.project_row, projects);
        if let (Some(d), Some(data)) = (&mut self.detail, &self.data.detail) {
            clamp(&mut d.criterion, data.criteria.len());
        }
    }

    /// Asks git what the selected review task changes, once per selection.
    fn load_preview(&mut self) {
        let wanted =
            if self.view == View::Review { self.review_tasks().get(self.review_row).map(|t| t.id) } else { None };
        match wanted {
            None => self.data.preview = None,
            Some(id) if self.data.preview.as_ref().is_some_and(|p| p.task == id) => {}
            Some(id) => {
                let app = self.app;
                let ctx = app.ctx();
                let diffs = review::diff(&ctx, app.git, id).unwrap_or_default();
                self.data.preview = Some(Preview { task: id, detail: tasks::detail(&ctx, id).ok(), diffs });
            }
        }
    }

    /// Checks tmux and reads token usage of running agents.
    fn sync(&mut self) {
        let app = self.app;
        let ctx = app.ctx();
        let _ = app.launcher(&ctx).sync();
        let now = ctx.now();
        let all = app.store.sessions().unwrap_or_default();
        // Agents banai runs in tmux that may stop at a prompt: working ones, and submitted ones asked for more.
        let names: Vec<String> =
            all.iter().filter(|s| s.launched() && s.state.is_engaged()).map(|s| s.name.clone()).collect();
        self.needs_you = app
            .launcher(&ctx)
            .screens(&names)
            .map(|screens| {
                names
                    .iter()
                    .zip(screens)
                    .filter(|(_, s)| s.as_ref().is_some_and(|(l, _)| needs_you(l)))
                    .map(|(n, _)| n.clone())
                    .collect()
            })
            .unwrap_or_default();
        // Submitted agents too, while their task is open: they may be asked for more.
        let open = |id: TaskId| self.data.tasks.iter().any(|t| t.id == id && t.stage != Stage::Done);
        let mut busy: Vec<TaskId> = all
            .iter()
            .filter(|s| {
                s.is_live(now, ctx.lease) || (s.state == crate::domain::SessionState::Submitted && open(s.task_id))
            })
            .map(|s| s.task_id)
            .collect();
        busy.sort_unstable();
        busy.dedup();
        for id in busy {
            let _ = usage::collect(&ctx, &app.cfg, app.home.as_deref(), id);
        }
    }

    /// Called when no key arrived for one refresh interval.
    pub fn tick(&mut self) {
        self.ticks += 1;
        if let Some(t) = &mut self.toast {
            t.ticks = t.ticks.saturating_sub(1);
            if t.ticks == 0 {
                self.toast = None;
            }
        }
        // A live terminal covers the views: reading every agent's transcript
        // here would stall its typing, so that waits until it is left.
        if self.live.is_some() {
            return;
        }
        if self.ticks.is_multiple_of(WATCH_EVERY) {
            self.refresh_transcript();
        }
        let due = self.ticks.is_multiple_of(SYNC_EVERY);
        if due {
            self.sync();
        }
        let changed = self.app.store.data_version().map(|v| v != self.version).unwrap_or(true);
        if due || changed {
            self.reload();
        }
    }

    // ---- what the views show ---------------------------------------------

    fn sorted<'t>(&self, mut tasks: Vec<&'t Task>) -> Vec<&'t Task> {
        let key = |t: &Task| match self.sort {
            Sort::Priority => t.priority.weight(),
            Sort::Updated => t.updated_at.timestamp_micros(),
            Sort::Id => t.id,
            Sort::Progress => i64::from(t.progress),
        };
        // Ties keep id order whichever way the key runs.
        tasks.sort_by(|a, b| {
            let o = key(a).cmp(&key(b));
            if self.sort_desc { o.reverse() } else { o }.then(a.id.cmp(&b.id))
        });
        tasks
    }

    /// The task order as the views name it: "priority desc".
    pub fn sort_label(&self) -> String {
        format!("{} {}", self.sort.label(), if self.sort_desc { "desc" } else { "asc" })
    }

    pub fn column_tasks(&self, stage: Stage) -> Vec<&Task> {
        self.sorted(self.data.tasks.iter().filter(|t| t.stage == stage).collect())
    }

    pub fn list_tasks(&self) -> Vec<&Task> {
        self.sorted(self.data.tasks.iter().collect())
    }

    pub fn review_tasks(&self) -> Vec<&Task> {
        self.column_tasks(Stage::Review)
    }

    /// Sessions of the visible tasks after the agents view's search and
    /// filters, grouped, then live ones first, then the most recent.
    pub fn agent_rows(&self) -> Vec<&Session> {
        let ctx = self.app.ctx();
        let now = ctx.now();
        let q = self.agent_search.to_lowercase();
        let mut rows: Vec<&Session> = self
            .data
            .sessions
            .iter()
            .filter(|s| {
                let Some(task) = self.data.tasks.iter().find(|t| t.id == s.task_id) else { return false };
                let text = [&s.name, &task.key(), &task.title, &s.role, s.model.as_deref().unwrap_or("")];
                let status = s.status(now, ctx.lease);
                let needs = self.needs_you.contains(&s.name);
                let working = matches!(status, AgentStatus::Starting | AgentStatus::Working | AgentStatus::Stale);
                self.agent_status.is_none_or(|st| status == st)
                    && (!self.agent_needs || needs)
                    && (!self.agent_active || needs || working)
                    && self.agent_task.is_none_or(|id| s.task_id == id)
                    && (q.is_empty() || text.iter().any(|t| t.to_lowercase().contains(&q)))
            })
            .collect();
        let usage = |s: &Session| super::draw::session_usage(self.data.usage.get(&s.task_id), &s.name);
        rows.sort_by(|a, b| {
            let o = match self.agent_sort {
                AgentSort::Activity => {
                    (a.is_live(now, ctx.lease), a.last_seen()).cmp(&(b.is_live(now, ctx.lease), b.last_seen()))
                }
                AgentSort::Seen => a.last_seen().cmp(&b.last_seen()),
                AgentSort::Progress => a.progress.cmp(&b.progress),
                AgentSort::Tokens => usage(a).0.cmp(&usage(b).0),
                AgentSort::Cost => usage(a).1.unwrap_or(0.0).total_cmp(&usage(b).1.unwrap_or(0.0)),
                AgentSort::Name => a.name.cmp(&b.name),
                AgentSort::Task => a.task_id.cmp(&b.task_id),
            };
            let o = if self.agent_sort_desc { o.reverse() } else { o };
            self.agent_group_key(a).cmp(&self.agent_group_key(b)).then(o).then(a.id.cmp(&b.id))
        });
        rows
    }

    /// The agents view's order as it is named: "activity desc".
    pub fn agent_sort_label(&self) -> String {
        format!("{} {}", self.agent_sort.label(), if self.agent_sort_desc { "desc" } else { "asc" })
    }

    /// The label of the group a session falls in; empty without grouping.
    pub fn agent_group_key(&self, s: &Session) -> String {
        let ctx = self.app.ctx();
        match self.agent_group {
            AgentGroup::None => String::new(),
            AgentGroup::Task => format_id(s.task_id),
            AgentGroup::Status => s.status(ctx.now(), ctx.lease).as_str().to_string(),
        }
    }

    /// Whether the agents view shows less than everything.
    pub fn agent_filtered(&self) -> bool {
        !self.agent_search.is_empty()
            || self.agent_status.is_some()
            || self.agent_task.is_some()
            || self.agent_needs
            || self.agent_active
    }

    /// The agent selected in the Agent tab of the open task.
    fn tab_agent(&self) -> Option<String> {
        let d = self.detail.as_ref().filter(|d| d.tab == Tab::Agent)?;
        self.data.detail.as_ref()?.agents.get(d.scroll).map(|s| s.name.clone())
    }

    pub fn sessions_of(&self, id: TaskId) -> Vec<&Session> {
        self.data.sessions.iter().filter(|s| s.task_id == id).collect()
    }

    pub fn task(&self, id: TaskId) -> Option<&Task> {
        self.data
            .detail
            .as_ref()
            .map(|d| &d.task)
            .filter(|t| t.id == id)
            .or_else(|| self.data.tasks.iter().find(|t| t.id == id))
    }

    pub fn project_name(&self, id: i64) -> &str {
        self.data.projects.iter().find(|p| p.id == id).map(|p| p.name.as_str()).unwrap_or("?")
    }

    pub fn selected_task_id(&self) -> Option<TaskId> {
        if let Some(d) = &self.detail {
            return Some(d.task);
        }
        match self.view {
            View::Board => self.column_tasks(Stage::ALL[self.column]).get(self.rows[self.column]).map(|t| t.id),
            View::List => self.list_tasks().get(self.list_row).map(|t| t.id),
            View::Review => self.review_tasks().get(self.review_row).map(|t| t.id),
            View::Agents => self.agent_rows().get(self.agent_row).map(|s| s.task_id),
            View::Projects | View::Config => None,
        }
    }

    fn selected_task(&mut self) -> Option<Task> {
        let found = self.selected_task_id().and_then(|id| self.task(id).cloned());
        if found.is_none() {
            self.say("Select a task first");
        }
        found
    }

    fn selected_project(&self) -> Option<&Project> {
        self.data.projects.get(self.project_row)
    }

    // ---- messages --------------------------------------------------------

    pub fn say(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), error: false, ticks: TOAST_TICKS });
    }

    pub(crate) fn say_error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), error: true, ticks: TOAST_TICKS * 2 });
    }

    /// Reports a failed action: short messages as a toast, long ones (such as
    /// install instructions) in a window that stays until dismissed.
    pub(crate) fn fail(&mut self, e: Error) {
        let text = e.to_string();
        if text.chars().count() > 70 || text.contains('\n') || matches!(e, Error::MissingTool(_)) {
            self.dialog = Some(Dialog::Text(TextView {
                title: "That did not work".to_string(),
                lines: text.lines().map(str::to_string).collect(),
                scroll: 0,
                diff: false,
            }));
        } else {
            self.say_error(text);
        }
    }

    /// Runs a change; on success shows `done` and reloads.
    fn change<T>(&mut self, result: Result<T>, done: impl FnOnce(&T) -> String) -> bool {
        match result {
            Ok(v) => {
                self.say(done(&v));
                self.reload();
                true
            }
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    // ---- keys ------------------------------------------------------------

    /// Records a clickable region; called while drawing.
    pub fn hit(&self, area: Rect, hit: Hit) {
        if area.width > 0 && area.height > 0 {
            self.hits.borrow_mut().push((area, hit));
        }
    }

    /// The topmost region under a cell. With a dialog open only the dialog's
    /// regions count.
    pub fn hit_at(&self, x: u16, y: u16) -> Option<Hit> {
        let dialog = self.dialog.is_some();
        self.hits
            .borrow()
            .iter()
            .rev()
            .filter(|(_, h)| {
                !dialog || matches!(h, Hit::Dialog | Hit::Item(_) | Hit::Field(_) | Hit::Choice(..) | Hit::Press(_))
            })
            .find(|(r, _)| r.contains(Position::new(x, y)))
            .map(|(_, h)| *h)
    }

    /// Reacts to the mouse: click selects (a second click on the selected
    /// item opens it), the wheel scrolls, dragging selects text and copies it.
    pub fn handle_mouse(&mut self, m: MouseEvent) -> Option<Effect> {
        let at = Position::new(m.column, m.row);
        let effect = match m.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                self.selection = None;
                self.wheel(at, m.kind == MouseEventKind::ScrollDown)
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.selection = None;
                self.drag_from = Some(at);
                None
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(from) = self.drag_from {
                    self.selection = Some((from, at));
                }
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // A press and release without a drag is a click; a drag
                // selects text instead, so it never opens what it started on.
                let from = self.drag_from.take();
                if !self.selection.is_some_and(|(a, b)| a != b) {
                    self.selection = None;
                    return match from {
                        Some(from) => {
                            let effect = self.click(from);
                            self.clamp_selection();
                            self.load_preview();
                            effect
                        }
                        None => None,
                    };
                }
                let text = self.selected_text.borrow().clone();
                if self.selection.is_some_and(|(a, b)| a != b) && !text.trim().is_empty() {
                    let lines = text.lines().count();
                    self.say(if lines > 1 {
                        format!("Copied {lines} lines")
                    } else {
                        format!("Copied {} characters", text.chars().count())
                    });
                    return Some(Effect::Copy(text));
                }
                self.selection = None;
                None
            }
            _ => None,
        };
        self.clamp_selection();
        self.load_preview();
        effect
    }

    fn wheel(&mut self, at: Position, down: bool) -> Option<Effect> {
        let by: isize = if down { 3 } else { -3 };
        if let Some(dialog) = self.dialog.take() {
            let key = Key::plain(if down { KeyCode::Down } else { KeyCode::Up });
            if matches!(dialog, Dialog::Text(_)) {
                let mut effect = None;
                self.dialog = Some(dialog);
                for _ in 0..3 {
                    let d = self.dialog.take()?;
                    effect = self.dialog_key(d, key);
                }
                return effect;
            }
            return self.dialog_key(dialog, key);
        }
        // With the mouse fully on, the wheel acts on the pane under it: a live
        // terminal scrolls back through watch mode, a conversation scrolls.
        let full = self.app.cfg.ui.mouse == "on";
        if let (true, Some(Hit::Pane(n))) = (full, self.hit_at(at.x, at.y)) {
            self.focus_at(n);
            if self.live.is_some() && !down {
                self.live_to_watch();
            }
        }
        if self.live.is_some() {
            return None;
        }
        if let Some(t) = &mut self.transcript {
            t.move_by(if down { 3 } else { -3 });
            return None;
        }
        if let Some(d) = &mut self.detail {
            d.follow = false;
            move_by(&mut d.scroll, self.max_scroll.get() + 1, by);
            return None;
        }
        if let Some(Hit::Column(c) | Hit::Card(c, _)) = self.hit_at(at.x, at.y) {
            self.column = c;
        }
        self.move_selection(if down { Action::Down } else { Action::Up });
        None
    }

    fn click(&mut self, at: Position) -> Option<Effect> {
        let hit = self.hit_at(at.x, at.y);
        if self.dialog.is_some() {
            return self.dialog_click(hit);
        }
        if self.transcript.is_some() || self.live.is_some() {
            // Only its key caps take clicks (and its panes, with the mouse fully on); the views behind it do not.
            return match hit {
                Some(Hit::Press(key)) => self.handle_key(key),
                Some(Hit::Pane(n)) if self.app.cfg.ui.mouse == "on" => {
                    self.focus_at(n);
                    None
                }
                _ => None,
            };
        }
        self.pending.clear();
        match hit? {
            Hit::View(v) => {
                self.show(v);
                self.reload();
            }
            Hit::Tab(tab) => {
                if let Some(d) = &mut self.detail {
                    d.tab = tab;
                    d.scroll = 0;
                }
            }
            Hit::Column(c) => self.column = c,
            Hit::Card(c, r) => {
                let again = self.column == c && self.rows[c] == r;
                self.column = c;
                self.rows[c] = r;
                if again {
                    self.open();
                }
            }
            Hit::Row(r) if self.detail.is_some() => {
                // A card of the task's Agent tab: a click selects, a second one opens the agent.
                let again = self.detail.as_ref().is_some_and(|d| d.scroll == r);
                if let Some(d) = &mut self.detail {
                    d.scroll = r;
                }
                if again {
                    self.open();
                }
            }
            Hit::Row(r) => {
                let row = match self.view {
                    View::Board => return None,
                    View::List => &mut self.list_row,
                    View::Review => &mut self.review_row,
                    View::Agents => &mut self.agent_row,
                    View::Projects => &mut self.project_row,
                    View::Config => &mut self.config_row,
                };
                // A needs-you agent attaches on the first click.
                let again = *row == r || self.view == View::Agents && self.agent_needs;
                *row = r;
                if again {
                    self.open();
                }
            }
            Hit::Agent(i) => {
                let name = self.data.detail.as_ref().and_then(|d| d.agents.get(i)).map(|s| s.name.clone())?;
                self.open_agent(&name);
            }
            Hit::Criterion(i) => {
                let again = self.detail.as_ref().is_some_and(|d| d.criterion == i && d.tab == Tab::Overview);
                if let Some(d) = &mut self.detail {
                    d.criterion = i;
                }
                if again {
                    self.toggle_criterion();
                }
            }
            Hit::Action(a) => return self.act(a),
            Hit::Press(key) => return self.handle_key(key),
            Hit::Dialog | Hit::Item(_) | Hit::Field(_) | Hit::Choice(..) | Hit::Pane(_) => {}
        }
        None
    }

    fn dialog_click(&mut self, hit: Option<Hit>) -> Option<Effect> {
        let enter = Key::plain(KeyCode::Enter);
        match (hit, self.dialog.as_mut()) {
            (None, _) => {
                // A click outside the dialog closes it, like esc.
                let d = self.dialog.take()?;
                return self.dialog_key(d, Key::plain(KeyCode::Esc));
            }
            (Some(Hit::Press(key)), _) => {
                let d = self.dialog.take()?;
                return self.dialog_key(d, key);
            }
            (Some(Hit::Item(i)), Some(Dialog::Picker(p))) => {
                if p.selected == i {
                    let d = self.dialog.take()?;
                    return self.dialog_key(d, enter);
                }
                p.selected = i;
            }
            (Some(Hit::Field(i)), Some(Dialog::Form { form, .. })) => {
                form.focus = i;
                if form.focused().is_some_and(|f| is_files(&f.key)) {
                    return Some(Effect::PickFiles);
                }
            }
            (Some(Hit::Choice(i, n)), Some(Dialog::Form { form, .. })) => {
                form.focus = i;
                let picked = form.fields.get(i).and_then(|f| match &f.kind {
                    super::form::FieldKind::Choice { options, .. } => options.get(n).map(|(v, _)| v.clone()),
                    _ => None,
                });
                if let (Some(value), Some(key)) = (picked, form.fields.get(i).map(|f| f.key.clone())) {
                    form.set(&key, &value);
                    sync_form(form, &self.data.projects);
                }
            }
            _ => {}
        }
        None
    }

    pub fn handle_key(&mut self, key: Key) -> Option<Effect> {
        self.selection = None;
        let effect = match self.dialog.take() {
            Some(dialog) => self.dialog_key(dialog, key),
            None if self.live.is_some() => self.live_key(key),
            None if self.transcript.is_some() => self.transcript_key(key),
            None => {
                self.pending.push(key);
                match self.keymap.lookup(&self.pending) {
                    Lookup::Action(action) => {
                        self.pending.clear();
                        self.act(action)
                    }
                    Lookup::Pending => None,
                    Lookup::Unbound => {
                        self.pending.clear();
                        None
                    }
                }
            }
        };
        self.clamp_selection();
        self.load_preview();
        effect
    }

    /// Pasted text. A live terminal gets it as one paste, so a text of
    /// several lines is not sent line by line; elsewhere it is typed in.
    pub fn handle_paste(&mut self, text: &str) -> Option<Effect> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if let (None, Some(live)) = (&self.dialog, &self.live) {
            let name = live.terms.get(live.focus)?.name.clone();
            let app = self.app;
            if let Err(e) = app.launcher(&app.ctx()).paste(&name, &text) {
                self.fail(e);
            }
            self.poll_live();
            self.live_quiet = 0;
            return None;
        }
        let mut effect = None;
        for c in text.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                c => KeyCode::Char(c),
            };
            effect = self.handle_key(Key::plain(code));
        }
        effect
    }

    /// The keys typed so far of an unfinished sequence, for the status line.
    pub fn pending_text(&self) -> String {
        seq_to_string(&self.pending)
    }

    /// The action a key means inside a dialog. Sequences such as `g g` work
    /// here too.
    fn nav(&mut self, key: Key) -> Option<Action> {
        self.pending.push(key);
        match self.keymap.lookup(&self.pending) {
            Lookup::Action(a) => {
                self.pending.clear();
                Some(a)
            }
            Lookup::Pending => None,
            Lookup::Unbound => {
                self.pending.clear();
                None
            }
        }
    }

    fn scroll_amount(&self, action: Action) -> Option<isize> {
        let half = (self.page.get() / 2).max(1) as isize;
        match action {
            Action::Down => Some(1),
            Action::Up => Some(-1),
            Action::HalfDown => Some(half),
            Action::HalfUp => Some(-half),
            Action::Top => Some(isize::MIN / 2),
            Action::Bottom => Some(isize::MAX / 2),
            _ => None,
        }
    }

    /// Whether an action does something where the user is now. The leader
    /// menu lists only these; the keys themselves stay bound everywhere.
    pub fn available(&self, action: Action) -> bool {
        use Action::*;
        let (view, detail) = (self.view, self.detail.as_ref());
        let lists = detail.is_none();
        let agents = self.in_agents();
        let in_config = lists && view == View::Config;
        let in_projects = lists && view == View::Projects;
        // A task is selected in a task view or opened in its detail.
        let task =
            self.selected_task_id().filter(|_| !lists || matches!(view, View::Board | View::List | View::Review));
        let task_or_agent = task.is_some() || (agents && !self.agent_rows().is_empty());
        if self.live.is_some() {
            return matches!(action, ZoomPane | Fullscreen | Attach | WatchAgent)
                || action.group() == "General" && action != Leader;
        }
        if self.transcript.is_some() {
            return matches!(action, Search | Filter)
                || action == WatchAgent && !self.from_live.is_empty()
                || matches!(action.group(), "Transcript" | "General") && action != Leader;
        }
        match action {
            Leader => false,
            Tree | ToggleDetails | ToggleLive | ZoomPane | Fullscreen => false,
            PickProject => lists && matches!(view, View::Board | View::List | View::Review),
            Search | Filter => lists && view != View::Projects,
            Sort => lists && matches!(view, View::Board | View::List | View::Review | View::Agents),
            New => detail.map_or(view != View::Review && view != View::Agents, |d| d.tab == Tab::Notes),
            Edit => in_config || (in_projects && self.selected_project().is_some()) || task.is_some(),
            Archive => {
                (in_config
                    && (self.config_runner().is_some()
                        || self.config_price().is_some()
                        || self.config_rewrite().is_some()))
                    || (in_projects && self.selected_project().is_some())
                    || task.is_some()
            }
            OpenLink => task.and_then(|id| self.task(id)).is_some_and(|t| t.link.is_some()),
            NextTask | PrevTask | NextStageTask | PrevStageTask => detail.is_some(),
            ToggleCriterion => agents || detail.is_some_and(|d| d.tab == Tab::Overview),
            Resume | Attach | StopAgent | WatchAgent => task_or_agent,
            Approve | RequestChanges => task.and_then(|id| self.task(id)).is_some_and(|t| t.stage == Stage::Review),
            FollowUp | Duplicate | StageNext | StagePrev | MoveTo | ToggleBlock | AddCriterion | CopyId
            | CopyBranch | Terminal | StartAgents | FollowLog | Diff => task.is_some(),
            _ => true,
        }
    }

    /// The leader menu section of an action where the user is now, with its
    /// rank: this view's own commands first, then finding, then the global ones.
    pub fn menu_group(&self, action: Action) -> (u8, &'static str) {
        use Action::*;
        let view = if self.detail.is_none() { Some(self.view) } else { None };
        match action {
            ViewBoard | ViewReview | ViewAgents | ViewProjects | ViewConfig | ToggleView | NeedsYou | PickProject => {
                (4, "Go to")
            }
            Palette | Help | UsageRange | CycleTheme | Refresh | Quit => (5, "General"),
            Search | Filter | Sort => (3, "Find"),
            _ => match action.group() {
                "Transcript" if self.live.is_some() => (0, "Terminal"),
                "Transcript" => (0, "Conversation"),
                "Task" if view == Some(View::Projects) => (0, "Project"),
                "Task" if view == Some(View::Config) => (0, "Settings"),
                "Task" | "Agents" if view == Some(View::Agents) => (1, "Agent"),
                "Agents" => (1, "Agents"),
                "Review" => (2, "Review"),
                _ => (0, "Task"),
            },
        }
    }

    /// An action's short name in the leader menu: `copy-branch` reads
    /// "Copy branch", `view-board` "Board"; a few read as what they do here.
    pub fn menu_label(&self, action: Action) -> String {
        let here = match action {
            Action::ToggleCriterion if self.in_agents() => "Mark",
            Action::ToggleCriterion => "Tick criterion",
            Action::Archive if self.detail.is_none() && self.view == View::Config => "Remove",
            Action::New if self.detail.is_some() => "Note",
            _ => "",
        };
        if !here.is_empty() {
            return here.to_string();
        }
        let words = action.name().strip_prefix("view-").unwrap_or(action.name()).replace('-', " ");
        let mut chars = words.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    }

    /// What an action does where the user is now, for the leader menu.
    pub fn describe(&self, action: Action) -> String {
        use Action::*;
        let view = if self.detail.is_none() { Some(self.view) } else { None };
        let (runner, price) = if view == Some(View::Config) {
            (self.config_runner().is_some(), self.config_price().is_some())
        } else {
            (false, false)
        };
        let watching = self.transcript.is_some();
        let text = match (action, view) {
            (Attach, _) if self.live.is_some() => "Open the focused terminal in real tmux",
            (WatchAgent, _) if self.live.is_some() => "Watch mode: the conversations, to scroll back and search",
            (WatchAgent, _) if watching => "Back to the live terminals",
            (Search, _) if watching => "Search the conversation; n and N move between matches",
            (Filter, _) if watching => "Show only some kinds of entries, or only matches",
            (New, None) => "Add a note to the task",
            (New, Some(View::Projects)) => "New project",
            (New, Some(View::Config)) if runner => "New agent runner",
            (New, Some(View::Config)) if price => "Prices for another model",
            (New, Some(View::Config)) if self.config_group() == "rewrite" => "New rewrite template",
            (New, Some(View::Config)) => "New starting prompt template",
            (New, _) => "New task",
            (Edit, Some(View::Projects)) => "Edit the selected project",
            (Edit, Some(View::Config)) if runner => "Edit the selected runner",
            (Edit, Some(View::Config)) if price => "Edit the selected model's prices",
            (Edit, Some(View::Config)) => "Change the selected setting",
            (Edit, _) => "Edit the task",
            (Archive, Some(View::Projects)) => "Archive the selected project and hide its tasks",
            (Archive, Some(View::Config)) if runner => "Remove the selected runner",
            (Archive, Some(View::Config)) if self.config_rewrite().is_some() => "Remove the selected rewrite template",
            (Archive, Some(View::Config)) => "Remove the selected model's prices",
            (ToggleCriterion, Some(View::Agents)) => "Mark or unmark the agent",
            (ToggleCriterion, _) => "Tick or untick the selected criterion",
            (Search, Some(View::Agents)) => "Search agents by session, task, role or model",
            (Search, Some(View::Config)) => "Search settings",
            (Search, _) => "Search tasks by title, branch or id",
            (ToggleView, Some(View::Agents)) => "Only working agents and those that need you, or all agents again",
            (NeedsYou, Some(View::Agents)) => "Switch between all agents and the ones that need you",
            (Filter, Some(View::Agents)) => "Show agents by status or task",
            (Filter, Some(View::Config)) => "Show one category, or only changed settings",
            (Filter, _) => "Filter tasks by stack; show archived ones",
            (Sort, Some(View::Agents)) => "Sort and group agents",
            (Sort, _) => "Change the order of tasks",
            (Resume, Some(View::Agents)) => "Resume the selected agent, or continue its conversation",
            (Attach, Some(View::Agents)) => "Attach to the agent's terminal (marked agents side by side)",
            (StopAgent, Some(View::Agents)) => "Stop the selected agent",
            (WatchAgent, Some(View::Agents)) => "Watch the agent's conversation read-only (marked agents side by side)",
            (Resume, _) => "Resume the task's agents, or continue their conversations",
            (Attach, _) => "Attach to an agent's terminal",
            (StopAgent, _) => "Stop one of the task's agents, or all of them",
            (WatchAgent, _) => "Watch an agent's conversation read-only",
            (Help, _) => "Every key, in a window",
            _ => action.description(),
        };
        text.to_string()
    }

    pub fn act(&mut self, action: Action) -> Option<Effect> {
        use Action::*;
        if self.live.is_some() && action == WatchAgent {
            self.live_to_watch();
            return None;
        }
        if self.transcript.is_some() && action == WatchAgent && !self.from_live.is_empty() {
            self.watch_to_live();
            return None;
        }
        if self.live.is_some() && matches!(action, ZoomPane | Fullscreen | Attach) {
            return self.live_act(action);
        }
        if self.transcript.is_some()
            && matches!(action, Search | Filter | Tree | ToggleDetails | ToggleLive | ZoomPane | Fullscreen)
        {
            self.transcript_act(action);
            return None;
        }
        match action {
            // They act only on a watched conversation.
            Tree | ToggleDetails | ToggleLive | ZoomPane | Fullscreen => {}
            Quit => return Some(Effect::Quit),
            Back => return self.back(),
            Down | Up | Top | Bottom | HalfDown | HalfUp => self.move_selection(action),
            Left | Right => {
                let by = if action == Left { -1 } else { 1 };
                match &mut self.detail {
                    Some(d) => {
                        d.tab = d.tab.step(by);
                        d.scroll = 0;
                    }
                    None if self.view == View::Board => {
                        // Skip empty stages; stay put when nothing lies that way.
                        let mut i = self.column as isize + by;
                        while let Some(stage) = usize::try_from(i).ok().and_then(|i| Stage::ALL.get(i)) {
                            if !self.column_tasks(*stage).is_empty() {
                                self.column = stage.index();
                                break;
                            }
                            i += by;
                        }
                    }
                    None if self.view == View::Config => {
                        // Jump to the first row of the previous or next category.
                        let rows = self.config_rows();
                        let starts: Vec<usize> =
                            (0..rows.len()).filter(|&i| i == 0 || rows[i].group != rows[i - 1].group).collect();
                        let at = starts.iter().rposition(|&s| s <= self.config_row).unwrap_or(0) as isize;
                        self.config_row = starts[(at + by).clamp(0, starts.len() as isize - 1) as usize];
                    }
                    None => {}
                }
            }
            NextTab | PrevTab => {
                let by = if action == PrevTab { -1 } else { 1 };
                match &mut self.detail {
                    Some(d) => {
                        d.tab = d.tab.step(by);
                        d.scroll = 0;
                    }
                    None => {
                        // List shares the board's tab, so tabs step past it.
                        let from = if self.view == View::List { View::Board } else { self.view };
                        let to = from.step(by);
                        self.view = if to == View::List { to.step(by) } else { to };
                    }
                }
            }
            Open => self.open(),
            ViewBoard => self.show(View::Board),
            ViewReview => self.show(View::Review),
            ViewAgents => self.show(View::Agents),
            ViewProjects => self.show(View::Projects),
            ViewConfig => self.show(View::Config),
            ToggleView if self.in_agents() => {
                self.agent_active = !self.agent_active;
                self.agent_row = 0;
                self.say(if self.agent_active { "Working agents and those that need you" } else { "All agents" });
            }
            // From elsewhere it opens the needs-you list; in the agents view it switches.
            NeedsYou => {
                self.agent_needs = !(self.in_agents() && self.agent_needs);
                self.show(View::Agents);
                self.agent_row = 0;
            }
            ToggleView => self.show(if self.view == View::Board { View::List } else { View::Board }),
            PickProject => {
                let mut items = vec![PickItem::new("All projects", "", "")];
                items.extend(
                    self.data.projects.iter().map(|p| PickItem::new(&p.name, &p.description, p.id.to_string())),
                );
                let selected =
                    self.project.and_then(|id| self.data.projects.iter().position(|p| p.id == id)).map_or(0, |i| i + 1);
                self.pick("Project", PickPurpose::Project, items, selected, false);
            }
            Search if self.in_agents() => {
                let field = Field::text("q", "Search", &self.agent_search)
                    .hint("Matches session, task id or title, role or model. Empty clears it.");
                self.form(FormPurpose::AgentSearch, Form::new("Search agents", vec![field]));
            }
            Filter if self.in_agents() => {
                let mut items = vec![PickItem::new("Every agent", "", "all")];
                items.extend(
                    AgentStatus::ALL.iter().map(|s| PickItem::new(s.as_str(), "status", format!("s:{}", s.as_str()))),
                );
                let mut ids: Vec<TaskId> = self.data.sessions.iter().map(|s| s.task_id).collect();
                ids.sort_unstable();
                ids.dedup();
                for id in ids {
                    if let Some(t) = self.task(id) {
                        items.push(PickItem::new(format!("{} {}", t.key(), t.title), "task", format!("t:{id}")));
                    }
                }
                self.pick("Show agents", PickPurpose::AgentFilter, items, 0, false);
            }
            Sort if self.in_agents() => {
                let mut items: Vec<PickItem> = AgentGroup::ALL
                    .iter()
                    .map(|g| PickItem::new(format!("group: {}", g.label()), "", format!("g:{}", g.label())))
                    .collect();
                let at = AgentGroup::ALL.iter().position(|g| *g == self.agent_group).unwrap_or(0);
                // Every order both ways, its usual direction first.
                for s in AgentSort::ALL {
                    let (desc, asc) = match s {
                        AgentSort::Activity => ("live and recent first", "ended and quiet first"),
                        AgentSort::Seen => ("newest heartbeat first", "oldest heartbeat first"),
                        AgentSort::Progress => ("most done first", "least done first"),
                        AgentSort::Tokens => ("most tokens first", "fewest tokens first"),
                        AgentSort::Cost => ("most expensive first", "cheapest first"),
                        AgentSort::Name => ("z to a", "a to z"),
                        AgentSort::Task => ("highest task first", "T-1 first"),
                    };
                    let mut both = [(true, desc), (false, asc)];
                    if matches!(s, AgentSort::Name | AgentSort::Task) {
                        both.reverse();
                    }
                    for (is_desc, detail) in both {
                        let dir = if is_desc { "desc" } else { "asc" };
                        let label = format!("sort: {} {dir}", s.label());
                        items.push(PickItem::new(label, detail, format!("s:{}:{dir}", s.label())));
                    }
                }
                self.pick("Sort and group agents", PickPurpose::AgentGroup, items, at, false);
            }
            Search if self.view == View::Config => {
                let field = Field::text("q", "Search", &self.config_search)
                    .hint("Fuzzy: matches setting, value or description. Empty clears it.");
                self.form(FormPurpose::ConfigSearch, Form::new("Search settings", vec![field]));
            }
            Filter if self.view == View::Config => {
                let mut items = vec![
                    PickItem::new("Every setting", "", "all"),
                    PickItem::new("changed", "differs from the default", "changed"),
                ];
                items.extend(config_edit::GROUPS.iter().chain(&["file"]).map(|g| PickItem::new(*g, "category", *g)));
                let selected = items.iter().position(|i| Some(&i.value) == self.config_filter.as_ref()).unwrap_or(0);
                self.pick("Show settings", PickPurpose::ConfigFilter, items, selected, false);
            }
            Search => {
                let field = Field::text("q", "Search", &self.search)
                    .hint("Matches title, branch or id. Empty clears the search.");
                self.form(FormPurpose::Search, Form::new("Search tasks", vec![field]));
            }
            Filter => {
                let mut items = vec![PickItem::new("Every stack", "", "all")];
                items.extend(Stack::ALL.iter().map(|s| PickItem::new(s.as_str(), "", s.as_str())));
                let archived = if self.show_archived { "Hide archived tasks" } else { "Show archived tasks" };
                items.push(PickItem::new(archived, "", "archived"));
                let selected = self.stack.map_or(0, |s| Stack::ALL.iter().position(|x| *x == s).unwrap_or(0) + 1);
                self.pick("Filter", PickPurpose::Filter, items, selected, false);
            }
            Sort => {
                // Every order both ways, its usual direction first.
                let mut items = Vec::new();
                let mut at = 0;
                for s in self::Sort::ALL {
                    let (desc, asc) = match s {
                        self::Sort::Priority => ("urgent first", "low first"),
                        self::Sort::Updated => ("newest first", "oldest first"),
                        self::Sort::Id => ("highest first", "T-1 first"),
                        self::Sort::Progress => ("most done first", "least done first"),
                    };
                    let mut both = [(true, desc), (false, asc)];
                    if *s == self::Sort::Id {
                        both.reverse();
                    }
                    for (is_desc, detail) in both {
                        if *s == self.sort && is_desc == self.sort_desc {
                            at = items.len();
                        }
                        let dir = if is_desc { "desc" } else { "asc" };
                        items.push(PickItem::new(
                            format!("{} {dir}", s.label()),
                            detail,
                            format!("{}:{dir}", s.label()),
                        ));
                    }
                }
                self.pick("Sort tasks by", PickPurpose::Sort, items, at, false);
            }
            New => self.new_item(),
            Edit => self.edit_item(),
            FollowUp => self.follow_up(),
            Duplicate => self.duplicate(),
            StageNext | StagePrev => {
                if let Some(t) = self.selected_task() {
                    let to = if action == StageNext { t.stage.next() } else { t.stage.prev() };
                    match to {
                        Some(stage) => self.move_task(t.id, stage),
                        None => self.say(format!("{} is already in {}", t.key(), t.stage.label())),
                    }
                }
            }
            NextTask | PrevTask => self.step_task(action == NextTask),
            NextStageTask | PrevStageTask => self.step_stage(action == NextStageTask),
            MoveTo => {
                if let Some(t) = self.selected_task() {
                    let items = Stage::ALL.iter().map(|s| PickItem::new(s.label(), "", s.as_str())).collect();
                    self.pick(
                        &format!("Move {} to", t.key()),
                        PickPurpose::MoveTo(t.id),
                        items,
                        t.stage.index(),
                        false,
                    );
                }
            }
            ToggleBlock => {
                if let Some(t) = self.selected_task() {
                    if t.blocked {
                        let app = self.app;
                        let r = tasks::set_blocked(&app.ctx(), &self.me, t.id, None);
                        self.change(r, |t| format!("Unblocked {}", t.key()));
                    } else {
                        let field = Field::text("reason", "Reason", "").hint("What is it waiting for?");
                        self.form(FormPurpose::Block(t.id), Form::new(&format!("Block {}", t.key()), vec![field]));
                    }
                }
            }
            AddCriterion => {
                if let Some(t) = self.selected_task() {
                    let field = Field::text("text", "Criterion", "")
                        .hint("One checkable statement, e.g. \"Expired codes are refused\"");
                    self.form(
                        FormPurpose::Criterion(t.id),
                        Form::new(&format!("Acceptance criterion for {}", t.key()), vec![field]),
                    );
                }
            }
            ToggleCriterion if self.in_agents() => {
                let (picked, len) = {
                    let rows = self.agent_rows();
                    (rows.get(self.agent_row).map(|s| s.name.clone()), rows.len())
                };
                if let Some(name) = picked {
                    if !self.agent_marks.remove(&name) {
                        self.agent_marks.insert(name);
                    }
                    move_by(&mut self.agent_row, len, 1);
                }
            }
            ToggleCriterion => self.toggle_criterion(),
            CopyId => {
                if let Some(t) = self.selected_task() {
                    self.say(format!("Copied {}", t.key()));
                    return Some(Effect::Copy(t.key()));
                }
            }
            CopyBranch => {
                if let Some(t) = self.selected_task() {
                    self.say(format!("Copied {}", t.branch));
                    return Some(Effect::Copy(t.branch));
                }
            }
            Terminal => {
                let t = self.selected_task()?;
                self.terminals(&t);
            }
            OpenLink => {
                if let Some(t) = self.selected_task() {
                    match t.link {
                        Some(link) => return Some(Effect::OpenLink(link)),
                        None => self.say(format!("{} has no link", t.key())),
                    }
                }
            }
            Archive => {
                if let Some(model) = self.config_price() {
                    let lines = vec![
                        "Its prices are taken out of the config file.".to_string(),
                        "A built-in model goes back to its default prices instead.".to_string(),
                    ];
                    self.confirm(&format!("Remove the price of {model}?"), lines, ConfirmPurpose::RemovePrice(model));
                } else if let Some(key) = self.config_rewrite() {
                    let lines = vec![
                        "It is taken out of the config file.".to_string(),
                        "A built-in template goes back to its own text instead.".to_string(),
                    ];
                    self.confirm(&format!("Remove {key}?"), lines, ConfirmPurpose::RemoveRewrite(key));
                } else if self.view == View::Config && self.detail.is_none() {
                    if let Some(name) = self.config_runner() {
                        let lines = vec![
                            "It is taken out of the config file; agents it runs keep running.".to_string(),
                            "A built-in runner goes back to its defaults instead.".to_string(),
                        ];
                        self.confirm(&format!("Remove runner {name}?"), lines, ConfirmPurpose::RemoveRunner(name));
                    }
                } else if self.view == View::Projects && self.detail.is_none() {
                    if let Some(p) = self.selected_project().cloned() {
                        self.confirm(
                            &format!("Archive project {}?", p.name),
                            vec!["Its tasks are kept but hidden with it.".to_string()],
                            ConfirmPurpose::ArchiveProject(p.name),
                        );
                    }
                } else if let Some(t) = self.selected_task() {
                    let lines = vec![t.title.clone(), "Archived tasks are hidden, not deleted.".to_string()];
                    self.confirm(&format!("Archive {}?", t.key()), lines, ConfirmPurpose::Archive(t.id));
                }
            }
            StartAgents => {
                if let Some(t) = self.selected_task() {
                    let runner = self.default_runner(&t);
                    let rows: Vec<StartRow> = t
                        .stack
                        .agent_stacks()
                        .iter()
                        .map(|s| {
                            (
                                self.app.cfg.agent.default_role.clone(),
                                s.as_str().to_string(),
                                runner.clone(),
                                t.model.clone().unwrap_or_default(),
                                self.app.cfg.agent.default_prompt.clone(),
                                String::new(),
                                String::new(),
                            )
                        })
                        .collect();
                    let form = self.start_form(&t, &rows, START_HEAD, false);
                    self.form(FormPurpose::Start(t.id), form);
                }
            }
            Resume => {
                if let Some(t) = self.selected_task() {
                    let app = self.app;
                    // A task that cannot be claimed (e.g. Done) has nothing to resume work on.
                    let claimable = t.check_claimable().is_ok();
                    let open = if claimable { review::open_dispatch(&app.ctx(), t.id).ok().flatten() } else { None };
                    let resumable =
                        if claimable { app.launcher(&app.ctx()).resume_candidates(t.id) } else { Ok(Vec::new()) };
                    // The rest (submitted, or on a closed task) continue in their own conversation, unclaimed.
                    let past: Vec<String> = match &resumable {
                        Ok(list) => self
                            .sessions_of(t.id)
                            .into_iter()
                            .filter(|s| s.launched() && s.conversation.is_some() && !s.state.holds_claim())
                            .filter(|s| !list.iter().any(|r| r.name == s.name))
                            .map(|s| s.name.clone())
                            .collect(),
                        Err(_) => Vec::new(),
                    };
                    if self.in_agents() {
                        let name = self.agent_rows().get(self.agent_row).map(|s| s.name.clone())?;
                        return match &resumable {
                            Ok(list) if list.iter().any(|s| s.name == name) => {
                                self.picked(PickPurpose::Resume(t.id), &name)
                            }
                            _ if past.contains(&name) => self.reopen(&name),
                            _ => {
                                self.say(format!("{name} has no terminal banai can reach; nothing to resume"));
                                None
                            }
                        };
                    }
                    match resumable {
                        Ok(list) if list.is_empty() && open.is_none() && past.is_empty() => {
                            self.say(format!("{} has no agent to resume", t.key()))
                        }
                        Ok(list) => {
                            let mut items = Vec::new();
                            if let Some(d) = &open {
                                let who = d.targets.iter().filter(|x| !x.ok).count();
                                let label = format!("Saved review feedback #{} ({who} agents)", d.id);
                                items.push(PickItem::new(label, d.status.as_str(), format!("feedback:{}", d.id)));
                            }
                            if !list.is_empty() {
                                items.push(PickItem::new(format!("All {}", list.len()), "", "*"));
                            }
                            let live = app.launcher(&app.ctx()).attachable(t.id).unwrap_or_default();
                            items.extend(list.iter().map(|s| {
                                let detail = if live.iter().any(|l| l.name == s.name) {
                                    "running: attach, or type a prompt into it".to_string()
                                } else {
                                    s.note.clone().unwrap_or_default()
                                };
                                PickItem::new(&s.name, detail, &s.name)
                            }));
                            items.extend(past.iter().map(|n| {
                                PickItem::new(n, "continue its conversation (not claimed)", format!("reopen:{n}"))
                            }));
                            self.pick(
                                &format!("Resume agents of {}", t.key()),
                                PickPurpose::Resume(t.id),
                                items,
                                0,
                                false,
                            );
                        }
                        Err(e) => self.fail(e),
                    }
                }
            }
            Attach if self.in_agents() && !self.agent_marks.is_empty() => {
                // Marked agents, in the order the view shows them.
                let names: Vec<String> = self
                    .agent_rows()
                    .iter()
                    .filter(|s| self.agent_marks.contains(&s.name))
                    .map(|s| s.name.clone())
                    .collect();
                return self.attach_many(&names, &self.app.cfg.ui.attach_view);
            }
            Attach => return self.session_action(PickPurpose::Attach, "Attach to"),
            StopAgent => return self.session_action(PickPurpose::Stop, "Stop"),
            WatchAgent => {
                let names: Vec<String> = if self.in_agents() && !self.agent_marks.is_empty() {
                    // Marked agents are already chosen: side by side, in the list's order.
                    let rows = self.agent_rows();
                    let marked = rows.iter().filter(|s| self.agent_marks.contains(&s.name) && s.conversation.is_some());
                    let names: Vec<String> = marked.map(|s| s.name.clone()).collect();
                    if names.is_empty() {
                        self.say("No marked agent has a conversation to watch");
                    }
                    self.watch_many(names);
                    return None;
                } else if self.in_agents() {
                    self.agent_rows().get(self.agent_row).map(|s| vec![s.name.clone()]).unwrap_or_default()
                } else {
                    let id = self.selected_task_id()?;
                    self.sessions_of(id).iter().filter(|s| s.conversation.is_some()).map(|s| s.name.clone()).collect()
                };
                match names.as_slice() {
                    [] => self.say("No agent conversation to watch"),
                    [one] => {
                        let one = one.clone();
                        self.watch(&one);
                    }
                    many => {
                        let items = many.iter().map(|n| PickItem::new(n, "", n)).collect();
                        self.pick("Watch side by side (read-only)", PickPurpose::Watch, items, 0, false);
                        // All of them by default; space leaves some out.
                        if let Some(Dialog::Picker(p)) = &mut self.dialog {
                            p.marks = Some(many.iter().cloned().collect());
                        }
                    }
                }
            }
            FollowLog => {
                if let Some(id) = self.selected_task_id() {
                    self.detail = Some(Detail { task: id, tab: Tab::Logs, scroll: 0, criterion: 0, follow: true });
                    self.reload();
                }
            }
            Approve => {
                if let Some(t) = self.selected_task() {
                    if t.stage != Stage::Review {
                        self.say(format!(
                            "{} is in {}; only tasks in Review can be approved",
                            t.key(),
                            t.stage.label()
                        ));
                    } else {
                        let open = self
                            .data
                            .detail
                            .as_ref()
                            .filter(|d| d.task.id == t.id)
                            .map(|d| d.criteria.iter().filter(|c| !c.done).count());
                        let mut lines = vec![t.title.clone()];
                        if let Some(n) = open.filter(|n| *n > 0) {
                            lines.push(format!("{n} acceptance criteria are still unticked."));
                        }
                        self.confirm(&format!("Approve {}?", t.key()), lines, ConfirmPurpose::Approve(t.id));
                    }
                }
            }
            RequestChanges => {
                if let Some(t) = self.selected_task() {
                    if t.stage != Stage::Review {
                        self.say(format!("{} is not in Review", t.key()));
                    } else {
                        let form = self.feedback_form(&t);
                        self.form(FormPurpose::Feedback(t.id), form);
                    }
                }
            }
            Diff => {
                if let Some(t) = self.selected_task() {
                    self.show_diff(&t);
                }
            }
            Palette => {
                let items = Action::ALL
                    .iter()
                    .filter(|a| !matches!(a, Palette))
                    .map(|a| PickItem::new(a.description(), self.keymap.keys_for(*a).join(", "), a.name()))
                    .collect();
                self.pick("Run a command", PickPurpose::Palette, items, 0, true);
            }
            Leader => {
                // Move keys are left out: they move through the menu itself.
                let mut actions: Vec<Action> =
                    Action::ALL.iter().copied().filter(|a| a.group() != "Move" && self.available(*a)).collect();
                actions.sort_by_key(|a| self.menu_group(*a).0);
                let items = actions
                    .into_iter()
                    .map(|a| PickItem::new(self.keymap.keys_for(a).join(", "), self.describe(a), a.name()))
                    .collect();
                let here = match (&self.transcript, &self.detail) {
                    _ if self.live.is_some() => "Terminal".to_string(),
                    (Some(_), _) => "Conversation".to_string(),
                    (None, Some(d)) => format!("{} · {}", format_id(d.task), d.tab.label()),
                    (None, None) => self.view.label().to_string(),
                };
                self.pick(&format!("Leader · {here}"), PickPurpose::Leader, items, 0, false);
            }
            UsageRange => {
                let current = self.app.cfg.ui.usages.clone();
                let mut items: Vec<PickItem> = USAGE_RANGES.iter().map(|(v, l)| PickItem::new(*l, "", *v)).collect();
                let at = items.iter().position(|i| i.value == current).unwrap_or_else(|| {
                    items.push(PickItem::new(range_label(&current), "custom", current.clone()));
                    items.len() - 1
                });
                items.push(PickItem::new("Custom…", "90m, 3d, 2w …", "custom"));
                self.pick("Token and cost total over", PickPurpose::UsageRange, items, at, false);
            }
            Help => self.show_help(),
            CycleTheme => {
                let names = self.app.cfg.theme_names();
                let at = names.iter().position(|n| *n == self.theme_name).unwrap_or(0);
                let next = names[(at + 1) % names.len()].clone();
                match self.app.cfg.theme(&next) {
                    Ok(theme) => {
                        self.theme = theme;
                        self.theme_name = next.clone();
                        self.remember(|r| r.theme = Some(next.clone()));
                        self.say(format!("Theme: {next}"));
                    }
                    Err(e) => self.fail(e),
                }
            }
            Refresh => {
                self.sync();
                self.reload();
                self.say("Refreshed");
            }
        }
        None
    }

    fn remember(&mut self, change: impl FnOnce(&mut Remembered)) {
        let path = self.app.paths.state_file();
        let mut state = Remembered::load(&path);
        change(&mut state);
        if let Err(e) = state.save(&path) {
            self.say_error(format!("Could not remember that: {e}"));
        }
    }

    fn show(&mut self, view: View) {
        self.view = view;
        self.detail = None;
        self.data.detail = None;
    }

    fn back(&mut self) -> Option<Effect> {
        if self.detail.is_some() {
            self.detail = None;
            self.data.detail = None;
        } else if self.in_agents() && (self.agent_filtered() || !self.agent_marks.is_empty()) {
            self.agent_search.clear();
            self.agent_status = None;
            self.agent_task = None;
            self.agent_needs = false;
            self.agent_active = false;
            self.agent_marks.clear();
            self.say("Agent filters and marks cleared");
        } else if self.view == View::Config && self.config_filtered() {
            self.config_search.clear();
            self.config_filter = None;
            self.config_row = 0;
            self.say("Filters cleared");
        } else if !self.search.is_empty() || self.stack.is_some() || self.show_archived {
            self.search.clear();
            self.stack = None;
            self.show_archived = false;
            self.reload();
            self.say("Filters cleared");
        } else if self.view != View::Board {
            self.show(View::Board);
            self.reload();
        } else {
            return Some(Effect::Quit);
        }
        None
    }

    fn move_selection(&mut self, action: Action) {
        let Some(by) = self.scroll_amount(action) else { return };
        if let Some(d) = &mut self.detail {
            let criteria = self.data.detail.as_ref().map_or(0, |x| x.criteria.len());
            if d.tab == Tab::Overview && criteria > 0 && matches!(action, Action::Down | Action::Up) {
                move_by(&mut d.criterion, criteria, by);
            } else {
                d.follow = false;
                move_by(&mut d.scroll, self.max_scroll.get() + 1, by);
            }
            return;
        }
        let len = match self.view {
            View::Board => self.column_tasks(Stage::ALL[self.column]).len(),
            View::List => self.list_tasks().len(),
            View::Review => self.review_tasks().len(),
            View::Agents => self.agent_rows().len(),
            View::Projects => self.data.projects.len(),
            View::Config => self.config_rows().len(),
        };
        let row = match self.view {
            View::Board => &mut self.rows[self.column],
            View::List => &mut self.list_row,
            View::Review => &mut self.review_row,
            View::Agents => &mut self.agent_row,
            View::Projects => &mut self.project_row,
            View::Config => &mut self.config_row,
        };
        move_by(row, len, by);
    }

    fn open(&mut self) {
        // In both agent lists enter opens the agent, not its task.
        let agent = if self.in_agents() {
            self.agent_rows().get(self.agent_row).map(|s| s.name.clone())
        } else {
            self.tab_agent()
        };
        if let Some(name) = agent {
            // An agent waiting on you is attached at once; any other asks what to open.
            if self.in_agents() && self.needs_you.contains(&name) {
                let _ = self.session_chosen(&PickPurpose::Attach, &name);
                return;
            }
            return self.open_agent(&name);
        }
        if self.detail.is_some() {
            return;
        }
        if self.view == View::Config {
            return self.edit_setting();
        }
        if self.view == View::Projects {
            if let Some(p) = self.selected_project() {
                self.project = Some(p.id);
                self.view = View::Board;
                self.reload();
            }
            return;
        }
        if let Some(id) = self.selected_task_id() {
            self.detail = Some(Detail { task: id, tab: Tab::Overview, scroll: 0, criterion: 0, follow: false });
            self.reload();
        }
    }

    /// The open task and its stage, when it is one the board shows.
    fn open_task_stage(&self) -> Option<(TaskId, Stage)> {
        let id = self.detail.as_ref()?.task;
        Some((id, self.data.tasks.iter().find(|t| t.id == id)?.stage))
    }

    /// Opens the next or previous task of the open task's stage, in board order.
    /// It stops at either end: it never leaves the stage.
    fn step_task(&mut self, forward: bool) {
        let Some((id, stage)) = self.open_task_stage() else { return };
        let column: Vec<TaskId> = self.column_tasks(stage).iter().map(|t| t.id).collect();
        let Some(at) = column.iter().position(|t| *t == id) else { return };
        let next = if forward { column.get(at + 1) } else { at.checked_sub(1).and_then(|i| column.get(i)) };
        match next {
            Some(&next) => self.switch_task(next),
            None => self.say(format!(
                "{} is the {} task in {}",
                format_id(id),
                if forward { "last" } else { "first" },
                stage.label()
            )),
        }
    }

    /// Opens the first task, in board order, of the nearest later or earlier
    /// stage that has one; empty stages are skipped.
    fn step_stage(&mut self, forward: bool) {
        let Some((_, stage)) = self.open_task_stage() else { return };
        let (before, after) = Stage::ALL.split_at(stage.index());
        let stages: Vec<Stage> = if forward { after[1..].to_vec() } else { before.iter().rev().copied().collect() };
        match stages.iter().find_map(|s| self.column_tasks(*s).first().map(|t| t.id)) {
            Some(next) => self.switch_task(next),
            None => {
                self.say(format!("No task in a stage {} {}", if forward { "after" } else { "before" }, stage.label()))
            }
        }
    }

    /// Shows another task in the details, on the same tab, and selects it on the board.
    fn switch_task(&mut self, id: TaskId) {
        let tab = self.detail.as_ref().map_or(Tab::Overview, |d| d.tab);
        self.detail = Some(Detail { task: id, tab, scroll: 0, criterion: 0, follow: false });
        self.select_task(id);
        self.reload();
    }

    /// Asks what to do with an agent of the open task; watching is the default.
    fn open_agent(&mut self, name: &str) {
        let Ok(s) = self.app.store.session(name) else { return };
        let mut items = vec![
            PickItem::new("Watch conversation", "no tokens", format!("watch:{name}")),
            PickItem::new("Attach", "its terminal", format!("attach:{name}")),
        ];
        if s.state.holds_claim() {
            items.push(PickItem::new("Stop agent", "it can be resumed", format!("stop:{name}")));
        } else if s.launched() && s.conversation.is_some() {
            items.push(PickItem::new("Resume conversation", "prompt it", format!("resume:{name}")));
        }
        if self.detail.is_none() {
            items.push(PickItem::new("Open task", format_id(s.task_id), format!("task:{name}")));
        }
        self.pick(&format!("Open {}", short_name(name)), PickPurpose::Reopen, items, 0, false);
    }

    fn move_task(&mut self, id: TaskId, stage: Stage) {
        let app = self.app;
        let r = tasks::move_to(&app.ctx(), &self.me, id, stage);
        if self.change(r, |t| format!("Moved {} to {}", t.key(), t.stage.label())) && self.detail.is_none() {
            // Follow the card to its new column.
            self.select_task(id);
        }
    }

    /// Puts the selection on a task, wherever the current view shows it.
    fn select_task(&mut self, id: TaskId) {
        let Some(stage) = self.data.tasks.iter().find(|t| t.id == id).map(|t| t.stage) else { return };
        if let Some(row) = self.column_tasks(stage).iter().position(|t| t.id == id) {
            if self.view == View::Board {
                self.column = stage.index();
            }
            self.rows[stage.index()] = row;
        }
        if let Some(row) = self.list_tasks().iter().position(|t| t.id == id) {
            self.list_row = row;
        }
    }

    fn toggle_criterion(&mut self) {
        let Some((id, position, done)) = self.detail.as_ref().zip(self.data.detail.as_ref()).and_then(|(d, data)| {
            data.criteria.get(d.criterion).filter(|_| d.tab == Tab::Overview).map(|c| (d.task, c.position, c.done))
        }) else {
            self.say("Open a task and select a criterion on the overview tab");
            return;
        };
        let app = self.app;
        let r = tasks::check_criterion(&app.ctx(), &self.me, id, position, !done);
        self.change(r, |c| format!("Criterion {} is {}", c.position, if c.done { "met" } else { "open again" }));
    }

    fn show_diff(&mut self, t: &Task) {
        let app = self.app;
        match review::diff(&app.ctx(), app.git, t.id) {
            Err(e) => self.fail(e),
            Ok(diffs) => {
                let mut lines: Vec<String> = render::diffs(&diffs).lines().map(str::to_string).collect();
                for d in diffs.iter().filter(|d| d.exists) {
                    lines.push(String::new());
                    match app.git.diff(Path::new(&d.repo), &d.base, &d.branch) {
                        Ok(patch) => lines.extend(patch.lines().map(|l| l.replace('\t', "    "))),
                        Err(e) => lines.push(format!("(no patch: {e})")),
                    }
                }
                let title = format!("{} · {}", t.key(), t.branch);
                self.dialog = Some(Dialog::Text(TextView { title, lines, scroll: 0, diff: true }));
            }
        }
    }

    fn show_help(&mut self) {
        let mut lines = Vec::new();
        let mut group = "";
        for a in Action::ALL {
            if a.group() != group {
                group = a.group();
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push(group.to_string());
            }
            lines.push(format!("  {:<18} {}", self.keymap.keys_for(*a).join(", "), a.description()));
        }
        lines.push(String::new());
        lines.push("Mouse".to_string());
        lines.push("  click             Select; click again to open or tick".to_string());
        lines.push("  wheel             Scroll the list, column or page under it".to_string());
        lines.push("  drag              Select text and copy it to the clipboard".to_string());
        lines.push("  shift-drag        Your terminal's own selection".to_string());
        lines.push(String::new());
        lines.push("Forms".to_string());
        lines.push("  tab, shift-tab     Next or previous field".to_string());
        lines.push("  enter, ctrl-s      Save".to_string());
        lines.push("  ctrl-e             Open a long text field in $EDITOR".to_string());
        lines.push("  esc                Cancel".to_string());
        lines.push(String::new());
        lines.push(format!("Keys, themes and icons are set in {}", self.app.paths.config_file.display()));
        self.dialog = Some(Dialog::Text(TextView { title: "Keys".to_string(), lines, scroll: 0, diff: false }));
    }

    // ---- opening dialogs -------------------------------------------------

    fn form(&mut self, purpose: FormPurpose, form: Form) {
        self.dialog = Some(Dialog::Form { purpose, form });
    }

    fn pick(&mut self, title: &str, purpose: PickPurpose, items: Vec<PickItem>, selected: usize, filter: bool) {
        self.dialog = Some(Dialog::Picker(Picker {
            title: title.to_string(),
            purpose,
            items,
            selected,
            filter: filter.then(TextInput::default),
            marks: None,
        }));
    }

    fn confirm(&mut self, title: &str, lines: Vec<String>, purpose: ConfirmPurpose) {
        self.dialog = Some(Dialog::Confirm(Confirm { title: title.to_string(), lines, purpose, merge: false }));
    }

    fn new_item(&mut self) {
        if let Some(d) = self.detail.as_ref().filter(|d| d.tab == Tab::Notes) {
            let field = Field::long("text", "Note", "").hint("ctrl-e opens your editor");
            let (id, title) = (d.task, format!("Note on {}", format_id(d.task)));
            self.form(FormPurpose::Note(id), Form::new(&title, vec![field]));
        } else if self.view == View::Projects && self.detail.is_none() {
            self.form(FormPurpose::NewProject, project_form("New project", None, self.app.shell.has("wt")));
        } else if self.view == View::Config && self.detail.is_none() && self.config_runner().is_some() {
            self.form(FormPurpose::Runner(None), self.runner_form(None));
        } else if self.config_price().is_some() {
            self.form(FormPurpose::Price(None), self.price_form(None));
        } else if self.view == View::Config && self.detail.is_none() && self.config_group() == "rewrite" {
            let cfg = &self.app.cfg;
            let fields = vec![
                Field::text("name", "Name", "").hint("Letters, digits, - and _"),
                Field::long("text", "Template", cfg.rewrite_template(&cfg.rewrite.template).unwrap_or_default())
                    .hint(REWRITE_HINT),
            ];
            self.form(FormPurpose::RewriteTemplate, Form::new("New rewrite template", fields));
        } else if self.view == View::Config && self.detail.is_none() {
            let cfg = &self.app.cfg;
            let start = cfg.prompt(&cfg.agent.default_prompt).unwrap_or_default();
            let fields = vec![
                Field::text("name", "Name", "").hint("Letters, digits, - and _"),
                Field::long("text", "Template", start).hint(&template_hint()),
            ];
            self.form(FormPurpose::Template(None), Form::new("New template", fields));
        } else if self.data.projects.is_empty() {
            self.say("Create a project first");
            self.form(FormPurpose::NewProject, project_form("New project", None, self.app.shell.has("wt")));
        } else {
            let project = self
                .selected_task_id()
                .and_then(|id| self.task(id).map(|t| t.project_id))
                .or(self.project)
                .map(|id| self.project_name(id).to_string())
                .unwrap_or_else(|| self.data.projects[0].name.clone());
            let form = self.task_form("New task", None, &project);
            self.form(FormPurpose::NewTask, form);
        }
    }

    fn edit_item(&mut self) {
        if let Some(name) = self.config_runner().filter(|_| self.view == View::Config && self.detail.is_none()) {
            self.form(FormPurpose::Runner(Some(name.clone())), self.runner_form(Some(&name)));
        } else if self.view == View::Config && self.detail.is_none() {
            self.edit_setting();
        } else if self.view == View::Projects && self.detail.is_none() {
            if let Some(p) = self.selected_project().cloned() {
                self.form(
                    FormPurpose::EditProject(p.name.clone()),
                    project_form(&format!("Edit {}", p.name), Some(&p), self.app.shell.has("wt")),
                );
            }
        } else if let Some(t) = self.selected_task() {
            let project = self.project_name(t.project_id).to_string();
            let form = self.task_form(&format!("Edit {}", t.key()), Some(&t), &project);
            self.form(FormPurpose::EditTask(t.id), form);
        }
    }

    /// The new-task form filled in from `t`. The branch stays empty so the
    /// new task gets its own.
    fn copy_form(&self, title: &str, t: &Task) -> Form {
        let mut form = self.task_form(title, None, self.project_name(t.project_id));
        for (key, value) in [
            ("title", t.title.as_str()),
            ("type", t.kind.as_str()),
            ("stack", t.stack.as_str()),
            ("priority", t.priority.as_str()),
            ("model", t.model.as_deref().unwrap_or("")),
            ("link", t.link.as_deref().unwrap_or("")),
            ("description", &t.description),
            ("goal", &t.goal),
            ("constraints", &t.constraints),
            ("dod", &t.definition_of_done),
        ] {
            form.set(key, value);
        }
        // The fields are already written out, so they are shown, not rewritten.
        form.set("rewrite", "off");
        sync_form(&mut form, &self.data.projects);
        form.focus = form.fields.iter().position(|f| f.key == "title").unwrap_or(0);
        form
    }

    fn follow_up(&mut self) {
        let Some(t) = self.selected_task() else { return };
        let mut form = self.copy_form(&format!("Follow-up to {}", t.key()), &t);
        form.set("title", &format!("Follow-up: {}", t.title));
        form.set("description", &format!("Follows up on {}: {}", t.key(), t.title));
        for key in ["goal", "constraints", "dod"] {
            form.set(key, "");
        }
        self.form(FormPurpose::FollowUp(t.id), form);
    }

    /// Copies the task's fields and criteria (unticked); agents, logs and
    /// history stay with the original.
    fn duplicate(&mut self) {
        let Some(t) = self.selected_task() else { return };
        let criteria = match self.app.store.criteria(t.id) {
            Ok(c) => c.into_iter().map(|c| c.text).collect::<Vec<_>>().join("\n"),
            Err(e) => return self.say_error(e.to_string()),
        };
        let mut form = self.copy_form(&format!("Duplicate {}", t.key()), &t);
        form.set("criteria", &criteria);
        self.form(FormPurpose::NewTask, form);
    }

    fn task_form(&self, title: &str, task: Option<&Task>, project: &str) -> Form {
        let mut names: Vec<&str> = self.data.projects.iter().map(|p| p.name.as_str()).collect();
        if !project.is_empty() && !names.contains(&project) {
            names.push(project);
        }
        let text = |f: fn(&Task) -> &str| task.map(f).unwrap_or("").to_string();
        let mut fields = Vec::new();
        if task.is_none() {
            let rw = &self.app.cfg.rewrite;
            let with = if rw.model.is_empty() { rw.runner.clone() } else { format!("{} ({})", rw.runner, rw.model) };
            fields.push(
                Field::pick("rewrite", "Rewrite task details", &["on", "off"], "on")
                    .hint("on: write the task in your own words; the agent writes the title and the five sections"),
            );
            fields.push(Field::long("request", "Task in your words", "").hint(&format!(
                "Write it naturally · enter rewrites it with {with} and creates the task · ctrl-e opens your editor"
            )));
            fields.push(Field::long("files", "Attach files", "").hint(FILES_HINT));
            let templates: Vec<&str> = rw.templates.keys().map(String::as_str).collect();
            fields.push(Field::pick("template", "Rewrite template", &templates, &rw.template).hint(
                "What the agent is asked · yours and the built-in ones; the config view's rewrite category edits them",
            ));
        }
        fields.extend([
            Field::pick("project", "Project", &names, project),
            Field::text("title", "Title", &text(|t| &t.title)),
            Field::pick(
                "type",
                "Type",
                &TaskType::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
                task.map_or("feature", |t| t.kind.as_str()),
            ),
            Field::pick(
                "stack",
                "Stack",
                &Stack::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
                task.map_or("backend", |t| t.stack.as_str()),
            )
            .hint("full-stack tasks get one agent per side, on the same branch name"),
            Field::pick(
                "priority",
                "Priority",
                &Priority::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
                task.map_or("normal", |t| t.priority.as_str()),
            ),
        ]);
        if task.is_none() {
            fields.push(
                Field::pick("stage", "Start in", &["backlog", "ready"], "backlog")
                    .hint("Agents only pick up tasks that are Ready"),
            );
        }
        fields.push(
            Field::text("model", "AI model", task.and_then(|t| t.model.as_deref()).unwrap_or(""))
                .hint("Optional. Preferred model for agents on this task"),
        );
        fields.push(
            Field::text("link", "Link", task.and_then(|t| t.link.as_deref()).unwrap_or(""))
                .hint("Optional URL of the ticket or document"),
        );
        if !task.is_some_and(|t| t.branch_locked) {
            fields.push(
                Field::text("branch", "Branch", &text(|t| &t.branch)).hint("Leave empty for <type>/t-<id>-<title>"),
            );
        }
        let long = "ctrl-e opens your editor";
        fields.push(Field::long("goal", "Goal", &text(|t| &t.goal)).hint(long));
        fields.push(Field::long("description", "Description", &text(|t| &t.description)).hint(long));
        fields.push(Field::long("constraints", "Constraints", &text(|t| &t.constraints)).hint(long));
        fields.push(Field::long("dod", "Definition of done", &text(|t| &t.definition_of_done)).hint(long));
        let criteria = task
            .and_then(|t| self.app.store.criteria(t.id).ok())
            .map(|c| c.into_iter().map(|c| c.text).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        fields.push(
            Field::long("criteria", "Acceptance criteria", &criteria).hint("One per line; ctrl-e opens your editor"),
        );
        let mut form = Form::new(title, fields);
        form.focus = 1;
        form.button = Some("Save".to_string());
        sync_form(&mut form, &self.data.projects);
        form
    }

    /// The runner a new agent row starts with: the task's while it is still
    /// configured, else the default.
    fn default_runner(&self, task: &Task) -> String {
        let cfg = &self.app.cfg;
        task.runner.clone().filter(|r| cfg.runners.contains_key(r)).unwrap_or_else(|| cfg.agent.default_runner.clone())
    }

    /// Builds the start dialog: one row of fields per agent.
    fn start_form(&self, task: &Task, rows: &[StartRow], focus: usize, attach: bool) -> Form {
        let cfg = &self.app.cfg;
        // Every configured runner is offered; one missing from PATH says so.
        let runners: Vec<(String, String)> = cfg
            .runners
            .iter()
            .map(|(name, r)| {
                let label = if self.app.shell.has(&r.bin) { name.clone() } else { format!("{name} (not installed)") };
                (name.clone(), label)
            })
            .collect();
        let prompts: Vec<&str> = cfg.prompts.keys().map(String::as_str).collect();
        let sides: Vec<&str> = task.stack.agent_stacks().iter().map(|s| s.as_str()).collect();
        // A standalone project has one repository: its agents pick no side and their names carry none.
        let standalone =
            self.data.projects.iter().any(|p| p.id == task.project_id && p.stack == ProjectStack::Standalone);
        let mut fields = vec![Field::pick("attach", "Attach files", &["off", "on"], if attach { "on" } else { "off" })
            .hint("on: each agent gets a files column; its first prompt lists them, whatever the prompt")];
        debug_assert_eq!(fields.len(), START_HEAD);
        for (i, (role, side, runner, model, prompt, extra, files)) in rows.iter().enumerate() {
            let n = i + 1;
            // The runner's configured models; the task's model stays offered even when it is not listed.
            let mut models = vec![(String::new(), "default".to_string())];
            let known = cfg.runners.get(runner).map(|r| r.models.clone()).unwrap_or_default();
            let extra_model = (!model.is_empty() && !known.contains(model)).then(|| model.clone());
            models.extend(known.into_iter().chain(extra_model).map(|m| (m.clone(), m)));
            fields.push(
                Field::text(&format!("role.{i}"), &format!("Agent {n} role"), role)
                    .hint("Names the session <role>-<branch>-<side>. ctrl-a adds an agent, ctrl-x removes this one"),
            );
            let mut side = Field::pick(&format!("side.{i}"), &format!("Agent {n} side"), &sides, side)
                .hint("be works in the backend repository, fe in the frontend one");
            side.hidden = standalone;
            fields.push(side);
            fields.push(
                Field::choice(&format!("runner.{i}"), &format!("Agent {n} runner"), runners.clone(), runner)
                    .hint("The agent program this agent runs. h/l changes it; the config view (6) adds runners"),
            );
            fields.push(
                Field::choice(&format!("model.{i}"), &format!("Agent {n} model"), models, model)
                    .hint("default: the runner's own. Add models to the runner in the config view (6)"),
            );
            fields.push(Field::pick(&format!("prompt.{i}"), &format!("Agent {n} prompt"), &prompts, prompt).hint(
                "The first message this agent gets: a template from templates/ or [prompts]. `banai prompts` lists them",
            ));
            fields.push(Field::long(&format!("extra.{i}"), &format!("Agent {n} extra prompt"), extra).hint(EXTRA_HINT));
            fields.push(Field::long(&format!("files.{i}"), &format!("Agent {n} files"), files).hint(FILES_HINT));
        }
        let mut form = Form::new(&format!("Start agents on {}", task.key()), fields);
        sync_attach(&mut form);
        form.focus = focus.min(form.fields.len().saturating_sub(1));
        form.footer = "enter start · ctrl-a add agent · ctrl-x remove · esc cancel".to_string();
        form.subtitle = Some((task.title.clone(), format!("{} · {}", task.key(), task.stack.as_str())));
        form.button = Some(format!("Start {} agent{}", rows.len(), if rows.len() == 1 { "" } else { "s" }));
        form.branch = Some(task.branch.clone());
        form
    }

    /// The request-changes dialog: feedback, where the task goes, and which
    /// agents act on it (each earlier session, and optionally a new one).
    fn feedback_form(&self, task: &Task) -> Form {
        let stages = [Stage::InProgress, Stage::Ready, Stage::Backlog]
            .iter()
            .map(|s| (s.as_str().to_string(), s.label().to_string()))
            .collect();
        let mut fields = vec![
            Field::long("feedback", "Feedback", "")
                .hint("What needs to change? Every agent that works on it next gets this. ctrl-e opens your editor."),
            Field::choice("stage", "Send to", stages, Stage::InProgress.as_str())
                .hint("In progress starts the chosen agents now; Ready and Backlog only save the choice"),
        ];
        let now = self.app.ctx().now();
        let mut seen = BTreeSet::new();
        for s in self.sessions_of(task.id).into_iter().filter(|s| seen.insert(s.name.clone())) {
            let options = vec![
                ("skip".to_string(), "leave it".to_string()),
                ("resume".to_string(), "resume with feedback".to_string()),
                ("restart".to_string(), "restart fresh".to_string()),
            ];
            // The short name keeps the label column narrow enough for the choices to sit beside it.
            let label = format!("{} ({})", s.short(), s.status(now, self.app.ctx().lease));
            fields.push(Field::choice(&format!("agent.{}", s.name), &label, options, "skip").hint(&format!(
                "{}: resume keeps its conversation (typed into its terminal if open); restart ends it and starts over",
                s.name
            )));
        }
        let role = &self.app.cfg.agent.default_role;
        let mut new = vec![(String::new(), "none".to_string())];
        new.extend(task.stack.agent_stacks().iter().map(|s| (format!("{role}:{s}"), format!("{role} on {s}"))));
        fields.push(
            Field::choice("new", "New agent", new, "")
                .hint("Starts a new agent with the default prompt and the feedback appended"),
        );
        let mut form = Form::new(&format!("Request changes on {}", task.key()), fields);
        form.subtitle = Some((task.title.clone(), task.key()));
        form
    }

    /// The agents a filled-in request-changes dialog chose.
    fn feedback_targets(form: &Form) -> Result<Vec<FeedbackTarget>> {
        let mut out = Vec::new();
        for f in &form.fields {
            if let Some(name) = f.key.strip_prefix("agent.") {
                let v = f.value();
                if v != "skip" {
                    out.push(FeedbackTarget::new(v.parse()?, name));
                }
            }
        }
        if let Some(spec) = form.opt("new") {
            out.push(FeedbackTarget::new(FeedbackAction::New, &spec));
        }
        Ok(out)
    }

    fn start_rows(form: &Form) -> Vec<StartRow> {
        (0..)
            .take_while(|i| form.fields.iter().any(|f| f.key == format!("role.{i}")))
            .map(|i| {
                let get = |k: &str| form.get(&format!("{k}.{i}"));
                (get("role"), get("side"), get("runner"), get("model"), get("prompt"), get("extra"), get("files"))
            })
            .collect()
    }

    /// Attach or stop: acts on the selected agent, or asks which one.
    fn session_action(&mut self, purpose: PickPurpose, verb: &str) -> Option<Effect> {
        let ctx = self.app.ctx();
        let candidates: Vec<String> = if let Some(name) = self.tab_agent() {
            vec![name]
        } else if self.view == View::Agents && self.detail.is_none() {
            self.agent_rows().get(self.agent_row).map(|s| vec![s.name.clone()]).unwrap_or_default()
        } else if purpose == PickPurpose::Attach {
            // Any agent with an open terminal, in any stage: a submitted agent's terminal stays open.
            let id = self.selected_task()?.id;
            match self.app.launcher(&ctx).attachable(id) {
                Ok(list) => list.into_iter().map(|s| s.name).collect(),
                Err(e) => {
                    self.fail(e);
                    return None;
                }
            }
        } else {
            let id = self.selected_task()?.id;
            // Running, working or stale: whatever still holds the task.
            self.sessions_of(id).iter().filter(|s| s.state.holds_claim()).map(|s| s.name.clone()).collect()
        };
        match candidates.as_slice() {
            [] => {
                self.say("No running agent here");
                None
            }
            [one] => self.session_chosen(&purpose, &one.clone()),
            many => {
                let mut items: Vec<PickItem> = many.iter().map(|n| PickItem::new(n, "", n)).collect();
                if purpose == PickPurpose::Attach {
                    items.insert(0, PickItem::new(format!("All {} side by side", many.len()), "split", "*"));
                } else {
                    items.insert(0, PickItem::new(format!("All {}", many.len()), "", "*"));
                }
                self.pick(&format!("{verb} which agent?"), purpose, items, 0, false);
                None
            }
        }
    }

    /// A shell per side of the task, in the folder where its branch is
    /// checked out, side by side in the live view. A side without a work
    /// tree is reported and left out.
    fn terminals(&mut self, task: &Task) {
        let app = self.app;
        let ctx = app.ctx();
        let launcher = app.launcher(&ctx);
        let mut names = Vec::new();
        let mut failed = None;
        for stack in task.stack.agent_stacks() {
            match review::workdir(&ctx, app.git, task.id, *stack)
                .and_then(|dir| launcher.shell_session(task, *stack, &dir))
            {
                Ok(name) => names.push(name),
                Err(e) => failed = Some(e),
            }
        }
        if let Some(e) = failed {
            self.fail(e);
        }
        if !names.is_empty() {
            self.open_live(names, &app.cfg.ui.shell_view);
        }
    }

    fn in_agents(&self) -> bool {
        self.view == View::Agents && self.detail.is_none()
    }

    /// Opens running agents' terminals side by side, drawn here.
    fn attach_many(&mut self, names: &[String], view: &str) -> Option<Effect> {
        let app = self.app;
        let ctx = app.ctx();
        let launcher = app.launcher(&ctx);
        if let Err(e) = names.iter().try_for_each(|n| launcher.attach_command(n).map(drop)) {
            self.fail(e);
            return None;
        }
        self.open_live(names.to_vec(), view);
        None
    }

    fn session_chosen(&mut self, purpose: &PickPurpose, name: &str) -> Option<Effect> {
        let app = self.app;
        if *purpose == PickPurpose::Attach && name == "*" {
            let id = self.selected_task_id()?;
            let names = match app.launcher(&app.ctx()).attachable(id) {
                Ok(list) => list.into_iter().map(|s| s.name).collect::<Vec<_>>(),
                Err(e) => {
                    self.fail(e);
                    return None;
                }
            };
            return self.attach_many(&names, &app.cfg.ui.attach_view);
        }
        if *purpose == PickPurpose::Attach {
            match app.launcher(&app.ctx()).attach_command(name) {
                Ok(_) => {
                    self.open_live(vec![name.to_string()], &app.cfg.ui.attach_view);
                    return None;
                }
                Err(e) => match app.store.session(name) {
                    // A past agent whose terminal is gone: watch it, or resume its conversation.
                    Ok(s) if s.launched() && s.conversation.is_some() => {
                        let mut items = vec![PickItem::new("Watch conversation", "no tokens", format!("watch:{name}"))];
                        if s.workdir.as_deref().is_none_or(|d| Path::new(d).is_dir()) {
                            items.push(PickItem::new("Resume conversation", "prompt it", format!("resume:{name}")));
                        } else {
                            items[0].detail = "its folder is gone".to_string();
                        }
                        self.pick(&format!("Open {}", short_name(name)), PickPurpose::Reopen, items, 0, false);
                    }
                    _ => self.fail(e),
                },
            }
        } else if name == "*" {
            let id = self.selected_task_id()?;
            let names: Vec<String> =
                self.sessions_of(id).iter().filter(|s| s.state.holds_claim()).map(|s| s.name.clone()).collect();
            let lines = vec!["Their sessions end; the work so far stays and they can be resumed.".to_string()];
            self.confirm(&format!("Stop all {} agents?", names.len()), lines, ConfirmPurpose::StopAll(names));
        } else {
            let lines = vec!["Its session ends; the work so far stays and it can be resumed.".to_string()];
            self.confirm(&format!("Stop {name}?"), lines, ConfirmPurpose::Stop(name.to_string()));
        }
        None
    }

    /// Keys in the watched conversation. Move keys move its cursor, left
    /// and right jump between the user's and the agent's turns, n and N
    /// between search matches; the menu, help and palette open over it.
    fn transcript_key(&mut self, key: Key) -> Option<Effect> {
        use Action::*;
        let t = self.transcript.as_mut()?;
        // shortcut: n and N are fixed here, not in [keys], since n and N are bound to new and follow-up elsewhere.
        if !key.ctrl && self.pending.is_empty() && !t.query.is_empty() {
            if let KeyCode::Char(c @ ('n' | 'N')) = key.code {
                if !t.next_match(c == 'n') {
                    self.say("No matches");
                }
                return None;
            }
        }
        let action = self.nav(key)?;
        let by = self.scroll_amount(action);
        let t = self.transcript.as_mut()?;
        match action {
            // Watch mode of live terminals: back to them.
            Back | Open | WatchAgent if !self.from_live.is_empty() => self.watch_to_live(),
            Back | Open => {
                self.transcript = None;
                self.panes.clear();
            }
            Left | Right => t.jump_turn(action == Right),
            Search | Filter | Tree | ToggleDetails | ToggleLive | ZoomPane | Fullscreen => self.transcript_act(action),
            NextTab | PrevTab => self.focus_pane(if action == NextTab { 1 } else { -1 }),
            a if a.group() == "General" => return self.act(a),
            _ => {
                if let Some(by) = by {
                    t.move_by(by);
                }
            }
        }
        None
    }

    fn transcript_act(&mut self, action: Action) {
        let Some(t) = self.transcript.as_mut() else { return };
        match action {
            Action::ZoomPane if self.panes.is_empty() => self.say("Only one conversation is open"),
            Action::ZoomPane => self.watch_zoom = !self.watch_zoom,
            Action::Fullscreen => self.watch_full = !self.watch_full,
            Action::ToggleLive => {
                t.live = !t.live;
                let live = t.live;
                if live {
                    self.refresh_transcript();
                }
                self.say(if live { "Live: new turns appear as the agent works" } else { "Live refresh off" });
            }
            Action::ToggleDetails => {
                let entry = t.entry();
                t.toggle_details();
                t.refit(entry);
                let shown = t.details();
                self.say(if shown { "Showing thinking and tool output" } else { "Hiding thinking and tool output" });
            }
            Action::Tree => {
                let here = t.entry().unwrap_or(0);
                let mut at = 0;
                let items: Vec<PickItem> = t
                    .outline()
                    .into_iter()
                    .enumerate()
                    .map(|(n, i)| {
                        if i <= here {
                            at = n;
                        }
                        let e = &t.entries[i];
                        let first = e.text.lines().next().unwrap_or_default();
                        let label = match e.kind {
                            Kind::Prompt => format!("❯ {first}"),
                            Kind::Summary => format!("  ● {first}"),
                            _ => format!("    ▸ {first}"),
                        };
                        PickItem::new(fit(&label, 100), "", i.to_string())
                    })
                    .collect();
                if items.is_empty() {
                    self.say("Nothing to outline yet");
                    return;
                }
                self.pick("Outline: prompts, tool calls, summaries", PickPurpose::Outline, items, at, false);
            }
            Action::Search => {
                let field = Field::text("q", "Search", &t.query).hint("Ignores case. Empty clears the search.");
                self.form(FormPurpose::TranscriptSearch, Form::new("Search the conversation", vec![field]));
            }
            Action::Filter => {
                let mut marks: BTreeSet<String> =
                    Kind::ALL.iter().filter(|k| !t.hidden.contains(k)).map(|k| k.label().to_string()).collect();
                if t.only_matches {
                    marks.insert("matches".into());
                }
                self.pick("Show in the conversation", PickPurpose::TranscriptFilter, self.filter_items(), 0, false);
                if let Some(Dialog::Picker(p)) = &mut self.dialog {
                    p.marks = Some(marks);
                }
            }
            _ => {}
        }
    }

    /// The conversation's filter: each kind, and matches only, marked when shown.
    fn filter_items(&self) -> Vec<PickItem> {
        let Some(t) = &self.transcript else { return Vec::new() };
        let mut items: Vec<PickItem> = Kind::ALL.iter().map(|k| PickItem::new(k.label(), "", k.label())).collect();
        let q = if t.query.is_empty() { "search first".to_string() } else { format!("“{}”", t.query) };
        items.push(PickItem::new("Only matches", q, "matches"));
        items
    }

    /// Searches the conversation: the cursor goes to the next match and
    /// the matches are listed to jump between.
    fn search_transcript(&mut self, query: &str) {
        let Some(t) = self.transcript.as_mut() else { return };
        t.query = query.to_string();
        if query.is_empty() {
            t.only_matches = false;
            return;
        }
        let found = t.found();
        if found.is_empty() {
            self.say(format!("No matches for “{query}”"));
            return;
        }
        t.next_match(true);
        let here = t.entry().unwrap_or(0);
        let at = found.iter().position(|&i| i == here).unwrap_or(0);
        let items = found
            .iter()
            .map(|&i| {
                let e = &t.entries[i];
                let needle = query.to_lowercase();
                let line = e.text.lines().find(|l| l.to_lowercase().contains(&needle)).unwrap_or_default().trim();
                PickItem::new(fit(line, 100), e.kind.label(), i.to_string())
            })
            .collect();
        let title = format!("{} matches for “{query}” · n, N in the conversation", found.len());
        self.pick(&title, PickPurpose::Matches, items, at, false);
    }

    /// An agent's conversation, read-only from its stored transcript.
    fn watch(&mut self, name: &str) {
        self.watch_many(vec![name.to_string()]);
    }

    /// Agents' conversations side by side, the first one focused. One that
    /// cannot be read is reported and left out.
    fn watch_many(&mut self, names: Vec<String>) {
        self.from_live.clear();
        let app = self.app;
        let mut open = Vec::new();
        let mut failed = None;
        for name in names {
            match usage::watch(&app.ctx(), &app.cfg, app.home.as_deref(), &name) {
                Ok((source, entries)) => {
                    let mut t = Transcript::new(name.clone(), entries);
                    t.source = Some(source);
                    // Live while the agent works; a submitted, released or stopped one is read as it is.
                    t.working = agent_working(app, &name);
                    t.live = t.working;
                    open.push(t);
                }
                Err(e) => failed = Some(e),
            }
        }
        if let Some(e) = failed {
            self.fail(e);
        }
        if open.is_empty() {
            return;
        }
        self.transcript = Some(open.remove(0));
        self.panes = open;
        (self.watch_focus, self.watch_zoom) = (0, false);
        self.watch_full = app.cfg.ui.watch_view == "fullscreen";
    }

    /// Moves the focus to the next or previous conversation side by side.
    fn focus_pane(&mut self, by: isize) {
        let Some(t) = self.transcript.take() else { return };
        self.panes.insert(self.watch_focus, t);
        self.watch_focus = (self.watch_focus as isize + by).rem_euclid(self.panes.len() as isize) as usize;
        self.transcript = Some(self.panes.remove(self.watch_focus));
    }

    /// Reads the watched conversation again, so a working agent's new turns
    /// appear. A failed read keeps what is shown.
    /// Live refresh stops by itself when the agent submits, gives the task
    /// back or is stopped, after reading its last words.
    fn refresh_transcript(&mut self) {
        let app = self.app;
        let mut ended = Vec::new();
        for t in self.transcript.iter_mut().chain(self.panes.iter_mut()).filter(|t| t.live) {
            let _ = t.read_more();
            let working = agent_working(app, &t.agent);
            if t.working && !working {
                t.live = false;
                ended.push(t.agent.clone());
            }
            t.working = working;
        }
        for agent in ended {
            self.say(format!("{agent} is no longer working: live refresh off"));
        }
    }

    /// Running agents' terminals in panes, fullscreen or boxed as `view`
    /// (a `ui.*_view` setting) says, the first one focused.
    pub(crate) fn open_live(&mut self, names: Vec<String>, view: &str) {
        self.transcript = None;
        self.panes.clear();
        self.controls.clear();
        for name in &names {
            // A client that cannot start leaves its terminal to polling.
            if let Ok(c) = (self.connect)(&tmux_session(name)) {
                self.controls.insert(name.clone(), c);
            }
        }
        self.live = Some(Live { terms: names.into_iter().map(Term::new).collect(), focus: 0 });
        (self.watch_zoom, self.watch_full) = (false, view == "fullscreen");
        self.poll_live();
    }

    /// Reads every live terminal's screen again, first giving each tmux
    /// window the size of the pane it is drawn in.
    pub fn poll_live(&mut self) {
        let app = self.app;
        let ctx = app.ctx();
        let launcher = app.launcher(&ctx);
        let Some(live) = &mut self.live else { return };
        let controls = &mut self.controls;
        for term in &mut live.terms {
            let size = term.size.get();
            if size != term.sized && size != (0, 0) && !term.gone {
                let _ = match controls.get_mut(&term.name) {
                    Some(c) => {
                        let line = format!("resize-window -t {} -x {} -y {}", c.target(), size.0, size.1);
                        c.command(&line).map_err(crate::error::Error::Io)
                    }
                    None => launcher.resize(&term.name, Some(size)),
                };
                term.sized = size;
            }
        }
        // Every polled pane in one tmux call; the others are read when they write.
        let polled: Vec<&mut Term> = live.terms.iter_mut().filter(|t| !controls.contains_key(&t.name)).collect();
        let names: Vec<String> = polled.iter().map(|t| t.name.clone()).collect();
        let Ok(screens) = launcher.screens(&names) else { return };
        let mut changed = false;
        for (term, screen) in polled.into_iter().zip(screens) {
            let (lines, cursor, gone) = match screen {
                Some((lines, cursor)) => (lines, cursor, false),
                None => (std::mem::take(&mut term.lines), None, true),
            };
            changed |= lines != term.lines || cursor != term.cursor || gone != term.gone;
            (term.lines, term.cursor, term.gone) = (lines, cursor, gone);
        }
        self.live_quiet = if changed { 0 } else { self.live_quiet.saturating_add(1) };
    }

    /// Takes what the control-mode clients read and asks for a new screen
    /// where a pane wrote since; cheap, so it runs often. True when a screen changed.
    pub fn pump_live(&mut self) -> bool {
        let Some(live) = &mut self.live else { return false };
        let mut changed = false;
        for term in &mut live.terms {
            let Some(c) = self.controls.get_mut(&term.name) else { continue };
            let (fresh, dirty, gone) = match c.state.lock() {
                Ok(mut s) => (s.fresh.take(), s.dirty, s.gone),
                Err(_) => continue,
            };
            if let Some((lines, cursor)) = fresh {
                changed |= lines != term.lines || cursor != term.cursor;
                (term.lines, term.cursor) = (lines, cursor);
            }
            if gone != term.gone {
                term.gone = gone;
                changed = true;
            }
            if dirty && !gone {
                let _ = c.capture();
            }
        }
        if changed {
            self.live_quiet = 0;
        }
        changed
    }

    /// How often control-mode terminals are looked at: every few
    /// milliseconds while typed into or writing, so a keystroke shows as in
    /// a native terminal (a write and a capture are two looks), less often once quiet.
    pub fn pump_every(&self) -> std::time::Duration {
        std::time::Duration::from_millis(if self.live_quiet >= 10 { 40 } else { 4 })
    }

    /// Every control-mode terminal has answered what it was asked and shown what it wrote.
    pub fn live_settled(&self) -> bool {
        self.controls.values().all(|c| c.state.lock().is_ok_and(|s| s.settled() || s.gone))
    }

    /// Whether any live terminal is read through control mode.
    pub fn live_controlled(&self) -> bool {
        !self.controls.is_empty()
    }

    /// How long until the live terminals are read again: a tenth of a
    /// second while they change or are typed into, a second once they
    /// have been quiet for a second.
    pub fn live_every(&self) -> std::time::Duration {
        std::time::Duration::from_millis(if self.live_quiet >= 10 { 1000 } else { 100 })
    }

    /// Watch mode: the live terminals' conversations in the watch view, to
    /// scroll back and search, the focused agent still focused. Shells have
    /// no conversation and are left out.
    fn live_to_watch(&mut self) {
        let Some(live) = &self.live else { return };
        let names: Vec<String> = live.terms.iter().map(|t| t.name.clone()).collect();
        let focused = names[live.focus].clone();
        let store = &self.app.store;
        let agents: Vec<String> =
            names.iter().filter(|n| store.session(n).is_ok_and(|s| s.conversation.is_some())).cloned().collect();
        if !agents.contains(&focused) {
            self.say("A shell has no conversation to watch");
            return;
        }
        let full = self.watch_full;
        self.close_live();
        self.watch_many(agents.clone());
        self.watch_full = full;
        for _ in 0..agents.iter().position(|n| *n == focused).unwrap_or(0) {
            self.focus_pane(1);
        }
        self.from_live = names;
    }

    /// Back from watch mode to the live terminals, on the agent watched last.
    fn watch_to_live(&mut self) {
        let focused = self.transcript.take().map(|t| t.agent);
        self.panes.clear();
        let names = std::mem::take(&mut self.from_live);
        let at = names.iter().position(|n| Some(n) == focused.as_ref()).unwrap_or(0);
        let view = if self.watch_full { "fullscreen" } else { "boxed" };
        self.open_live(names, view);
        if let Some(live) = &mut self.live {
            live.focus = at;
        }
    }

    /// Focuses the `n`th pane on screen, of the live terminals or the watch view.
    fn focus_at(&mut self, n: usize) {
        if let Some(live) = &mut self.live {
            live.focus = n.min(live.terms.len().saturating_sub(1));
        } else if self.transcript.is_some() && n <= self.panes.len() {
            self.focus_pane(n as isize - self.watch_focus as isize);
        }
    }

    /// Back from the live terminals; their windows get their own size back.
    fn close_live(&mut self) {
        let app = self.app;
        let ctx = app.ctx();
        let launcher = app.launcher(&ctx);
        for term in self.live.take().map(|l| l.terms).unwrap_or_default() {
            if !term.gone && term.sized != (0, 0) {
                let _ = launcher.resize(&term.name, None);
            }
        }
        // Dropping a client ends it.
        self.controls.clear();
        // Ticks skip loading while a terminal is open; catch up now.
        self.reload();
    }

    /// Keys in the live terminals: typing goes to the focused agent; alt
    /// with a key of the watch view acts on the view (alt-z zoom, alt-M
    /// fullscreen, alt-tab or alt-h/j/k/l focus, alt-, the menu); ctrl-q goes back.
    fn live_key(&mut self, key: Key) -> Option<Effect> {
        use Action::*;
        if key.ctrl && key.code == KeyCode::Char('q') {
            self.close_live();
            return None;
        }
        if key.alt {
            if let Lookup::Action(a) = self.keymap.lookup(&[Key { alt: false, ..key }]) {
                let by = match a {
                    NextTab | Right => Some(1),
                    PrevTab | Left => Some(-1),
                    Down => Some(2),
                    Up => Some(-2),
                    _ => None,
                };
                match a {
                    _ if by.is_some() => {
                        self.live.as_mut()?.move_focus(by.unwrap_or(0));
                        return None;
                    }
                    Back => {
                        self.close_live();
                        return None;
                    }
                    ZoomPane | Fullscreen | Attach => return self.live_act(a),
                    WatchAgent => {
                        self.live_to_watch();
                        return None;
                    }
                    Leader => return self.act(Leader),
                    a if a.group() == "General" => return self.act(a),
                    _ => {}
                }
            }
        }
        let live = self.live.as_mut()?;
        let name = live.terms.get(live.focus)?.name.clone();
        let (keys, literal) = tmux_key(key)?;
        // Through the control connection when there is one and the text needs no escaping.
        let over_control = self.controls.get_mut(&name).and_then(|c| {
            let keys = if literal { format!("-l {}", control::quote(&keys)?) } else { keys.clone() };
            let line = format!("send-keys -t {} {keys}", c.target());
            Some(c.command(&line))
        });
        let sent = match over_control {
            Some(result) => result.map_err(crate::error::Error::Io),
            None => {
                let app = self.app;
                app.launcher(&app.ctx()).send_keys(&name, &keys, literal)
            }
        };
        if let Err(e) = sent {
            self.fail(e);
        }
        // What was typed shows at once, not at the next poll, and reads stay quick for a while.
        self.poll_live();
        self.live_quiet = 0;
        None
    }

    fn live_act(&mut self, action: Action) -> Option<Effect> {
        let live = self.live.as_ref()?;
        match action {
            Action::ZoomPane if live.terms.len() < 2 => self.say("Only one terminal is open"),
            Action::ZoomPane => self.watch_zoom = !self.watch_zoom,
            Action::Fullscreen => self.watch_full = !self.watch_full,
            Action::Attach => {
                // A real terminal, for what drawing it here cannot show.
                let name = live.terms.get(live.focus)?.name.clone();
                self.close_live();
                let app = self.app;
                match app.launcher(&app.ctx()).attach_tmux(&name) {
                    Ok(command) => return Some(Effect::Attach(command)),
                    Err(e) => self.fail(e),
                }
            }
            _ => {}
        }
        None
    }

    /// Continues a past agent in its own conversation (it writes to the transcript).
    fn reopen(&mut self, name: &str) -> Option<Effect> {
        let app = self.app;
        match app.launcher(&app.ctx()).reopen(name) {
            Ok(_) => self.open_live(vec![name.to_string()], &app.cfg.ui.resume_view),
            Err(e) => self.fail(e),
        }
        None
    }

    // ---- keys inside dialogs ---------------------------------------------

    fn dialog_key(&mut self, mut dialog: Dialog, key: Key) -> Option<Effect> {
        // Attach fields are filled by the file chooser, never typed into.
        if let Dialog::Form { form, .. } = &mut dialog {
            if let Some(field) = form.focused().filter(|f| is_files(&f.key)).map(|f| f.key.clone()) {
                let mut list: Vec<String> = form.get(&field).lines().map(str::to_string).collect();
                let handled = match (key.code, key.ctrl) {
                    (KeyCode::Enter | KeyCode::Char(' '), false) => {
                        self.dialog = Some(dialog);
                        return Some(Effect::PickFiles);
                    }
                    (KeyCode::Backspace | KeyCode::Delete, _) => {
                        list.pop();
                        true
                    }
                    (KeyCode::Char('u'), true) => {
                        list.clear();
                        true
                    }
                    // Typed text does nothing: paths come from the chooser, or ctrl-e's editor.
                    (KeyCode::Char(_), false) | (KeyCode::Char('w' | 'h'), true) => true,
                    _ => false,
                };
                if handled {
                    form.set(&field, &list.join("\n"));
                    form.error = None;
                    self.dialog = Some(dialog);
                    return None;
                }
            }
        }
        match dialog {
            Dialog::Form { purpose, mut form } => match form.handle(key) {
                FormEvent::Cancel => {}
                FormEvent::Handled => {
                    sync_form(&mut form, &self.data.projects);
                    // A new runner on a start row brings its own models.
                    let runner_row = form.focused().is_some_and(|f| f.key.starts_with("runner."));
                    if let (FormPurpose::Start(id), true) = (&purpose, runner_row) {
                        if let Some(task) = self.task(*id) {
                            form =
                                self.start_form(task, &Ui::start_rows(&form), form.focus, form.get("attach") == "on");
                        }
                    }
                    self.dialog = Some(Dialog::Form { purpose, form });
                }
                FormEvent::Editor => {
                    let text = form.focused().map(Field::value).unwrap_or_default();
                    self.dialog = Some(Dialog::Form { purpose, form });
                    return Some(Effect::Editor(text));
                }
                FormEvent::Other(key) => {
                    if let FormPurpose::Start(id) = &purpose {
                        if let Some(rebuilt) = self.start_rows_key(*id, &form, key) {
                            form = rebuilt;
                        }
                    }
                    self.dialog = Some(Dialog::Form { purpose, form });
                }
                FormEvent::Submit
                    if matches!(
                        purpose,
                        FormPurpose::Setting(_)
                            | FormPurpose::Template(_)
                            | FormPurpose::RewriteTemplate
                            | FormPurpose::Runner(_)
                            | FormPurpose::Price(_)
                            | FormPurpose::ConfigFile
                    ) =>
                {
                    match self.save_config(&purpose, &form) {
                        Ok(message) => return Some(Effect::Reload(message)),
                        Err(e) => {
                            form.error = Some(e.to_string());
                            self.dialog = Some(Dialog::Form { purpose, form });
                        }
                    }
                }
                FormEvent::Submit if form.get("rewrite") == "on" => {
                    // The title is hidden here: the agent writes it.
                    form.error =
                        form.opt("request").is_none().then(|| "Write what the task is about first".to_string());
                    let run = form.error.is_none();
                    self.dialog = Some(Dialog::Form { purpose, form });
                    return run.then_some(Effect::Rewrite);
                }
                FormEvent::Submit if matches!(purpose, FormPurpose::Resume(..)) => {
                    match self.resume_agents(&purpose, &form) {
                        Ok(effect) => return effect,
                        Err(e) => {
                            form.error = Some(e.to_string());
                            self.dialog = Some(Dialog::Form { purpose, form });
                        }
                    }
                }
                FormEvent::Submit => {
                    if let Err(e) = self.submit(&purpose, &form) {
                        form.error = Some(e.to_string());
                        self.dialog = Some(Dialog::Form { purpose, form });
                    }
                }
            },
            Dialog::Picker(mut p) => {
                let count = p.visible().len();
                let typing = p.filter.is_some();
                let leader = p.purpose == PickPurpose::Leader;
                match (key.code, key.ctrl) {
                    (KeyCode::Esc, _) => return None,
                    // In the leader menu ctrl-c is the listed quit key.
                    (KeyCode::Char('c'), true) if !leader => return None,
                    (KeyCode::Enter, _) if p.purpose == PickPurpose::TranscriptFilter => {
                        let shown = p.marks.unwrap_or_default();
                        let t = self.transcript.as_mut()?;
                        let entry = t.entry();
                        t.hidden = Kind::ALL.into_iter().filter(|k| !shown.contains(k.label())).collect();
                        t.only_matches = shown.contains("matches");
                        t.refit(entry);
                        return None;
                    }
                    (KeyCode::Enter, _) if p.marks.as_ref().is_some_and(|m| !m.is_empty()) => {
                        let marks = p.marks.unwrap_or_default();
                        let names =
                            p.items.iter().filter(|i| marks.contains(&i.value)).map(|i| i.value.clone()).collect();
                        self.watch_many(names);
                        return None;
                    }
                    (KeyCode::Enter, _) => {
                        let value = p.visible().get(p.selected).map(|i| i.value.clone())?;
                        return self.picked(p.purpose, &value);
                    }
                    (KeyCode::Down, _) | (KeyCode::Char('n'), true) => move_by(&mut p.selected, count, 1),
                    (KeyCode::Up, _) | (KeyCode::Char('p'), true) => move_by(&mut p.selected, count, -1),
                    _ if typing => {
                        if p.filter.as_mut().is_some_and(|f| f.handle(key)) {
                            p.selected = 0;
                        }
                    }
                    _ => match self.nav(key) {
                        Some(Action::Back) => return None,
                        Some(Action::Leader) if leader => return None,
                        // h and l jump to the first command of the next or previous group.
                        Some(a @ (Action::Left | Action::Right)) if leader && count > 0 => {
                            let group =
                                |i: usize| Action::from_name(&p.items[i].value).map_or("", |a| self.menu_group(a).1);
                            let start =
                                |at: usize| (0..=at).rev().take_while(|&i| group(i) == group(at)).last().unwrap_or(at);
                            let here = start(p.selected);
                            p.selected = if a == Action::Right {
                                (here..count).find(|&i| group(i) != group(here)).unwrap_or(here)
                            } else if here > 0 {
                                start(here - 1)
                            } else {
                                0
                            };
                        }
                        Some(a) if leader && p.items.iter().any(|i| i.value == a.name()) => return self.act(a),
                        Some(Action::ToggleCriterion) | Some(Action::ToggleDetails) if p.marks.is_some() => {
                            if let (Some(marks), Some(v)) = (&mut p.marks, p.items.get(p.selected).map(|i| &i.value)) {
                                if !marks.remove(v) {
                                    marks.insert(v.clone());
                                }
                            }
                        }
                        // The leader menu opens from any list, such as the conversation's outline.
                        Some(Action::Leader) => return self.act(Action::Leader),
                        Some(a) => {
                            if let Some(by) = self.scroll_amount(a) {
                                move_by(&mut p.selected, count, by);
                            }
                        }
                        None => {}
                    },
                }
                self.dialog = Some(Dialog::Picker(p));
            }
            Dialog::Confirm(mut c) => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => return self.confirmed(c),
                KeyCode::Char('m') if matches!(c.purpose, ConfirmPurpose::Approve(_)) => {
                    c.merge = !c.merge;
                    self.dialog = Some(Dialog::Confirm(c));
                }
                KeyCode::Char('n') if matches!(c.purpose, ConfirmPurpose::Reuse(_)) => {
                    if let ConfirmPurpose::Reuse(req) = c.purpose {
                        self.start_with(req, false);
                    }
                }
                KeyCode::Char('n') | KeyCode::Esc => {}
                _ if self.nav(key) == Some(Action::Back) => {}
                _ => self.dialog = Some(Dialog::Confirm(c)),
            },
            Dialog::Text(mut t) => {
                match self.nav(key) {
                    Some(Action::Back | Action::Open | Action::Help | Action::Diff) => return None,
                    Some(Action::Quit) => return Some(Effect::Quit),
                    Some(a) => {
                        if let Some(by) = self.scroll_amount(a) {
                            move_by(&mut t.scroll, self.max_scroll.get() + 1, by);
                        }
                    }
                    None => {}
                }
                self.dialog = Some(Dialog::Text(t));
            }
        }
        None
    }

    /// `ctrl-a` adds an agent row to the start dialog, `ctrl-x` removes one.
    fn start_rows_key(&self, id: TaskId, form: &Form, key: Key) -> Option<Form> {
        let task = self.task(id)?;
        let mut rows = Ui::start_rows(form);
        let focused = form.focused().and_then(|f| f.key.rsplit_once('.')).and_then(|(_, i)| i.parse::<usize>().ok());
        let focus = match (key.code, key.ctrl) {
            (KeyCode::Char('a'), true) => {
                let side = task.stack.agent_stacks()[rows.len() % task.stack.agent_stacks().len()].as_str().to_string();
                // A new row starts with the prompt of the row above it.
                let prompt = rows.last().map_or_else(|| self.app.cfg.agent.default_prompt.clone(), |r| r.4.clone());
                rows.push((
                    self.app.cfg.agent.default_role.clone(),
                    side,
                    self.default_runner(task),
                    task.model.clone().unwrap_or_default(),
                    prompt,
                    String::new(),
                    String::new(),
                ));
                START_HEAD + (rows.len() - 1) * START_ROW
            }
            (KeyCode::Char('x'), true) if rows.len() > 1 => {
                let at = focused.unwrap_or(rows.len() - 1);
                rows.remove(at);
                START_HEAD + at.min(rows.len() - 1) * START_ROW
            }
            _ => return None,
        };
        Some(self.start_form(task, &rows, focus, form.get("attach") == "on"))
    }

    /// Has the rewrite agent turn the form's free text into the five task
    /// sections, then creates the task from them. On failure the form stays
    /// open with what was written and says why; if only the creation fails,
    /// the generated sections are shown so they can be fixed and saved.
    pub fn rewrite_task(&mut self) {
        let Some(Dialog::Form { purpose, mut form }) = self.dialog.take() else { return };
        let written = files::check(&form.get("files"));
        match written.and_then(|f| {
            rewrite::rewrite(&self.app.cfg, self.app.shell, &form.get("template"), &form.get("request"), &f)
        }) {
            Err(e) => form.error = Some(e.to_string()),
            Ok(r) => {
                for (key, value) in [
                    ("title", r.title),
                    ("goal", r.goal),
                    ("description", r.description),
                    ("constraints", r.constraints),
                    ("dod", r.definition_of_done),
                    ("criteria", r.criteria.join("\n")),
                ] {
                    form.set(key, &value);
                }
                match self.submit(&purpose, &form) {
                    Ok(()) => return,
                    Err(e) => {
                        form.set("rewrite", "off");
                        sync_form(&mut form, &self.data.projects);
                        form.error = Some(format!("Rewritten but not created: {e}"));
                    }
                }
            }
        }
        self.dialog = Some(Dialog::Form { purpose, form });
    }

    /// Adds the files chosen in the file chooser (one path per line) to the
    /// focused attach field, after those already there; `.exe` and `.deb` are left out and named.
    pub fn files_picked(&mut self, chosen: &str) {
        self.set_files(chosen, false);
    }

    /// Puts `paths` in the focused attach field, in place of its files when `replace`,
    /// else after them; each path is checked as [`Ui::files_picked`] does.
    fn set_files(&mut self, paths: &str, replace: bool) {
        let Some(Dialog::Form { form, .. }) = &mut self.dialog else { return };
        let Some(key) = form.focused().map(|f| f.key.clone()).filter(|k| is_files(k)) else { return };
        let mut list: Vec<String> =
            if replace { Vec::new() } else { form.get(&key).lines().map(str::to_string).collect() };
        let mut refused = Vec::new();
        for path in paths.lines().map(str::trim).filter(|p| !p.is_empty()) {
            match files::check(path) {
                Ok(ok) if list.contains(&ok[0]) => {}
                Ok(ok) => list.extend(ok),
                Err(e) => refused.push(e.to_string()),
            }
        }
        form.set(&key, &list.join("\n"));
        form.error = (!refused.is_empty()).then(|| refused.join("; "));
    }

    /// The text that came back from `$EDITOR` goes into the focused field.
    pub fn editor_done(&mut self, text: &str) {
        // An attach field's list is replaced by the edited one, checked path by path.
        if let Some(Dialog::Form { form, .. }) = &self.dialog {
            if form.focused().is_some_and(|f| is_files(&f.key)) {
                return self.set_files(text, true);
            }
        }
        if let Some(Dialog::Form { form, .. }) = &mut self.dialog {
            if let Some(key) = form.focused().map(|f| f.key.clone()) {
                form.set(&key, text.trim_end_matches('\n'));
            }
        }
    }

    /// The rows of the configuration view: every setting by category, then
    /// the file itself for what is not listed (theme colours).
    pub fn config_rows(&self) -> Vec<Setting> {
        let cfg = &self.app.cfg;
        let now = self.app.clock.now();
        let mut rows = cfg.settings();
        // One row per runner: its fields are edited together in the runner form.
        let at = rows.iter().position(|r| r.group == "runners").unwrap_or(rows.len());
        rows.retain(|r| r.group != "runners");
        let runners = cfg.runners.iter().map(|(name, r)| Setting {
            group: "runners",
            key: format!("runners.{}", toml_edit::Key::new(name).display_repr()),
            value: r.bin.clone(),
            about: format!("{} · enter edits, n adds a runner, d d removes", r.start),
        });
        rows.splice(at..at, runners);
        for r in rows.iter_mut().filter(|r| r.group == "time") {
            r.about = format!("now {} · {}", cfg.time.stamp(now), r.about);
        }
        rows.push(Setting {
            group: "file",
            key: CONFIG_FILE_ROW.to_string(),
            value: self.app.paths.config_file.display().to_string(),
            about: "The whole file, theme colours included".to_string(),
        });
        // One row per priced model: its form edits every price at once.
        let mut rows = rows.into_iter().fold(Vec::<Setting>::new(), |mut out, r| {
            let Some(model) = config_edit::price_model(&r.key) else {
                out.push(r);
                return out;
            };
            let key = config_edit::price_key(&model);
            let field = r.key.rsplit('.').next().unwrap_or_default().to_string();
            match out.last_mut() {
                Some(last) if last.key == key => last.value.push_str(&format!(" · {field} {}", r.value)),
                _ => out.push(Setting {
                    group: r.group,
                    key,
                    value: format!("{field} {}", r.value),
                    about: "USD per million tokens · enter edits every price of the model".to_string(),
                }),
            }
            out
        });
        let changed = if self.config_filter.as_deref() == Some("changed") { cfg.changed() } else { Default::default() };
        rows.retain(|r| {
            let kept = match self.config_filter.as_deref() {
                None => true,
                Some("changed") => row_changed(&changed, r),
                Some(group) => r.group == group,
            };
            kept && [&r.key, &r.value, &r.about].iter().any(|t| fuzzy(t, &self.config_search))
        });
        rows
    }

    /// The category of the configuration view's selected row.
    fn config_group(&self) -> &'static str {
        self.config_rows().get(self.config_row).map_or("", |r| r.group)
    }

    /// The setting key of the rewrite template selected in the configuration view.
    fn config_rewrite(&self) -> Option<String> {
        let row = self.config_rows().into_iter().nth(self.config_row)?;
        (self.view == View::Config && self.detail.is_none() && row.key.starts_with("rewrite.templates."))
            .then_some(row.key)
    }

    /// The model the selected row of the configuration view prices.
    fn config_price(&self) -> Option<String> {
        let row = self.config_rows().into_iter().nth(self.config_row)?;
        config_edit::price_model(&row.key).filter(|_| self.view == View::Config && self.detail.is_none())
    }

    /// The form that adds a model's prices, or edits the named model's.
    fn price_form(&self, name: Option<&str>) -> Form {
        let cfg = &self.app.cfg;
        let mut fields = Vec::new();
        if name.is_none() {
            fields.push(
                Field::text("name", "Model", "")
                    .hint("Required. The model name the runner reports; * matches any ending: claude-opus-5*"),
            );
        }
        for (f, label, hint) in PRICE_FORM {
            let value = name.and_then(|n| cfg.get(&format!("{}.{f}", config_edit::price_key(n)))).unwrap_or_default();
            fields.push(Field::text(f, label, &value).hint(hint));
        }
        let title = name.map_or_else(|| "New model price".to_string(), |n| format!("Price of {n}"));
        let mut form = Form::new(&title, fields);
        form.button = Some("Save".to_string());
        form.footer = "enter save · tab next · esc cancel".to_string();
        form
    }

    /// The runner the selected row of the configuration view belongs to.
    fn config_runner(&self) -> Option<String> {
        self.config_rows().into_iter().nth(self.config_row).and_then(|r| config_edit::runner_name(&r.key))
    }

    /// The form that adds a runner, or edits the named one.
    fn runner_form(&self, name: Option<&str>) -> Form {
        let cfg = &self.app.cfg;
        let mut fields = Vec::new();
        if name.is_none() {
            fields
                .push(Field::text("name", "Name", "").hint("Letters, digits, - and _; how the start dialog lists it"));
        }
        for f in RUNNER_FIELDS {
            let value = name.and_then(|n| cfg.get(&format!("runners.{n}.{f}"))).unwrap_or_default();
            let hint = config_edit::about(&["runners", "x", f]);
            let required = if matches!(*f, "bin" | "start") { "Required. " } else { "Optional. " };
            fields.push(Field::text(f, f, &value).hint(&format!("{required}{hint}")));
        }
        let title = name.map_or_else(|| "New agent runner".to_string(), |n| format!("Runner {n}"));
        let mut form = Form::new(&title, fields);
        form.button = Some("Save".to_string());
        form.footer = "enter save · esc cancel · d d on a runner row removes it".to_string();
        form
    }

    /// Whether the configuration view shows less than everything.
    pub fn config_filtered(&self) -> bool {
        !self.config_search.is_empty() || self.config_filter.is_some()
    }

    /// Opens the editor for the selected row of the configuration view.
    fn edit_setting(&mut self) {
        if let Some(model) = self.config_price() {
            return self.form(FormPurpose::Price(Some(model.clone())), self.price_form(Some(&model)));
        }
        let Some(row) = self.config_rows().into_iter().nth(self.config_row) else { return };
        let cfg = &self.app.cfg;
        let (purpose, title, field) = if row.key == CONFIG_FILE_ROW {
            let text = match Config::read_user(&self.app.paths) {
                Ok(text) => text,
                Err(e) => return self.fail(e),
            };
            let field = Field::long("text", "config.toml", &text).hint(
                "ctrl-e opens your editor · checked before it is saved · `banai config --default` shows every key",
            );
            (FormPurpose::ConfigFile, format!("Edit {}", row.value), field)
        } else if let Some(name) = row.key.strip_prefix("prompts.") {
            let field = Field::long("text", "Template", cfg.prompt(name).unwrap_or_default()).hint(&template_hint());
            (FormPurpose::Template(Some(name.to_string())), format!("Template {name}"), field)
        } else if row.key.starts_with("rewrite.templates.") {
            let field = Field::long("value", "Template", &row.value).hint(REWRITE_HINT);
            (FormPurpose::Setting(row.key.clone()), format!("Edit {}", row.key), field)
        } else {
            let field = match cfg.choices(&row.key) {
                Some(options) => {
                    let options: Vec<&str> = options.iter().map(String::as_str).collect();
                    Field::pick("value", &row.key, &options, &row.value)
                }
                None => Field::text("value", &row.key, &row.value),
            };
            (FormPurpose::Setting(row.key.clone()), format!("Set {}", row.key), field.hint(&row.about))
        };
        self.form(purpose, Form::new(&title, vec![field]));
    }

    /// Validates and writes a change from the configuration view.
    fn save_config(&mut self, purpose: &FormPurpose, form: &Form) -> Result<String> {
        let paths = &self.app.paths;
        Ok(match purpose {
            FormPurpose::Setting(key) => {
                config_edit::set(paths, key, &form.get("value"))?;
                if key == "ui.theme" {
                    // A theme picked with the cycle key would otherwise win at the next start.
                    let mut remembered = Remembered::load(&paths.state_file());
                    remembered.theme = None;
                    remembered.save(&paths.state_file())?;
                }
                format!("Saved {key}")
            }
            FormPurpose::Template(None) => {
                let name = form.get("name").trim().to_string();
                if name.is_empty() || self.app.cfg.prompts.contains_key(&name) {
                    return Err(Error::Invalid(format!("Give the template a new name ('{name}' is taken or empty)")));
                }
                config_edit::set(paths, &format!("prompts.{name}"), &form.get("text"))?;
                format!("Created template {name}")
            }
            FormPurpose::RewriteTemplate => {
                let name = form.get("name").trim().to_string();
                let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
                if !ok || self.app.cfg.rewrite.templates.contains_key(&name) {
                    return Err(Error::Invalid(format!(
                        "Give the template a new name of letters, digits, - and _ ('{name}' is taken or not allowed)"
                    )));
                }
                if form.get("text").trim().is_empty() {
                    return Err(Error::Invalid("Write what the agent is asked, with {request} in it".to_string()));
                }
                config_edit::set(paths, &format!("rewrite.templates.{name}"), &form.get("text"))?;
                format!("Created rewrite template {name}")
            }
            FormPurpose::Template(Some(name)) => {
                config_edit::set(paths, &format!("prompts.{name}"), &form.get("text"))?;
                format!("Saved template {name}")
            }
            FormPurpose::Runner(old) => {
                let cfg = &self.app.cfg;
                let name = match old {
                    Some(name) => name.clone(),
                    None => {
                        let name = form.get("name").trim().to_string();
                        let ok =
                            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
                        if !ok || cfg.runners.contains_key(&name) {
                            return Err(Error::Invalid(format!(
                                "Give the runner a new name of letters, digits, - and _ ('{name}' is taken or not allowed)"
                            )));
                        }
                        name
                    }
                };
                // Only what changed is written, so a built-in runner keeps following its defaults.
                let changes: Vec<(String, String)> = RUNNER_FIELDS
                    .iter()
                    .map(|f| (format!("runners.{name}.{f}"), form.get(f)))
                    .filter(|(k, v)| cfg.get(k).unwrap_or_default() != v.trim())
                    .collect();
                config_edit::set_all(paths, &changes)?;
                format!("{} runner {name}", if old.is_some() { "Saved" } else { "Added" })
            }
            FormPurpose::Price(old) => {
                let cfg = &self.app.cfg;
                let name = match old {
                    Some(name) => name.clone(),
                    None => {
                        let name = form.get("name").trim().to_string();
                        if name.is_empty() || name.contains(['"', '\n']) || cfg.pricing.contains_key(&name) {
                            return Err(Error::Invalid(format!(
                                "Give the model a name that has no price yet ('{name}' is taken or empty)"
                            )));
                        }
                        name
                    }
                };
                if let Some((f, ..)) = PRICE_FORM[..2].iter().find(|(f, ..)| form.get(f).trim().is_empty()) {
                    return Err(Error::Invalid(format!("The {f} price is required")));
                }
                // Only what changed is written, so a built-in model keeps following its defaults.
                let base = config_edit::price_key(&name);
                let changes: Vec<(String, String)> = PRICE_FORM
                    .iter()
                    .map(|(f, ..)| (format!("{base}.{f}"), form.get(f)))
                    .filter(|(k, v)| cfg.get(k).unwrap_or_default() != v.trim())
                    .collect();
                config_edit::set_all(paths, &changes)?;
                format!("{} the price of {name}", if old.is_some() { "Saved" } else { "Added" })
            }
            _ => {
                config_edit::save(paths, &form.get("text"))?;
                format!("Saved {}", paths.config_file.display())
            }
        })
    }

    fn submit(&mut self, purpose: &FormPurpose, form: &Form) -> Result<()> {
        let app = self.app;
        let ctx = app.ctx();
        let me = self.me.clone();
        let message = match purpose {
            FormPurpose::Setting(_)
            | FormPurpose::Template(_)
            | FormPurpose::RewriteTemplate
            | FormPurpose::Runner(_)
            | FormPurpose::Price(_)
            | FormPurpose::ConfigFile => self.save_config(purpose, form)?,
            FormPurpose::Search => {
                self.search = form.get("q").trim().to_string();
                self.reload();
                return Ok(());
            }
            FormPurpose::ConfigSearch => {
                self.config_search = form.get("q").trim().to_string();
                self.config_row = 0;
                return Ok(());
            }
            FormPurpose::TranscriptSearch => {
                self.search_transcript(form.get("q").trim());
                return Ok(());
            }
            FormPurpose::AgentSearch => {
                self.agent_search = form.get("q").trim().to_string();
                self.agent_row = 0;
                return Ok(());
            }
            FormPurpose::NewTask | FormPurpose::FollowUp(_) => {
                let input = TaskInput {
                    project: form.get("project"),
                    title: form.get("title"),
                    kind: form.get("type").parse()?,
                    stack: form.get("stack").parse()?,
                    priority: form.get("priority").parse()?,
                    model: form.opt("model"),
                    link: form.opt("link"),
                    branch: form.opt("branch"),
                    description: form.get("description"),
                    goal: form.get("goal"),
                    constraints: form.get("constraints"),
                    definition_of_done: form.get("dod"),
                    criteria: form
                        .get("criteria")
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string)
                        .collect(),
                    ready: form.get("stage") == "ready",
                    parent: match purpose {
                        FormPurpose::FollowUp(p) => Some(*p),
                        _ => None,
                    },
                };
                let t = tasks::create(&ctx, &me, input)?;
                self.reload();
                self.select_task(t.id);
                format!("Created {}", t.key())
            }
            FormPurpose::EditTask(id) => {
                let has_branch = form.fields.iter().any(|f| f.key == "branch");
                let patch = TaskPatch {
                    project: Some(form.get("project")),
                    title: Some(form.get("title")),
                    kind: Some(form.get("type").parse()?),
                    stack: Some(form.get("stack").parse()?),
                    priority: Some(form.get("priority").parse()?),
                    model: Some(form.get("model")),
                    link: Some(form.get("link")),
                    branch: form.opt("branch").filter(|_| has_branch),
                    description: Some(form.get("description")),
                    goal: Some(form.get("goal")),
                    constraints: Some(form.get("constraints")),
                    definition_of_done: Some(form.get("dod")),
                };
                let t = tasks::edit(&ctx, &me, *id, patch)?;
                tasks::set_criteria(&ctx, &me, t.id, &form.get("criteria").lines().collect::<Vec<_>>())?;
                format!("Saved {}", t.key())
            }
            FormPurpose::NewProject => {
                let input = ProjectInput {
                    name: form.get("name"),
                    description: form.get("description"),
                    stack: Some(form.get("stack").parse()?),
                    path: form.opt("path").map(|p| app.abs_path(&p)),
                    backend_path: form.opt("backend").map(|p| app.abs_path(&p)),
                    frontend_path: form.opt("frontend").map(|p| app.abs_path(&p)),
                    base_branch: form.opt("base"),
                    metadata: parse_meta_list(&form.get("meta"))?,
                    worktrunk: parse_worktrunk(&form.get("worktrunk"))?,
                };
                let p = projects::create(&ctx, &me, input)?;
                format!("Created project {}", p.name)
            }
            FormPurpose::EditProject(name) => {
                let old = app.store.find_project(name)?;
                let set_meta = parse_meta_list(&form.get("meta"))?;
                let unset_meta =
                    old.metadata.keys().filter(|k| !set_meta.iter().any(|(n, _)| n == *k)).cloned().collect();
                let patch = ProjectPatch {
                    name: Some(form.get("name")),
                    description: Some(form.get("description")),
                    stack: Some(form.get("stack").parse()?),
                    path: Some(app.abs_path(&form.get("path"))),
                    backend_path: Some(app.abs_path(&form.get("backend"))),
                    frontend_path: Some(app.abs_path(&form.get("frontend"))),
                    base_branch: form.opt("base"),
                    set_meta,
                    unset_meta,
                    worktrunk: Some(parse_worktrunk(&form.get("worktrunk"))?),
                    archived: None,
                };
                let p = projects::edit(&ctx, &me, name, patch)?;
                format!("Saved project {}", p.name)
            }
            FormPurpose::Start(id) => {
                let attach = form.get("attach") == "on";
                let agents = Ui::start_rows(form)
                    .into_iter()
                    .map(|(role, side, runner, model, prompt, extra, files)| {
                        let model = Some(model.trim().to_string()).filter(|m| !m.is_empty());
                        let runner = Some(runner).filter(|r| !r.is_empty());
                        let prompt = Some(prompt).filter(|p| !p.is_empty());
                        let extra = Some(extra).filter(|e| !e.trim().is_empty());
                        let (role, stack) = (role.trim().to_string(), side.parse()?);
                        let files = if attach { files::check(&files)? } else { Vec::new() };
                        Ok(AgentSpec { role, stack, model, runner, prompt, extra, files })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let request = StartRequest { task: *id, agents, ..Default::default() };
                let stacks: Vec<_> = request.agents.iter().map(|a| a.stack).collect();
                let existing = review::existing_branches(&ctx, app.git, *id, &stacks)?;
                if !existing.is_empty() {
                    let mut lines = existing;
                    lines.push(String::new());
                    lines.push("y uses it; n leaves it alone and makes a new branch.".into());
                    self.confirm("The task branch already exists. Use it?", lines, ConfirmPurpose::Reuse(request));
                    return Ok(());
                }
                started_message(&app.launcher(&ctx).start(&me, request)?)
            }
            FormPurpose::Resume(..) => {
                self.resume_agents(purpose, form)?;
                return Ok(());
            }
            FormPurpose::Feedback(id) => {
                let stage: Stage = form.get("stage").parse()?;
                let targets = Ui::feedback_targets(form)?;
                let (t, saved) = review::send_back(&ctx, &me, *id, &form.get("feedback"), stage, targets)?;
                let head = format!("Sent {} back to {}", t.key(), t.stage.label());
                match saved {
                    None => head,
                    Some(_) if stage != Stage::InProgress => format!("{head}; agents start when you resume it"),
                    // The feedback is saved either way; a failed run stays on the dispatch for a retry.
                    Some(d) => match app.launcher(&ctx).dispatch(&me, d.id) {
                        Ok(d) => format!("{head} · {}", dispatch_summary(&d)),
                        Err(e) => format!("{head}; feedback saved but not delivered: {e}"),
                    },
                }
            }
            FormPurpose::Block(id) => {
                let t = tasks::set_blocked(&ctx, &me, *id, Some(&form.get("reason")))?;
                format!("Blocked {}", t.key())
            }
            FormPurpose::Criterion(id) => {
                let c = tasks::add_criterion(&ctx, &me, *id, &form.get("text"))?;
                format!("Added criterion {}", c.position)
            }
            FormPurpose::Note(id) => {
                tasks::add_note(&ctx, &me, *id, NoteKind::Note, &form.get("text"))?;
                "Note added".to_string()
            }
        };
        self.say(message);
        self.reload();
        Ok(())
    }

    /// Resumes the agents of a resume form; any that was still running is
    /// attached to, its prompt (if any) typed into it.
    fn resume_agents(&mut self, purpose: &FormPurpose, form: &Form) -> Result<Option<Effect>> {
        let FormPurpose::Resume(id, names) = purpose else { return Ok(None) };
        let app = self.app;
        let extra = names.iter().enumerate().map(|(i, n)| (n.clone(), form.get(&format!("extra.{i}")))).collect();
        let l = app.launcher(&app.ctx()).resume(&self.me, *id, names, &extra)?;
        self.say(format!("Resumed {}", l.iter().map(|x| x.session.name.as_str()).collect::<Vec<_>>().join(", ")));
        self.reload();
        let running: Vec<String> = l.iter().filter(|x| x.running).map(|x| x.session.name.clone()).collect();
        Ok(if running.is_empty() { None } else { self.attach_many(&running, &app.cfg.ui.resume_view) })
    }

    fn picked(&mut self, purpose: PickPurpose, value: &str) -> Option<Effect> {
        let app = self.app;
        match purpose {
            PickPurpose::Project => {
                self.project = value.parse().ok();
                self.reload();
            }
            PickPurpose::MoveTo(id) => {
                if let Ok(stage) = value.parse() {
                    self.move_task(id, stage);
                }
            }
            PickPurpose::UsageRange if value == "custom" => {
                let field = Field::text("value", "Range", &app.cfg.ui.usages)
                    .hint("A length back from now: 90m, 6h, 3d, 2w; or all, today");
                self.form(FormPurpose::Setting("ui.usages".into()), Form::new("Custom time range", vec![field]));
            }
            PickPurpose::UsageRange => {
                return match config_edit::set(&app.paths, "ui.usages", value) {
                    Ok(_) => Some(Effect::Reload(format!("Usage total: {}", range_label(value)))),
                    Err(e) => {
                        self.fail(e);
                        None
                    }
                };
            }
            PickPurpose::Watch => self.watch(value),
            PickPurpose::Outline | PickPurpose::Matches => {
                if let (Some(t), Ok(i)) = (&mut self.transcript, value.parse::<usize>()) {
                    t.reveal(i);
                }
            }
            // Applied from its marks on enter.
            PickPurpose::TranscriptFilter => {}
            PickPurpose::Palette | PickPurpose::Leader => {
                if let Some(action) = Action::from_name(value) {
                    return self.act(action);
                }
            }
            PickPurpose::Resume(_) if value.starts_with("reopen:") => return self.reopen(&value["reopen:".len()..]),
            PickPurpose::Resume(_) if value.starts_with("feedback:") => {
                let d = value["feedback:".len()..].parse().unwrap_or_default();
                let r = app.launcher(&app.ctx()).dispatch(&self.me, d);
                self.change(r, dispatch_summary);
            }
            PickPurpose::Resume(id) => {
                // Ask for an optional extra prompt per agent before resuming.
                let names: Vec<String> = match value {
                    "*" => {
                        app.launcher(&app.ctx()).resume_candidates(id).map(|l| l.into_iter().map(|s| s.name).collect())
                    }
                    one => Ok(vec![one.to_string()]),
                }
                .unwrap_or_default();
                let fields = names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| Field::long(&format!("extra.{i}"), &short_name(n), "").hint(EXTRA_HINT))
                    .collect();
                let mut form = Form::new(&format!("Resume {}", format_id(id)), fields);
                form.button = Some(format!("Resume {} agent{}", names.len(), if names.len() == 1 { "" } else { "s" }));
                form.footer = "enter resume · tab next · ctrl-e editor · esc cancel".to_string();
                self.form(FormPurpose::Resume(id, names), form);
            }
            PickPurpose::Attach | PickPurpose::Stop => return self.session_chosen(&purpose, value),
            PickPurpose::Reopen => match value.split_once(':') {
                Some(("watch", name)) => self.watch(name),
                Some(("attach", name)) => return self.session_chosen(&PickPurpose::Attach, name),
                Some(("stop", name)) => return self.session_chosen(&PickPurpose::Stop, name),
                Some(("task", name)) => {
                    if let Ok(s) = app.store.session(name) {
                        self.detail = Some(Detail {
                            task: s.task_id,
                            tab: Tab::Overview,
                            scroll: 0,
                            criterion: 0,
                            follow: false,
                        });
                        self.reload();
                    }
                }
                Some((_, name)) => return self.reopen(name),
                None => {}
            },
            PickPurpose::Sort => {
                if let Some((label, dir)) = value.rsplit_once(':') {
                    self.sort = Sort::ALL.iter().copied().find(|s| s.label() == label).unwrap_or(self.sort);
                    self.sort_desc = dir == "desc";
                }
            }
            PickPurpose::Filter => {
                match value {
                    "archived" => self.show_archived = !self.show_archived,
                    other => self.stack = other.parse().ok(),
                }
                self.reload();
            }
            PickPurpose::ConfigFilter => {
                self.config_filter = (value != "all").then(|| value.to_string());
                self.config_row = 0;
            }
            PickPurpose::AgentFilter => {
                match value.split_once(':') {
                    Some(("s", s)) => self.agent_status = s.parse().ok(),
                    Some(("t", id)) => self.agent_task = id.parse().ok(),
                    _ => (self.agent_status, self.agent_task) = (None, None),
                }
                self.agent_row = 0;
            }
            PickPurpose::AgentGroup => {
                match value.split_once(':') {
                    Some(("g", group)) => {
                        self.agent_group =
                            AgentGroup::ALL.iter().copied().find(|g| g.label() == group).unwrap_or_default();
                    }
                    Some(("s", sort)) => {
                        if let Some((label, dir)) = sort.rsplit_once(':') {
                            self.agent_sort =
                                AgentSort::ALL.iter().copied().find(|s| s.label() == label).unwrap_or(self.agent_sort);
                            self.agent_sort_desc = dir == "desc";
                        }
                    }
                    _ => {}
                }
                self.agent_row = 0;
            }
            PickPurpose::Icons => {
                if let Some(set) = IconSet::parse(value) {
                    self.icons = Icons::new(set, &app.cfg.icons).unwrap_or_else(|_| Icons::ascii());
                    self.remember(|r| r.icons = Some(set.as_str().to_string()));
                }
            }
        }
        None
    }

    /// Starts the agents of a start dialog once the user chose about the existing branch.
    fn start_with(&mut self, mut req: StartRequest, reuse: bool) {
        req.reuse = Some(reuse);
        let ctx = self.app.ctx();
        let r = self.app.launcher(&ctx).start(&self.me, req);
        self.change(r, |l| started_message(l));
    }

    fn confirmed(&mut self, c: Confirm) -> Option<Effect> {
        let app = self.app;
        let ctx = app.ctx();
        match c.purpose {
            ConfirmPurpose::Approve(id) => {
                let r = review::approve(&ctx, app.git, &self.me, id, None, c.merge);
                self.change(r, |a| {
                    if a.merged.is_empty() {
                        format!("Approved {}", a.task.key())
                    } else {
                        format!("Approved {} and merged {} locally", a.task.key(), a.task.branch)
                    }
                });
            }
            ConfirmPurpose::Reuse(req) => self.start_with(req, true),
            ConfirmPurpose::Archive(id) => {
                let r = tasks::set_archived(&ctx, &self.me, id, true);
                self.change(r, |t| format!("Archived {}", t.key()));
            }
            ConfirmPurpose::Stop(name) => {
                let r = app.launcher(&ctx).stop(&self.me, &name, "stopped from the TUI");
                self.change(r, |_| format!("Stopped {name}"));
            }
            ConfirmPurpose::StopAll(names) => {
                let r: Result<Vec<_>> =
                    names.iter().map(|n| app.launcher(&ctx).stop(&self.me, n, "stopped from the TUI")).collect();
                self.change(r, |l| format!("Stopped {} agents", l.len()));
            }
            ConfirmPurpose::ArchiveProject(name) => {
                let r =
                    projects::edit(&ctx, &self.me, &name, ProjectPatch { archived: Some(true), ..Default::default() });
                self.change(r, |p| format!("Archived project {}", p.name));
            }
            ConfirmPurpose::RemovePrice(model) => {
                match config_edit::set(&app.paths, &config_edit::price_key(&model), "") {
                    Ok(cfg) if cfg.pricing.contains_key(&model) => {
                        return Some(Effect::Reload(format!(
                            "{model} is built in; its prices are back to the defaults"
                        )))
                    }
                    Ok(_) => return Some(Effect::Reload(format!("Removed the price of {model}"))),
                    Err(e) => self.fail(e),
                }
            }
            ConfirmPurpose::RemoveRewrite(key) => match config_edit::set(&app.paths, &key, "") {
                Ok(cfg) if cfg.get(&key).is_some() => {
                    return Some(Effect::Reload(format!("{key} is built in; its text is back to the default")))
                }
                Ok(_) => return Some(Effect::Reload(format!("Removed {key}"))),
                Err(e) => self.fail(e),
            },
            ConfirmPurpose::RemoveRunner(name) => match config_edit::set(&app.paths, &format!("runners.{name}"), "") {
                Ok(cfg) if cfg.runners.contains_key(&name) => {
                    return Some(Effect::Reload(format!("{name} is built in; its settings are back to the defaults")))
                }
                Ok(_) => return Some(Effect::Reload(format!("Removed runner {name}"))),
                Err(e) => self.fail(e),
            },
        }
        None
    }
}

/// Fields of a runner the runner form edits; `usage` and `transcripts` stay in the file.
/// The price form's fields: key, label and hint. Input and output come first: they are required.
const PRICE_FORM: [(&str, &str, &str); 6] = [
    ("input", "Input $", "Required. USD per million input tokens"),
    ("output", "Output $", "Required. USD per million output tokens"),
    ("cache_write", "Cache write $", "Optional. Per million tokens written to the cache; empty: the input price"),
    (
        "cache_write_1h",
        "Cache write 1h $",
        "Optional. Per million tokens written to the 1-hour cache; empty: cache write",
    ),
    ("cache_read", "Cache read $", "Optional. Per million tokens read from the cache; empty: the input price"),
    ("context_window", "Context window", "Optional. Tokens the model holds; agents' context % uses it; empty: 200000"),
];

/// Whether a configuration row, or a setting under it (a model's prices),
/// differs from the default.
pub fn row_changed(changed: &BTreeSet<String>, r: &Setting) -> bool {
    r.group != "file" && (changed.contains(&r.key) || changed.iter().any(|k| k.starts_with(&format!("{}.", r.key))))
}

const RUNNER_FIELDS: &[&str] = &["bin", "start", "resume", "reopen", "print", "models", "install_hint"];

/// Fields before the agent rows in the start dialog: the attach switch.
const START_HEAD: usize = 1;
/// Fields per agent row: role, side, runner, model, prompt, extra, files.
const START_ROW: usize = 7;
/// One agent row of the start dialog: role, side, runner, model, prompt, extra, files.
type StartRow = (String, String, String, String, String, String, String);

const FILES_HINT: &str = "Optional. enter or click chooses files and adds them · ctrl-e writes paths in your editor, one per line · backspace removes the last, ctrl-u all · not .exe or .deb";

const EXTRA_HINT: &str =
    "Optional. Added after this agent's prompt, or typed into it when it is still running. ctrl-e opens your editor";

fn project_form(title: &str, p: Option<&Project>, wt_installed: bool) -> Form {
    let meta = p
        .map(|p| p.metadata.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let mut form = Form::new(
        title,
        vec![
            Field::text("name", "Name", p.map_or("", |p| &p.name)).hint("Letters, digits, '-' and '_'"),
            Field::text("description", "Description", p.map_or("", |p| &p.description)),
            Field::pick(
                "stack",
                "Stack",
                &ProjectStack::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                p.map_or("backend", |p| p.stack.as_str()),
            )
            .hint("Which repository paths the project has; only fullstack tasks choose a stack"),
            Field::text("path", "Project path", p.and_then(|p| p.path.as_deref()).unwrap_or(""))
                .hint("Path of the project's one git repository (also a monorepo); ~ works"),
            Field::text("backend", "Backend repository", p.and_then(|p| p.backend_path.as_deref()).unwrap_or(""))
                .hint("Path of the backend git repository; ~ works"),
            Field::text("frontend", "Frontend repository", p.and_then(|p| p.frontend_path.as_deref()).unwrap_or(""))
                .hint("Path of the frontend git repository; ~ works"),
            Field::text("base", "Base branch", p.map_or("", |p| &p.base_branch))
                .hint("Task branches start from and merge into this one. Empty: main"),
            Field::text("meta", "Metadata", &meta).hint("key=value pairs separated by commas"),
            Field::choice(
                "worktrunk",
                "Worktrunk",
                ["auto", "on", "off"].iter().map(|v| (v.to_string(), v.to_string())).collect(),
                worktrunk_label(p.and_then(|p| p.worktrunk)),
            )
            .hint(&format!(
                "Task worktrees: on uses `wt switch` (runs its hooks), off uses git worktree. auto is on when wt is installed ({})",
                if wt_installed { "it is" } else { "it is not" }
            )),
        ],
    );
    sync_form(&mut form, &[]);
    form
}

fn parse_meta_list(text: &str) -> Result<Vec<(String, String)>> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(parse_meta).collect()
}

/// Whether every character of `query` appears in `text` in order, ignoring
/// case: `tz` matches `time.timezone`. An empty query matches everything.
fn fuzzy(text: &str, query: &str) -> bool {
    let mut chars = text.chars().flat_map(char::to_lowercase);
    query.chars().flat_map(char::to_lowercase).filter(|c| !c.is_whitespace()).all(|q| chars.any(|c| c == q))
}

/// The ranges the usage picker offers, as `(ui.usages, label)`.
pub const USAGE_RANGES: &[(&str, &str)] = &[
    ("all", "All time"),
    ("1h", "Last hour"),
    ("12h", "Last 12 hours"),
    ("24h", "Last 24 hours"),
    ("today", "Today"),
    ("30d", "Last 30 days"),
];

/// How a `ui.usages` reads: `Last 24 hours`, or `Last 90m` for a custom one.
pub fn range_label(range: &str) -> String {
    USAGE_RANGES.iter().find(|(v, _)| *v == range).map_or_else(|| format!("Last {range}"), |(_, l)| l.to_string())
}
