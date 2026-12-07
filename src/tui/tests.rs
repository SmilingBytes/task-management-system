//! TUI tests: a real `Ui` over an in-memory store, driven by keys and drawn
//! into an off-screen terminal.

use std::path::PathBuf;

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use tempfile::TempDir;
use unicode_width::UnicodeWidthStr;

use super::draw::draw;
use super::keymap::Key;
use super::state::*;
use crate::cli::App;
use crate::config::icons::IconSet;
use crate::config::{Config, Paths};
use crate::domain::{AgentStack, AgentStatus, EvidenceKind, LogLevel, ProjectStack, Stack, Stage, Task, TokenCounts};
use crate::infra::control::Control;
use crate::infra::git::tests::{commit, repo};
use crate::infra::git::GitCli;
use crate::infra::store::Store;
use crate::ports::ManualClock;
use crate::services::agents::{self, ClaimRequest, EvidenceInput};
use crate::services::launch::tests::FakeShell;
use crate::services::projects::{self, ProjectInput};
use crate::services::tasks::{self, TaskInput};

pub(crate) struct Fx {
    pub app: App<'static>,
    pub shell: &'static FakeShell,
    pub clock: &'static ManualClock,
    pub be: TempDir,
    pub fe: TempDir,
    pub data: TempDir,
}

pub(crate) const ME: &str = "human:me";

impl Fx {
    /// An empty application whose shell pretends `bins` are installed.
    pub fn empty(bins: &[&str]) -> Fx {
        let (be, fe, data) = (repo(), repo(), tempfile::tempdir().unwrap());
        let shell: &'static FakeShell = Box::leak(Box::new(FakeShell::with(bins)));
        let clock: &'static ManualClock = Box::leak(Box::new(ManualClock::fixed()));
        let app = App {
            paths: Paths { config_file: data.path().join("config.toml"), db_file: data.path().join("banai.db") },
            cfg: Config::defaults(),
            store: Store::in_memory().unwrap(),
            clock,
            shell,
            git: &GitCli,
            home: Some(data.path().display().to_string()),
            cwd: PathBuf::from(data.path()),
        };
        Fx { app, shell, clock, be, fe, data }
    }

    /// Project `shop` with real repositories and one task per stage.
    pub fn seeded() -> Fx {
        let fx = Fx::empty(&["tmux", "claude"]);
        fx.project("shop");
        fx.task("Coupon codes", Stack::FullStack, Stage::Ready);
        fx.task("Fix cart total", Stack::Backend, Stage::Backlog);
        fx.task("Checkout page", Stack::Frontend, Stage::Ready);
        fx
    }

    pub fn project(&self, name: &str) {
        let input = ProjectInput {
            name: name.into(),
            description: "Web shop".into(),
            backend_path: Some(self.be.path().display().to_string()),
            frontend_path: Some(self.fe.path().display().to_string()),
            ..Default::default()
        };
        projects::create(&self.app.ctx(), ME, input).unwrap();
    }

    pub fn task(&self, title: &str, stack: Stack, stage: Stage) -> Task {
        let input = TaskInput {
            project: "shop".into(),
            title: title.into(),
            stack,
            goal: "Customers can do it".into(),
            criteria: vec!["It works".into(), "It is tested".into()],
            ..Default::default()
        };
        let t = tasks::create(&self.app.ctx(), ME, input).unwrap();
        if stage == Stage::Backlog {
            t
        } else {
            tasks::move_to(&self.app.ctx(), ME, t.id, stage).unwrap()
        }
    }

    pub fn claim(&self, task: i64, stack: AgentStack) -> String {
        let req = ClaimRequest {
            role: "dev".into(),
            stack: Some(stack),
            model: Some("claude-sonnet-5-5".into()),
            ..Default::default()
        };
        agents::claim(&self.app.ctx(), task, req).unwrap().name
    }

    /// Claims the task, records work on it and submits it for review.
    pub fn submit(&self, task: &Task) -> String {
        let ctx = self.app.ctx();
        let name = self.claim(task.id, task.stack.agent_stacks()[0]);
        crate::services::review::ensure_branches(
            &ctx,
            &GitCli,
            ME,
            task.id,
            &[task.stack.agent_stacks()[0]],
            crate::services::review::Checkout::InPlace,
        )
        .unwrap();
        commit(
            if task.stack == Stack::Frontend { self.fe.path() } else { self.be.path() },
            "work.txt",
            "done\n",
            "feat: the work",
        );
        agents::progress(&ctx, &name, 80, Some("almost there")).unwrap();
        agents::log(&ctx, &name, LogLevel::Info, "ran the tests").unwrap();
        agents::log(&ctx, &name, LogLevel::Warn, "one test is slow").unwrap();
        agents::decide(&ctx, &name, "Kept the old API because clients depend on it").unwrap();
        self.evidence(&name);
        self.meet_criteria(task.id, &name);
        let tokens =
            TokenCounts { input: 12_000, output: 3_400, cache_write: 20_000, cache_write_1h: 0, cache_read: 450_000 };
        agents::report_usage(&ctx, &name, "claude-sonnet-5-5", tokens, Some("m1")).unwrap();
        agents::submit(&ctx, &name, "All done").unwrap();
        name
    }

    /// Work goes to review only with every criterion met.
    pub fn meet_criteria(&self, task: i64, name: &str) {
        for c in self.app.store.criteria(task).unwrap() {
            agents::check_criterion(&self.app.ctx(), name, c.position, true).unwrap();
        }
    }

    pub fn evidence(&self, name: &str) {
        let ev = EvidenceInput {
            kind: EvidenceKind::Test,
            title: "unit tests".into(),
            command: Some("cargo test".into()),
            exit_code: Some(0),
            body: "12 passed".into(),
            passed: Some(true),
            verified: true,
        };
        agents::add_evidence(&self.app.ctx(), name, ev).unwrap();
    }

    /// The UI, its live terminals on tmux control mode as the fake shell plays it.
    pub fn ui(&self) -> Ui<'_> {
        let mut ui = Ui::new(&self.app, IconSet::Unicode, false).unwrap();
        let shell = self.shell;
        ui.connect = Box::new(move |session| shell.control(session));
        ui
    }
}

/// Feeds keys written like a keymap entry: `"j j enter"`.
pub(crate) fn press(ui: &mut Ui, keys: &str) -> Option<Effect> {
    let mut last = None;
    for key in Key::parse_seq(keys).unwrap() {
        last = ui.handle_key(key);
        settle(ui);
    }
    last
}

/// Pumps the live terminals until `what` holds, for what tmux says unasked; false after a second.
pub(crate) fn eventually(ui: &mut Ui, what: impl Fn(&Ui) -> bool) -> bool {
    for _ in 0..1000 {
        ui.pump_live();
        if what(ui) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    false
}

/// Lets live terminals on control mode answer and show what they wrote, as
/// the event loop would between keys.
pub(crate) fn settle(ui: &mut Ui) {
    for _ in 0..1000 {
        ui.pump_live();
        if ui.live_settled() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the live terminals did not settle");
}

pub(crate) fn type_text(ui: &mut Ui, text: &str) {
    for c in text.chars() {
        ui.handle_key(Key::char(c));
    }
}

/// Draws the UI into a `width` × `height` screen and returns it as text.
pub(crate) fn screen_sized(ui: &Ui, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| draw(f, ui)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..height {
        let mut line = String::new();
        for x in 0..width {
            line.push_str(buffer[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// The agents whose terminals are open in the live view.
pub(crate) fn live(ui: &Ui) -> Vec<String> {
    ui.live.as_ref().map(|l| l.terms.iter().map(|t| t.name.clone()).collect()).unwrap_or_default()
}

pub(crate) fn screen(ui: &Ui) -> String {
    screen_sized(ui, 130, 36)
}

#[test]
#[ignore = "prints screens for a human to look at"]
fn gallery() {
    let fx = Fx::seeded();
    let review = fx.task("Order history", Stack::Backend, Stage::Ready);
    fx.submit(&review);
    let running = fx.task("Search box", Stack::Frontend, Stage::Ready);
    let name = fx.claim(running.id, AgentStack::Fe);
    agents::progress(&fx.app.ctx(), &name, 40, Some("building the component")).unwrap();
    tasks::set_blocked(&fx.app.ctx(), ME, 2, Some("waiting for design")).unwrap();
    let mut ui = fx.ui();
    let show = |ui: &mut Ui, keys: &str, what: &str| {
        if !keys.is_empty() {
            press(ui, keys);
        }
        println!("\n===== {what} =====\n{}", screen(ui));
    };
    show(&mut ui, "", "board");
    show(&mut ui, "1 v", "list");
    show(&mut ui, "2", "review");
    show(&mut ui, "3", "agents");
    show(&mut ui, "4", "projects");
    show(&mut ui, "5", "config");
    show(&mut ui, "enter", "config: edit a setting");
    show(&mut ui, "esc", "back from the setting");
    show(&mut ui, "2 enter", "detail overview");
    show(&mut ui, "l", "detail agent");
    show(&mut ui, "l", "detail activity");
    show(&mut ui, "l", "detail logs");
    show(&mut ui, "l", "detail evidence");
    show(&mut ui, "l", "detail notes");
    show(&mut ui, "esc 1 s", "start dialog");
    show(&mut ui, "esc n", "new task");
    show(&mut ui, "esc ?", "help");
    show(&mut ui, "esc :", "palette");
    show(&mut ui, "esc 2 a", "approve");
    show(&mut ui, "esc D", "diff");
}

fn toast(ui: &Ui) -> String {
    ui.toast.as_ref().map(|t| t.text.clone()).unwrap_or_default()
}

fn form_get(ui: &Ui, key: &str) -> String {
    match &ui.dialog {
        Some(Dialog::Form { form, .. }) => form.get(key),
        other => panic!("expected a form, got {other:?}"),
    }
}

fn ui_focus_key(ui: &Ui) -> String {
    match &ui.dialog {
        Some(Dialog::Form { form, .. }) => form.focused().map(|f| f.key.clone()).unwrap_or_default(),
        other => panic!("expected a form, got {other:?}"),
    }
}

fn form_error(ui: &Ui) -> String {
    match &ui.dialog {
        Some(Dialog::Form { form, .. }) => form.error.clone().unwrap_or_default(),
        other => panic!("expected a form, got {other:?}"),
    }
}

#[test]
fn empty_application_points_at_the_first_step() {
    let fx = Fx::empty(&[]);
    let mut ui = fx.ui();
    assert!(screen(&ui).contains("No projects yet."));
    for view in ["1 v", "2", "3", "4"] {
        press(&mut ui, view);
        let s = screen(&ui);
        assert!(s.contains("No ") || s.contains("Nothing"), "{s}");
    }
    // `n` without a project opens the project form instead of a task form.
    press(&mut ui, "1 n");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::NewProject, .. })));
    type_text(&mut ui, "shop");
    press(&mut ui, "tab tab tab");
    type_text(&mut ui, "repos/api");
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Created project shop");
    let p = fx.app.store.find_project("shop").unwrap();
    assert_eq!(p.backend_path.unwrap(), fx.data.path().join("repos/api").display().to_string());
    assert!(screen(&ui).contains("No tasks yet."));
    // Nothing is selected, so task actions explain themselves.
    press(&mut ui, "e");
    assert_eq!(toast(&ui), "Select a task first");
}

#[test]
fn board_shows_columns_cards_and_agents() {
    let fx = Fx::seeded();
    let running = fx.task("Search box", Stack::Frontend, Stage::Ready);
    let name = fx.claim(running.id, AgentStack::Fe);
    agents::progress(&fx.app.ctx(), &name, 40, Some("building")).unwrap();
    tasks::set_blocked(&fx.app.ctx(), ME, 2, Some("waiting for design")).unwrap();
    let ui = fx.ui();
    let s = screen(&ui);
    for part in [
        " Tasks ",
        " board ",
        " Projects ",
        "Backlog  1",
        "Ready  2",
        "In progress  1",
        "T-1",
        "Coupon codes",
        "feat · full",
        "waiting for design",
        "▶ dev·fe",
        "40%",
        "all projects",
    ] {
        assert!(s.contains(part), "board lacks {part:?}:\n{s}");
    }
    assert_eq!(ui.column, 0, "starts on the first column with a card");
    assert_eq!(ui.selected_task_id(), Some(2));
}

#[test]
fn movement_keys_walk_the_board_and_the_views() {
    let fx = Fx::seeded();
    for i in 0..12 {
        fx.task(&format!("Extra {i}"), Stack::Backend, Stage::Ready);
    }
    let mut ui = fx.ui();
    press(&mut ui, "l");
    assert_eq!(ui.column, 1);
    press(&mut ui, "j j");
    assert_eq!(ui.rows[1], 2);
    press(&mut ui, "k");
    assert_eq!(ui.rows[1], 1);
    press(&mut ui, "G");
    assert_eq!(ui.rows[1], 13);
    assert!(screen(&ui).contains("Extra 11"), "the column scrolls to the selection");
    press(&mut ui, "g");
    assert_eq!(ui.pending_text(), "g");
    assert!(screen(&ui).contains("g …"));
    press(&mut ui, "g");
    assert_eq!(ui.rows[1], 0);
    assert!(screen(&ui).contains("more"), "hidden cards are counted");
    press(&mut ui, "ctrl-d");
    assert!(ui.rows[1] > 1);
    press(&mut ui, "ctrl-u h h h h");
    assert_eq!((ui.rows[1], ui.column), (0, 0));
    press(&mut ui, "l l l l l l");
    assert_eq!(ui.column, 1, "empty stages are skipped, so Ready is the last stop");
    // An unfinished sequence followed by an unbound key is dropped.
    press(&mut ui, "g z");
    assert_eq!(ui.pending_text(), "");

    for (key, view) in
        [("1 v", View::List), ("2", View::Review), ("3", View::Agents), ("4", View::Projects), ("1", View::Board)]
    {
        press(&mut ui, key);
        assert_eq!(ui.view, view);
    }
    press(&mut ui, "v");
    assert_eq!(ui.view, View::List);
    press(&mut ui, "j j G g g ctrl-d");
    assert!(ui.list_row > 0);
    press(&mut ui, "h l v");
    assert_eq!(ui.view, View::Board);
    // Board and list are one tab: tabs step past the list, and 1 opens the board.
    press(&mut ui, "tab tab shift-tab");
    assert_eq!(ui.view, View::Review);
    press(&mut ui, "shift-tab");
    assert_eq!(ui.view, View::Board);
    press(&mut ui, "v tab");
    assert_eq!(ui.view, View::Review);
    press(&mut ui, "1 v shift-tab");
    assert_eq!(ui.view, View::Config);
    press(&mut ui, "1 v 2 1");
    assert_eq!(ui.view, View::Board);
    press(&mut ui, "4 j k 3 j k 2 j k");
    assert_eq!((ui.project_row, ui.agent_row, ui.review_row), (0, 0, 0));
}

#[test]
fn list_view_sorts_filters_and_searches() {
    let fx = Fx::seeded();
    tasks::edit(
        &fx.app.ctx(),
        ME,
        3,
        crate::services::tasks::TaskPatch { priority: Some(crate::domain::Priority::Urgent), ..Default::default() },
    )
    .unwrap();
    tasks::set_progress(&fx.app.ctx(), ME, 2, 70).unwrap();
    let mut ui = fx.ui();
    press(&mut ui, "1 v");
    let s = screen(&ui);
    assert!(s.contains("PRIORITY") && s.contains("urgent") && s.contains("Checkout page"), "{s}");
    assert_eq!(ui.list_tasks()[0].id, 3, "urgent first");
    // Every order comes both ways: desc then asc, id asc first.
    press(&mut ui, "S");
    assert!(screen(&ui).contains("priority desc") && screen(&ui).contains("progress asc"), "{}", screen(&ui));
    press(&mut ui, "esc");
    for (keys, first, last) in [
        ("S g g j j j j enter", 1, 3),
        ("S g g j j j j j enter", 3, 1),
        ("S g g j j j j j j enter", 2, 3),
        ("S G enter", 1, 2),
        ("S g g j enter", 1, 3),
        ("S g g enter", 3, 2),
    ] {
        press(&mut ui, keys);
        let ids: Vec<i64> = ui.list_tasks().iter().map(|t| t.id).collect();
        assert_eq!((ids[0], ids[2]), (first, last), "after {keys}: {ids:?}");
    }
    assert_eq!((ui.sort, ui.sort_desc), (Sort::Priority, true));
    assert!(screen(&ui).contains("by priority desc"), "{}", screen(&ui));

    press(&mut ui, "/");
    type_text(&mut ui, "cart");
    press(&mut ui, "enter");
    assert_eq!(ui.list_tasks().len(), 1);
    assert!(screen(&ui).contains("⌕ cart"));
    press(&mut ui, "/ ctrl-u");
    type_text(&mut ui, "zzz");
    press(&mut ui, "enter");
    assert!(screen(&ui).contains("No tasks match the current filters."));
    assert_eq!(press(&mut ui, "esc"), None, "the first esc clears filters instead of quitting");
    assert_eq!(toast(&ui), "Filters cleared");
    assert_eq!(ui.list_tasks().len(), 3);

    press(&mut ui, "f j j enter");
    assert_eq!(ui.stack, Some(Stack::Frontend));
    assert_eq!(ui.list_tasks().len(), 1);
    assert!(screen(&ui).contains("frontend   "));
    press(&mut ui, "f g g enter");
    assert_eq!(ui.stack, None);
    tasks::set_archived(&fx.app.ctx(), ME, 1, true).unwrap();
    ui.reload();
    assert_eq!(ui.list_tasks().len(), 2);
    press(&mut ui, "f G enter");
    assert!(ui.show_archived);
    assert_eq!(ui.list_tasks().len(), 3);
    assert!(screen(&ui).contains("with archived"));
    press(&mut ui, "1");
    assert!(screen(&ui).contains("Coupon codes"), "archived cards are drawn");
    press(&mut ui, "esc");
    assert!(!ui.show_archived);
    assert_eq!(press(&mut ui, "esc"), Some(Effect::Quit));
    assert_eq!(press(&mut ui, "ctrl-c"), Some(Effect::Quit));
}

fn hidden(ui: &Ui, key: &str) -> bool {
    match &ui.dialog {
        Some(Dialog::Form { form, .. }) => form.fields.iter().find(|f| f.key == key).unwrap().hidden,
        _ => panic!("no form"),
    }
}

#[test]
fn project_stack_decides_the_fields_shown() {
    let fx = Fx::seeded();
    let input = ProjectInput { name: "api".into(), stack: Some(ProjectStack::Backend), ..Default::default() };
    projects::create(&fx.app.ctx(), ME, input).unwrap();
    let mut ui = fx.ui();
    // The task form offers a stack only while a fullstack project is picked.
    press(&mut ui, "n tab");
    for _ in 0..2 {
        let Some(Dialog::Form { form, .. }) = &ui.dialog else { panic!() };
        assert_eq!(hidden(&ui, "stack"), form.get("project") == "api", "{}", form.get("project"));
        press(&mut ui, "l");
    }
    press(&mut ui, "esc 4");
    // shop is fullstack: both repository paths, no project path.
    let row = ui.data.projects.iter().position(|p| p.name == "shop").unwrap();
    for _ in 0..row {
        press(&mut ui, "j");
    }
    press(&mut ui, "e");
    assert!(!hidden(&ui, "backend") && !hidden(&ui, "frontend") && hidden(&ui, "path"));
    press(&mut ui, "tab tab l");
    assert!(hidden(&ui, "backend") && hidden(&ui, "frontend") && !hidden(&ui, "path"), "standalone");
    press(&mut ui, "l");
    assert!(!hidden(&ui, "backend") && hidden(&ui, "frontend") && hidden(&ui, "path"), "backend");
    press(&mut ui, "l");
    assert!(hidden(&ui, "backend") && !hidden(&ui, "frontend"), "frontend");
    press(&mut ui, "l l tab");
    type_text(&mut ui, "/srv/mono");
    press(&mut ui, "enter");
    let p = fx.app.store.find_project("shop").unwrap();
    assert_eq!(p.stack, ProjectStack::Standalone);
    assert_eq!(p.backend_path.as_deref(), Some(fx.be.path().display().to_string().as_str()), "hidden paths are kept");
    assert_eq!(p.path.as_deref(), Some("/srv/mono"));
}

#[test]
fn project_picker_and_projects_view() {
    let fx = Fx::seeded();
    projects::create(&fx.app.ctx(), ME, ProjectInput { name: "blog".into(), ..Default::default() }).unwrap();
    let mut ui = fx.ui();
    press(&mut ui, "p");
    assert!(screen(&ui).contains("All projects"));
    press(&mut ui, "j enter");
    assert_eq!(ui.project.map(|id| ui.project_name(id).to_string()), Some("blog".to_string()));
    assert!(screen(&ui).contains("Banai   blog"));
    assert!(ui.data.tasks.is_empty());
    press(&mut ui, "p");
    assert!(matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.selected == 1), "opens on the current project");
    press(&mut ui, "k enter");
    assert_eq!(ui.project, None);
    press(&mut ui, "p q");
    assert!(ui.dialog.is_none(), "back closes a picker");

    press(&mut ui, "4");
    let s = screen(&ui);
    assert!(s.contains("PROJECT") && s.contains("shop") && s.contains("Web shop"), "{s}");
    // Edit the selected project: clear the frontend path, change metadata.
    press(&mut ui, "j e");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::EditProject(n), .. }) if n == "shop"));
    press(&mut ui, "tab ctrl-u");
    type_text(&mut ui, "The shop");
    press(&mut ui, "tab tab tab ctrl-u tab tab");
    type_text(&mut ui, "team=core, tier=1");
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Saved project shop");
    let p = fx.app.store.find_project("shop").unwrap();
    assert_eq!((p.description.as_str(), p.frontend_path.as_deref()), ("The shop", None));
    assert_eq!(p.metadata.len(), 2);
    press(&mut ui, "e tab tab tab tab tab tab ctrl-u");
    type_text(&mut ui, "tier=2");
    press(&mut ui, "enter");
    let p = fx.app.store.find_project("shop").unwrap();
    assert_eq!(p.metadata.into_iter().collect::<Vec<_>>(), vec![("tier".to_string(), "2".to_string())]);
    assert_eq!(p.worktrunk, None, "auto unless changed");
    // The last field picks how task worktrees are made.
    press(&mut ui, "e tab tab tab tab tab tab tab");
    assert!(screen(&ui).contains("worktrunk") && screen(&ui).contains("wt is installed"), "{}", screen(&ui));
    press(&mut ui, "l l enter");
    assert_eq!(fx.app.store.find_project("shop").unwrap().worktrunk, Some(false));
    // A bad value keeps the form open with the reason.
    press(&mut ui, "e tab tab tab tab tab tab ctrl-u");
    type_text(&mut ui, "novalue");
    press(&mut ui, "enter");
    assert!(form_error(&ui).contains("novalue"));
    assert!(screen(&ui).contains("novalue"));
    press(&mut ui, "esc");

    // enter shows that project's tasks.
    press(&mut ui, "enter");
    assert_eq!(ui.view, View::Board);
    assert_eq!(ui.project.map(|id| ui.project_name(id).to_string()), Some("shop".to_string()));
    // A new project from the projects view, then archive it.
    press(&mut ui, "4 n");
    type_text(&mut ui, "docs");
    press(&mut ui, "enter");
    assert_eq!(ui.data.projects.len(), 3);
    press(&mut ui, "d d");
    assert!(screen(&ui).contains("Archive project docs?"));
    press(&mut ui, "n");
    assert_eq!(ui.data.projects.len(), 3);
    press(&mut ui, "d d y");
    assert_eq!(toast(&ui), "Archived project docs");
    assert_eq!(ui.data.projects.len(), 2);
    // The filter drops away when its project is archived.
    press(&mut ui, "G d d enter");
    assert_eq!(ui.project, None);
}

#[test]
fn task_form_creates_and_edits_tasks() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "n");
    // Rewriting is on by default; switched off, the form is the one it always was.
    assert!(screen(&ui).contains("task in your words") && !screen(&ui).contains("acceptance criteria"));
    press(&mut ui, "shift-tab h tab tab");
    let s = screen(&ui);
    assert!(s.contains("New task") && s.contains("acceptance criteria") && s.contains("enter  save"), "{s}");
    press(&mut ui, "enter");
    assert!(form_error(&ui).contains("title"), "{}", form_error(&ui));
    type_text(&mut ui, "Wishlist");
    // type → fix, stack → full-stack, priority → high, start in → ready
    press(&mut ui, "tab l tab l l tab l tab l tab");
    type_text(&mut ui, "opus");
    press(&mut ui, "tab");
    type_text(&mut ui, "https://tracker/W-1");
    press(&mut ui, "tab tab");
    type_text(&mut ui, "Customers keep a list");
    // The long fields open in the editor with ctrl-e.
    press(&mut ui, "tab");
    assert_eq!(press(&mut ui, "ctrl-e"), Some(Effect::Editor(String::new())));
    ui.editor_done("Save items\nfor later\n");
    press(&mut ui, "tab tab tab");
    assert_eq!(press(&mut ui, "ctrl-e"), Some(Effect::Editor(String::new())));
    ui.editor_done("Lists persist\n\nLists are private\n");
    // Multi-line fields show their lines in a text box, not joined with ⏎.
    let s = screen(&ui);
    assert!(s.contains("Lists are private") && !s.contains("⏎"), "{s}");
    press(&mut ui, "ctrl-s");
    assert_eq!(toast(&ui), "Created T-4");
    assert_eq!((ui.column, ui.selected_task_id()), (1, Some(4)), "the new task is selected");
    let d = tasks::detail(&fx.app.ctx(), 4).unwrap();
    assert_eq!((d.task.title.as_str(), d.task.stage, d.task.stack), ("Wishlist", Stage::Ready, Stack::FullStack));
    assert_eq!(d.task.kind.as_str(), "fix");
    assert_eq!(d.task.priority.as_str(), "high");
    assert_eq!((d.task.model.as_deref(), d.task.link.as_deref()), (Some("opus"), Some("https://tracker/W-1")));
    assert_eq!((d.task.description.as_str(), d.task.goal.as_str()), ("Save items\nfor later", "Customers keep a list"));
    assert_eq!(
        d.criteria.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        vec!["Lists persist", "Lists are private"]
    );
    assert_eq!(d.task.branch, "fix/t-4-wishlist");

    // Edit it: the form is prefilled and the project defaults to the task's.
    press(&mut ui, "1 v e");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::EditTask(4), form }) if form.get("title") == "Wishlist" && form.get("model") == "opus")
    );
    press(&mut ui, "ctrl-u");
    type_text(&mut ui, "Wish list");
    press(&mut ui, "tab tab tab tab ctrl-u enter");
    assert_eq!(toast(&ui), "Saved T-4");
    let t = fx.app.store.task(4).unwrap();
    assert_eq!((t.title.as_str(), t.model), ("Wish list", None));
    // Once agents have claimed the task its branch can no longer be renamed.
    fx.claim(4, AgentStack::Be);
    ui.reload();
    press(&mut ui, "e");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { form, .. }) if !form.fields.iter().any(|f| f.key == "branch")));
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Saved T-4");
    // The new-task form starts from the selected task's project.
    press(&mut ui, "n");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { form, .. }) if form.get("project") == "shop" && form.focus == 1));
    press(&mut ui, "esc");
    assert!(ui.dialog.is_none());
}

#[test]
fn task_actions_from_the_board() {
    let fx = Fx::seeded();
    tasks::edit(
        &fx.app.ctx(),
        ME,
        2,
        crate::services::tasks::TaskPatch { link: Some("https://t/2".into()), ..Default::default() },
    )
    .unwrap();
    let mut ui = fx.ui();
    assert_eq!(ui.selected_task_id(), Some(2));
    assert_eq!(press(&mut ui, "y y"), Some(Effect::Copy("T-2".into())));
    assert_eq!(press(&mut ui, "y b"), Some(Effect::Copy("feat/t-2-fix-cart-total".into())));
    assert_eq!(toast(&ui), "Copied feat/t-2-fix-cart-total");
    assert_eq!(press(&mut ui, "o"), Some(Effect::OpenLink("https://t/2".into())));

    // > moves the card and the selection follows it.
    press(&mut ui, ">");
    assert_eq!(toast(&ui), "Moved T-2 to Ready");
    assert_eq!((ui.column, ui.selected_task_id()), (1, Some(2)));
    press(&mut ui, "<");
    assert_eq!((ui.column, ui.selected_task_id()), (0, Some(2)));
    press(&mut ui, "<");
    assert_eq!(toast(&ui), "T-2 is already in Backlog");
    // A person cannot push a task into Review or Done by hand.
    press(&mut ui, "m");
    assert!(screen(&ui).contains("Move T-2 to"));
    press(&mut ui, "G enter");
    assert!(ui.toast.as_ref().is_some_and(|t| t.error) || matches!(ui.dialog, Some(Dialog::Text(_))), "refused");
    press(&mut ui, "esc");
    assert_eq!(fx.app.store.task(2).unwrap().stage, Stage::Backlog);
    press(&mut ui, "m j enter");
    assert_eq!(fx.app.store.task(2).unwrap().stage, Stage::Ready);

    press(&mut ui, "b");
    press(&mut ui, "enter");
    assert!(!form_error(&ui).is_empty(), "a reason is required");
    type_text(&mut ui, "waiting for design");
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Blocked T-2");
    assert!(screen(&ui).contains("⊘ waiting for desi"), "{}", screen(&ui));
    press(&mut ui, "b");
    assert_eq!(toast(&ui), "Unblocked T-2");

    press(&mut ui, "c");
    type_text(&mut ui, "Totals match the invoice");
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Added criterion 3");
    press(&mut ui, "space");
    assert!(toast(&ui).contains("Open a task"), "ticking needs the detail view");
    press(&mut ui, "k o");
    assert_eq!(toast(&ui), "T-1 has no link");

    press(&mut ui, "d d");
    assert!(screen(&ui).contains("Archive T-1?"));
    press(&mut ui, "x");
    assert!(ui.dialog.is_some(), "other keys do nothing in a confirmation");
    press(&mut ui, "q");
    assert!(ui.dialog.is_none());
    press(&mut ui, "d d enter");
    assert_eq!(toast(&ui), "Archived T-1");
    assert!(fx.app.store.task(1).unwrap().archived);
}

#[test]
fn detail_view_tabs_criteria_and_notes() {
    let fx = Fx::seeded();
    let t = fx.task("Order history", Stack::Backend, Stage::Ready);
    fx.submit(&t);
    tasks::edit(
        &fx.app.ctx(),
        ME,
        t.id,
        crate::services::tasks::TaskPatch {
            description: Some("Show past orders".into()),
            constraints: Some("No new tables".into()),
            definition_of_done: Some("Reviewed".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut ui = fx.ui();
    press(&mut ui, "2 enter");
    let s = screen(&ui);
    for part in [
        "T-4",
        "Order history",
        "● Review",
        "Overview",
        "Activity",
        "Description",
        "Show past orders",
        "Constraints",
        "Acceptance criteria · 2 of 2",
        "Definition of done",
        "Details",
        "feat/t-4-order-history",
        "Agents · 1",
        "dev·be",
        "Usage · 485.4k tokens · $0.15 est.",
        "dev·be · 485.4k tok · $0.15",
        "cache read",
        "450.0k",
        "$0.15",
    ] {
        assert!(s.contains(part), "detail lacks {part:?}:\n{s}");
    }
    // Narrow screens drop the sidebar but keep the content.
    let narrow = screen_sized(&ui, 80, 24);
    assert!(narrow.contains("Show past orders") && !narrow.contains("cache read"), "{narrow}");

    press(&mut ui, "j space");
    assert_eq!(toast(&ui), "Criterion 2 is open again");
    assert!(screen(&ui).contains("○ 2. It is tested"));
    press(&mut ui, "space k space");
    assert_eq!(toast(&ui), "Criterion 1 is open again");
    assert!(screen(&ui).contains("Acceptance criteria · 1 of 2"));
    press(&mut ui, "c");
    type_text(&mut ui, "It is fast");
    press(&mut ui, "enter");
    assert!(screen(&ui).contains("3. It is fast"));
    press(&mut ui, "enter");
    assert!(ui.detail.is_some(), "enter does nothing more inside the detail view");

    press(&mut ui, "l");
    let d = ui.detail.as_ref().unwrap();
    assert_eq!((d.task, d.tab), (4, Tab::Agent), "the tab after Overview, on the same task");
    let s = screen(&ui);
    assert!(s.contains("Overview   Agent 1   Activity"), "{s}");
    // The same table as the agents view, without the task column.
    // One card per agent: state and name, progress and figures, last note.
    let at = s
        .lines()
        .position(|l| l.contains("✓ submitted  dev-feat-t-4-order-history-be"))
        .unwrap_or_else(|| panic!("{s}"));
    let card: Vec<&str> = s.lines().skip(at - 1).take(5).collect();
    assert!(card[0].contains("╭") && card[4].contains("╰"), "{card:#?}");
    assert!(card[2].contains("100% · just now · sonnet · ctx 48% · 485.4k tok · $0.15"), "{card:#?}");
    assert!(card[3].contains("All done"), "{card:#?}");
    assert!(s.contains("Agents · 1") && s.contains("cache read"), "the sidebar stays:\n{s}");
    press(&mut ui, "l");
    let s = screen(&ui);
    assert!(s.contains("agent.claimed") && s.contains("task.moved") && s.contains("00:00  me "), "{s}");
    press(&mut ui, "tab");
    let s = screen(&ui);
    assert!(s.contains("ran the tests") && s.contains("▲") && s.contains("one test is slow"), "{s}");
    press(&mut ui, "l");
    let s = screen(&ui);
    assert!(
        s.contains("✓ test · unit tests · ran by banai")
            && s.contains("$ cargo test")
            && s.contains("12 passed")
            && s.contains("exit 0"),
        "{s}"
    );
    press(&mut ui, "l");
    let s = screen(&ui);
    assert!(s.contains("decision") && s.contains("Kept the old API"), "{s}");
    press(&mut ui, "n");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::Note(4), .. })));
    type_text(&mut ui, "Check the index");
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Note added");
    assert!(screen(&ui).contains("Check the index"));
    press(&mut ui, "l");
    assert_eq!(ui.detail.as_ref().unwrap().tab, Tab::Overview, "tabs wrap around");
    press(&mut ui, "h shift-tab");
    assert_eq!(ui.detail.as_ref().unwrap().tab, Tab::Evidence);

    // Actions work on the open task; 1-5 leave the detail view.
    assert_eq!(press(&mut ui, "y y"), Some(Effect::Copy("T-4".into())));
    press(&mut ui, "esc");
    assert!(ui.detail.is_none());
    press(&mut ui, "enter 1 v");
    assert!(ui.detail.is_none() && ui.view == View::List);
    // If the task disappears while open, the view closes instead of failing.
    press(&mut ui, "enter");
    let open = ui.detail.as_ref().unwrap().task;
    ui.detail.as_mut().unwrap().task = 999;
    ui.reload();
    assert!(ui.detail.is_none(), "task {open} was replaced by a missing id");
}

#[test]
fn detail_view_scrolls_and_follows_the_log() {
    let fx = Fx::seeded();
    let name = fx.claim(1, AgentStack::Be);
    for i in 0..80 {
        agents::log(
            &fx.app.ctx(),
            &name,
            if i % 9 == 0 { LogLevel::Error } else { LogLevel::Info },
            &format!("step {i}"),
        )
        .unwrap();
    }
    let mut ui = fx.ui();
    press(&mut ui, "1 v F");
    let d = ui.detail.clone().unwrap();
    assert!((d.tab, d.follow) == (Tab::Logs, true));
    let s = screen(&ui);
    assert!(s.contains("following") && s.contains("step 79") && !s.contains("step 0 "), "{s}");
    press(&mut ui, "k");
    assert!(!ui.detail.as_ref().unwrap().follow, "scrolling stops following");
    press(&mut ui, "g g");
    assert!(screen(&ui).contains("step 0"));
    press(&mut ui, "ctrl-d j");
    let scroll = ui.detail.as_ref().unwrap().scroll;
    assert!(scroll > 5, "{scroll}");
    press(&mut ui, "ctrl-u G");
    assert_eq!(ui.detail.as_ref().unwrap().scroll, ui.max_scroll.get());
    assert!(screen(&ui).contains("step 79"));
    // Other tabs with nothing in them say so.
    press(&mut ui, "l");
    assert!(screen(&ui).contains("No evidence yet"));
    press(&mut ui, "l");
    assert!(screen(&ui).contains("No notes yet"));
    press(&mut ui, "esc 1 l enter l l l");
    assert!(screen(&ui).contains("No log lines yet"));
}

#[test]
fn start_dialog_asks_before_using_an_existing_branch() {
    use crate::infra::git::GitCli;
    use crate::ports::Git;
    let fx = Fx::seeded();
    GitCli.create_branch(fx.be.path(), "feat/t-1-coupon-codes", "main").unwrap();
    let mut ui = fx.ui();
    press(&mut ui, "l s enter");
    assert!(matches!(&ui.dialog, Some(Dialog::Confirm(c)) if matches!(c.purpose, ConfirmPurpose::Reuse(_))));
    let s = screen(&ui);
    assert!(s.contains("The task branch already exists") && s.contains("new branch"), "{s}");
    assert!(!fx.shell.lines().iter().any(|l| l.contains("new-session")), "nothing starts before the answer");
    // Esc cancels: nothing is started or renamed.
    press(&mut ui, "esc");
    assert!(ui.dialog.is_none() && fx.app.store.sessions().unwrap().is_empty());
    // n leaves the old branch and starts on a new one.
    press(&mut ui, "s enter n");
    assert!(toast(&ui).starts_with("Started dev-feat-t-1-coupon-codes-2-be"), "{}", toast(&ui));
    assert_eq!(fx.app.store.task(1).unwrap().branch, "feat/t-1-coupon-codes-2");
    assert!(GitCli.branch_exists(fx.be.path(), "feat/t-1-coupon-codes").unwrap());
}

#[test]
fn start_dialog_attaches_files_per_agent_when_switched_on() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "l s shift-tab l");
    let s = screen(&ui);
    assert!(s.contains("FILES") && ui_focus_key(&ui) == "attach", "{s}");
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("spec.pdf");
    std::fs::write(&spec, "x").unwrap();
    // The first agent's row: role, side, runner, model, prompt, extra, files.
    press(&mut ui, "tab tab tab tab tab tab tab");
    assert_eq!(ui_focus_key(&ui), "files.0");
    assert_eq!(press(&mut ui, "enter"), Some(Effect::PickFiles));
    ui.files_picked("/tmp/pkg.deb");
    assert!(form_error(&ui).contains("cannot be attached"), "{}", form_error(&ui));
    ui.files_picked(&spec.display().to_string());
    press(&mut ui, "ctrl-s");
    let starts: Vec<String> = fx.shell.lines().into_iter().filter(|l| l.contains("tmux new-session")).collect();
    assert_eq!(starts.len(), 2, "{}", toast(&ui));
    assert!(starts[0].contains("## Attached files") && starts[0].contains("spec.pdf"), "{}", starts[0]);
    assert!(!starts[1].contains("Attached files"), "the other agent got no files");
}

#[test]
fn a_standalone_projects_start_dialog_has_no_side() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let mut p = fx.app.store.find_project("shop").unwrap();
    (p.stack, p.path) = (ProjectStack::Standalone, Some(fx.be.path().display().to_string()));
    fx.app.store.update_project(&p).unwrap();
    fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let mut ui = fx.ui();
    press(&mut ui, "l s");
    assert_eq!(ui.selected_task_id(), Some(1));
    let s = screen(&ui);
    assert!(s.contains("SESSION NAME") && !s.contains("SIDE"), "{s}");
    assert!(s.contains("dev-feat-t-1-coupon-codes ") && !s.contains("coupon-codes-be"), "{s}");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Form { form, .. }) if form.fields.iter().any(|f| f.key == "side.0" && f.hidden))
    );
    press(&mut ui, "ctrl-s");
    assert!(toast(&ui).starts_with("Started dev-feat-t-1-coupon-codes"), "{}", toast(&ui));
    assert_eq!(fx.app.store.session("dev-feat-t-1-coupon-codes").unwrap().stack, AgentStack::Be);
}

#[test]
fn start_dialog_launches_agents_in_tmux() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "l s");
    assert_eq!(ui.selected_task_id(), Some(1));
    let s = screen(&ui);
    for part in ["Start agents on T-1", "RUNNER", "EXTRA PROMPT", "PROMPT", "ROLE", "SESSION NAME", "ctrl-a  add agent"]
    {
        assert!(s.contains(part), "start dialog lacks {part:?}:\n{s}");
    }
    // Add a third agent, give it a role and a model, then remove the second.
    // Attaching files is off at first: no files column, and the file fields are hidden.
    assert!(matches!(&ui.dialog, Some(Dialog::Form { form, .. })
        if form.get("attach") == "off" && form.focus == 1
            && form.fields.iter().filter(|f| f.key.starts_with("files.")).all(|f| f.hidden)));
    assert!(!s.contains("FILES"), "{s}");
    press(&mut ui, "ctrl-a");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { form, .. }) if form.fields.len() == 22 && form.focus == 15));
    press(&mut ui, "ctrl-u");
    type_text(&mut ui, "qa");
    // The model is picked from the runner's configured models.
    press(&mut ui, "tab tab tab l l");
    press(&mut ui, "shift-tab shift-tab shift-tab shift-tab ctrl-x");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Form { form, .. }) if form.fields.len() == 15 && form.get("role.1") == "qa" && form.get("model.1") == "opus")
    );
    press(&mut ui, "ctrl-x ctrl-x");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { form, .. }) if form.fields.len() == 8), "the last agent stays");
    // Each agent can get its own extra prompt.
    press(&mut ui, "ctrl-a tab tab tab tab tab");
    type_text(&mut ui, "Focus on the API");
    press(&mut ui, "enter");
    let started = toast(&ui);
    assert!(started.starts_with("Started dev-feat-t-1-coupon-codes-be, ") && started.contains("-fe"), "{started}");
    let lines = fx.shell.lines();
    let starts: Vec<&String> = lines.iter().filter(|l| l.contains("tmux new-session")).collect();
    assert_eq!(starts.len(), 2, "{lines:#?}");
    assert!(!starts[0].contains("Focus on the API") && starts[1].contains("Focus on the API"), "{starts:#?}");
    let t = fx.app.store.task(1).unwrap();
    assert_eq!((t.runner.as_deref(), t.stage), (Some("claude"), Stage::InProgress));

    // The agents view lists them; the footer shows what can be done.
    press(&mut ui, "3");
    let s = screen(&ui);
    assert!(s.contains("dev-feat-t-1-coupon-codes-be") && s.contains("starting") && s.contains("A  attach"), "{s}");
    assert_eq!(ui.selected_task_id(), Some(1));
    assert_eq!(press(&mut ui, "A"), None);
    assert_eq!(live(&ui).len(), 1, "drawn here, not handed to tmux");
    press(&mut ui, "ctrl-q");

    // Group, filter and search the agents; mark two and attach side by side.
    press(&mut ui, "S j enter");
    assert_eq!(ui.agent_group, AgentGroup::Task);
    let s = screen(&ui);
    assert!(s.contains("by task") && s.contains("TASK") && s.contains("T-1"), "{s}");
    press(&mut ui, "f");
    assert!(screen(&ui).contains("Show agents"));
    press(&mut ui, "j enter");
    assert_eq!(ui.agent_status, Some(AgentStatus::Starting));
    press(&mut ui, "/");
    type_text(&mut ui, "codes-fe");
    press(&mut ui, "enter");
    assert_eq!(ui.agent_rows().len(), 1, "the search narrows to one");
    assert!(screen(&ui).contains("“codes-fe”"));
    press(&mut ui, "esc");
    assert!(!ui.agent_filtered() && ui.agent_rows().len() == 2, "esc clears agent filters");
    press(&mut ui, "space space");
    assert_eq!(ui.agent_marks.len(), 2);
    assert!(screen(&ui).contains("2 marked"));
    assert_eq!(press(&mut ui, "A"), None);
    assert_eq!(live(&ui).len(), 2, "marked agents side by side");
    press(&mut ui, "ctrl-q esc");
    assert!(ui.agent_marks.is_empty());
    press(&mut ui, "S enter");

    // From the task, with two running agents, banai asks which one, or all.
    // Enter on an agent asks what to open: watching first, its task last.
    press(&mut ui, "enter");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("{:?}", ui.dialog) };
    let values: Vec<&str> = p.items.iter().map(|i| i.value.split(':').next().unwrap()).collect();
    assert_eq!((p.selected, values), (0, vec!["watch", "attach", "stop", "task"]));
    press(&mut ui, "j j j enter");
    assert!(ui.detail.is_some());
    press(&mut ui, "A");
    assert!(screen(&ui).contains("Attach to which agent?") && screen(&ui).contains("All 2 side by side"));
    press(&mut ui, "j j enter");
    assert!(live(&ui).len() == 1 && live(&ui)[0].ends_with("-fe"), "{:?}", live(&ui));
    press(&mut ui, "ctrl-q A enter");
    assert_eq!(live(&ui).len(), 2);
    press(&mut ui, "ctrl-q");

    press(&mut ui, "X");
    assert!(screen(&ui).contains("Stop which agent?") && screen(&ui).contains("All 2"));
    press(&mut ui, "enter");
    assert!(screen(&ui).contains("Stop all 2 agents?"));
    press(&mut ui, "esc X j enter");
    assert!(screen(&ui).contains("Stop dev-feat-t-1-coupon-codes-be?"));
    press(&mut ui, "y");
    assert_eq!(toast(&ui), "Stopped dev-feat-t-1-coupon-codes-be");
    assert!(fx.shell.lines().iter().any(|l| l.contains("kill-session")));
    // One agent left: X goes straight to the confirmation.
    press(&mut ui, "X");
    assert!(matches!(&ui.dialog, Some(Dialog::Confirm(c)) if c.title.ends_with("-fe?")));
    press(&mut ui, "y X");
    assert_eq!(toast(&ui), "No running agent here");
    press(&mut ui, "A");
    assert_eq!(toast(&ui), "No running agent here");

    // Resume: all, or one by name.
    press(&mut ui, "R");
    assert!(screen(&ui).contains("Resume agents of T-1") && screen(&ui).contains("All 2"));
    press(&mut ui, "j enter");
    assert!(screen(&ui).contains("Resume T-1") && screen(&ui).contains("dev·be"), "{}", screen(&ui));
    type_text(&mut ui, "Rebase on main first");
    let before = fx.shell.lines().len();
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Resumed dev-feat-t-1-coupon-codes-be");
    assert!(fx.shell.lines()[before..].iter().any(|l| l.contains("Rebase on main first")));
    // All: the stopped one restarts, the running one is attached to.
    press(&mut ui, "R enter enter");
    assert_eq!(toast(&ui), "Resumed dev-feat-t-1-coupon-codes-fe, dev-feat-t-1-coupon-codes-be");
    assert_eq!(live(&ui), ["dev-feat-t-1-coupon-codes-be"]);
    press(&mut ui, "ctrl-q");
    // Both run now: R offers to attach, or to type a prompt into one.
    press(&mut ui, "R");
    assert!(screen(&ui).contains("running: attach, or type a prompt"), "{}", screen(&ui));
    press(&mut ui, "j enter");
    type_text(&mut ui, "Check CI");
    let before = fx.shell.lines().len();
    press(&mut ui, "enter");
    assert_eq!(live(&ui), ["dev-feat-t-1-coupon-codes-be"]);
    press(&mut ui, "ctrl-q");
    let sent = &fx.shell.lines()[before..];
    assert!(sent.iter().any(|l| l.contains("send-keys") && l.contains("Check CI")), "{sent:?}");
    assert!(!sent.iter().any(|l| l.contains("new-session")), "nothing restarts: {sent:?}");
    // Stopping the selected agent from the agents view.
    press(&mut ui, "3 X y");
    assert!(toast(&ui).starts_with("Stopped dev-feat"));
    // A stopped agent's terminal is gone: A offers to watch it read-only or resume its conversation.
    assert_eq!(press(&mut ui, "G A"), None);
    assert!(screen(&ui).contains("Watch conversation") && screen(&ui).contains("Resume conversation"));
    press(&mut ui, "j enter");
    assert_eq!(live(&ui).len(), 1);
    assert!(fx.shell.lines().iter().any(|l| l.contains("new-session") && l.contains("claude --resume")));
    press(&mut ui, "ctrl-q");
}

#[test]
fn sending_back_chooses_agents_and_a_stage() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let name = fx.submit(&t);
    let mut ui = fx.ui();
    press(&mut ui, "2 r");
    let s = screen(&ui);
    // A long session name is shortened so its choices fit beside it; the hint names it in full.
    assert!(s.contains("send to") && s.contains("new agent") && s.contains("dev·be (submitted)"), "{s}");
    assert!(s.contains("resume with feedback") && s.contains("restart fresh"), "{s}");
    type_text(&mut ui, "Handle expired codes");
    // Stage: Ready. The earlier agent: resume with the feedback.
    press(&mut ui, "tab l tab");
    assert!(screen(&ui).contains(&name), "{}", screen(&ui));
    press(&mut ui, "l enter");
    assert_eq!(toast(&ui), "Sent T-1 back to Ready; agents start when you resume it");
    assert!(fx.shell.lines().iter().all(|l| !l.contains("new-session")), "nothing started");
    let d = crate::services::review::open_dispatch(&fx.app.ctx(), t.id).unwrap().unwrap();
    assert_eq!(d.targets, vec![crate::domain::FeedbackTarget::new(crate::domain::FeedbackAction::Resume, &name)]);

    // Resume offers the saved feedback first and runs it.
    press(&mut ui, "1 h h h h l R");
    assert!(screen(&ui).contains("Saved review feedback #1"), "{}", screen(&ui));
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "feedback #1 done: 1/1 agents reached");
    let line = fx.shell.lines().into_iter().find(|l| l.contains("new-session")).unwrap();
    assert!(line.contains("Handle expired codes"), "{line}");
    assert_eq!(fx.app.store.task(t.id).unwrap().stage, Stage::InProgress);
}

#[test]
fn attach_works_from_every_task_view_in_every_stage() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let spec = crate::domain::AgentSpec::parse("dev:be").unwrap();
    let request = crate::services::launch::StartRequest { task: t.id, agents: vec![spec], ..Default::default() };
    let name = fx.app.launcher(&ctx).start(ME, request).unwrap().remove(0).session.name;
    let mut ui = fx.ui();
    // Board (column of the stage), list and the task details, each with A.
    let check = |ui: &mut Ui, column: usize, what: &str| {
        ui.reload();
        let board = format!("1 h h h h{}", " l".repeat(column));
        for keys in [format!("{board} A"), "1 v A".to_string(), format!("{board} enter A")] {
            press(ui, &keys);
            assert_eq!(
                live(ui),
                std::slice::from_ref(&name),
                "{what}: {keys}, toast {:?}",
                ui.toast.as_ref().map(|t| t.text.clone())
            );
            press(ui, "ctrl-q esc");
        }
    };
    check(&mut ui, 2, "in progress, agent starting");

    let submit = |fx: &Fx| {
        agents::claim(&fx.app.ctx(), t.id, ClaimRequest { name: Some(name.clone()), ..Default::default() }).unwrap();
        fx.evidence(&name);
        fx.meet_criteria(t.id, &name);
        agents::submit(&fx.app.ctx(), &name, "done").unwrap();
    };
    submit(&fx);
    check(&mut ui, 3, "review, agent submitted");

    crate::services::review::request_changes(&ctx, ME, t.id, "Again").unwrap();
    check(&mut ui, 2, "in progress, agent stopped with its terminal open");

    fx.clock.advance(chrono::Duration::seconds(60));
    submit(&fx);
    crate::services::review::approve(&ctx, &GitCli, ME, t.id, None, false).unwrap();
    check(&mut ui, 4, "done, agent submitted");

    // Once the terminal has ended there is nothing to attach to.
    fx.shell.end_all();
    ui.reload();
    assert_eq!(press(&mut ui, "1 h h h h l l l l A"), None);
    assert_eq!(toast(&ui), "No running agent here");
}

fn footer_line(ui: &Ui) -> String {
    screen(ui).lines().rfind(|l| l.contains(" tokens · ")).unwrap_or_default().to_string()
}

#[test]
fn footer_usage_total_follows_the_saved_time_range() {
    let mut fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let dev =
        agents::claim(&fx.app.ctx(), t.id, ClaimRequest { role: "dev".into(), ..Default::default() }).unwrap().name;
    let old = TokenCounts { input: 700_000, ..Default::default() };
    agents::report_usage(&fx.app.ctx(), &dev, "claude-sonnet-5-5", old, Some("m1")).unwrap();
    fx.clock.advance(chrono::Duration::days(2));
    let new = TokenCounts { input: 5_000, ..Default::default() };
    agents::report_usage(&fx.app.ctx(), &dev, "claude-sonnet-5-5", new, Some("m2")).unwrap();
    {
        let ui = fx.ui();
        let footer = footer_line(&ui);
        assert!(footer.contains("today · 5.0k tokens"), "today by default: {footer}");
        // Every view's footer offers the leader menu.
        assert!(footer.contains(", ") && footer.contains("menu"), "{footer}");
    }
    {
        let mut ui = fx.ui();
        press(&mut ui, "U");
        assert!(screen(&ui).contains("Token and cost total over"));
        assert_eq!(press(&mut ui, "k enter"), Some(Effect::Reload("Usage total: Last 24 hours".into())));
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    assert_eq!(fx.app.cfg.ui.usages, "24h");
    assert!(std::fs::read_to_string(&fx.app.paths.config_file).unwrap().contains("usages = \"24h\""));
    {
        let ui = fx.ui();
        let footer = footer_line(&ui);
        assert!(footer.contains("24h · 5.0k tokens"), "{footer}");
        // Custom: a bad length is explained, a good one saved.
        let mut ui = ui;
        press(&mut ui, "U G enter ctrl-u");
        type_text(&mut ui, "3y");
        assert_eq!(press(&mut ui, "enter"), None);
        assert!(form_error(&ui).contains("must be all, today"), "{}", form_error(&ui));
        press(&mut ui, "ctrl-u");
        type_text(&mut ui, "3d");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved ui.usages".into())));
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    let mut ui = fx.ui();
    assert!(footer_line(&ui).contains("3d · 705.0k tokens"), "{}", footer_line(&ui));
    // The custom range is offered as the current choice next time.
    press(&mut ui, "U");
    assert!(matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.items[p.selected].value == "3d"));
}

#[test]
fn agents_show_how_full_their_context_is() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let dev = agents::claim(&ctx, t.id, ClaimRequest { role: "dev".into(), ..Default::default() }).unwrap().name;
    let first = TokenCounts { input: 150_000, ..Default::default() };
    agents::report_usage(&ctx, &dev, "claude-sonnet-5-5", first, Some("m1")).unwrap();
    // Only the latest response counts, and its output is not part of the context.
    // Sonnet 5.5 has a 1M window, as in Claude Code: 250k of prompt is 25%.
    let latest = TokenCounts { input: 10_000, cache_read: 240_000, output: 9_999, ..Default::default() };
    agents::report_usage(&ctx, &dev, "claude-sonnet-5-5", latest, Some("m2")).unwrap();

    let mut ui = fx.ui();
    press(&mut ui, "3");
    let s = screen(&ui);
    assert!(s.contains("CONTEXT"), "{s}");
    let row = s.lines().find(|l| l.contains(&dev)).unwrap_or_else(|| panic!("{s}"));
    assert!(row.contains(" 25% "), "{row}");

    press(&mut ui, "1 h h h h l l enter");
    let s = screen(&ui);
    assert!(s.contains("ctx 25%"), "{s}");
}

#[test]
fn clicking_an_agent_attaches_and_usage_shows_tokens_and_cost() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let spec = crate::domain::AgentSpec::parse("dev:be").unwrap();
    let request = crate::services::launch::StartRequest { task: t.id, agents: vec![spec], ..Default::default() };
    let dev = fx.app.launcher(&ctx).start(ME, request).unwrap().remove(0).session.name;
    let qa = agents::claim(&ctx, t.id, ClaimRequest { role: "qa".into(), ..Default::default() }).unwrap().name;
    let priced = TokenCounts { input: 1_000_000, ..Default::default() };
    agents::report_usage(&ctx, &dev, "claude-sonnet-5-5", priced, Some("m1")).unwrap();
    let unpriced = TokenCounts { output: 500_000, ..Default::default() };
    agents::report_usage(&ctx, &qa, "mystery-model", unpriced, Some("m2")).unwrap();
    let price = crate::domain::usage::price_for(&fx.app.cfg.pricing, "claude-sonnet-5-5").unwrap().cost(&priced);
    let cost = crate::domain::usage::format_cost(Some(price));

    let mut ui = fx.ui();
    press(&mut ui, "3");
    let s = screen(&ui);
    // Totals: every token, and the cost of the priced ones; an unpriced agent has no cost, not $0.
    assert!(s.contains(&format!("Sessions · 2 · 1.50M tokens · {cost}")), "{s}");
    let qa_row = s.lines().find(|l| l.contains(&qa)).unwrap();
    assert!(qa_row.contains("500.0k") && qa_row.contains("—") && !qa_row.contains("$0.00"), "{qa_row}");

    // Agents view: click selects, a second click opens the agent, like enter.
    let dev_row = ui.agent_rows().iter().position(|s| s.name == dev).unwrap();
    press(&mut ui, "g g");
    if dev_row == 0 {
        press(&mut ui, "j");
    } else {
        press(&mut ui, "k");
    }
    assert_eq!(click(&mut ui, &dev), None, "the first click selects");
    assert!(ui.dialog.is_none());
    click(&mut ui, &dev);
    assert!(
        matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.selected == 0 && p.items[0].value == format!("watch:{dev}"))
    );
    press(&mut ui, "j enter");
    assert_eq!(live(&ui), std::slice::from_ref(&dev));
    press(&mut ui, "ctrl-q");
    // An agent without a terminal is explained, not attached.
    assert_eq!(click(&mut ui, &qa), None);
    assert_eq!(click(&mut ui, &qa), None);
    press(&mut ui, "j enter");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Text(t)) if t.lines.join(" ").contains("was not started by banai")),
        "{:?}",
        ui.dialog
    );
    press(&mut ui, "esc");

    // Task details: the sidebar lists the agents and a click on one opens it, like enter.
    press(&mut ui, "esc 1 h h h h l l enter");
    let s = screen(&ui);
    assert!(s.contains("Agents · 2") && s.contains("Usage · 1.50M tokens"), "{s}");
    // One line per agent: name · tokens · cost.
    let dev_usage = s.lines().find(|l| l.contains("1.00M tok · $")).unwrap_or_else(|| panic!("{s}"));
    assert!(!dev_usage.contains("500.0k"), "{dev_usage}");
    assert!(s.lines().any(|l| l.contains("500.0k tok · —") && !l.contains("1.00M")), "{s}");
    click(&mut ui, "dev-feat-t-1");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.selected == 0 && p.items[0].value == format!("watch:{dev}"))
    );
    press(&mut ui, "j enter");
    assert_eq!(live(&ui), std::slice::from_ref(&dev));

    // The Agent tab is the agents view for this task: a click selects a card, a second one opens the agent.
    press(&mut ui, "ctrl-q l");
    let s = screen(&ui);
    assert!(s.contains(&format!("starting  {dev}")) && s.contains(&format!("working  {qa}")), "{s}");
    let rows = ui.data.detail.as_ref().unwrap().agents.clone();
    let at = rows.iter().position(|a| a.name == dev).unwrap();
    press(&mut ui, if at == 0 { "j" } else { "g g" });
    let row = dev.clone();
    assert_eq!(click(&mut ui, &row), None, "the first click selects:\n{s}");
    assert_eq!(ui.detail.as_ref().map(|d| (d.tab, d.scroll)), Some((Tab::Agent, at)));
    click(&mut ui, &row);
    assert!(
        matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.selected == 0 && p.items[0].value == format!("watch:{dev}"))
    );
    press(&mut ui, "j enter");
    assert_eq!(live(&ui), std::slice::from_ref(&dev));

    // Enter asks what to do with the selected agent; watching comes first.
    press(&mut ui, "ctrl-q enter");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("{:?}", ui.dialog) };
    let values: Vec<&str> = p.items.iter().map(|i| i.value.split(':').next().unwrap()).collect();
    assert_eq!((p.selected, values), (0, vec!["watch", "attach", "stop"]));
    assert!(p.items.iter().all(|i| i.value.ends_with(&dev)), "{:?}", p.items);
    assert!(screen(&ui).contains("Watch conversation"));
    press(&mut ui, "j enter");
    assert_eq!(live(&ui), [dev], "the second item attaches");
}

#[test]
fn each_agent_row_picks_its_own_runner() {
    let mut fx = Fx::empty(&["tmux", "claude", "pi"]);
    fx.project("shop");
    fx.task("Coupon codes", Stack::FullStack, Stage::Ready);
    let claude = fx.app.cfg.runners["claude"].clone();
    let other = |bin: &str| crate::config::RunnerConfig {
        bin: bin.into(),
        start: format!("{bin} {{prompt}}"),
        resume: None,
        reopen: None,
        print: None,
        usage: None,
        ..claude.clone()
    };
    fx.app.cfg.runners.insert("pi".into(), crate::config::RunnerConfig { models: vec!["fast".into()], ..other("pi") });
    fx.app.cfg.runners.insert("zed".into(), other("zed"));
    let mut ui = fx.ui();
    press(&mut ui, "s");
    {
        let Some(Dialog::Form { form, .. }) = &ui.dialog else { panic!("expected the start dialog") };
        // Every row starts on the default runner; every configured runner is offered.
        assert_eq!((form.get("runner.0"), form.get("runner.1")), ("claude".into(), "claude".into()));
        let runner = form.fields.iter().find(|f| f.key == "runner.1").unwrap();
        let super::form::FieldKind::Choice { options, .. } = &runner.kind else { panic!("{runner:?}") };
        let labels: Vec<&str> = options.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(
            labels,
            [
                "claude",
                "codex (not installed)",
                "omp (not installed)",
                "opencode (not installed)",
                "pi",
                "zed (not installed)"
            ]
        );
    }
    // The second row (fe) switches to pi; its model choices follow the runner.
    press(&mut ui, "tab tab tab tab tab tab tab tab l l l l");
    {
        let Some(Dialog::Form { form, .. }) = &ui.dialog else { panic!("expected the start dialog") };
        let model = |k: &str| match &form.fields.iter().find(|f| f.key == k).unwrap().kind {
            super::form::FieldKind::Choice { options, .. } => {
                options.iter().map(|(v, _)| v.clone()).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(model("model.1"), ["", "fast"]);
        assert!(model("model.0").contains(&"opus".to_string()));
        assert_eq!(form.focused().unwrap().key, "runner.1", "the focus stays on the runner");
    }
    press(&mut ui, "enter");
    assert!(toast(&ui).starts_with("Started "), "{}", toast(&ui));
    let sessions = fx.app.store.sessions().unwrap();
    let runners: Vec<(&str, Option<&str>)> =
        sessions.iter().map(|s| (s.name.rsplit('-').next().unwrap(), s.runner.as_deref())).collect();
    assert!(runners.contains(&("be", Some("claude"))) && runners.contains(&("fe", Some("pi"))), "{runners:?}");
    let lines = fx.shell.lines();
    assert!(lines.iter().any(|l| l.contains("tmux new-session") && l.contains(" pi ")), "{lines:#?}");
}

#[test]
fn missing_runner_is_explained_in_the_dialog() {
    let fx = Fx::empty(&["tmux"]);
    fx.project("shop");
    fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let mut ui = fx.ui();
    press(&mut ui, "s enter");
    let err = form_error(&ui);
    assert!(err.contains("claude") && err.contains("npm install"), "{err}");
    assert!(screen(&ui).contains("npm install"));
    // An invalid role is caught before anything starts.
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "l s ctrl-u");
    type_text(&mut ui, "Bad Role");
    press(&mut ui, "enter");
    assert!(form_error(&ui).contains("role"), "{}", form_error(&ui));
}

#[test]
fn review_queue_approves_merges_and_sends_back() {
    let fx = Fx::seeded();
    let a = fx.task("Order history", Stack::Backend, Stage::Ready);
    fx.submit(&a);
    let mut ui = fx.ui();
    assert!(screen(&ui).contains(" Review 1 "));
    press(&mut ui, "a");
    assert!(toast(&ui).contains("only tasks in Review can be approved"), "{}", toast(&ui));
    press(&mut ui, "r");
    assert_eq!(toast(&ui), "T-2 is not in Review");

    press(&mut ui, "2");
    let s = screen(&ui);
    for part in [
        "Queue",
        "Order history",
        "T-4 · submitted just now",
        "Criteria · 2 of 2 met",
        "Verification · 1",
        "cargo test",
        "12 passed",
        "Changes",
        "1 commit(s) on feat/t-4-order-history",
        "work.txt",
        "a  approve",
    ] {
        assert!(s.contains(part), "review lacks {part:?}:\n{s}");
    }
    press(&mut ui, "D");
    let s = screen(&ui);
    assert!(s.contains("T-4 · feat/t-4-order-history") && s.contains("+done") && s.contains("@@"), "{s}");
    press(&mut ui, "j k ctrl-d G g g D");
    assert!(ui.dialog.is_none(), "the same key closes the viewer");

    press(&mut ui, "r");
    press(&mut ui, "enter");
    assert!(!form_error(&ui).is_empty(), "feedback is required");
    type_text(&mut ui, "Handle empty history");
    press(&mut ui, "enter");
    assert_eq!(toast(&ui), "Sent T-4 back to In progress");
    assert!(screen(&ui).contains("Nothing is waiting for review."));
    assert_eq!(fx.app.store.task(4).unwrap().stage, Stage::InProgress);

    // Resubmit, open it and approve with a local merge.
    let name = fx.claim(4, AgentStack::Be);
    fx.clock.advance(chrono::Duration::seconds(60));
    fx.evidence(&name);
    agents::submit(&fx.app.ctx(), &name, "Fixed").unwrap();
    assert_eq!(fx.app.store.task(4).unwrap().stage, Stage::Review, "criteria met before the feedback still count");
    crate::ports::Git::checkout(&GitCli, fx.be.path(), "main").unwrap();
    ui.reload();
    press(&mut ui, "enter a");
    let s = screen(&ui);
    assert!(
        s.contains("Approve T-4?")
            && !s.contains("still unticked")
            && s.contains("○ also merge feat/t-4-order-history locally")
            && s.contains("Nothing is ever pushed."),
        "{s}"
    );
    press(&mut ui, "m");
    assert!(screen(&ui).contains("✓ also merge"));
    press(&mut ui, "y");
    assert_eq!(toast(&ui), "Approved T-4 and merged feat/t-4-order-history locally");
    assert_eq!(fx.app.store.task(4).unwrap().stage, Stage::Done);
    assert!(fx.be.path().join("work.txt").exists());
    assert!(screen(&ui).contains("● Done"));

    // Without the merge box, approval only moves the task.
    let b = fx.task("Checkout fix", Stack::Frontend, Stage::Ready);
    fx.submit(&b);
    ui.reload();
    press(&mut ui, "2 a m m enter");
    assert_eq!(toast(&ui), format!("Approved T-{}", b.id));
}

#[test]
fn diff_of_a_task_without_a_branch_says_so() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "D");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Text(t)) if t.diff && t.lines.iter().any(|l| l.contains("does not exist here yet"))),
        "{:?}",
        ui.dialog
    );
    assert!(screen(&ui).contains("does not exist here yet"));
    assert_eq!(press(&mut ui, "ctrl-c"), Some(Effect::Quit));
}

#[test]
fn leader_menu_lists_actions_and_runs_them() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, ",");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("leader opens no menu") };
    assert_eq!(p.purpose, PickPurpose::Leader);
    assert!(p.items.iter().all(|i| i.value != "down" && i.value != "leader"), "move keys and itself are not listed");
    let s = screen_sized(&ui, 130, 80);
    assert!(s.contains("Leader · Board") && s.contains("TASK") && s.contains("GENERAL"), "{s}");
    // Key, label and help text on one row.
    assert!(s.lines().any(|l| l.contains(" : ") && l.contains("Palette") && l.contains("Command palette")), "{s}");
    assert!(s.lines().any(|l| l.contains("y b") && l.contains("Copy branch") && l.contains("Copy the branch name")));
    assert!(s.contains("Go to the agents view") && !s.contains("quit view"), "{s}");

    // This view's own commands come first, the global ones last.
    let order: Vec<&str> = ["TASK", "AGENTS", "REVIEW", "FIND", "GO TO", "GENERAL"]
        .iter()
        .map(|h| s.find(&format!(" {h} ─")).map(|_| *h).unwrap_or("missing"))
        .collect();
    assert!(!order.contains(&"missing"), "{order:?}");
    let at = |h: &str| s.find(&format!(" {h} ─")).unwrap();
    assert!(at("TASK") < at("AGENTS") && at("REVIEW") < at("FIND") && at("FIND") < at("GO TO"));
    assert!(at("GO TO") < at("GENERAL"));
    let selected = |ui: &Ui| match &ui.dialog {
        Some(Dialog::Picker(p)) => p.items[p.selected].value.clone(),
        _ => panic!("no menu"),
    };
    assert_eq!(selected(&ui), "new");
    // l and h jump a group, j/k and the arrows move one row.
    press(&mut ui, "l");
    assert_eq!(selected(&ui), "start-agents");
    press(&mut ui, "j h");
    assert_eq!(selected(&ui), "new", "h from inside a group goes to the previous group's start");
    press(&mut ui, "h");
    assert_eq!(selected(&ui), "new", "stays put at the first group");
    press(&mut ui, "l l l l");
    assert_eq!(selected(&ui), "view-board");
    press(&mut ui, "l l");
    assert_eq!(selected(&ui), "palette", "stays at the last group");
    press(&mut ui, "h left");
    assert_eq!(selected(&ui), "search");
    press(&mut ui, "l j k j enter");
    assert_eq!(ui.view, View::Review);
    assert!(ui.dialog.is_none());
    // A listed key runs its action, sequences included.
    press(&mut ui, ", 1 v");
    assert_eq!(ui.view, View::List);
    assert!(ui.dialog.is_none());
    press(&mut ui, ", ?");
    assert!(screen(&ui).contains("Keys"));
    press(&mut ui, "esc , d");
    assert!(ui.dialog.is_some(), "waits for the rest of 'd d'");
    // Esc, q and the leader again close it; ctrl-c is the listed quit.
    for close in [", esc", ", q", ", ,"] {
        press(&mut ui, close);
        assert!(ui.dialog.is_none(), "{close}");
    }
    assert_eq!(press(&mut ui, ", ctrl-c"), Some(Effect::Quit));

    // Every view's footer, and a task's, offers the menu right after back.
    for keys in ["1", "1 v", "2", "3", "4", "5", "1 enter"] {
        press(&mut ui, &format!("esc esc {keys}"));
        let s = screen(&ui);
        let footer = s.lines().rfind(|l| l.contains("esc")).unwrap_or_default();
        assert!(footer.contains(",  menu"), "{keys}: {footer}");
    }
    press(&mut ui, "esc");

    // Only what works in the current view is listed.
    let listed = |ui: &Ui| match &ui.dialog {
        Some(Dialog::Picker(p)) => p.items.iter().map(|i| i.value.clone()).collect::<Vec<_>>(),
        _ => panic!("no menu"),
    };
    press(&mut ui, "1 ,");
    let board = listed(&ui);
    assert!(board.iter().any(|a| a == "copy-branch") && board.iter().any(|a| a == "start-agents"));
    assert!(!board.iter().any(|a| a == "approve" || a == "open-link" || a == "toggle-criterion"), "{board:?}");
    press(&mut ui, "esc 4 ,");
    let projects = listed(&ui);
    assert!(projects.iter().any(|a| a == "edit") && projects.iter().any(|a| a == "archive"));
    assert!(!projects.iter().any(|a| a == "copy-branch" || a == "search" || a == "sort"), "{projects:?}");
    let s = screen(&ui);
    assert!(s.contains("Leader · Projects") && s.contains(" PROJECT ─"), "{s}");
    // Descriptions say what the key does here: the project, not a task.
    assert!(s.contains("Archive the selected project") && s.contains("Edit the selected project"), "{s}");
    assert!(!s.contains("Archive the task") && !s.contains(" TASK ─"), "{s}");
    press(&mut ui, "esc 3 ,");
    let s = screen(&ui);
    assert!(s.contains("Mark or unmark the agent") && s.contains("Search agents"), "{s}");
    let agents = listed(&ui);
    assert!(agents.iter().any(|a| a == "search") && !agents.iter().any(|a| a == "attach" || a == "new"), "{agents:?}");
    press(&mut ui, "esc 1 enter ,");
    let detail = listed(&ui);
    assert!(detail.iter().any(|a| a == "toggle-criterion") && !detail.iter().any(|a| a == "search"), "{detail:?}");
    assert!(screen(&ui).contains("Leader · T-"));
    // A key whose action is not listed here does nothing in the menu.
    press(&mut ui, "esc esc 4 , y b");
    assert!(ui.dialog.is_some());
    press(&mut ui, "esc");

    // The leader key comes from the [keys] table.
    let mut fx = Fx::seeded();
    fx.app.cfg.keys.insert("leader".into(), vec!["\\".into()]);
    let mut ui = fx.ui();
    press(&mut ui, ",");
    assert!(ui.dialog.is_none());
    press(&mut ui, "\\");
    assert!(matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.purpose == PickPurpose::Leader));
}

#[test]
fn palette_help_theme_and_refresh() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, ":");
    assert!(screen(&ui).contains("Run a command"));
    type_text(&mut ui, "review q");
    assert!(matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.visible().len() == 1));
    press(&mut ui, "enter");
    assert_eq!(ui.view, View::Review);
    press(&mut ui, ":");
    type_text(&mut ui, "zzzz");
    assert!(screen(&ui).contains("nothing matches"));
    press(&mut ui, "enter");
    assert!(ui.dialog.is_none());
    press(&mut ui, ":");
    type_text(&mut ui, "ctrl-t");
    press(&mut ui, "backspace backspace down up ctrl-n ctrl-p f5 esc");
    assert!(ui.dialog.is_none());
    press(&mut ui, ": ctrl-c");
    assert!(ui.dialog.is_none());

    press(&mut ui, "?");
    let s = screen(&ui);
    assert!(s.contains("Keys") && s.contains("Move down") && s.contains("j, down"), "{s}");
    press(&mut ui, "G");
    let s = screen(&ui);
    assert!(s.contains("Open a long text field in $EDITOR") && s.contains("config.toml"), "{s}");
    press(&mut ui, "?");
    assert!(ui.dialog.is_none());

    let before = ui.theme;
    press(&mut ui, "ctrl-t");
    assert_ne!(ui.theme, before);
    assert_eq!(toast(&ui), format!("Theme: {}", ui.theme_name));
    let remembered = crate::config::State::load(&fx.app.paths.state_file());
    assert_eq!(remembered.theme.as_deref(), Some(ui.theme_name.as_str()));
    // The next start uses the remembered theme.
    assert_eq!(fx.ui().theme_name, ui.theme_name);
    for _ in 0..fx.app.cfg.theme_names().len() - 1 {
        press(&mut ui, "ctrl-t");
    }
    assert_eq!(ui.theme, before, "cycling comes back around");

    press(&mut ui, "ctrl-r");
    assert_eq!(toast(&ui), "Refreshed");
}

#[test]
fn first_run_asks_which_icons_render() {
    let fx = Fx::seeded();
    let mut ui = Ui::new(&fx.app, IconSet::Unicode, true).unwrap();
    let s = screen(&ui);
    assert!(s.contains("Which line shows three clear symbols?") && s.contains("ascii"), "{s}");
    press(&mut ui, "j enter");
    assert_eq!(ui.icons.set, IconSet::Ascii);
    assert_eq!(crate::config::State::load(&fx.app.paths.state_file()).icons.as_deref(), Some("ascii"));
    let s = screen(&ui);
    assert!(s.contains("o Backlog") && !s.contains('─') && !s.contains('▌'), "{s}");
    // ASCII mode draws every view and dialog without box-drawing characters in the content.
    for keys in ["1 v", "2", "3", "4", "1 enter", "esc s", "esc ?", "esc d d", "esc"] {
        press(&mut ui, keys);
        screen(&ui);
    }
}

#[test]
fn ticks_expire_toasts_and_pick_up_outside_changes() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    ui.say("hello");
    assert!(screen(&ui).contains("hello"));
    for _ in 0..8 {
        ui.tick();
    }
    assert!(ui.toast.is_none());
    // An agent claims a task from another process; the periodic sync shows it.
    let name = fx.claim(1, AgentStack::Be);
    agents::report_usage(
        &fx.app.ctx(),
        &name,
        "mystery-model",
        TokenCounts { input: 1500, ..Default::default() },
        None,
    )
    .unwrap();
    for _ in 0..10 {
        ui.tick();
    }
    assert_eq!(ui.sessions_of(1).len(), 1);
    assert_eq!(ui.column, 0, "the selection stays on its own task when another one moves");
    press(&mut ui, "l");
    assert_eq!(ui.selected_task_id(), Some(3));
    tasks::move_to(&fx.app.ctx(), ME, 3, Stage::Backlog).unwrap();
    ui.reload();
    assert_eq!((ui.column, ui.selected_task_id()), (0, Some(3)), "the selection follows a task moved from outside");
    let s = screen(&ui);
    assert!(s.contains("▶ dev·be") && s.contains("1.5k tok"), "{s}");
    press(&mut ui, "1 v g g enter");
    assert!(screen(&ui).contains("no price for mystery-model"));
    // A lease that runs out turns the agent stale.
    fx.clock.advance(chrono::Duration::seconds(fx.app.cfg.agent.lease_secs + 5));
    ui.reload();
    let s = screen(&ui);
    assert!(s.contains("△") && s.contains("15m ago"), "{s}");
}

#[test]
fn long_errors_open_a_window_and_short_ones_a_toast() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    // Moving a backlog task straight to Done is refused with an explanation.
    press(&mut ui, "m G enter");
    let shown = match &ui.dialog {
        Some(Dialog::Text(t)) => {
            assert_eq!(t.title, "That did not work");
            t.lines.join(" ")
        }
        _ => toast(&ui),
    };
    assert!(shown.to_lowercase().contains("review") || shown.to_lowercase().contains("done"), "{shown}");
    press(&mut ui, "enter");
    assert!(ui.dialog.is_none());
}

#[test]
fn every_screen_draws_at_every_size() {
    let fx = Fx::seeded();
    let t = fx.task(
        "Order history with a very long title that will not fit on a narrow card at all",
        Stack::FullStack,
        Stage::Ready,
    );
    let name = fx.claim(t.id, AgentStack::Be);
    agents::progress(
        &fx.app.ctx(),
        &name,
        55,
        Some("a very long note about what the agent is doing right now, in detail"),
    )
    .unwrap();
    fx.submit(&fx.task("Small", Stack::Backend, Stage::Ready));
    for set in [IconSet::Nerd, IconSet::Unicode, IconSet::Ascii] {
        let mut ui = Ui::new(&fx.app, set, false).unwrap();
        for keys in [
            "",
            "1 v",
            "2",
            "3",
            "4",
            "1 l enter",
            "l",
            "l",
            "l",
            "l",
            "esc s",
            "esc n",
            "esc ?",
            "esc :",
            "esc p",
            "esc 3 a",
            "esc D",
            "esc /",
            "esc",
        ] {
            if !keys.is_empty() {
                press(&mut ui, keys);
            }
            for (w, h) in [(60, 12), (80, 24), (100, 30), (200, 60)] {
                let s = screen_sized(&ui, w, h);
                assert!(s.lines().count() == h as usize);
            }
        }
    }
    let ui = fx.ui();
    assert!(screen_sized(&ui, 40, 8).contains("too small"));
}

#[test]
fn task_keys_without_a_selection_only_say_so() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let mut ui = fx.ui();
    for keys in [">", "<", "m", "b", "c", "y y", "y b", "o", "d d", "s", "R", "D", "a", "r", "A", "X", "e"] {
        ui.toast = None;
        assert_eq!(press(&mut ui, keys), None, "{keys}");
        assert!(ui.dialog.is_none(), "{keys} opened {:?}", ui.dialog);
        assert_eq!(toast(&ui), "Select a task first", "{keys}");
    }
    press(&mut ui, "enter F space");
    assert!(ui.detail.is_none());
    // Nothing to do in the other views either.
    press(&mut ui, "4 d d e enter 3 A X enter");
    assert!(ui.dialog.is_none() || ui.view == View::Board);
    ui.editor_done("ignored when no form is open");
}

#[test]
fn short_errors_show_as_a_toast_and_forms_ignore_stray_keys() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    // The task is archived by someone else while the move dialog is open.
    press(&mut ui, "m");
    tasks::set_archived(&fx.app.ctx(), ME, 2, true).unwrap();
    press(&mut ui, "j enter");
    let t = ui.toast.clone().expect("an error toast");
    assert!(t.error && t.text.contains("archived"), "{t:?}");
    assert!(screen(&ui).contains("archived"));

    press(&mut ui, "/ f5 esc");
    assert!(ui.dialog.is_none());
    // Keys that mean nothing in a text window leave it open.
    press(&mut ui, "? n g z");
    assert!(matches!(ui.dialog, Some(Dialog::Text(_))));
    press(&mut ui, "esc");

    // The theme still changes when the choice cannot be saved.
    std::fs::create_dir_all(fx.app.paths.state_file()).unwrap();
    let before = ui.theme_name.clone();
    press(&mut ui, "ctrl-t");
    assert_ne!(ui.theme_name, before);
    assert!(toast(&ui).starts_with("Theme: "));
}

#[test]
fn a_missing_repository_is_reported_when_showing_the_diff() {
    let fx = Fx::seeded();
    let t = fx.task("Order history", Stack::Backend, Stage::Ready);
    fx.submit(&t);
    let mut ui = fx.ui();
    std::fs::remove_dir_all(fx.be.path()).unwrap();
    press(&mut ui, "2");
    assert!(screen(&ui).contains("Changes"), "the queue still draws without git");
    press(&mut ui, "D");
    let shown = match &ui.dialog {
        Some(Dialog::Text(t)) => t.lines.join(" "),
        _ => toast(&ui),
    };
    assert!(!shown.is_empty());
}

#[test]
fn drawing_covers_the_less_common_states() {
    let mut fx = Fx::seeded();
    fx.app.cfg.agent.require_evidence = false;
    fx.app.cfg.keys.insert("help".into(), vec![]);
    let ctx = fx.app.ctx();
    tasks::edit(
        &ctx,
        ME,
        1,
        crate::services::tasks::TaskPatch { priority: Some(crate::domain::Priority::High), ..Default::default() },
    )
    .unwrap();
    // Two agents on one card, one of them with failing and long evidence.
    let be = fx.claim(1, AgentStack::Be);
    fx.claim(1, AgentStack::Fe);
    let long = (0..20).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    let failing = EvidenceInput {
        kind: EvidenceKind::Command,
        title: "lint".into(),
        command: None,
        exit_code: None,
        body: long,
        passed: Some(false),
        verified: false,
    };
    agents::add_evidence(&ctx, &be, failing).unwrap();
    tasks::set_blocked(&ctx, ME, 3, Some("waiting")).unwrap();
    // A task submitted without evidence and without a branch.
    let bare = fx.task("No proof", Stack::Backend, Stage::Ready);
    let name = fx.claim(bare.id, AgentStack::Be);
    fx.meet_criteria(bare.id, &name);
    agents::submit(&ctx, &name, "trust me").unwrap();
    crate::services::review::request_changes(&ctx, ME, bare.id, "Show your work").unwrap();
    let name = fx.claim(bare.id, AgentStack::Be);
    agents::submit(&ctx, &name, "again").unwrap();

    let mut ui = fx.ui();
    let s = screen(&ui);
    assert!(s.contains("↑") && s.contains("dev·be") && s.contains("dev·fe"), "{s}");
    assert!(!s.contains("? help"), "an unbound action has no hint");
    press(&mut ui, "1 v");
    assert!(screen(&ui).contains("⊘"));
    press(&mut ui, "2");
    let s = screen(&ui);
    assert!(s.contains("no evidence attached") && s.contains("does not exist here"), "{s}");
    press(&mut ui, "enter l l l l l");
    let s = screen(&ui);
    assert!(s.contains("feedback") && s.contains("Show your work"), "{s}");
    press(&mut ui, "esc 1 v g g enter l l l l");
    let s = screen(&ui);
    assert!(
        s.contains("✗ command · lint · reported by the agent")
            && s.contains("… 12 earlier lines")
            && s.contains("line 19"),
        "{s}"
    );

    // With a project filter the card leaves the project name out.
    press(&mut ui, "esc 1 p j enter");
    let s = screen(&ui);
    assert!(s.contains("T-2 · feat · be") && !s.contains("feat · be · "), "{s}");
    // Blocked and archived tasks say so in the detail view; old events show their date.
    tasks::set_archived(&ctx, ME, 3, true).unwrap();
    fx.clock.advance(chrono::Duration::days(2));
    press(&mut ui, "f G enter 1 v g g j j enter");
    let s = screen(&ui);
    assert!(s.contains("archived") && s.contains("Blocked") && s.contains("⊘ waiting"), "{s}");
    press(&mut ui, "l");
    assert!(screen(&ui).contains("01-01 00:00") || screen(&ui).contains("-"), "dates appear on older events");

    // A patch with removed lines.
    commit(fx.be.path(), "old.txt", "one\ntwo\n", "add old");
    let t = fx.task("Trim", Stack::Backend, Stage::Ready);
    crate::services::review::ensure_branches(
        &ctx,
        &GitCli,
        ME,
        t.id,
        &[AgentStack::Be],
        crate::services::review::Checkout::InPlace,
    )
    .unwrap();
    commit(fx.be.path(), "old.txt", "one\n", "trim");
    ui.reload();
    press(&mut ui, "esc esc 1 v G D");
    let s = screen(&ui);
    assert!(s.contains("-two"), "{s}");
}

fn mouse(ui: &mut Ui, kind: MouseEventKind, (x, y): (u16, u16)) -> Option<Effect> {
    let effect = ui.handle_mouse(MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE });
    settle(ui);
    effect
}

/// Draws, then clicks (press and release) the first cell of `needle`.
fn click(ui: &mut Ui, needle: &str) -> Option<Effect> {
    let at = find(&screen(ui), needle);
    mouse(ui, MouseEventKind::Down(MouseButton::Left), at);
    mouse(ui, MouseEventKind::Up(MouseButton::Left), at)
}

/// Screen position of the first occurrence of `needle`.
fn find(s: &str, needle: &str) -> (u16, u16) {
    for (y, line) in s.lines().enumerate() {
        if let Some(i) = line.find(needle) {
            return (line[..i].width() as u16, y as u16);
        }
    }
    panic!("{needle:?} is not on screen:\n{s}");
}

#[test]
fn the_mouse_selects_opens_switches_and_scrolls() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    click(&mut ui, " list ");
    assert_eq!(ui.view, View::List, "the view switcher picks the list");
    click(&mut ui, "Checkout page");
    assert_eq!(ui.selected_task_id(), Some(3), "the first click selects");
    assert!(ui.detail.is_none());
    click(&mut ui, "Checkout page");
    assert_eq!(ui.detail.as_ref().map(|d| d.task), Some(3), "a click on the selected row opens it");
    click(&mut ui, "Activity");
    assert_eq!(ui.detail.as_ref().map(|d| d.tab), Some(Tab::Activity));
    click(&mut ui, " Overview");
    click(&mut ui, "It is tested");
    assert_eq!(ui.detail.as_ref().map(|d| d.criterion), Some(1));
    click(&mut ui, "It is tested");
    assert_eq!(toast(&ui), "Criterion 2 is met", "a second click ticks it");
    click(&mut ui, "back");
    assert!(ui.detail.is_none(), "footer hints are buttons");

    // Board: a click picks the column and card; the wheel moves in the column under it.
    click(&mut ui, " board ");
    assert_eq!(ui.view, View::Board, "and back to the board");
    click(&mut ui, "Checkout page");
    assert_eq!((ui.column, ui.selected_task_id()), (1, Some(3)));
    let at = find(&screen(&ui), "Fix cart total");
    mouse(&mut ui, MouseEventKind::ScrollDown, at);
    assert_eq!(ui.column, 0, "the wheel works on the column under the pointer");

    // Dialogs: click an item to select it, again to choose; outside closes.
    press(&mut ui, "p");
    click(&mut ui, "shop");
    assert!(ui.dialog.is_some());
    click(&mut ui, "shop");
    assert!(ui.dialog.is_none());
    assert_eq!(ui.project.map(|id| ui.project_name(id).to_string()), Some("shop".to_string()));
    press(&mut ui, "p");
    screen(&ui);
    mouse(&mut ui, MouseEventKind::Down(MouseButton::Left), (0, 30));
    mouse(&mut ui, MouseEventKind::Up(MouseButton::Left), (0, 30));
    assert!(ui.dialog.is_none(), "a click outside a dialog closes it");
    press(&mut ui, "S");
    click(&mut ui, "esc");
    assert!(ui.dialog.is_none(), "key caps in dialogs are buttons");
}

#[test]
fn dragging_selects_text_and_copies_it() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let (x, y) = find(&screen(&ui), "Coupon codes");
    mouse(&mut ui, MouseEventKind::Down(MouseButton::Left), (x, y));
    mouse(&mut ui, MouseEventKind::Drag(MouseButton::Left), (x + 5, y));
    screen(&ui);
    assert_eq!(mouse(&mut ui, MouseEventKind::Up(MouseButton::Left), (x + 5, y)), Some(Effect::Copy("Coupon".into())));
    assert_eq!(toast(&ui), "Copied 6 characters");
    // Over two lines the selection runs to the end of the first line.
    let (x2, y2) = find(&screen(&ui), "T-1 ·");
    mouse(&mut ui, MouseEventKind::Down(MouseButton::Left), (x, y));
    mouse(&mut ui, MouseEventKind::Drag(MouseButton::Left), (x2 + 2, y2));
    screen(&ui);
    let Some(Effect::Copy(text)) = mouse(&mut ui, MouseEventKind::Up(MouseButton::Left), (x2 + 2, y2)) else {
        panic!("nothing copied")
    };
    assert!(text.starts_with("Coupon codes") && text.ends_with("T-1"), "{text:?}");
    // A plain click copies nothing, and a key clears the selection.
    mouse(&mut ui, MouseEventKind::Down(MouseButton::Left), (x, y));
    assert_eq!(mouse(&mut ui, MouseEventKind::Up(MouseButton::Left), (x, y)), None);
    assert!(ui.selection.is_none());
}

#[test]
fn narrow_boards_show_fewer_stages() {
    let fx = Fx::seeded();
    let review = fx.task("Order history", Stack::Backend, Stage::Ready);
    fx.submit(&review);
    let mut ui = fx.ui();
    let wide = screen_sized(&ui, 130, 30);
    assert!(wide.contains("Backlog") && wide.contains("Done"));
    let mid = screen_sized(&ui, 90, 30);
    assert!(mid.contains("Backlog") && mid.contains("In progress") && !mid.contains("Done"), "{mid}");
    press(&mut ui, "l l l l");
    let mid = screen_sized(&ui, 90, 30);
    assert!(mid.contains("Done") && !mid.contains("Backlog"), "the window follows the focus:\n{mid}");
    let narrow = screen_sized(&ui, 62, 30);
    assert!(narrow.contains("Review  1") && !narrow.contains("Ready  2"), "{narrow}");
}

#[test]
fn t_opens_a_shell_in_the_task_worktree() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    // Backlog: T-2, backend only, and its branch does not exist yet.
    assert_eq!(press(&mut ui, "t"), None);
    let s = screen(&ui);
    assert!(s.contains("no backend worktree"), "{s}");
    press(&mut ui, "esc");
    crate::services::review::ensure_branches(
        &fx.app.ctx(),
        &GitCli,
        ME,
        2,
        &[AgentStack::Be],
        crate::services::review::Checkout::InPlace,
    )
    .unwrap();
    // A shell in its own tmux session in the work tree, drawn like the agents' terminals.
    assert_eq!(press(&mut ui, "t"), None);
    assert_eq!(live(&ui), ["shell-T-2-be"]);
    let start = fx.shell.lines().into_iter().find(|l| l.contains("new-session") && l.contains("shell-T-2-be")).unwrap();
    assert!(start.contains(&fx.be.path().display().to_string()), "{start}");
    let s = screen(&ui);
    assert!(s.contains("screen of shell-T-2-be"));
    // A shell has no conversation: no watch-mode key below it, the others stay.
    assert!(!s.contains("alt-W") && !s.contains("watch") && s.contains("detach"), "{s}");
    // Detached and opened again: the same shell, not a new one.
    press(&mut ui, "ctrl-q t ctrl-q");
    let starts = fx.shell.lines().iter().filter(|l| l.contains("new-session") && l.contains("shell-T-2-be")).count();
    assert_eq!(starts, 1);

    // A full-stack task opens a shell per side, side by side; a side without a work tree is reported.
    while ui.selected_task_id() != Some(1) {
        press(&mut ui, "l");
    }
    crate::services::review::ensure_branches(
        &fx.app.ctx(),
        &GitCli,
        ME,
        1,
        &[AgentStack::Be],
        crate::services::review::Checkout::InPlace,
    )
    .unwrap();
    assert_eq!(press(&mut ui, "t"), None);
    assert_eq!(live(&ui), ["shell-T-1-be"]);
    assert!(
        matches!(&ui.dialog, Some(Dialog::Text(t)) if t.lines.join(" ").contains("no frontend worktree")),
        "{:?}",
        ui.dialog
    );
    press(&mut ui, "esc ctrl-q");
    crate::services::review::ensure_branches(
        &fx.app.ctx(),
        &GitCli,
        ME,
        1,
        &[AgentStack::Fe],
        crate::services::review::Checkout::InPlace,
    )
    .unwrap();
    press(&mut ui, "t");
    assert_eq!(live(&ui), ["shell-T-1-be", "shell-T-1-fe"]);
}

#[test]
fn h_and_l_skip_empty_stages() {
    let fx = Fx::seeded();
    let review = fx.task("Order history", Stack::Backend, Stage::Ready);
    fx.submit(&review);
    let mut ui = fx.ui();
    assert_eq!(ui.column, 0);
    press(&mut ui, "l");
    assert_eq!(ui.column, 1, "Backlog → Ready");
    press(&mut ui, "l");
    assert_eq!(ui.column, 3, "In progress is empty, so Ready → Review");
    press(&mut ui, "l");
    assert_eq!(ui.column, 3, "Done is empty: stay");
    press(&mut ui, "h");
    assert_eq!(ui.column, 1, "and back over the empty stages");
}

#[test]
fn active_tabs_are_underlined_and_pills_are_rounded() {
    let fx = Fx::seeded();
    let ui = Ui::new(&fx.app, IconSet::Nerd, false).unwrap();
    let mut terminal = Terminal::new(TestBackend::new(130, 36)).unwrap();
    terminal.draw(|f| draw(f, &ui)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let row = |y: u16| (0..130).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>();
    // A blank row parts the logo from the tabs; the active tab is bold accent
    // text, with no fill, no underline and no bar below it.
    assert!(row(0).trim().is_empty() && row(2).trim().is_empty(), "padding, then a blank row: {}", row(2));
    let x = row(3).find("Tasks").map(|b| row(3)[..b].chars().count() as u16).unwrap();
    let cell = &buf[(x, 3)];
    assert!(!cell.modifier.contains(ratatui::style::Modifier::UNDERLINED));
    assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
    assert_eq!((cell.fg, cell.bg), (ui.theme.accent, ui.theme.bg), "no faded background");
    assert!(row(4).trim().is_empty(), "{}", row(4));
    // The footer's key caps end in rounded half circles, one row above the bottom padding.
    assert!(row(34).contains('\u{e0b6}') && row(34).contains('\u{e0b4}'), "{}", row(34));
    assert!(row(35).trim().is_empty() && row(10).starts_with("  "), "{}", row(35));
}

#[test]
fn every_view_draws_at_every_size_and_icon_tier() {
    let fx = Fx::seeded();
    for set in [IconSet::Nerd, IconSet::Unicode, IconSet::Ascii] {
        let mut ui = Ui::new(&fx.app, set, false).unwrap();
        for keys in ["1", "1 v", "2", "3", "4", "5", "1 enter", "esc n", "esc 1 s"] {
            press(&mut ui, keys);
            for (w, h) in [(60, 12), (80, 24), (100, 30), (130, 36), (200, 60)] {
                let s = screen_sized(&ui, w, h);
                assert!(!s.trim().is_empty(), "{keys} at {w}×{h}");
                if set != IconSet::Nerd {
                    assert!(!s.contains('\u{e0b6}'), "rounded caps need a Nerd Font: {keys} {w}×{h}");
                }
            }
        }
        press(&mut ui, "esc");
    }
}

#[test]
fn descriptions_and_notes_render_as_markdown() {
    let fx = Fx::seeded();
    let input = TaskInput {
        project: "shop".into(),
        title: "Docs".into(),
        description: "## Plan\n\n- **first** step\n- `second` step\n\n| a | b |\n|---|---|\n| 1 | 2 |".into(),
        ..Default::default()
    };
    let t = tasks::create(&fx.app.ctx(), ME, input).unwrap();
    tasks::add_note(&fx.app.ctx(), ME, t.id, crate::domain::NoteKind::Note, "1. *one*\n2. two").unwrap();
    let mut ui = fx.ui();
    press(&mut ui, "1 v G enter");
    let s = screen(&ui);
    assert!(s.contains("Plan") && !s.contains("## Plan"), "{s}");
    assert!(s.contains("• first step") && s.contains("• second step") && !s.contains("**"), "{s}");
    assert!(s.contains("a   │ b") && s.contains("1   │ 2") && s.contains("┼"), "{s}");
    press(&mut ui, "l");
    let s = screen(&ui);
    assert!(s.contains("No agents on this task yet.") && s.contains("Press s to start some."), "{s}");
    press(&mut ui, "l l l l");
    let s = screen(&ui);
    assert!(s.contains("1. one") && s.contains("2. two"), "{s}");
}

/// Writes the screens used in the README as JSON cell dumps into `$BANAI_SHOTS`.
/// `docs/render_shots.py` turns them into PNGs.
/// Positions of a task's criteria.
fn self_criteria(fx: &Fx, task: i64) -> Vec<u32> {
    fx.app.store.criteria(task).unwrap().iter().map(|c| c.position).collect()
}

#[test]
#[ignore = "regenerates the README screenshots"]
fn shots() {
    use ratatui::style::{Color, Modifier};
    let Ok(dir) = std::env::var("BANAI_SHOTS") else { return };
    use crate::domain::{Priority, TaskType};
    use chrono::Duration;
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let ctx = fx.app.ctx();
    // A weekday morning, so times and "ago" labels read like real work.
    fx.clock.advance(Duration::days(336) + Duration::hours(8) + Duration::minutes(41));
    let tick = |m: i64| fx.clock.advance(Duration::minutes(m));
    #[allow(clippy::too_many_arguments)]
    let mk = |title: &str,
              kind: TaskType,
              stack: Stack,
              priority: Priority,
              goal: &str,
              desc: &str,
              criteria: &[&str],
              stage: Stage| {
        tick(7);
        let input = TaskInput {
            project: "shop".into(),
            title: title.into(),
            kind,
            stack,
            priority,
            goal: goal.into(),
            description: desc.into(),
            criteria: criteria.iter().map(|c| c.to_string()).collect(),
            ..Default::default()
        };
        let t = tasks::create(&ctx, ME, input).unwrap();
        if stage == Stage::Backlog {
            t
        } else {
            tasks::move_to(&ctx, ME, t.id, stage).unwrap()
        }
    };
    let tokens = |k: u64| TokenCounts {
        input: 50 * k,
        output: 120 * k,
        cache_write: 400 * k,
        cache_write_1h: 0,
        cache_read: 2_500 * k,
    };
    // An agent claims the task, works on its branch and reports as it goes.
    let work = |t: &Task, stack: AgentStack, steps: &[(i64, &str)], decision: &str, ticked: usize, k: u64| {
        let name = fx.claim(t.id, stack);
        crate::services::review::ensure_branches(
            &ctx,
            &GitCli,
            ME,
            t.id,
            &[stack],
            crate::services::review::Checkout::InPlace,
        )
        .unwrap();
        let repo = if stack == AgentStack::Fe { fx.fe.path() } else { fx.be.path() };
        // Code and a test per task, under the paths a real repository would use.
        let slug = t.title.to_lowercase().replace([' ', '-'], "_");
        let (code, test) = if stack == AgentStack::Fe {
            (format!("src/pages/{slug}.tsx"), format!("src/pages/{slug}.test.tsx"))
        } else {
            (format!("src/{slug}.rs"), format!("tests/{slug}.rs"))
        };
        for (file, body, msg) in [
            (&code, "// implementation\n".repeat(40), format!("feat: {}", t.title.to_lowercase())),
            (&test, "// test case\n".repeat(25), format!("test: cover {}", t.title.to_lowercase())),
        ] {
            std::fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
            commit(repo, file, &body, &msg);
        }
        for (pct, note) in steps {
            tick(9);
            agents::progress(&ctx, &name, *pct, Some(note)).unwrap();
            agents::log(&ctx, &name, LogLevel::Info, note).unwrap();
        }
        agents::decide(&ctx, &name, decision).unwrap();
        for c in self_criteria(&fx, t.id).into_iter().take(ticked) {
            agents::check_criterion(&ctx, &name, c, true).unwrap();
        }
        agents::report_usage(&ctx, &name, "claude-sonnet-5-5", tokens(k), Some(&format!("m{}", t.id))).unwrap();
        name
    };
    let finish = |t: &Task, stack: AgentStack, steps: &[(i64, &str)], decision: &str, k: u64, summary: &str| {
        let name = work(t, stack, steps, decision, usize::MAX, k);
        let ev = EvidenceInput {
            kind: EvidenceKind::Test,
            title: "unit tests".into(),
            command: Some(if stack == AgentStack::Fe { "npm test" } else { "cargo test" }.into()),
            exit_code: Some(0),
            body: "test result: ok. 48 passed; 0 failed".into(),
            passed: Some(true),
            verified: true,
        };
        agents::add_evidence(&ctx, &name, ev).unwrap();
        agents::submit(&ctx, &name, summary).unwrap();
    };
    use AgentStack::{Be, Fe};
    use Priority::{High, Low, Normal, Urgent};
    use Stack::{Backend, Frontend, FullStack};
    use TaskType::{Feature, Fix, Refactor};

    // Done.
    for (title, kind, stack, side, goal) in [
        ("Product search", Feature, Backend, Be, "Customers find products by name, brand or SKU"),
        ("Dark mode", Feature, Frontend, Fe, "The storefront follows the system colour scheme"),
        ("Guest checkout", Feature, Backend, Be, "Customers can buy without creating an account"),
    ] {
        let t = mk(
            title,
            kind,
            stack,
            Normal,
            goal,
            "",
            &["Covered by tests", "Documented in the changelog"],
            Stage::Ready,
        );
        finish(
            &t,
            side,
            &[(50, "implemented the happy path"), (90, "edge cases covered")],
            "Reused the existing session store",
            40,
            "Done; tests and changelog updated",
        );
        crate::services::review::approve(&ctx, &GitCli, ME, t.id, None, false).unwrap();
    }
    // Review.
    for (title, side, criteria, summary) in [
        (
            "Order history",
            Fe,
            &["Orders are listed newest first", "Each order links to its receipt", "Paging works", "Empty state"][..],
            "Order history page with paging and an empty state",
        ),
        (
            "Invoice PDFs",
            Be,
            &["A PDF per order", "Totals match the order", "VAT is shown"][..],
            "Invoices render as PDF from the order totals",
        ),
        (
            "Stock alerts",
            Be,
            &[
                "Alert below the threshold",
                "One alert per product a day",
                "Threshold per product",
                "Muted products stay quiet",
                "Alerts are logged",
            ][..],
            "Daily low-stock alerts per product",
        ),
    ] {
        let stack = if side == Fe { Frontend } else { Backend };
        let t = mk(
            title,
            Feature,
            stack,
            Normal,
            "Shop staff and customers get what the title says",
            "",
            criteria,
            Stage::Ready,
        );
        finish(
            &t,
            side,
            &[(30, "read the order model"), (70, "endpoint and tests in place"), (95, "polished the copy")],
            "Kept the v1 API because the mobile app depends on it",
            55,
            summary,
        );
    }
    // Ready and backlog.
    let blocked = mk(
        "Webhook retries",
        Feature,
        Backend,
        High,
        "Failed outgoing webhooks are retried with backoff",
        "",
        &["Five retries with backoff", "Gives up and alerts"],
        Stage::Ready,
    );
    tasks::set_blocked(&ctx, ME, blocked.id, Some("waiting for Stripe test keys")).unwrap();
    mk(
        "Coupon codes",
        Feature,
        FullStack,
        High,
        "Customers can redeem a coupon at checkout",
        "- Coupon field on the cart page\n- Validate and apply the code on the API",
        &["A valid code reduces the total", "An expired code shows why"],
        Stage::Ready,
    );
    mk(
        "Saved addresses",
        Feature,
        Frontend,
        Normal,
        "Customers reuse addresses from earlier orders",
        "",
        &["Pick a saved address at checkout"],
        Stage::Ready,
    );
    mk(
        "Wishlist sharing",
        Feature,
        Frontend,
        Low,
        "Customers share their wishlist with a link",
        "",
        &["Read-only shared link"],
        Stage::Backlog,
    );
    mk(
        "Rate-limit login",
        Fix,
        Backend,
        High,
        "Brute-force login attempts are slowed down",
        "",
        &["Ten tries a minute per IP"],
        Stage::Backlog,
    );
    mk(
        "Gift cards",
        Feature,
        FullStack,
        Normal,
        "Customers buy and redeem gift cards",
        "",
        &["Balance shown at checkout"],
        Stage::Backlog,
    );
    // In progress: two agents at work, one task paused.
    let t = mk("Price formatter", Refactor, Frontend, Normal,
        "One function formats every price in the storefront",
        "- Move the four copies of price formatting into `formatPrice`\n- Keep currency rounding as it is\n- Use `Intl.NumberFormat` with the shop locale",
        &["Every price uses formatPrice", "Rounding matches the old output", "Snapshot tests pass"], Stage::Ready);
    let fmt = work(
        &t,
        Fe,
        &[(20, "found four copies of the formatter"), (40, "moving currency rounding into formatPrice")],
        "Used Intl.NumberFormat instead of a library",
        1,
        18,
    );
    let t = mk(
        "Payment webhooks",
        Feature,
        Backend,
        Urgent,
        "Stripe payment events update the order exactly once",
        "- Verify the Stripe signature\n- Store each event id and ignore repeats\n- Mark the order paid or failed",
        &["Bad signatures get 400", "A repeated event changes nothing", "Paid and failed orders are updated"],
        Stage::Ready,
    );
    let hook = work(
        &t,
        Be,
        &[(35, "signature check done"), (70, "writing the idempotency test")],
        "Event ids go in their own table with a unique index",
        2,
        31,
    );
    let paused = mk(
        "Address autocomplete",
        Feature,
        Frontend,
        Normal,
        "Checkout suggests addresses as the customer types",
        "",
        &["Suggestions after three letters", "Keyboard selectable"],
        Stage::InProgress,
    );
    tasks::set_progress(&ctx, ME, paused.id, 20).unwrap();
    tick(3);
    for name in [&fmt, &hook] {
        agents::heartbeat(&ctx, name, None).unwrap();
    }
    tick(2);
    // Readable paths instead of temp dirs: the repositories are copied to a
    // directory literally named `~` in a stage dir that becomes the working
    // directory, so `~/src/plexor-api` still resolves for git. Only this
    // ignored test changes the process cwd.
    let stage = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(stage.path().join("~/src")).unwrap();
    for (from, to) in [(fx.be.path(), "~/src/plexor-api"), (fx.fe.path(), "~/src/plexor-web")] {
        let ok = std::process::Command::new("cp").arg("-a").arg(from).arg(stage.path().join(to)).status().unwrap();
        assert!(ok.success());
    }
    std::env::set_current_dir(stage.path()).unwrap();
    // The screenshots show a project named plexor.
    let paths = crate::services::projects::ProjectPatch {
        name: Some("plexor".into()),
        description: Some("Storefront and checkout".into()),
        backend_path: Some("~/src/plexor-api".into()),
        frontend_path: Some("~/src/plexor-web".into()),
        ..Default::default()
    };
    crate::services::projects::edit(&ctx, ME, "shop", paths).unwrap();
    let mut ui = Ui::new(&fx.app, IconSet::Nerd, false).unwrap();
    // The header names the project instead of "all projects".
    ui.project = Some(fx.app.store.find_project("plexor").unwrap().id);
    ui.reload();
    // Forms only get their blank lines between fields when the terminal is tall enough.
    let dump_tall = |ui: &Ui, name: &str, h: u16| {
        let w = 140u16;
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, ui)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let rgb = |c: Color| match c {
            Color::Rgb(r, g, b) => serde_json::json!([r, g, b]),
            _ => serde_json::Value::Null,
        };
        let mut cells = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let c = &buf[(x, y)];
                let m = c.modifier;
                cells.push(serde_json::json!({
                    "s": c.symbol(), "fg": rgb(c.fg), "bg": rgb(c.bg),
                    "b": m.contains(Modifier::BOLD), "u": m.contains(Modifier::UNDERLINED),
                    "d": m.contains(Modifier::CROSSED_OUT),
                }));
            }
        }
        let out = serde_json::json!({"w": w, "h": h, "cells": cells});
        std::fs::write(format!("{dir}/{name}.json"), out.to_string()).unwrap();
    };
    let dump = |ui: &Ui, name: &str| dump_tall(ui, name, 30);
    dump(&ui, "board");
    press(&mut ui, "l l");
    press(&mut ui, "enter");
    dump(&ui, "detail");
    press(&mut ui, "esc 3 S j enter G k space space");
    dump(&ui, "agents");
    press(&mut ui, "esc S enter");
    press(&mut ui, "1 h h h h l j s tab tab tab tab tab");
    type_text(&mut ui, "Agree the API with {@dev-fe} first");
    ui.toast = None;
    dump(&ui, "start");
    press(&mut ui, "esc 2");
    dump(&ui, "review");
    press(&mut ui, "esc 1 v");
    dump(&ui, "list");
    press(&mut ui, "4 j e");
    dump(&ui, "project");
    press(&mut ui, "esc 5");
    ui.toast = None;
    dump(&ui, "config");
    // The new-task form, rewriting a task written in plain words.
    press(&mut ui, "1 n");
    ui.editor_done(
        "Customers save products to a wishlist from the product page.\nThey find the list again on their account page.\nLists are private; guests get none for now.",
    );
    let attached = tempfile::tempdir().unwrap();
    let picked: Vec<String> = ["wishlist-mockup.png", "wishlist-spec.pdf", "account-page.fig"]
        .iter()
        .map(|n| {
            let p = attached.path().join(n);
            std::fs::write(&p, "x").unwrap();
            p.display().to_string()
        })
        .collect();
    press(&mut ui, "tab");
    ui.files_picked(&picked.join("\n"));
    press(&mut ui, "shift-tab");
    dump_tall(&ui, "rewrite", 46);
}

#[test]
fn duplicate_and_follow_up_start_from_the_selected_task() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "1 v");
    let id = ui.selected_task_id().unwrap();
    let source = fx.app.store.task(id).unwrap();

    // Duplicate: every field and criterion is copied, the branch is left to be generated.
    press(&mut ui, "C");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::NewTask, form })
        if form.get("title") == source.title && form.get("goal") == source.goal
            && form.get("criteria") == "It works\nIt is tested" && form.get("branch").is_empty()));
    press(&mut ui, "ctrl-s");
    assert_eq!(toast(&ui), "Created T-4");
    let copy = tasks::detail(&fx.app.ctx(), 4).unwrap();
    assert_eq!(
        (copy.task.title.as_str(), copy.task.stack, copy.task.parent_id),
        (source.title.as_str(), source.stack, None)
    );
    assert_ne!(copy.task.branch, source.branch);
    assert_eq!(copy.criteria.iter().filter(|c| !c.done).count(), 2);
    assert!(copy.agents.is_empty() && copy.logs.is_empty());

    // Follow-up of the new task: linked to it, title and description point back.
    press(&mut ui, "N");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::FollowUp(4), form })
        if form.get("title") == format!("Follow-up: {}", source.title) && form.get("description").contains("T-4")
            && form.get("stack") == source.stack.as_str() && form.get("criteria").is_empty()));
    press(&mut ui, "ctrl-s");
    assert_eq!(toast(&ui), "Created T-5");
    assert_eq!(fx.app.store.task(5).unwrap().parent_id, Some(4));
    press(&mut ui, "enter");
    let s = screen(&ui);
    assert!(s.contains("Follow-up of") && s.contains(&format!("T-4 {}", source.title)), "{s}");
}

#[test]
fn back_and_the_logo_lead_home() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let s = screen(&ui);
    assert!(s.contains("▦ Banai") && s.contains(" quit"), "{s}");
    press(&mut ui, "3");
    click(&mut ui, " back");
    assert_eq!(ui.view, View::Board, "back from another view goes to the board");
    assert_eq!(press(&mut ui, "q"), Some(Effect::Quit), "the board is the top level");
    press(&mut ui, "1 v enter");
    assert!(ui.detail.is_some());
    click(&mut ui, "Banai");
    assert!((ui.detail.is_none(), ui.view) == (true, View::Board), "the logo goes home");
}

#[test]
fn config_view_fuzzy_search_and_filter() {
    let mut fx = Fx::seeded();
    fx.app.cfg = crate::config::edit::set(&fx.app.paths, "time.timezone", "Asia/Tokyo").unwrap();
    let mut ui = fx.ui();
    press(&mut ui, "5");
    let all = ui.config_rows().len();
    let keys = |ui: &Ui| ui.config_rows().into_iter().map(|r| r.key).collect::<Vec<_>>();

    // Non-contiguous characters match: "tmzn" finds time.timezone.
    press(&mut ui, "/");
    type_text(&mut ui, "tmzn");
    press(&mut ui, "enter");
    assert!(keys(&ui).contains(&"time.timezone".to_string()), "{:?}", keys(&ui));
    assert!(keys(&ui).len() < all);
    assert!(screen(&ui).contains("“tmzn”"), "{}", screen(&ui));
    // Characters out of order do not.
    assert!(ui.config_rows().iter().all(|r| r.key != "ui.theme"));

    // Clearing the query restores the full list.
    press(&mut ui, "/ ctrl-u enter");
    assert_eq!(ui.config_rows().len(), all);

    // Filter by category.
    press(&mut ui, "f");
    assert!(screen(&ui).contains("Show settings"));
    // Every setting, changed, then the categories in order: pricing is the 11th item.
    press(&mut ui, "j j j j j j j j j j enter");
    assert_eq!(ui.config_filter.as_deref(), Some("pricing"));
    assert!(!ui.config_rows().is_empty() && ui.config_rows().iter().all(|r| r.group == "pricing"));

    // Filter by state: only settings that differ from the default.
    ui.config_filter = Some("changed".into());
    assert_eq!(keys(&ui), ["time.timezone"]);

    // Search and filter together.
    ui.config_filter = Some("keys".into());
    press(&mut ui, "/");
    type_text(&mut ui, "quit");
    press(&mut ui, "enter");
    let rows = ui.config_rows();
    assert!(!rows.is_empty() && rows.iter().all(|r| r.group == "keys"), "{rows:?}");
    assert!(rows.iter().any(|r| r.key == "keys.quit"));

    // Esc clears both.
    press(&mut ui, "esc");
    assert_eq!(ui.view, View::Config);
    assert_eq!(ui.config_rows().len(), all);
}

fn config_row(ui: &mut Ui, key: &str) {
    ui.config_row = ui.config_rows().iter().position(|r| r.key == key).unwrap();
}

#[test]
fn config_view_validates_and_saves_settings_and_templates() {
    let mut fx = Fx::seeded();
    let file = fx.app.paths.config_file.clone();
    {
        let mut ui = fx.ui();
        press(&mut ui, "5");
        assert_eq!(ui.view, View::Config);
        let s = screen(&ui);
        for part in [" Config ", "Configuration", "─ ◐ ui ─", "theme", "tokyo-night"] {
            assert!(s.contains(part), "config view lacks {part:?}:\n{s}");
        }
        // h and l jump between categories.
        let group = |ui: &Ui| ui.config_rows()[ui.config_row].group;
        for g in ["agent", "rewrite", "runners", "prompts", "keys", "time", "icons", "pricing", "file", "file"] {
            press(&mut ui, "l");
            assert_eq!(group(&ui), g);
        }
        press(&mut ui, "h h h");
        assert_eq!(group(&ui), "time");
        config_row(&mut ui, "time.timezone");
        let s = screen(&ui);
        for part in ["─ ◷ time ─", "timezone", "UTC", "now 2026-01-01 00:00"] {
            assert!(s.contains(part), "time category lacks {part:?}:\n{s}");
        }
        press(&mut ui, "l l");
        assert_eq!(group(&ui), "pricing");
        assert!(screen(&ui).contains("─ ¤ pricing"), "the selected category scrolls into view");
        assert!(screen(&ui).contains("pricing") && screen(&ui).contains("USD per million"), "{}", screen(&ui));
        press(&mut ui, "h h h");
        assert!(screen(&ui).contains("prompts.bugfix") || ui.config_rows().iter().any(|r| r.key == "prompts.bugfix"));

        // A free-text setting: a bad value is explained and nothing is written.
        config_row(&mut ui, "time.timezone");
        press(&mut ui, "enter ctrl-u");
        type_text(&mut ui, "Mars/Base");
        assert_eq!(press(&mut ui, "enter"), None);
        assert!(form_error(&ui).contains("not an IANA timezone"), "{}", form_error(&ui));
        assert!(!file.exists());
        press(&mut ui, "ctrl-u");
        type_text(&mut ui, "Asia/Tokyo");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved time.timezone".into())));
        assert!(ui.dialog.is_none());

        // A choice cycles through its options.
        config_row(&mut ui, "time.time_format");
        press(&mut ui, "e space");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved time.time_format".into())));

        // A new template, then an edit of it.
        press(&mut ui, "n");
        assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::Template(None), .. })));
        type_text(&mut ui, "bugfix");
        press(&mut ui, "enter");
        assert!(form_error(&ui).contains("taken"), "{}", form_error(&ui));
        press(&mut ui, "ctrl-u");
        type_text(&mut ui, "hotfix");
        press(&mut ui, "tab");
        ui.editor_done("Hotfix {task} on {branch}.\n");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Created template hotfix".into())));
    }
    // What the terminal loop does on Reload: load the file again.
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    assert_eq!(fx.app.cfg.time.timezone, "Asia/Tokyo");
    assert_eq!(fx.app.cfg.time.time_format, "12h");
    assert_eq!(fx.app.cfg.prompt("hotfix").unwrap(), "Hotfix {task} on {branch}.");
    {
        let mut ui = fx.ui();
        press(&mut ui, "5");
        config_row(&mut ui, "time.timezone");
        assert!(screen(&ui).contains("now 2026-01-01 9:00 AM"), "{}", screen(&ui));
        config_row(&mut ui, "prompts.hotfix");
        press(&mut ui, "enter");
        ui.editor_done("Hotfix {task} quickly");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved template hotfix".into())));
        // The whole file: a broken edit is refused.
        config_row(&mut ui, "config.toml");
        press(&mut ui, "enter");
        ui.editor_done("[ui\n");
        press(&mut ui, "enter");
        assert!(form_error(&ui).contains("config.toml"), "{}", form_error(&ui));
        press(&mut ui, "esc");
        // The new template is offered when starting agents.
        press(&mut ui, "1 s");
        let Some(Dialog::Form { form, .. }) = &ui.dialog else { panic!("expected the start dialog") };
        let prompt = form.fields.iter().find(|f| f.key.starts_with("prompt.")).unwrap();
        assert!(
            matches!(&prompt.kind, super::form::FieldKind::Choice { options, .. } if options.iter().any(|(v, _)| v == "hotfix")),
            "{prompt:?}"
        );
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("timezone = \"Asia/Tokyo\"") && text.contains("Hotfix {task} quickly"), "{text}");
}

fn template_options(ui: &Ui) -> Vec<String> {
    let Some(Dialog::Form { form, .. }) = &ui.dialog else { panic!("expected the task form") };
    match &form.fields.iter().find(|f| f.key == "template").unwrap().kind {
        super::form::FieldKind::Choice { options, .. } => options.iter().map(|(v, _)| v.clone()).collect(),
        other => panic!("expected a choice, got {other:?}"),
    }
}

#[test]
fn rewrite_templates_are_managed_in_config_and_picked_in_the_task_form() {
    const ANSWER: &str = "# Title\nFix total\n# Goal\nG.\n# Description\nD.\n# Constraints\nC.\n# Definition of Done\nDone.\n# Acceptance Criteria\n- One\n";
    let mut fx = Fx::seeded();
    {
        let mut ui = fx.ui();
        // A fresh install offers the built-in templates, "default" chosen; with rewriting off there is no selector.
        press(&mut ui, "n");
        assert_eq!(form_get(&ui, "template"), "default");
        assert_eq!(template_options(&ui), ["bugfix", "default", "refactor", "research"]);
        assert!(screen(&ui).contains("rewrite template"), "{}", screen(&ui));
        press(&mut ui, "shift-tab h");
        assert!(!screen(&ui).contains("rewrite template"), "{}", screen(&ui));
        press(&mut ui, "esc 5");
        // n on a rewrite row adds a template; a taken name or a text without {request} is refused.
        for (name, text) in [("spike", "Spike: {request}"), ("terse", "Terse: {request}")] {
            config_row(&mut ui, "rewrite.templates.bugfix");
            press(&mut ui, "n");
            assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::RewriteTemplate, .. })));
            type_text(&mut ui, "bugfix");
            press(&mut ui, "enter");
            assert!(form_error(&ui).contains("taken"), "{}", form_error(&ui));
            press(&mut ui, "ctrl-u");
            type_text(&mut ui, name);
            press(&mut ui, "tab");
            ui.editor_done("no placeholder");
            press(&mut ui, "enter");
            assert!(form_error(&ui).contains("must contain {request}"), "{}", form_error(&ui));
            ui.editor_done(text);
            assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload(format!("Created rewrite template {name}"))));
        }
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    {
        let mut ui = fx.ui();
        press(&mut ui, "5");
        assert!(ui.config_rows().iter().filter(|r| r.key.starts_with("rewrite.templates.")).count() == 6);
        // Edited, made the default (default → refactor → research → spike), and one removed.
        config_row(&mut ui, "rewrite.templates.spike");
        press(&mut ui, "enter");
        ui.editor_done("Spike it: {request}");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved rewrite.templates.spike".into())));
        config_row(&mut ui, "rewrite.template");
        press(&mut ui, "e l l l");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved rewrite.template".into())));
        config_row(&mut ui, "rewrite.templates.terse");
        press(&mut ui, "d d");
        assert!(screen(&ui).contains("Remove rewrite.templates.terse?"), "{}", screen(&ui));
        assert_eq!(press(&mut ui, "y"), Some(Effect::Reload("Removed rewrite.templates.terse".into())));
        // The default cannot be removed while it is the default.
        config_row(&mut ui, "rewrite.templates.spike");
        assert_eq!(press(&mut ui, "d d y"), None);
        assert!(
            screen(&ui).contains("That did not work") && screen(&ui).contains("rewrite.template:"),
            "{}",
            screen(&ui)
        );
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    assert_eq!(fx.app.cfg.rewrite_template("spike").unwrap(), "Spike it: {request}");
    let mut ui = fx.ui();
    // The next new task starts on the new default; the template picked in the form is the one used.
    press(&mut ui, "n");
    assert_eq!(form_get(&ui, "template"), "spike");
    assert_eq!(template_options(&ui), ["bugfix", "default", "refactor", "research", "spike"]);
    type_text(&mut ui, "total is off");
    press(&mut ui, "tab tab h h h h");
    assert_eq!((ui_focus_key(&ui), form_get(&ui, "template")), ("template".to_string(), "bugfix".to_string()));
    fx.shell.answer(0, ANSWER, "");
    assert_eq!(press(&mut ui, "enter"), Some(Effect::Rewrite));
    ui.rewrite_task();
    assert_eq!(toast(&ui), "Created T-4");
    let ran = fx.shell.lines().into_iter().find(|l| l.starts_with("claude -p")).unwrap();
    assert!(ran.contains("Turn the bug report") && ran.contains("total is off") && !ran.contains("Spike it"), "{ran}");
}

#[test]
fn config_view_adds_edits_and_removes_runners() {
    let mut fx = Fx::seeded();
    let file = fx.app.paths.config_file.clone();
    {
        let mut ui = fx.ui();
        press(&mut ui, "5");
        config_row(&mut ui, "runners.claude");
        assert!(screen(&ui).contains("new runner"), "{}", screen(&ui));
        press(&mut ui, "n");
        assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::Runner(None), .. })));
        type_text(&mut ui, "claude");
        press(&mut ui, "enter");
        assert!(form_error(&ui).contains("taken"), "{}", form_error(&ui));
        press(&mut ui, "ctrl-u");
        type_text(&mut ui, "aider");
        press(&mut ui, "tab");
        type_text(&mut ui, "aider");
        press(&mut ui, "enter");
        assert!(form_error(&ui).contains("missing field `start`"), "{}", form_error(&ui));
        assert!(!file.exists(), "nothing is written for an invalid runner");
        press(&mut ui, "tab");
        type_text(&mut ui, "aider {prompt}");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Added runner aider".into())));
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    assert_eq!(fx.app.cfg.runners["aider"].start, "aider {prompt}");
    {
        let mut ui = fx.ui();
        press(&mut ui, "5");
        config_row(&mut ui, "runners.aider");
        press(&mut ui, "e");
        assert!(matches!(&ui.dialog, Some(Dialog::Form { purpose: FormPurpose::Runner(Some(n)), .. }) if n == "aider"));
        press(&mut ui, "tab tab tab tab tab");
        type_text(&mut ui, "fast, slow");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved runner aider".into())));
        // Editing a built-in runner writes only the field that changed.
        config_row(&mut ui, "runners.claude");
        press(&mut ui, "e tab tab tab tab tab tab ctrl-u");
        type_text(&mut ui, "ask ops");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved runner claude".into())));
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("[runners.aider]") && text.contains("models = [\"fast\", \"slow\"]"), "{text}");
    assert!(text.contains("install_hint = \"ask ops\"") && !text.contains("session-id"), "{text}");
    // Restarting reads the runners back, and the start dialog offers the new one.
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    assert_eq!(fx.app.cfg.runners["aider"].models, ["fast", "slow"]);
    {
        let mut ui = fx.ui();
        press(&mut ui, "s");
        let Some(Dialog::Form { form, .. }) = &ui.dialog else { panic!("expected the start dialog") };
        let runner = form.fields.iter().find(|f| f.key == "runner.0").unwrap();
        assert!(
            matches!(&runner.kind, super::form::FieldKind::Choice { options, .. } if options.iter().any(|(v, _)| v == "aider")),
            "{runner:?}"
        );
        press(&mut ui, "esc 5");
        config_row(&mut ui, "runners.aider");
        press(&mut ui, "d d");
        assert!(matches!(&ui.dialog, Some(Dialog::Confirm(c)) if c.title == "Remove runner aider?"), "{:?}", ui.dialog);
        assert_eq!(press(&mut ui, "y"), Some(Effect::Reload("Removed runner aider".into())));
        config_row(&mut ui, "runners.claude");
        press(&mut ui, "d d");
        let r = press(&mut ui, "y");
        assert_eq!(r, Some(Effect::Reload("claude is built in; its settings are back to the defaults".into())));
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    assert!(!fx.app.cfg.runners.contains_key("aider"));
    assert_eq!(fx.app.cfg.runners["claude"].install_hint, Config::defaults().runners["claude"].install_hint);
}

#[test]
fn timestamps_follow_the_configured_zone_and_format() {
    let mut fx = Fx::seeded();
    fx.clock.advance(chrono::Duration::days(2));
    fx.app.cfg.time.timezone = "America/New_York".into();
    fx.app.cfg.time.date_format = "%d/%m/%Y".into();
    fx.app.cfg.time.time_format = "12h".into();
    let mut ui = fx.ui();
    press(&mut ui, "1 v enter");
    // Created at 2026-01-01 00:00 UTC: the evening before in New York.
    let s = screen(&ui);
    assert!(s.contains("31/12/2025 7:00 PM"), "{s}");
}

#[test]
fn rewrite_mode_has_the_agent_write_the_sections_and_creates_the_task() {
    const ANSWER: &str = "# Title\nWishlist\n\n# Goal\nCustomers keep a wishlist.\n\n# Description\nA heart on each product.\n\n# Constraints\nLists are private.\n\n# Definition of Done\nShipped.\n\n# Acceptance Criteria\n- [ ] Hearted items are listed\n- Others cannot see the list\n";
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    // On by default: the title and the five sections are hidden, the request has the focus.
    press(&mut ui, "n");
    assert!(matches!(&ui.dialog, Some(Dialog::Form { form, .. })
        if form.get("rewrite") == "on" && form.focused().unwrap().key == "request"
            && form.fields.iter().filter(|f| f.hidden).count() == 6));
    let s = screen(&ui);
    assert!(s.contains("task in your words") && !s.contains("acceptance criteria") && !s.contains("goal"), "{s}");
    press(&mut ui, "shift-tab h");
    assert!(screen(&ui).contains("acceptance criteria") && !screen(&ui).contains("task in your words"), "off");
    press(&mut ui, "l tab enter");
    assert!(form_error(&ui).contains("Write what the task is about"), "{}", form_error(&ui));
    assert_eq!(press(&mut ui, "ctrl-e"), Some(Effect::Editor(String::new())));
    ui.editor_done("customers keep a wishlist\nit must be private\n");
    assert!(screen(&ui).contains("it must be private"), "the editor's text is in the field");

    // A failing agent or an incomplete answer creates nothing and keeps what was written.
    fx.shell.answer(1, "", "rate limited");
    assert_eq!(press(&mut ui, "enter"), Some(Effect::Rewrite));
    ui.rewrite_task();
    assert!(form_error(&ui).contains("rate limited"), "{}", form_error(&ui));
    fx.shell.answer(0, "# Title\nX\n# Goal\nonly this", "");
    ui.rewrite_task();
    assert!(form_error(&ui).contains("no Description"), "{}", form_error(&ui));
    assert!(screen(&ui).contains("it must be private"));
    assert!(tasks::detail(&fx.app.ctx(), 4).is_err());

    // Attached files are checked, then handed to the agent; .exe and .deb are refused.
    let dir = tempfile::tempdir().unwrap();
    let spec = dir.path().join("spec.pdf");
    std::fs::write(&spec, "x").unwrap();
    let notes = dir.path().join("notes.md");
    std::fs::write(&notes, "x").unwrap();
    press(&mut ui, "tab");
    assert_eq!(ui_focus_key(&ui), "files");
    // Paths are not typed: enter (or a click) opens the file chooser, whose choice is added.
    type_text(&mut ui, "/x");
    assert_eq!(form_get(&ui, "files"), "", "typing does nothing here");
    assert_eq!(press(&mut ui, "enter"), Some(Effect::PickFiles));
    ui.files_picked(&format!("{}\n/tmp/setup.exe\n", spec.display()));
    assert!(form_error(&ui).contains(".exe and .deb files cannot be attached"), "{}", form_error(&ui));
    assert!(form_get(&ui, "files").ends_with("spec.pdf"), "the rest is attached");
    // Choosing again adds to the list; a file already there is not added twice.
    assert_eq!(press(&mut ui, "space"), Some(Effect::PickFiles));
    ui.files_picked(&format!("{}\n{}", notes.display(), spec.display()));
    assert_eq!(form_get(&ui, "files").lines().count(), 2);
    assert!(form_get(&ui, "files").ends_with("notes.md"));
    press(&mut ui, "backspace");
    assert!(form_get(&ui, "files").ends_with("spec.pdf") && form_get(&ui, "files").lines().count() == 1);
    ui.files_picked("");
    assert_eq!(form_get(&ui, "files").lines().count(), 1, "a cancelled chooser changes nothing");
    // Without a desktop (a server), ctrl-e edits the list as text; it is checked the same way.
    assert!(matches!(press(&mut ui, "ctrl-e"), Some(Effect::Editor(t)) if t.ends_with("spec.pdf")));
    ui.editor_done(&format!("{}\n~/nope/missing.txt\n{}\n", spec.display(), notes.display()));
    assert!(form_error(&ui).contains("missing.txt"), "{}", form_error(&ui));
    let list = form_get(&ui, "files");
    assert!(list.lines().count() == 2 && list.ends_with("notes.md"), "edited list replaces: {list}");
    press(&mut ui, "backspace");
    press(&mut ui, "shift-tab");
    let at = find(&screen(&ui), "spec.pdf");
    let down = mouse(&mut ui, MouseEventKind::Down(MouseButton::Left), at);
    let up = mouse(&mut ui, MouseEventKind::Up(MouseButton::Left), at);
    assert!([down, up].contains(&Some(Effect::PickFiles)), "a click on the list opens the chooser");
    assert_eq!(ui_focus_key(&ui), "files");
    fx.shell.answer(0, ANSWER, "");
    ui.rewrite_task();
    assert_eq!(toast(&ui), "Created T-4");
    assert!(ui.dialog.is_none());
    let ran = fx.shell.lines().into_iter().filter(|l| l.starts_with("claude -p --model sonnet")).collect::<Vec<_>>();
    assert_eq!(ran.len(), 3);
    assert!(ran[2].contains("customers keep a wishlist\nit must be private"), "{}", ran[2]);
    assert!(ran[2].contains("## Attached files") && ran[2].contains("spec.pdf"), "{}", ran[2]);
    let d = tasks::detail(&fx.app.ctx(), 4).unwrap();
    assert_eq!((d.task.title.as_str(), d.task.goal.as_str()), ("Wishlist", "Customers keep a wishlist."));
    assert_eq!(d.task.branch, "feat/t-4-wishlist", "the short title makes a short branch");
    assert_eq!(
        (d.task.description.as_str(), d.task.constraints.as_str()),
        ("A heart on each product.", "Lists are private.")
    );
    assert_eq!(d.task.definition_of_done, "Shipped.");
    let criteria: Vec<&str> = d.criteria.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(criteria, vec!["Hearted items are listed", "Others cannot see the list"]);
    // A repeated submit after the form closed creates nothing more.
    ui.rewrite_task();
    assert!(tasks::detail(&fx.app.ctx(), 5).is_err());

    // When the task cannot be created, the title and sections the agent wrote are shown to fix.
    // From the request: files, template, project, type, stack, priority, start in, model, link, branch.
    press(&mut ui, "n tab tab tab tab tab tab tab tab tab tab");
    type_text(&mut ui, "a..b");
    // Past the hidden fields, round to the request.
    press(&mut ui, "tab tab");
    type_text(&mut ui, "again");
    ui.rewrite_task();
    assert!(form_error(&ui).starts_with("Rewritten but not created: branch name"), "{}", form_error(&ui));
    let s = screen(&ui);
    assert!(
        s.contains("Wishlist") && s.contains("Customers keep a wishlist.") && !s.contains("task in your words"),
        "{s}"
    );
}

#[test]
fn agents_view_sorts_both_ways_and_keeps_groups_first() {
    let fx = Fx::seeded();
    let ctx = fx.app.ctx();
    let be = fx.claim(1, AgentStack::Be);
    let fe = fx.claim(1, AgentStack::Fe);
    let other = fx.claim(3, AgentStack::Fe);
    for (name, pct) in [(&be, 30), (&fe, 90), (&other, 60)] {
        agents::progress(&ctx, name, pct, None).unwrap();
    }
    let mut ui = fx.ui();
    press(&mut ui, "3");
    let names = |ui: &Ui| ui.agent_rows().iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert!(screen(&ui).contains("activity desc"), "{}", screen(&ui));
    // The picker: three groupings, then each order desc and asc (session and task asc first).
    press(&mut ui, "S");
    let s = screen(&ui);
    assert!(s.contains("group: task") && s.contains("sort: progress desc") && s.contains("a to z"), "{s}");
    press(&mut ui, "j j j j j j j enter");
    assert_eq!((ui.agent_sort, ui.agent_sort_desc), (AgentSort::Progress, true));
    assert_eq!(names(&ui), vec![fe.clone(), other.clone(), be.clone()]);
    assert!(screen(&ui).contains("progress desc"));
    press(&mut ui, "S g g j j j j j j j j enter");
    assert_eq!(names(&ui), vec![be.clone(), other.clone(), fe.clone()], "progress asc");
    // Grouped by task, the order applies inside each group.
    press(&mut ui, "S g g j enter");
    assert_eq!(ui.agent_group, AgentGroup::Task);
    assert_eq!(names(&ui), vec![be.clone(), fe.clone(), other.clone()]);
    press(&mut ui, "S g g j j j j j j j j j j j j j enter");
    assert_eq!((ui.agent_sort, ui.agent_sort_desc), (AgentSort::Name, false));
    assert_eq!(names(&ui), vec![be, fe, other]);
}

#[test]
fn past_agents_can_be_viewed_read_only_or_resumed_in_their_conversation() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let spec = crate::domain::AgentSpec::parse("dev:be").unwrap();
    let request = crate::services::launch::StartRequest { task: t.id, agents: vec![spec], ..Default::default() };
    let dev = fx.app.launcher(&ctx).start(ME, request).unwrap().remove(0).session.name;
    let s = fx.app.store.session(&dev).unwrap();
    let conv = s.conversation.clone().unwrap();
    let dir = fx.data.path().join(".claude/projects/-srv-shop");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{conv}.jsonl"));
    std::fs::write(&file, r#"{"type":"user","message":{"content":"Add coupons"}}"#).unwrap();
    // It submits and its terminal ends, as after a reboot; the task is done.
    let mut done = s.clone();
    done.state = crate::domain::SessionState::Submitted;
    fx.app.store.update_session(&done).unwrap();
    fx.shell.end_all();
    let mut task = fx.app.store.task(t.id).unwrap();
    task.stage = Stage::Done;
    fx.app.store.update_task(&task).unwrap();

    let mut ui = fx.ui();
    press(&mut ui, "3");
    // View: read-only, nothing started.
    let runs = fx.shell.lines().len();
    assert_eq!(press(&mut ui, "W"), None);
    assert!(ui.transcript.as_ref().is_some_and(|t| t.entries[0].text == "Add coupons"), "{:?}", ui.transcript);
    assert!(screen(&ui).contains("Add coupons"));
    // A submitted agent's conversation opens paused; L turns live refresh on, and
    // the cursor at the end follows new turns.
    assert!(!ui.transcript.as_ref().unwrap().live);
    let more = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Coupons added."}]}}"#;
    std::fs::write(&file, format!("{}\n{more}", r#"{"type":"user","message":{"content":"Add coupons"}}"#)).unwrap();
    ui.tick();
    ui.tick();
    assert!(!screen(&ui).contains("Coupons added."), "paused");
    press(&mut ui, "L");
    assert!(ui.transcript.as_ref().unwrap().live && screen(&ui).contains("● live"));
    assert!(screen(&ui).contains("Coupons added."), "{}", screen(&ui));
    press(&mut ui, "L");
    assert!(!ui.transcript.as_ref().unwrap().live);
    assert_eq!(ui.transcript.as_ref().unwrap().entry(), Some(1));
    assert_eq!(fx.shell.lines().len(), runs);
    assert!(std::fs::read_to_string(&file).unwrap().ends_with(more), "watching writes nothing");

    // Resume: a done task's agent continues in its own conversation, unclaimed.
    press(&mut ui, "esc");
    press(&mut ui, "R");
    assert_eq!(live(&ui), std::slice::from_ref(&dev));
    assert!(fx.shell.lines().iter().any(|l| l.contains("new-session") && l.contains(&format!("--resume {conv}"))));
    assert_eq!(fx.app.store.session(&dev).unwrap().state, crate::domain::SessionState::Submitted);
}

#[test]
fn config_view_icons_are_a_grid_and_prices_a_table() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "5");
    config_row(&mut ui, "icons.done");
    let s = screen(&ui);
    let line = s.lines().find(|l| l.contains(" done ")).unwrap_or_else(|| panic!("{s}"));
    assert!(line.contains("backlog") && line.contains("review"), "several icons share a line:\n{s}");

    let first = ui.config_rows().iter().position(|r| r.group == "pricing").unwrap();
    ui.config_row = first;
    let s = screen(&ui);
    assert!(s.contains("input + output") && s.contains("context"), "a header names the columns:\n{s}");
    let line = s.lines().find(|l| l.contains("claude-fable-5-1*")).unwrap_or_else(|| panic!("{s}"));
    for v in ["10.00", "50.00", "0.25", "1.00M", "█"] {
        assert!(line.contains(v), "one line holds the model's prices and its cost bar ({v}):\n{line}");
    }
    let models = ui.config_rows().iter().filter(|r| r.group == "pricing").count();
    assert_eq!(models, fx.app.cfg.pricing.len(), "one row per model");
}

#[test]
fn config_view_edits_adds_and_removes_model_prices() {
    let mut fx = Fx::seeded();
    let file = fx.app.paths.config_file.clone();
    {
        let mut ui = fx.ui();
        press(&mut ui, "5");
        config_row(&mut ui, "pricing.\"claude-fable-5-1*\"");
        // Enter opens every price of the model in one form.
        press(&mut ui, "enter");
        let s = screen(&ui);
        assert!(s.contains("Price of claude-fable-5-1*") && s.contains("cache read $"), "{s}");
        press(&mut ui, "tab ctrl-u");
        type_text(&mut ui, "55");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Saved the price of claude-fable-5-1*".into())));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("output = 55.0") && !text.contains("input"), "only the change is written:\n{text}");

        // n adds a model; input and output are required.
        press(&mut ui, "n");
        assert!(screen(&ui).contains("New model price"));
        type_text(&mut ui, "local-llm*");
        assert_eq!(press(&mut ui, "enter"), None);
        assert!(form_error(&ui).contains("input price is required"), "{}", form_error(&ui));
        press(&mut ui, "tab");
        type_text(&mut ui, "0.5");
        press(&mut ui, "tab");
        type_text(&mut ui, "1.5");
        press(&mut ui, "tab tab tab tab");
        type_text(&mut ui, "32000");
        assert_eq!(press(&mut ui, "enter"), Some(Effect::Reload("Added the price of local-llm*".into())));
    }
    fx.app.cfg = Config::load(&fx.app.paths).unwrap();
    let p = fx.app.cfg.pricing["local-llm*"];
    assert_eq!((p.input, p.output, p.context_window), (0.5, 1.5, Some(32000)));
    let mut ui = fx.ui();
    press(&mut ui, "5");
    // d d removes an added model; a built-in one goes back to its defaults.
    config_row(&mut ui, "pricing.\"local-llm*\"");
    press(&mut ui, "d d");
    assert!(screen(&ui).contains("Remove the price of local-llm*?"));
    assert_eq!(press(&mut ui, "y"), Some(Effect::Reload("Removed the price of local-llm*".into())));
    config_row(&mut ui, "pricing.\"claude-fable-5-1*\"");
    press(&mut ui, "d d");
    assert_eq!(
        press(&mut ui, "y"),
        Some(Effect::Reload("claude-fable-5-1* is built in; its prices are back to the defaults".into()))
    );
    assert!(!std::fs::read_to_string(&file).unwrap().contains("pricing"));
}

#[test]
fn watched_conversation_moves_jumps_toggles_outlines_searches_and_filters() {
    use crate::tui::transcript::{Entry, Kind::*, Transcript};
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let e = |kind, text: &str| Entry { kind, text: text.to_string() };
    let entries = vec![
        e(Prompt, "Fix the bug"),
        e(Thinking, "pondering"),
        e(Text, "On it."),
        e(Tool, "Bash cargo test"),
        e(Output, "ok"),
        e(Summary, "Fixed it."),
        e(Prompt, "Thanks"),
    ];
    ui.transcript = Some(Transcript::new("dev".into(), entries));
    let leader = |ui: &Ui| matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.purpose == PickPurpose::Leader && p.title.contains("Conversation") && p.items.iter().any(|i| i.value == "tree"));
    let cursor = |ui: &Ui| ui.transcript.as_ref().unwrap().cursor;
    let entry = |ui: &Ui| ui.transcript.as_ref().unwrap().entry();

    // Each kind has its own mark; thinking, tool calls and their output start hidden.
    let s = screen(&ui);
    assert!(s.contains("❯ You") && s.contains("● On it.") && s.contains("▍ Summary"), "{s}");
    assert!(!s.contains("pondering") && !s.contains("Bash cargo test"), "{s}");

    // j and k move a line; h and l jump between the user's and the agent's turns.
    press(&mut ui, "g g j");
    assert_eq!(cursor(&ui), 1);
    press(&mut ui, "k l");
    assert_eq!(entry(&ui), Some(2));
    press(&mut ui, "l");
    assert_eq!(entry(&ui), Some(6));
    press(&mut ui, "h h");
    assert_eq!(cursor(&ui), 0);

    // x shows thinking and tool output, and hides them again.
    press(&mut ui, "x");
    let s = screen(&ui);
    assert!(
        s.contains("✻ Thinking") && s.contains("pondering") && s.contains("▸ Bash cargo test") && s.contains("⎿ ok"),
        "{s}"
    );
    press(&mut ui, "x");
    assert!(!screen(&ui).contains("pondering"));

    // T lists prompts, tool calls (hidden ones too) and summaries; enter jumps to one, showing it.
    // The menu opens from it.
    press(&mut ui, "T");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("no outline") };
    assert_eq!(p.purpose, PickPurpose::Outline);
    assert_eq!(p.items.iter().map(|i| i.value.as_str()).collect::<Vec<_>>(), ["0", "3", "5", "6"]);
    press(&mut ui, "g g j enter");
    assert_eq!(entry(&ui), Some(3));
    press(&mut ui, "T ,");
    assert!(leader(&ui), "{:?}", ui.dialog);
    press(&mut ui, "esc");
    assert!(ui.dialog.is_none() && ui.transcript.is_some());

    // / searches: the cursor goes to a match, the matches are listed, n and N move between them.
    press(&mut ui, "g g / f i x enter");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("no matches") };
    assert_eq!((p.purpose.clone(), p.items.len()), (PickPurpose::Matches, 2));
    assert_eq!(entry(&ui), Some(5), "the first match after the cursor");
    press(&mut ui, ",");
    assert!(leader(&ui));
    press(&mut ui, "esc n");
    assert_eq!(entry(&ui), Some(0), "wraps around");
    press(&mut ui, "N");
    assert_eq!(entry(&ui), Some(5));

    // f marks the kinds shown: space or x toggles one, enter applies, esc leaves it as it was.
    // The menu opens from it.
    press(&mut ui, "f ,");
    assert!(leader(&ui));
    press(&mut ui, "esc f");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("no filter") };
    assert_eq!(
        p.marks.as_ref().unwrap().iter().collect::<Vec<_>>(),
        ["Agent messages", "Prompts", "Summaries", "Tool calls"]
    );
    assert!(screen(&ui).contains("enter  apply"), "{}", screen(&ui));
    press(&mut ui, "space esc");
    assert!(ui.dialog.is_none() && ui.transcript.as_ref().unwrap().rows().iter().any(|r| r.kind == Prompt));
    press(&mut ui, "f space enter");
    assert!(ui.dialog.is_none());
    let t = ui.transcript.as_ref().unwrap();
    assert!(t.rows().iter().all(|r| r.kind != Prompt), "{:?}", t.rows());
    assert!(screen(&ui).contains("filtered"));
    press(&mut ui, "f x enter");
    assert!(ui.transcript.as_ref().unwrap().rows().iter().any(|r| r.kind == Prompt));
    assert!(!screen(&ui).contains("filtered"));

    // The menu works over the conversation too, and runs its commands.
    press(&mut ui, ", x");
    assert!(ui.transcript.as_ref().unwrap().details());
    press(&mut ui, "esc");
    assert!(ui.transcript.is_none());
}

#[test]
fn a_working_agents_conversation_refreshes_live_by_default() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let spec = crate::domain::AgentSpec::parse("dev:be").unwrap();
    let request = crate::services::launch::StartRequest { task: t.id, agents: vec![spec], ..Default::default() };
    let dev = fx.app.launcher(&ctx).start(ME, request).unwrap().remove(0).session.name;
    let conv = fx.app.store.session(&dev).unwrap().conversation.unwrap();
    let dir = fx.data.path().join(".claude/projects/-srv-shop");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{conv}.jsonl"));
    let first = r#"{"type":"user","message":{"content":"Add coupons"}}"#;
    std::fs::write(&file, first).unwrap();

    let mut ui = fx.ui();
    press(&mut ui, "3 W");
    assert!(ui.transcript.as_ref().is_some_and(|t| t.live), "{:?}", ui.transcript);
    let more = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Coupons added."}]}}"#;
    std::fs::write(&file, format!("{first}\n{more}")).unwrap();
    ui.tick();
    ui.tick();
    assert!(screen(&ui).contains("Coupons added."), "{}", screen(&ui));
    let say = |text: &str| more.replace("Coupons added.", text);
    let append = |text: &str| {
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        std::io::Write::write_all(&mut f, format!("\n{}", say(text)).as_bytes()).unwrap();
    };

    // It submits: its last words are read, then live refresh stops by itself.
    append("Submitted.");
    let mut s = fx.app.store.session(&dev).unwrap();
    s.state = crate::domain::SessionState::Submitted;
    fx.app.store.update_session(&s).unwrap();
    ui.tick();
    ui.tick();
    let t = ui.transcript.as_ref().unwrap();
    assert!(!t.live && screen(&ui).contains("Submitted."), "{}", screen(&ui));
    assert!(ui.toast.as_ref().is_some_and(|t| t.text.contains("live refresh off")));
    append("Late reply.");
    ui.tick();
    ui.tick();
    assert!(!screen(&ui).contains("Late reply."));

    // Turned on by the user, it stays on for the submitted agent, and off once paused again.
    press(&mut ui, "L");
    assert!(ui.transcript.as_ref().unwrap().live && screen(&ui).contains("Late reply."));
    ui.tick();
    ui.tick();
    assert!(ui.transcript.as_ref().unwrap().live);
    press(&mut ui, "L");
    append("Tests pass.");
    ui.tick();
    ui.tick();
    assert!(!screen(&ui).contains("Tests pass."));
}

#[test]
fn a_long_conversation_scrolls_with_the_cursor() {
    use crate::tui::transcript::{Entry, Kind, Transcript};
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let entries = (0..500).map(|n| Entry { kind: Kind::Prompt, text: format!("prompt number {n}") }).collect();
    ui.transcript = Some(Transcript::new("dev".into(), entries));
    assert!(screen(&ui).contains("prompt number 499"), "opens at the end");
    assert!(!screen(&ui).contains("prompt number 0\n"));
    press(&mut ui, "g g");
    let s = screen(&ui);
    assert!(s.contains("prompt number 0") && !s.contains("prompt number 499"), "{s}");
    // Half a page at a time, the cursor stays on screen.
    for _ in 0..40 {
        press(&mut ui, "ctrl-d");
        let t = ui.transcript.as_ref().unwrap();
        let row = t.rows()[t.cursor].clone();
        if !row.text.is_empty() && row.text != "You" {
            assert!(screen(&ui).contains(&row.text), "{} not on screen", row.text);
        }
    }
    press(&mut ui, "G");
    assert!(screen(&ui).contains("prompt number 499"));
}

#[test]
fn a_tasks_agents_are_watched_side_by_side_with_zoom_and_fullscreen() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let agents = ["dev:be", "qa:be"].map(|a| crate::domain::AgentSpec::parse(a).unwrap()).to_vec();
    let request = crate::services::launch::StartRequest { task: t.id, agents, ..Default::default() };
    let names: Vec<String> =
        fx.app.launcher(&ctx).start(ME, request).unwrap().into_iter().map(|s| s.session.name).collect();
    let dir = fx.data.path().join(".claude/projects/-srv-shop");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, said) in names.iter().zip(["Dev writes code", "QA runs tests"]) {
        let conv = fx.app.store.session(name).unwrap().conversation.unwrap();
        let line = format!(r#"{{"type":"user","message":{{"content":"{said}"}}}}"#);
        std::fs::write(dir.join(format!("{conv}.jsonl")), line).unwrap();
    }

    let mut ui = fx.ui();
    // Every agent is marked at first; enter opens them side by side.
    press(&mut ui, "W");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("no picker: {:?}", ui.dialog) };
    assert_eq!((p.purpose.clone(), p.marks.as_ref().map(|m| m.len())), (PickPurpose::Watch, Some(2)));
    assert!(screen(&ui).contains("space  mark") && screen(&ui).contains("● qa-feat"), "{}", screen(&ui));
    press(&mut ui, "enter");
    let s = screen(&ui);
    assert!(s.contains("Dev writes code") && s.contains("QA runs tests"), "{s}");
    assert_eq!((ui.transcript.as_ref().unwrap().agent.as_str(), ui.panes.len()), (names[0].as_str(), 1));

    // tab moves the focus; keys act on the focused conversation.
    press(&mut ui, "tab");
    assert_eq!(ui.transcript.as_ref().unwrap().agent, names[1]);
    press(&mut ui, "x");
    assert!(ui.transcript.as_ref().unwrap().details() && !ui.panes[0].details());
    press(&mut ui, "shift-tab");
    assert_eq!(ui.transcript.as_ref().unwrap().agent, names[0]);

    // z zooms the focused one and back; M fills the screen and back to the box.
    press(&mut ui, "z");
    let s = screen(&ui);
    assert!(s.contains("Dev writes code") && !s.contains("QA runs tests"), "{s}");
    press(&mut ui, "z");
    assert!(screen(&ui).contains("QA runs tests"));
    // Fullscreen by default (ui.watch_view); M boxes it and back.
    assert!(ui.watch_full && !screen(&ui).contains("Banai"), "the header is covered");
    let full = screen(&ui);
    press(&mut ui, "M");
    assert!(!ui.watch_full && screen(&ui) != full);
    // Boxed, the screen behind shows through frosted: its text faded toward its background.
    let mut terminal = Terminal::new(TestBackend::new(130, 36)).unwrap();
    terminal.draw(|f| draw(f, &ui)).unwrap();
    let corner = terminal.backend().buffer()[(0, 0)].clone();
    assert!(corner.bg != ui.theme.bg && corner.fg != ui.theme.text, "{corner:?}");
    press(&mut ui, "M");
    assert_eq!(screen(&ui), full);

    // The menu lists them; esc closes every pane.
    press(&mut ui, ",");
    assert!(matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.items.iter().any(|i| i.value == "zoom")));
    press(&mut ui, "esc esc");
    assert!(ui.transcript.is_none() && ui.panes.is_empty());

    // In the agents view, marked agents open side by side straight away.
    press(&mut ui, "3 g g space j space W");
    assert_eq!(ui.panes.len(), 1, "{:?}", ui.dialog);
    let mut both = vec![ui.transcript.as_ref().unwrap().agent.clone(), ui.panes[0].agent.clone()];
    both.sort();
    let mut want = names.clone();
    want.sort();
    assert_eq!(both, want);
    press(&mut ui, "esc 1");
    ui.agent_marks.clear();

    // Space leaves one out.
    press(&mut ui, "W space enter");
    assert_eq!((ui.transcript.as_ref().unwrap().agent.as_str(), ui.panes.len()), (names[1].as_str(), 0));
    press(&mut ui, "z");
    assert!(ui.toast.as_ref().is_some_and(|t| t.text.contains("Only one")));
}

#[test]
fn each_view_opens_fullscreen_or_boxed_as_its_setting_says() {
    let mut fx = Fx::empty(&["tmux", "claude"]);
    fx.app.cfg.ui.attach_view = "boxed".into();
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let agents = vec![crate::domain::AgentSpec::parse("dev:be").unwrap()];
    let request = crate::services::launch::StartRequest { task: t.id, agents, ..Default::default() };
    let name = fx.app.launcher(&ctx).start(ME, request).unwrap().remove(0).session.name;
    let dir = fx.data.path().join(".claude/projects/-srv-shop");
    std::fs::create_dir_all(&dir).unwrap();
    let conv = fx.app.store.session(&name).unwrap().conversation.unwrap();
    std::fs::write(dir.join(format!("{conv}.jsonl")), r#"{"type":"user","message":{"content":"hi"}}"#).unwrap();

    let mut ui = fx.ui();
    // Attach is boxed; watch keeps its fullscreen default.
    press(&mut ui, "A enter");
    assert!(ui.live.is_some() && !ui.watch_full);
    press(&mut ui, "ctrl-q W");
    assert!(ui.transcript.is_some() && ui.watch_full);
    press(&mut ui, "esc");
    drop(ui);
    // Back to fullscreen.
    fx.app.cfg.ui.attach_view = "fullscreen".into();
    let mut ui = fx.ui();
    press(&mut ui, "A enter");
    assert!(ui.live.is_some() && ui.watch_full);
}

#[test]
fn attached_agents_run_live_in_panes_with_the_watch_views_keys_under_alt() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let agents = ["dev:be", "qa:be"].map(|a| crate::domain::AgentSpec::parse(a).unwrap()).to_vec();
    let request = crate::services::launch::StartRequest { task: t.id, agents, ..Default::default() };
    let names: Vec<String> =
        fx.app.launcher(&ctx).start(ME, request).unwrap().into_iter().map(|s| s.session.name).collect();
    let mut ui = fx.ui();

    // All side by side, drawn here: each screen in its pane, fullscreen.
    press(&mut ui, "A enter");
    assert_eq!(live(&ui), names);
    let s = screen(&ui);
    assert!(s.contains(&format!("screen of {}", names[0])) && s.contains(&format!("screen of {}", names[1])), "{s}");
    assert!(s.contains("live terminal") && s.contains("alt-,") && s.contains("ctrl-q"), "{s}");
    // Control mode: each terminal has a connection; reads, sizing and typing go over it, no tmux process.
    assert!(ui.live_controlled());
    let spawned = |lines: &[String]| lines.iter().filter(|l| !l.starts_with("tmux-control ")).count();
    let before = fx.shell.lines().len();
    ui.poll_live();
    settle(&mut ui);
    let after = fx.shell.lines();
    assert!(after
        .iter()
        .any(|l| l.starts_with("tmux-control ") && l.contains("resize-window") && l.contains(&names[0])));
    assert_eq!(spawned(&after[before..]), 0, "{:#?}", &after[before..]);
    // Nothing written, nothing read.
    let before = fx.shell.lines().len();
    for _ in 0..20 {
        ui.pump_live();
    }
    assert_eq!(fx.shell.lines().len(), before, "an idle terminal is not read");
    // While a terminal is open, ticks neither ask tmux about agents nor read their transcripts.
    for _ in 0..20 {
        ui.tick();
    }
    assert_eq!(fx.shell.lines().len(), before, "{:#?}", &fx.shell.lines()[before..]);
    // Quiet terminals are looked at every 40ms; typing makes it every few, so keys echo at once.
    for _ in 0..10 {
        ui.poll_live();
    }
    assert_eq!(ui.pump_every().as_millis(), 40);
    press(&mut ui, "x");
    assert_eq!(ui.pump_every().as_millis(), 4);
    settle(&mut ui);

    // Plain keys, esc included, are typed into the focused agent, and what it writes is read and shown.
    let before = fx.shell.lines().len();
    press(&mut ui, "h i enter esc ctrl-c");
    let lines = fx.shell.lines();
    let sent: Vec<&String> = lines[before..].iter().filter(|l| l.contains("send-keys")).collect();
    assert_eq!(sent.len(), 5, "{sent:#?}");
    assert!(sent.iter().all(|l| l.starts_with(&format!("tmux-control {}: ", names[0]))));
    assert!(
        sent[0].ends_with("-l 'h'")
            && sent[2].ends_with(" Enter")
            && sent[3].ends_with(" Escape")
            && sent[4].ends_with(" C-c")
    );
    assert!(lines[before..].iter().any(|l| l.contains("capture-pane")), "a read follows the output");
    assert_eq!(spawned(&lines[before..]), 0);
    assert!(screen(&ui).contains("hi"), "{}", screen(&ui));
    assert!(ui.live.is_some(), "esc does not leave");
    // A quote cannot go over the connection as typed; it goes as its own tmux call.
    let before = fx.shell.lines().len();
    press(&mut ui, "'");
    assert!(fx.shell.lines()[before..].iter().any(|l| l.starts_with("tmux send-keys") && l.contains("-l")));

    // A paste of several lines is one paste, not a message per line.
    let before = fx.shell.lines().len();
    ui.handle_paste("first line\r\nsecond line");
    settle(&mut ui);
    let sent = &fx.shell.lines()[before..];
    assert!(sent.iter().any(|l| l.contains("paste-buffer -p") && l.contains("first line\nsecond line")), "{sent:#?}");
    assert!(sent.iter().all(|l| !l.contains("send-keys")), "no line is sent with Enter: {sent:#?}");

    // alt and a watch key act on the view: focus, zoom, fullscreen, the menu.
    press(&mut ui, "alt-tab");
    assert_eq!(ui.live.as_ref().unwrap().focus, 1);
    press(&mut ui, "a");
    assert!(fx.shell.lines().last().unwrap().contains(&names[1]), "typing follows the focus");
    press(&mut ui, "alt-h");
    assert_eq!(ui.live.as_ref().unwrap().focus, 0);
    press(&mut ui, "alt-z");
    let s = screen(&ui);
    assert!(s.contains(&format!("screen of {}", names[0])) && !s.contains(&format!("screen of {}", names[1])), "{s}");
    press(&mut ui, "alt-z");
    assert!(ui.watch_full && !screen(&ui).contains("Banai"));
    press(&mut ui, "alt-M");
    assert!(!ui.watch_full);
    press(&mut ui, "alt-M alt-,");
    assert!(
        matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.title.contains("Terminal") && p.items.iter().any(|i| i.value == "zoom") && p.items.iter().all(|i| i.value != "live")),
        "{:?}",
        ui.dialog
    );
    press(&mut ui, "esc");
    assert!(ui.dialog.is_none() && ui.live.is_some());

    // alt-A opens the focused one in a real tmux terminal.
    let real = press(&mut ui, "alt-A");
    assert!(matches!(&real, Some(Effect::Attach(c)) if c.contains(&names[0])), "{real:?}");
    assert!(ui.live.is_none());

    // alt-W: watch mode, to scroll back; W goes back to the terminals, on the same agent.
    let dir = fx.data.path().join(".claude/projects/-srv-shop");
    std::fs::create_dir_all(&dir).unwrap();
    for name in &names {
        let conv = fx.app.store.session(name).unwrap().conversation.unwrap();
        let line = format!(r#"{{"type":"user","message":{{"content":"Prompt for {name}"}}}}"#);
        std::fs::write(dir.join(format!("{conv}.jsonl")), line).unwrap();
    }
    press(&mut ui, "A enter alt-tab");
    assert!(screen(&ui).contains("alt-W"), "{}", screen(&ui));
    press(&mut ui, "alt-W");
    assert!(ui.live.is_none() && ui.from_live == names);
    assert_eq!(ui.transcript.as_ref().unwrap().agent, names[1], "the focused agent stays focused");
    assert!(screen(&ui).contains(&format!("Prompt for {}", names[0])) && screen(&ui).contains("W  terminals"));
    let before = fx.shell.lines().len();
    press(&mut ui, "k j g g");
    assert!(fx.shell.lines()[before..].iter().all(|l| !l.contains("send-keys")), "keys move the cursor, not typed");
    press(&mut ui, "W");
    assert!(ui.transcript.is_none() && ui.from_live.is_empty());
    assert_eq!((live(&ui), ui.live.as_ref().unwrap().focus), (names.clone(), 1));
    // esc in watch mode goes back to the terminals too.
    press(&mut ui, "alt-W esc");
    assert_eq!(live(&ui), names);
    // Fullscreen stays fullscreen both ways, and boxed stays boxed.
    press(&mut ui, "alt-W");
    assert!(ui.transcript.is_some() && ui.watch_full);
    press(&mut ui, "W");
    assert!(ui.live.is_some() && ui.watch_full);
    press(&mut ui, "alt-M alt-W");
    assert!(ui.transcript.is_some() && !ui.watch_full);
    press(&mut ui, "W ctrl-q");

    // ctrl-q goes back, and the windows get their own size again.
    press(&mut ui, "A enter");
    screen(&ui);
    ui.poll_live();
    press(&mut ui, "ctrl-q");
    assert!(ui.live.is_none());
    assert!(fx.shell.lines().iter().any(|l| l.contains("window-size latest")));

    // tmux says when a session ends; its pane shows it.
    press(&mut ui, "A enter");
    fx.shell.end_all();
    // `%exit` arrives on its own; nothing was asked, so wait for it.
    assert!(eventually(&mut ui, |ui| ui.live.as_ref().unwrap().terms.iter().all(|t| t.gone)));
    assert!(screen(&ui).contains("ended"));
}

#[test]
fn the_mouse_detaches_everywhere_and_when_fully_on_focuses_and_scrolls_panes() {
    let mut fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let agents = ["dev:be", "qa:be"].map(|a| crate::domain::AgentSpec::parse(a).unwrap()).to_vec();
    let request = crate::services::launch::StartRequest { task: t.id, agents, ..Default::default() };
    let names: Vec<String> =
        fx.app.launcher(&ctx).start(ME, request).unwrap().into_iter().map(|s| s.session.name).collect();
    let dir = fx.data.path().join(".claude/projects/-srv-shop");
    std::fs::create_dir_all(&dir).unwrap();
    for name in &names {
        let conv = fx.app.store.session(name).unwrap().conversation.unwrap();
        std::fs::write(dir.join(format!("{conv}.jsonl")), r#"{"type":"user","message":{"content":"Hi"}}"#).unwrap();
    }

    // auto: the key caps are buttons, detach included; the panes do not take clicks.
    {
        let mut ui = fx.ui();
        press(&mut ui, "A enter");
        click(&mut ui, &format!("screen of {}", names[1]));
        assert_eq!(ui.live.as_ref().unwrap().focus, 0);
        click(&mut ui, "watch");
        assert!(ui.transcript.is_some() && ui.live.is_none(), "watch mode by mouse");
        click(&mut ui, "terminals");
        click(&mut ui, "detach");
        assert!(ui.live.is_none());
    }

    // on: a click focuses a pane, the wheel up on a live terminal scrolls back in watch mode.
    fx.app.cfg.ui.mouse = "on".into();
    let mut ui = fx.ui();
    press(&mut ui, "A enter");
    click(&mut ui, &format!("screen of {}", names[1]));
    assert_eq!(ui.live.as_ref().unwrap().focus, 1);
    let at = find(&screen(&ui), &format!("screen of {}", names[0]));
    mouse(&mut ui, MouseEventKind::ScrollUp, at);
    assert!(ui.live.is_none() && !ui.from_live.is_empty());
    assert_eq!(ui.transcript.as_ref().unwrap().agent, names[0], "the pane under the wheel");
    click(&mut ui, "terminals");
    assert!(ui.live.is_some());

    // off: real tmux terminals leave the mouse to the terminal as well.
    fx.app.cfg.ui.mouse = "off".into();
    let before = fx.shell.lines().len();
    fx.app.launcher(&fx.app.ctx()).attach_command(&names[0]).unwrap();
    assert!(fx.shell.lines()[before..].iter().all(|l| !l.ends_with("mouse on")));
}

#[test]
fn watched_markdown_renders_and_prompts_sit_in_a_tinted_box() {
    use crate::tui::transcript::{Entry, Kind::*, Transcript};
    use ratatui::backend::TestBackend;
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let e = |kind, text: &str| Entry { kind, text: text.to_string() };
    let summary =
        "## Done\n- Fixed **auth**\n```rust\nfn main() {}\n```\n| name | result |\n|---|---|\n| login flow | ok |";
    ui.transcript = Some(Transcript::new("dev".into(), vec![e(Prompt, "Please **fix** it"), e(Summary, summary)]));
    ui.transcript.as_mut().unwrap().cursor = 0;
    let s = screen_sized(&ui, 100, 40);
    assert!(s.contains("Please fix it") && !s.contains("**"), "emphasis is rendered, not shown: {s}");
    assert!(s.contains("• Fixed auth") && s.contains(" rust") && s.contains(" fn main() {}"), "{s}");
    assert!(s.contains("login flow │ ok") && s.contains("───────────┼"), "a table, aligned: {s}");
    assert!(s.contains("▗▄") && s.contains("▝▀"), "the prompt box has rounded edges: {s}");

    // The prompt's rows have a faded accent background; agent rows do not.
    let mut terminal = ratatui::Terminal::new(TestBackend::new(100, 40)).unwrap();
    ui.transcript.as_mut().unwrap().cursor = 3;
    terminal.draw(|f| crate::tui::draw::draw(f, &ui)).unwrap();
    let buf = terminal.backend().buffer().clone();
    let row_of = |needle: &str| s.lines().position(|l| l.contains(needle)).unwrap() as u16;
    let cell_bg = |y: u16| buf[(50, y)].bg;
    assert_ne!(cell_bg(row_of("Please fix it")), cell_bg(row_of("Fixed auth")));
    assert_eq!(cell_bg(row_of("Please fix it")), cell_bg(row_of("❯ You")));
}

#[test]
fn a_live_terminal_in_control_mode_is_read_when_it_writes_and_typed_into_without_new_processes() {
    let socket = format!("banai-ui-test-{}", std::process::id());
    let tmux = |args: &[&str]| std::process::Command::new("tmux").arg("-L").arg(&socket).args(args).status();
    if !tmux(&["new-session", "-d", "-s", "w", "-x", "60", "-y", "8", "cat"]).is_ok_and(|s| s.success()) {
        eprintln!("skipped: tmux cannot start a server here");
        return;
    }
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let on = socket.clone();
    ui.connect = Box::new(move |session| Control::start(Some(&on), session));
    ui.open_live(vec!["w".into()], "boxed");
    let until = |ui: &mut Ui, what: &dyn Fn(&Ui) -> bool| {
        for _ in 0..100 {
            ui.pump_live();
            if what(ui) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    };
    assert!(ui.live_controlled());
    assert!(until(&mut ui, &|ui| ui.live.as_ref().unwrap().terms[0].cursor.is_some()), "the first screen");
    let before = fx.shell.lines().len();
    press(&mut ui, "h e l l o");
    assert!(until(&mut ui, &|ui| screen(ui).contains("hello")), "{}", screen(&ui));
    assert_eq!(fx.shell.lines().len(), before, "typing and reading started no process");
    // A pane drawn at a new size gets it over the same connection.
    screen(&ui);
    ui.poll_live();
    assert_eq!(fx.shell.lines().len(), before);
    let _ = tmux(&["kill-server"]);
    assert!(until(&mut ui, &|ui| ui.live.as_ref().unwrap().terms[0].gone), "the end is noticed");
    assert!(screen(&ui).contains("ended"));
}

#[test]
fn live_terminals_without_control_mode_are_polled_in_one_tmux_call() {
    let fx = Fx::empty(&["tmux", "claude"]);
    fx.project("shop");
    let t = fx.task("Coupon codes", Stack::Backend, Stage::Ready);
    let ctx = fx.app.ctx();
    let agents = ["dev:be", "qa:be"].map(|a| crate::domain::AgentSpec::parse(a).unwrap()).to_vec();
    let request = crate::services::launch::StartRequest { task: t.id, agents, ..Default::default() };
    let names: Vec<String> =
        fx.app.launcher(&ctx).start(ME, request).unwrap().into_iter().map(|s| s.session.name).collect();
    let mut ui = fx.ui();
    ui.connect = Box::new(|_| Err(std::io::Error::other("no control mode here")));
    press(&mut ui, "A enter");
    assert!(!ui.live_controlled());
    let s = screen(&ui);
    assert!(s.contains(&format!("screen of {}", names[0])) && s.contains(&format!("screen of {}", names[1])), "{s}");
    // Each tmux window takes its pane's size.
    ui.poll_live();
    assert!(fx.shell.lines().iter().any(|l| l.starts_with("tmux resize-window") && l.contains(&names[0])));
    // One tmux call reads every pane; quiet terminals are read once a second, typing makes it quick again.
    let before = fx.shell.lines().len();
    ui.poll_live();
    let reads: Vec<String> =
        fx.shell.lines()[before..].iter().filter(|l| l.contains("capture-pane")).cloned().collect();
    assert_eq!(reads.len(), 1, "{reads:#?}");
    assert!(reads[0].contains(&names[0]) && reads[0].contains(&names[1]));
    for _ in 0..10 {
        ui.poll_live();
    }
    assert_eq!(ui.live_every().as_millis(), 1000);
    let before = fx.shell.lines().len();
    press(&mut ui, "h");
    assert!(fx.shell.lines()[before..].iter().any(|l| l.starts_with("tmux send-keys") && l.ends_with("-l h")));
    assert_eq!(ui.live_every().as_millis(), 100);
    // A session that ended shows so.
    fx.shell.end_all();
    ui.poll_live();
    assert!(screen(&ui).contains("ended"));
}

#[test]
fn popups_sit_over_the_configured_backdrop() {
    let mut fx = Fx::empty(&[]);
    fx.app.cfg.ui.backdrop_color = "#102030".into();
    fx.app.cfg.ui.backdrop_opacity = 100;
    let mut ui = fx.ui();
    press(&mut ui, "?");
    let mut terminal = Terminal::new(TestBackend::new(130, 36)).unwrap();
    terminal.draw(|f| draw(f, &ui)).unwrap();
    assert_eq!(terminal.backend().buffer()[(0, 0)].bg, ratatui::style::Color::Rgb(0x10, 0x20, 0x30), "solid hides it");
    fx.app.cfg.ui.backdrop_opacity = 0;
    let mut ui = fx.ui();
    let plain = screen(&ui);
    press(&mut ui, "?");
    terminal.draw(|f| draw(f, &ui)).unwrap();
    assert_eq!(terminal.backend().buffer()[(0, 0)].bg, ui.theme.bg, "see-through leaves it");
    assert!(plain.lines().next() == screen(&ui).lines().next());

    // fade greys the text and keeps the background; frost tints it and all but hides the text.
    let text_at = |terminal: &Terminal<TestBackend>| {
        let b = terminal.backend().buffer();
        (0..130).map(|x| b[(x, 1)].clone()).find(|c| c.symbol().trim() != "").unwrap()
    };
    for (effect, opacity) in [("fade", 100), ("frost", 50)] {
        fx.app.cfg.ui.backdrop_effect = effect.into();
        fx.app.cfg.ui.backdrop_opacity = opacity;
        let mut ui = fx.ui();
        press(&mut ui, "?");
        terminal.draw(|f| draw(f, &ui)).unwrap();
        let c = text_at(&terminal);
        if effect == "fade" {
            assert_eq!((c.fg, c.bg), (ui.theme.faint, ui.theme.bg), "{c:?}");
        } else {
            assert!(c.bg != ui.theme.bg && c.fg != ui.theme.faint, "{c:?}");
        }
    }
}

#[test]
fn task_details_step_through_a_stage_and_across_stages() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    let id = |title: &str| ui.data.tasks.iter().find(|t| t.title == title).unwrap().id;
    let (coupon, cart, checkout) = (id("Coupon codes"), id("Fix cart total"), id("Checkout page"));
    let open = |ui: &Ui| ui.detail.as_ref().map(|d| d.task);
    assert!(!ui.available(super::action::Action::NextTask), "only from task details");
    ui.detail = Some(Detail { task: coupon, tab: Tab::Notes, scroll: 3, criterion: 1, follow: false });
    assert!(ui.available(super::action::Action::NextTask) && ui.available(super::action::Action::PrevStageTask));
    press(&mut ui, "J");
    assert_eq!(open(&ui), Some(checkout));
    assert_eq!(ui.detail.as_ref().map(|d| (d.tab, d.scroll)), Some((Tab::Notes, 0)), "same tab, from the top");
    press(&mut ui, "J");
    assert_eq!(open(&ui), Some(checkout), "the last task of a stage stays put");
    assert!(toast(&ui).contains("last task in Ready"), "{}", toast(&ui));
    press(&mut ui, "K");
    assert_eq!(open(&ui), Some(coupon));
    press(&mut ui, "K");
    assert_eq!(open(&ui), Some(coupon), "the first task of a stage stays put");
    press(&mut ui, "[");
    assert_eq!(open(&ui), Some(cart));
    press(&mut ui, "[");
    assert_eq!(open(&ui), Some(cart), "no stage before Backlog");
    assert!(toast(&ui).contains("before Backlog"), "{}", toast(&ui));
    press(&mut ui, "J");
    assert_eq!(open(&ui), Some(cart), "Backlog has one task: J does not leave it");
    press(&mut ui, "]");
    assert_eq!(open(&ui), Some(coupon), "the first task of the next stage with one");
    press(&mut ui, "]");
    assert_eq!(open(&ui), Some(coupon), "no later stage has a task");
    // The leader menu lists all four with their keys, and runs them.
    press(&mut ui, ",");
    let Some(Dialog::Picker(p)) = &ui.dialog else { panic!("no leader menu") };
    for (key, name) in [("J", "next-task"), ("K", "prev-task"), ("]", "next-stage-task"), ("[", "prev-stage-task")] {
        assert!(p.items.iter().any(|i| i.label == key && i.value == name), "{name}");
    }
    press(&mut ui, "esc");
    ui.act(super::action::Action::NextTask);
    assert_eq!(open(&ui), Some(checkout));
}

#[test]
fn agents_that_need_you_are_counted_listed_and_attached_at_once() {
    let fx = Fx::seeded();
    let mut ui = fx.ui();
    press(&mut ui, "l s enter");
    let (be, fe) = ("dev-feat-t-1-coupon-codes-be".to_string(), "dev-feat-t-1-coupon-codes-fe".to_string());
    // Nobody waits: no count, and the needs-you list says so.
    assert!(!screen(&ui).contains("need you"));
    press(&mut ui, "!");
    assert!(ui.view == View::Agents && ui.agent_needs);
    assert!(screen(&ui).contains("No agent needs you right now"), "{}", screen(&ui));
    press(&mut ui, "esc");
    assert!(!ui.agent_needs, "esc goes back to all agents");

    // One agent asks: every view says so, and a click on it opens the list.
    ui.needs_you.insert(be.clone());
    press(&mut ui, "1");
    let s = screen(&ui);
    assert!(s.contains("1 agent needs you · press !"), "{s}");
    click(&mut ui, "1 agent needs you");
    assert!(ui.view == View::Agents && ui.agent_needs);
    let names: Vec<String> = ui.agent_rows().iter().map(|s| s.name.clone()).collect();
    assert_eq!(names, vec![be.clone()]);
    let s = screen(&ui);
    assert!(s.contains("Needs you · 1") && s.contains("needs you"), "{s}");

    // Enter attaches with no question; so does a click.
    assert_eq!(press(&mut ui, "enter"), None);
    assert!(ui.dialog.is_none(), "{:?}", ui.dialog);
    assert_eq!(live(&ui), vec![be.clone()]);
    press(&mut ui, "ctrl-q");
    assert!(live(&ui).is_empty());
    click(&mut ui, &be);
    assert_eq!(live(&ui), vec![be.clone()]);
    press(&mut ui, "ctrl-q");

    // ! in the agents view switches between the needs-you list and all agents.
    press(&mut ui, "!");
    assert!(!ui.agent_needs && ui.agent_rows().len() == 2);
    press(&mut ui, "!");
    assert!(ui.agent_needs && ui.agent_rows().len() == 1);
    press(&mut ui, "!");
    assert!(!ui.agent_needs);
    // An agent that does not need you still asks what to open.
    ui.agent_row = ui.agent_rows().iter().position(|s| s.name == fe).unwrap();
    press(&mut ui, "enter");
    assert!(matches!(&ui.dialog, Some(Dialog::Picker(p)) if p.title.starts_with("Open")), "{:?}", ui.dialog);
    assert!(live(&ui).is_empty());
}

#[test]
fn the_working_filter_hides_done_agents_until_pressed_again() {
    let fx = Fx::seeded();
    let done = fx.task("Order history", Stack::Backend, Stage::Ready);
    let submitted = fx.submit(&done);
    let working = fx.claim(3, AgentStack::Fe);
    let mut ui = fx.ui();
    press(&mut ui, "3");
    let names = |ui: &Ui| ui.agent_rows().iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&ui).len(), 2);
    press(&mut ui, "v");
    assert_eq!(names(&ui), vec![working.clone()]);
    assert!(screen(&ui).contains("· working"));
    ui.needs_you.insert(submitted.clone());
    assert_eq!(names(&ui).len(), 2, "an agent that needs you stays in sight");
    ui.needs_you.clear();
    press(&mut ui, "v");
    assert_eq!(toast(&ui), "All agents");
    assert_eq!(names(&ui).len(), 2, "done agents again");
}
