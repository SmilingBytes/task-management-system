//! Drawing. Reads the state and paints it; never changes anything except the
//! two scroll measurements the state needs back.

use chrono::{DateTime, Utc};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;
use ratatui::widgets::{Block, BorderType, Cell, Clear, Padding, Paragraph, Row, Table, TableState, Wrap};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::action::Action;
use super::ansi;
use super::form::{FieldKind, Form};
use super::keymap::Key;
use super::live::{Live, Term};
use super::markdown;
use super::state::{
    is_files, Confirm, ConfirmPurpose, Detail, Dialog, Hit, PickPurpose, Picker, Tab, TextView, Ui, View,
};
use super::transcript::{Kind, Part, Row as Said, Transcript};
use crate::cli::render::ago;
use crate::config::icons::IconSet;
use crate::domain::agent::{combined_progress, is_paused};
use crate::domain::naming::short_name;
use crate::domain::task::format_id;
use crate::domain::usage::{format_cost, format_tokens};
use crate::domain::{AgentStatus, LogLevel, NoteKind, Priority, Session, Stage, Task, UsageSummary};
use crate::services::tasks::TaskDetail;

/// Cuts `s` to at most `width` columns, ending in `…` when something was cut.
pub fn fit(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// `claude-sonnet-5-5` → `sonnet`; other names stay as they are.
fn short_model(model: &str) -> String {
    let rest = model.strip_prefix("claude-").unwrap_or(model);
    rest.split('-').next().filter(|s| !s.is_empty()).unwrap_or(rest).to_string()
}

fn is_agent_cell(key: &str) -> bool {
    ["role.", "side.", "runner.", "model.", "prompt.", "extra.", "files."].iter().any(|p| key.starts_with(p))
}

/// A rectangle of at most `w` × `h` in the middle of `area`.
fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

/// Tokens and estimated cost of one session's rows in a task's usage. The cost
/// leaves out models without a price and is `None` when none has one.
pub(super) fn session_usage(usage: Option<&UsageSummary>, session: &str) -> (u64, Option<f64>) {
    usage
        .map(|u| u.rows.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|r| r.session == session)
        .fold((0, None), |(n, c), r| (n + r.tokens.total(), add_cost(c, r.cost)))
}

/// How full a session's context was at its latest response, in percent.
fn session_context(usage: Option<&UsageSummary>, session: &str) -> Option<u8> {
    usage.and_then(|u| u.context.get(session).copied())
}

/// Adds a cost that may be unknown: unknown plus known is the known part.
fn add_cost(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

/// Nerd Font half circles that round the ends of a filled pill.
const ROUND_LEFT: &str = "\u{e0b6}";
const ROUND_RIGHT: &str = "\u{e0b4}";

/// Rows of a multi-line text box in a form.
const TEXT_BOX_ROWS: u16 = 4;

/// Splits `text` into rows of at most `width` columns, at newlines and at the
/// width, and finds the row and column of the character index `cursor`.
// shortcut: breaks inside words; switch to word wrap if long descriptions read badly.
pub fn wrap_text(text: &str, width: usize, cursor: usize) -> (Vec<String>, (usize, usize)) {
    let width = width.max(1);
    let mut rows = vec![String::new()];
    let mut used = 0;
    let mut at = None;
    for (i, c) in text.chars().enumerate() {
        let w = c.width().unwrap_or(0);
        if c != '\n' && used + w > width {
            rows.push(String::new());
            used = 0;
        }
        if i == cursor {
            at = Some((rows.len() - 1, used));
        }
        if c == '\n' {
            rows.push(String::new());
            used = 0;
        } else {
            rows.last_mut().expect("never empty").push(c);
            used += w;
        }
    }
    let at = at.unwrap_or((rows.len() - 1, used));
    (rows, at)
}

struct Section {
    title: String,
    lines: Vec<Line<'static>>,
    accent: bool,
    /// Clickable lines: index into `lines` and what a click there means.
    hits: Vec<(usize, Hit)>,
}

struct Painter<'u, 'a> {
    ui: &'u Ui<'a>,
    now: DateTime<Utc>,
}

pub fn draw(f: &mut Frame, ui: &Ui) {
    let p = Painter { ui, now: ui.app.clock.now() };
    let t = &ui.theme;
    let area = f.area();
    ui.hits.borrow_mut().clear();
    f.render_widget(Block::new().style(Style::new().bg(t.bg).fg(t.text)), area);
    if area.width < 60 || area.height < 12 {
        let msg = Paragraph::new("The window is too small for banai.\nMake it at least 60 × 12.")
            .alignment(Alignment::Center);
        f.render_widget(msg.style(Style::new().fg(t.muted)), centered(area, area.width, 2));
        return;
    }
    // Breathing room between the screen edge and everything on it.
    let area = area.inner(ratatui::layout::Margin { horizontal: 2, vertical: 1 });
    let head_height = if ui.detail.is_some() { 2 } else { 3 };
    let [head, body, foot] =
        Layout::vertical([Constraint::Length(head_height), Constraint::Min(0), Constraint::Length(1)]).areas(area);
    p.header(f, head);
    let body =
        if ui.detail.is_some() { body } else { Rect { y: body.y + 1, height: body.height.saturating_sub(1), ..body } };
    match (&ui.detail, &ui.data.detail) {
        (Some(d), Some(data)) => p.detail(f, body, d, data),
        _ => match ui.view {
            View::Board => p.board(f, body),
            View::List => p.list(f, body),
            View::Review => p.review(f, body),
            View::Agents => p.agents(f, body),
            View::Projects => p.projects(f, body),
            View::Config => p.config(f, body),
        },
    }
    p.footer(f, foot);
    if ui.transcript.is_some() || ui.live.is_some() {
        backdrop(f.buffer_mut(), ui);
    }
    if let Some(live) = &ui.live {
        p.live(f, area, live);
    } else if let Some(tr) = &ui.transcript {
        p.watch(f, area, tr);
    }
    if let Some(dialog) = &ui.dialog {
        // Push the screen behind the dialog back so the dialog reads first.
        backdrop(f.buffer_mut(), ui);
        match dialog {
            Dialog::Form { form, .. } => p.form(f, area, form),
            Dialog::Picker(picker) => p.picker(f, area, picker),
            Dialog::Confirm(c) => p.confirm(f, area, c),
            Dialog::Text(text) => p.text(f, area, text),
        }
    }
    select(f, ui);
}

/// Paints the mouse selection and keeps its text for copying. The selection
/// runs like a terminal's: from the anchor to the end of its line, whole
/// lines in between, then up to the current cell.
fn select(f: &mut Frame, ui: &Ui) {
    let Some((a, b)) = ui.selection else {
        ui.selected_text.borrow_mut().clear();
        return;
    };
    let (start, end) = if (a.y, a.x) <= (b.y, b.x) { (a, b) } else { (b, a) };
    let area = f.area();
    let buf = f.buffer_mut();
    let mut lines = Vec::new();
    for y in start.y..=end.y.min(area.bottom().saturating_sub(1)) {
        let from = if y == start.y { start.x } else { area.x };
        let to = if y == end.y { end.x } else { area.right().saturating_sub(1) };
        let mut line = String::new();
        for x in from..=to.min(area.right().saturating_sub(1)) {
            if let Some(cell) = buf.cell_mut((x, y)) {
                line.push_str(cell.symbol());
                cell.modifier.insert(Modifier::REVERSED);
            }
        }
        lines.push(line.trim_end().to_string());
    }
    *ui.selected_text.borrow_mut() = lines.join("\n");
}

impl Painter<'_, '_> {
    fn icon(&self, name: &str) -> &str {
        self.ui.icons.get(name)
    }

    fn stage_color(&self, stage: Stage) -> Color {
        let t = &self.ui.theme;
        match stage {
            Stage::Backlog => t.muted,
            Stage::Ready => t.cyan,
            Stage::InProgress => t.yellow,
            Stage::Review => t.magenta,
            Stage::Done => t.green,
        }
    }

    fn status_color(&self, status: AgentStatus) -> Color {
        let t = &self.ui.theme;
        match status {
            AgentStatus::Starting => t.cyan,
            AgentStatus::Working => t.green,
            AgentStatus::Stale => t.orange,
            AgentStatus::Submitted => t.magenta,
            AgentStatus::Released | AgentStatus::Stopped => t.muted,
        }
    }

    fn priority_span(&self, p: Priority) -> Span<'static> {
        let t = &self.ui.theme;
        let color = match p {
            Priority::Urgent => t.red,
            Priority::High => t.orange,
            Priority::Normal | Priority::Low => t.faint,
        };
        Span::styled(self.icon(p.as_str()).to_string(), Style::new().fg(color))
    }

    /// A progress bar of `width` cells followed by the percentage.
    fn bar(&self, pct: u8, width: usize, color: Color) -> Vec<Span<'static>> {
        let mut spans = self.bar_plain(pct, width, color);
        spans.push(Span::styled(format!(" {pct:>3}%"), Style::new().fg(self.ui.theme.muted)));
        spans
    }

    /// A bar without the percentage.
    fn bar_plain(&self, pct: u8, width: usize, color: Color) -> Vec<Span<'static>> {
        let (full, empty) = if self.ui.icons.set == IconSet::Ascii { ("#", "-") } else { ("━", "━") };
        let filled = (usize::from(pct.min(100)) * width).div_ceil(100).min(width);
        vec![
            Span::styled(full.repeat(filled), Style::new().fg(color)),
            Span::styled(empty.repeat(width - filled), Style::new().fg(self.ui.theme.border)),
        ]
    }

    fn status(&self, s: &Session) -> AgentStatus {
        s.status(self.now, self.ui.app.ctx().lease)
    }

    fn task_progress(&self, t: &Task) -> u8 {
        let sessions: Vec<Session> = self.ui.sessions_of(t.id).into_iter().cloned().collect();
        combined_progress(&sessions).unwrap_or(t.progress)
    }

    /// `▶ dev·be  ✓ ui·fe` for the agents engaged on a task.
    fn agent_spans(&self, id: i64) -> Vec<Span<'static>> {
        let mut spans = Vec::new();
        for s in self.ui.sessions_of(id).into_iter().filter(|s| s.state.is_engaged()) {
            let status = self.status(s);
            if !spans.is_empty() {
                spans.push(Span::raw("  "));
            }
            spans.push(Span::styled(
                format!("{} ", self.icon(status.as_str())),
                Style::new().fg(self.status_color(status)),
            ));
            spans.push(Span::styled(s.short(), Style::new().fg(self.ui.theme.muted)));
        }
        spans
    }

    fn cost_of(&self, id: i64) -> Option<String> {
        self.ui.data.usage.get(&id).filter(|u| !u.tokens.is_zero()).map(|u| match u.cost {
            Some(_) => format_cost(u.cost),
            None => format!("{} tok", format_tokens(u.tokens.total())),
        })
    }

    // ---- frame -----------------------------------------------------------

    fn paused(&self, id: i64) -> bool {
        let sessions: Vec<Session> = self.ui.sessions_of(id).into_iter().cloned().collect();
        is_paused(&sessions, self.now, self.ui.app.ctx().lease)
    }

    /// `●`, or the stage icon in the ASCII tier.
    fn dot(&self, ascii: &str) -> String {
        if self.ui.icons.set == IconSet::Ascii {
            self.icon(ascii).to_string()
        } else {
            "●".to_string()
        }
    }

    /// An active tab is bold accent text; others are muted.
    fn tab_style(&self, active: bool) -> Style {
        let t = &self.ui.theme;
        if active {
            Style::new().fg(t.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(t.muted)
        }
    }

    /// A filled pill such as ` key `: in the Nerd tier its end spaces become
    /// rounded caps in the fill colour, so the width stays the same.
    /// Attached files as one row of tags showing their names, cut to `width`
    /// with "+N more"; a focused field ends with "+ add files".
    fn file_tags(&self, paths: &str, width: usize, focused: bool) -> Vec<Span<'static>> {
        let t = &self.ui.theme;
        let names: Vec<&str> =
            paths.lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().rsplit('/').next().unwrap_or(l)).collect();
        let add = if focused { "+ add files" } else { "" };
        if names.is_empty() {
            let text = if focused { add } else { "-" };
            return vec![Span::styled(text.to_string(), Style::new().fg(if focused { t.muted } else { t.faint }))];
        }
        let tag = Style::new().bg(if focused { t.bg } else { t.selection }).fg(t.text);
        let (mut spans, mut used) = (Vec::new(), 0);
        for (n, name) in names.iter().enumerate() {
            let left = names.len() - n - 1;
            // Room is kept for the "+N more" a later cut would need.
            let tail = if left > 0 { format!("+{left} more").width() + 1 } else { add.width() + 1 };
            let room = width.saturating_sub(used + tail + 3);
            if room < 4 {
                spans.push(Span::styled(format!("+{} more", names.len() - n), Style::new().fg(t.muted)));
                return spans;
            }
            let label = fit(name, room.min(28));
            used += label.width() + 3;
            spans.extend(self.pill(format!(" {label} "), tag));
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(add.to_string(), Style::new().fg(t.muted)));
        spans
    }

    fn pill(&self, padded: String, style: Style) -> Vec<Span<'static>> {
        let inner = padded.strip_prefix(' ').and_then(|s| s.strip_suffix(' '));
        match (style.bg, inner) {
            (Some(bg), Some(inner)) if self.ui.icons.set == IconSet::Nerd => vec![
                Span::styled(ROUND_LEFT, Style::new().fg(bg)),
                Span::styled(inner.to_string(), style),
                Span::styled(ROUND_RIGHT, Style::new().fg(bg)),
            ],
            _ => vec![Span::styled(padded, style)],
        }
    }

    /// Rounds the two end cells of a one-row highlight filled with `fill` on `under`.
    fn round_ends(&self, f: &mut Frame, rect: Rect, fill: Color, under: Color) {
        if self.ui.icons.set != IconSet::Nerd || rect.width < 2 {
            return;
        }
        for (x, glyph) in [(rect.x, ROUND_LEFT), (rect.right() - 1, ROUND_RIGHT)] {
            if let Some(cell) = f.buffer_mut().cell_mut((x, rect.y)) {
                cell.set_symbol(glyph).set_fg(fill).set_bg(under);
            }
        }
    }

    fn header(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        // Logo row, a blank row, then the tabs.
        let [top, _, tabs] = Layout::vertical([Constraint::Length(1); 3]).areas(area);
        let ctx = ui.app.ctx();
        let logo = Span::styled(
            format!(" {} Banai", self.icon("logo")),
            Style::new().fg(t.accent).add_modifier(Modifier::BOLD),
        );
        // The logo is the way home: a click shows the board.
        ui.hit(Rect { width: logo.content.width() as u16, ..top }, Hit::View(View::Board));

        // Inside a task: a breadcrumb, the stage and the task's progress.
        if let (Some(_), Some(data)) = (&ui.detail, &ui.data.detail) {
            let task = &data.task;
            let stage = self.stage_color(task.stage);
            let pct = combined_progress(&data.agents).unwrap_or(task.progress);
            let right = {
                let mut r = vec![
                    Span::styled(format!("{} ", self.dot(task.stage.as_str())), Style::new().fg(stage)),
                    Span::styled(format!("{}   ", task.stage.label()), Style::new().fg(t.text)),
                ];
                r.extend(self.bar_plain(pct, 20, stage));
                r.push(Span::styled(format!(" {pct:>3}% "), Style::new().fg(t.muted)));
                r
            };
            let used: usize = right.iter().map(|s| s.content.width()).sum::<usize>() + 3;
            let crumb = format!("   {} › {}   ", data.project.name, task.key());
            let room = (top.width as usize).saturating_sub(used + crumb.width() + 4);
            let mut left = vec![logo, Span::styled(crumb, Style::new().fg(t.muted))];
            left.push(Span::styled(fit(&task.title, room), Style::new().fg(t.text).add_modifier(Modifier::BOLD)));
            if task.archived {
                left.push(Span::styled("  archived", Style::new().fg(t.faint)));
            }
            f.render_widget(Line::from(left), top);
            f.render_widget(Line::from(right).alignment(Alignment::Right), top);
            return;
        }

        // Row one: where, and the state of the work at a glance.
        let project = ui.project.map_or("all projects", |id| ui.project_name(id));
        f.render_widget(Line::from(vec![logo, Span::styled(format!("   {project}"), Style::new().fg(t.muted))]), top);

        let live = ui.data.sessions.iter().filter(|s| s.is_live(self.now, ctx.lease)).count();
        let paused = ui.data.tasks.iter().filter(|x| x.stage == Stage::InProgress && self.paused(x.id)).count();
        let total = ui.data.tasks.len();
        let done = ui.data.tasks.iter().filter(|x| x.stage == Stage::Done).count();
        let mut right = Vec::new();
        // Agents waiting on a question or a permission; a click lists them.
        let needs = ui.needs_you.len();
        if needs > 0 {
            let key = ui.keymap.hint(Action::NeedsYou);
            let (noun, verb) = if needs == 1 { ("agent", "needs") } else { ("agents", "need") };
            let press = if key.is_empty() { String::new() } else { format!(" · press {key}") };
            let style = Style::new().fg(t.orange).add_modifier(Modifier::BOLD);
            right.push(Span::styled(format!("{} {needs} {noun} {verb} you{press}", self.icon("stale")), style));
            right.push(Span::raw("   "));
        }
        if ui.view == View::Review {
            let waiting = ui.review_tasks().len();
            right.push(Span::styled(format!("{waiting} awaiting review "), Style::new().fg(t.muted)));
        } else {
            if live > 0 {
                right.push(Span::styled(format!("{} ", self.dot("working")), Style::new().fg(t.green)));
                let noun = if live == 1 { "agent" } else { "agents" };
                right.push(Span::styled(format!("{live} {noun} running   "), Style::new().fg(t.muted)));
            }
            if paused > 0 {
                let mark = if ui.icons.set == IconSet::Ascii { self.icon("paused") } else { "◌" };
                right.push(Span::styled(format!("{mark} "), Style::new().fg(t.yellow)));
                right.push(Span::styled(format!("{paused} paused   "), Style::new().fg(t.muted)));
            }
            if total > 0 {
                let pct = (done * 100).checked_div(total).unwrap_or(0) as u8;
                right.extend(self.bar_plain(pct, 21, t.green));
                right.push(Span::styled(format!("   {done} of {total} done "), Style::new().fg(t.muted)));
            }
        }
        if needs > 0 {
            let width: u16 = right.iter().map(|s| s.content.width() as u16).sum();
            let x = top.right().saturating_sub(width);
            ui.hit(Rect { x, width: right[0].content.width() as u16, ..top }, Hit::Action(Action::NeedsYou));
        }
        f.render_widget(Line::from(right).alignment(Alignment::Right), top);

        // Row two: view tabs, then the active filters on the right.
        let mut spans = vec![Span::raw(" ")];
        let mut x = tabs.x + 1;
        for view in View::ALL.iter().filter(|v| **v != View::List) {
            let count = match view {
                View::Review => ui.review_tasks().len(),
                _ => 0,
            };
            // Board and list share one tab.
            let active = *view == ui.view || (*view == View::Board && ui.view == View::List);
            let pill = self.tab_style(active);
            let start = spans.len();
            spans.push(Span::raw(" "));
            spans.push(Span::styled(if *view == View::Board { "Tasks" } else { view.label() }, pill));
            if count > 0 {
                spans.push(Span::styled(format!(" {count}"), pill.fg(t.magenta).add_modifier(Modifier::BOLD)));
            }
            spans.push(Span::raw(" "));
            let width: u16 = spans[start..].iter().map(|s| s.content.width() as u16).sum();
            ui.hit(Rect { x, y: tabs.y, width, height: 1 }, Hit::View(*view));
            x += width + 1;
            spans.push(Span::raw(" "));
        }
        if matches!(ui.view, View::Board | View::List) {
            // The view style switcher: a click picks board or list, as `v` does.
            spans.push(Span::styled("│", Style::new().fg(t.faint)));
            x += 1;
            for (style, name) in [(View::Board, " board "), (View::List, " list ")] {
                let width = name.width() as u16;
                spans.push(Span::styled(name, self.tab_style(style == ui.view)));
                ui.hit(Rect { x, y: tabs.y, width, height: 1 }, Hit::View(style));
                x += width;
            }
        }
        f.render_widget(Line::from(spans), tabs);

        let filters = match ui.view {
            View::Agents => {
                let stale = ui.agent_rows().iter().filter(|s| self.status(s) == AgentStatus::Stale).count();
                let mut r = vec![
                    Span::styled(format!("{} ", self.dot("working")), Style::new().fg(t.green)),
                    Span::styled(format!("{live} running"), Style::new().fg(t.muted)),
                ];
                if stale > 0 {
                    r.push(Span::styled(format!("   {} ", self.icon("stale")), Style::new().fg(t.orange)));
                    r.push(Span::styled(format!("{stale} stale"), Style::new().fg(t.muted)));
                }
                r
            }
            _ => {
                let mut parts = vec![ui.stack.map_or("all stacks".to_string(), |s| s.as_str().to_string())];
                if !ui.search.is_empty() {
                    parts.insert(0, format!("{} {}", self.icon("search"), ui.search));
                }
                if ui.show_archived {
                    parts.push("with archived".to_string());
                }
                parts.push(format!("by {}", ui.sort_label()));
                let filtered = !ui.search.is_empty() || ui.stack.is_some() || ui.show_archived;
                vec![Span::styled(parts.join(" · "), Style::new().fg(if filtered { t.yellow } else { t.muted }))]
            }
        };
        let mut filters = filters;
        filters.push(Span::raw(" "));
        f.render_widget(Line::from(filters).alignment(Alignment::Right), tabs);
    }

    fn hints(&self) -> Vec<(Vec<Action>, &'static str)> {
        use Action::*;
        let one = |list: &[(Action, &'static str)]| list.iter().map(|(a, l)| (vec![*a], *l)).collect::<Vec<_>>();
        if let Some(d) = &self.ui.detail {
            let mut list = match d.tab {
                Tab::Overview => one(&[(ToggleCriterion, "check"), (Edit, "edit"), (FollowUp, "follow-up")]),
                Tab::Agent => one(&[(Open, "open agent")]),
                Tab::Notes => one(&[(New, "note")]),
                Tab::Logs => one(&[(FollowLog, "follow")]),
                _ => Vec::new(),
            };
            list.extend(one(&[
                (StartAgents, "start agent"),
                (Resume, "resume conversation"),
                (StopAgent, "stop agent"),
                (WatchAgent, "watch conversation"),
                (Attach, "attach"),
                (Terminal, "terminal"),
            ]));
            list.push((vec![Left, Right], "tabs"));
            list.extend(one(&[(Help, "help")]));
            list.insert(0, (vec![Back], "back"));
            list.insert(1, (vec![Leader], "menu"));
            return list;
        }
        // Back comes first so it never falls off a narrow footer.
        let ui = self.ui;
        let home = ui.view == View::Board && ui.search.is_empty() && ui.stack.is_none() && !ui.show_archived;
        let mut list = one(&[(Back, if home { "quit" } else { "back" }), (Leader, "menu")]);
        list.extend(one(match self.ui.view {
            View::Board | View::List => &[
                (Open, "open"),
                (StartAgents, "start agent"),
                (Resume, "resume conversation"),
                (StopAgent, "stop agent"),
                (WatchAgent, "watch conversation"),
                (Attach, "attach"),
                (New, "new"),
                (StageNext, "advance"),
                (Palette, "commands"),
                (Help, "help"),
            ],
            View::Review => &[
                (Approve, "approve"),
                (RequestChanges, "request changes"),
                (Diff, "diff"),
                (Open, "full task"),
                (Help, "help"),
            ],
            View::Agents => &[
                (Attach, "attach"),
                (NeedsYou, "needs you"),
                (ToggleView, "working only"),
                (WatchAgent, "watch conversation"),
                (Resume, "resume conversation"),
                (StopAgent, "stop agent"),
                (StartAgents, "start agent"),
                (ToggleCriterion, "mark"),
                (Search, "search"),
                (Filter, "filter"),
                (Sort, "sort"),
                (StopAgent, "stop agent"),
                (Open, "open task"),
                (Help, "help"),
            ],
            View::Projects => {
                &[(New, "new"), (Edit, "edit"), (Open, "open board"), (Archive, "archive"), (Help, "help")]
            }
            View::Config if self.ui.config_rows().get(self.ui.config_row).is_some_and(|r| r.group == "runners") => {
                &[(Edit, "edit runner"), (New, "new runner"), (Archive, "remove runner"), (Help, "help")]
            }
            View::Config
                if self
                    .ui
                    .config_rows()
                    .get(self.ui.config_row)
                    .is_some_and(|r| r.key.starts_with("rewrite.templates.")) =>
            {
                &[(Edit, "edit template"), (New, "new template"), (Archive, "remove template"), (Help, "help")]
            }
            View::Config => &[(Edit, "edit"), (New, "new"), (Help, "help")],
        }));
        list
    }

    /// What the right end of the footer says about the current selection.
    fn status_line(&self) -> Option<Span<'static>> {
        let ui = self.ui;
        let t = &ui.theme;
        if let (Some(d), Some(data)) = (&ui.detail, &ui.data.detail) {
            return match d.tab {
                Tab::Overview => data.criteria.get(d.criterion).map(|c| {
                    let state = if c.done { "met" } else { "open" };
                    let text = format!("criterion {} of {} · {state} ", d.criterion + 1, data.criteria.len());
                    Span::styled(text, Style::new().fg(t.muted))
                }),
                Tab::Logs if d.follow => Some(Span::styled("following the log ", Style::new().fg(t.green))),
                _ => None,
            };
        }
        match ui.view {
            View::Board | View::List => ui.selected_task_id().and_then(|id| ui.task(id)).map(|task| {
                let live = ui.sessions_of(task.id).iter().filter(|s| s.state.is_engaged()).count();
                let text = format!(
                    "{} · {} · {live} agent{} · {}% ",
                    task.key(),
                    task.branch,
                    if live == 1 { "" } else { "s" },
                    self.task_progress(task)
                );
                Span::styled(text, Style::new().fg(t.muted))
            }),
            View::Review => {
                ui.selected_task_id().and_then(|id| ui.task(id)).map(|task| match ui.data.checks.get(&task.id) {
                    Some(c) if c.met == c.total && c.failed == 0 => {
                        Span::styled(format!("{} · ready to approve ", task.key()), Style::new().fg(t.green))
                    }
                    Some(c) if c.failed > 0 => {
                        Span::styled(format!("{} · {} evidence failed ", task.key(), c.failed), Style::new().fg(t.red))
                    }
                    Some(c) => Span::styled(
                        format!("{} · {} of {} criteria unmet ", task.key(), c.total - c.met, c.total),
                        Style::new().fg(t.yellow),
                    ),
                    None => Span::styled(format!("{} ", task.key()), Style::new().fg(t.muted)),
                })
            }
            View::Agents => {
                let rows = ui.agent_rows();
                let mut tasks: Vec<i64> = rows.iter().map(|s| s.task_id).collect();
                tasks.sort_unstable();
                tasks.dedup();
                let text = format!(
                    "{} session{} · {} task{} ",
                    rows.len(),
                    if rows.len() == 1 { "" } else { "s" },
                    tasks.len(),
                    if tasks.len() == 1 { "" } else { "s" }
                );
                Some(Span::styled(text, Style::new().fg(t.muted)))
            }
            View::Projects => None,
            View::Config => ui
                .config_rows()
                .get(ui.config_row)
                .map(|r| Span::styled(format!("{} ", r.about), Style::new().fg(t.muted))),
        }
    }

    fn footer(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let usage = &ui.data.usage_total;
        let range = match ui.app.cfg.ui.usages.as_str() {
            "all" => String::new(),
            "today" => "today · ".to_string(),
            r => format!("{r} · "),
        };
        let cost = Span::styled(
            format!(
                "{range}{} tokens · {} {} ",
                format_tokens(usage.tokens.total()),
                self.icon("cost"),
                format_cost(Some(usage.cost.unwrap_or(0.0))).trim_start_matches('$')
            ),
            Style::new().fg(t.muted),
        );
        let status = ui.toast.is_none() && ui.pending.is_empty();
        let right = if let Some(toast) = &ui.toast {
            self.pill(format!(" {} ", toast.text), Style::new().fg(t.bg).bg(if toast.error { t.red } else { t.green }))
        } else if !ui.pending.is_empty() {
            vec![Span::styled(format!(" {} … ", ui.pending_text()), Style::new().fg(t.yellow))]
        } else {
            vec![cost]
        };
        // Hints stop short of what is shown on the right, so neither covers the other.
        let reserve = right.iter().map(|s| s.content.width()).sum::<usize>() as u16 + 1;
        let mut spans = vec![Span::raw(" ")];
        let mut x = area.x + 1;
        for (actions, label) in self.hints() {
            let keys: Vec<String> = actions.iter().map(|a| ui.keymap.hint(*a)).filter(|k| !k.is_empty()).collect();
            if keys.is_empty() {
                continue;
            }
            let cap = self.pill(format!(" {} ", keys.join(" ")), Style::new().bg(t.selection).fg(t.text));
            let text = Span::styled(format!(" {label}   "), Style::new().fg(t.muted));
            let width = (cap.iter().map(|s| s.content.width()).sum::<usize>() + text.content.width()) as u16;
            if x + width > area.right().saturating_sub(reserve) {
                break;
            }
            ui.hit(Rect { x, y: area.y, width: width.saturating_sub(3), height: 1 }, Hit::Action(actions[0]));
            x += width;
            spans.extend(cap);
            spans.push(text);
        }
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        f.render_widget(Line::from(spans), area);
        let room = (area.width as usize).saturating_sub(used + 2);
        let right = match self.status_line() {
            Some(s) if status && s.content.width() <= room => vec![s],
            _ => right,
        };
        let shows_usage = right.first().is_some_and(|s| s.content.contains(" tokens · "));
        let width = (right.iter().map(|s| s.content.width()).sum::<usize>() as u16).min(area.width);
        let slot = Rect { x: area.x + area.width - width, width, ..area };
        if shows_usage {
            // A click on the total picks its time range, like U.
            ui.hit(slot, Hit::Action(Action::UsageRange));
        }
        f.render_widget(Clear, slot);
        f.render_widget(Line::from(right).style(Style::new().bg(t.bg)), slot);
    }

    fn empty(&self, f: &mut Frame, area: Rect, text: &str) {
        let msg =
            Paragraph::new(text.to_string()).alignment(Alignment::Center).style(Style::new().fg(self.ui.theme.muted));
        f.render_widget(msg, centered(area, area.width, text.lines().count() as u16));
    }

    fn nothing_yet(&self) -> Option<String> {
        let ui = self.ui;
        if ui.data.projects.is_empty() {
            Some(format!("No projects yet.\nPress {} to create the first one.", ui.keymap.hint(Action::New)))
        } else if ui.data.tasks.is_empty() {
            let filtered = !ui.search.is_empty() || ui.stack.is_some() || ui.project.is_some();
            Some(if filtered {
                format!("No tasks match the current filters.\nPress {} to clear them.", ui.keymap.hint(Action::Back))
            } else {
                format!("No tasks yet.\nPress {} to create one.", ui.keymap.hint(Action::New))
            })
        } else {
            None
        }
    }

    // ---- views -----------------------------------------------------------

    fn board(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        if let Some(msg) = self.nothing_yet() {
            return self.empty(f, area, &msg);
        }
        // Narrow windows show fewer stages and slide with the focused one;
        // the narrowest shows one stage under a strip naming all five.
        let shown = if area.width >= 110 {
            5
        } else if area.width >= 70 {
            3
        } else {
            1
        };
        let first_stage = ui.column.saturating_sub(shown / 2).min(Stage::ALL.len() - shown);
        let area = if shown == 1 {
            let mut strip = vec![Span::raw(" ")];
            let mut x = area.x + 1;
            for (i, stage) in Stage::ALL.iter().enumerate() {
                let on = i == ui.column;
                let style = if on {
                    Style::new().bg(t.selection).fg(t.text).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(t.muted)
                };
                let pill = format!(" {} {} ", self.dot(stage.as_str()), ui.column_tasks(*stage).len());
                let width = pill.width() as u16;
                ui.hit(Rect { x, y: area.y, width, height: 1 }, Hit::Column(i));
                x += width + 1;
                strip.extend(self.pill(pill, style.fg(if on { t.text } else { self.stage_color(*stage) })));
                strip.push(Span::raw(" "));
            }
            f.render_widget(Line::from(strip), Rect { height: 1, ..area });
            Rect { y: area.y + 2, height: area.height.saturating_sub(2), ..area }
        } else {
            area
        };
        let constraints = vec![Constraint::Ratio(1, shown as u32); shown];
        let columns = Layout::horizontal(constraints).spacing(2).split(area);
        for (slot, i) in (first_stage..first_stage + shown).enumerate() {
            let stage = Stage::ALL[i];
            let col = columns[slot];
            ui.hit(col, Hit::Column(i));
            let tasks = ui.column_tasks(stage);
            let focused = i == ui.column;
            let mut title = Style::new().fg(t.text);
            if focused {
                // The stage h/l moved to: bold, in its colour.
                title = title.fg(self.stage_color(stage)).add_modifier(Modifier::BOLD);
            }
            let head = Line::from(vec![
                Span::styled(format!(" {} ", self.dot(stage.as_str())), Style::new().fg(self.stage_color(stage))),
                Span::styled(stage.label().to_string(), title),
                Span::styled(format!("  {}", tasks.len()), Style::new().fg(t.muted)),
            ]);
            f.render_widget(head, Rect { height: 1, ..col });

            // Cards have different heights, so work out how many fit and
            // slide the window until the selected one is inside it.
            let cards = Rect { y: col.y + 2, height: col.height.saturating_sub(2), ..col };
            let rendered: Vec<Vec<Line<'static>>> =
                tasks.iter().map(|task| self.card_lines(task, cards.width.saturating_sub(4) as usize)).collect();
            let heights: Vec<u16> = rendered.iter().map(|l| l.len() as u16 + 2).collect();
            let total: u16 = heights.iter().sum();
            let room = if total > cards.height { cards.height.saturating_sub(1) } else { cards.height };
            let selected = ui.rows[i].min(tasks.len().saturating_sub(1));
            let mut first = 0;
            while first < selected && heights[first..=selected].iter().sum::<u16>() > room {
                first += 1;
            }
            let mut y = cards.y;
            let mut drawn = first;
            for n in first..tasks.len() {
                if y + heights[n] > cards.y + room {
                    break;
                }
                let rect = Rect { y, height: heights[n], ..cards };
                let quiet = matches!(stage, Stage::Backlog | Stage::Done) || tasks[n].archived;
                self.card_styled(f, rect, rendered[n].clone(), focused && n == selected, quiet);
                ui.hit(rect, Hit::Card(i, n));
                y += heights[n];
                drawn = n + 1;
            }
            let hidden_above = first;
            let hidden_below = tasks.len() - drawn;
            if hidden_above + hidden_below > 0 {
                let mut parts = Vec::new();
                if hidden_above > 0 {
                    parts.push(format!("{hidden_above} above"));
                }
                if hidden_below > 0 {
                    parts.push(format!("{hidden_below} more"));
                }
                let y = cards.y + cards.height.saturating_sub(1);
                let more = Span::styled(format!("  {}", parts.join(" · ")), Style::new().fg(t.muted));
                f.render_widget(more, Rect { y, height: 1, ..cards });
            }
        }
    }

    /// The text inside a card: title, one line of facts, then whatever is
    /// going on (progress, agents, paused, blocked, ready to start).
    fn card_lines(&self, task: &Task, width: usize) -> Vec<Line<'static>> {
        let ui = self.ui;
        let t = &ui.theme;
        let quiet = matches!(task.stage, Stage::Backlog | Stage::Done) || task.archived;
        let mut title_spans = Vec::new();
        if matches!(task.priority, Priority::Urgent | Priority::High) {
            title_spans.push(self.priority_span(task.priority));
            title_spans.push(Span::raw(" "));
        }
        let used: usize = title_spans.iter().map(|s| s.content.width()).sum();
        let mut title_style = Style::new().fg(if quiet { t.muted } else { t.text });
        if task.archived {
            title_style = Style::new().fg(t.faint).add_modifier(Modifier::CROSSED_OUT);
        }
        title_spans.push(Span::styled(fit(&task.title, width.saturating_sub(used)), title_style));

        let mut meta = if task.stage == Stage::Done {
            format!("{} · done {}", task.key(), ago(self.now, task.updated_at))
        } else {
            // Full words when they fit, the short forms otherwise.
            let long = format!("{} · {} · {}", task.key(), task.kind.as_str(), task.stack.as_str());
            if long.width() <= width {
                long
            } else {
                format!("{} · {} · {}", task.key(), task.kind.branch_prefix(), task.stack.short())
            }
        };
        if ui.project.is_none() {
            // Only when it fits whole; a cut-off name is worse than none.
            let with_project = format!("{meta} · {}", ui.project_name(task.project_id));
            if with_project.width() <= width {
                meta = with_project;
            }
        }
        let mut lines =
            vec![Line::from(title_spans), Line::from(Span::styled(fit(&meta, width), Style::new().fg(t.muted)))];

        if task.blocked {
            let why = task.blocked_reason.as_deref().unwrap_or("blocked");
            lines.push(Line::from(Span::styled(
                fit(&format!("{} {why}", self.icon("blocked")), width),
                Style::new().fg(t.red),
            )));
            return lines;
        }
        let agents = self.agent_spans(task.id);
        match task.stage {
            Stage::Backlog | Stage::Done => {}
            Stage::Review => {
                if let Some(c) = ui.data.checks.get(&task.id) {
                    let good = c.met == c.total && c.failed == 0;
                    let (icon, color) = if good { (self.icon("pass"), t.green) } else { (self.icon("warn"), t.yellow) };
                    let failed = if c.failed > 0 { format!(", {} failed", c.failed) } else { String::new() };
                    let long = format!("{icon} {} of {} criteria · {} evidence{failed}", c.met, c.total, c.evidence);
                    let text =
                        if long.width() <= width { long } else { format!("{icon} {}/{} criteria", c.met, c.total) };
                    lines.push(Line::from(Span::styled(fit(&text, width), Style::new().fg(color))));
                }
            }
            Stage::Ready if agents.is_empty() => {
                lines.push(Line::from(Span::styled(
                    format!("{} ready to start", self.icon("working")),
                    Style::new().fg(t.blue),
                )));
            }
            _ => {
                lines.push(Line::from(self.bar(
                    self.task_progress(task),
                    width.saturating_sub(5).clamp(4, 16),
                    self.stage_color(task.stage),
                )));
                let mut row = agents;
                if row.is_empty() && task.stage == Stage::InProgress && self.paused(task.id) {
                    let last = ui.sessions_of(task.id).iter().map(|s| s.last_seen()).max();
                    let who = ui
                        .sessions_of(task.id)
                        .iter()
                        .max_by_key(|s| s.last_seen())
                        .map(|s| format!(" · {} ", s.short()))
                        .unwrap_or_else(|| " · ".to_string());
                    let when = last.map(|at| format!("{who}exited {}", ago(self.now, at))).unwrap_or_default();
                    let mark = if ui.icons.set == IconSet::Ascii { self.icon("paused") } else { "◌" };
                    row.push(Span::styled(fit(&format!("{mark} paused{when}"), width), Style::new().fg(t.yellow)));
                }
                if let Some(cost) = self.cost_of(task.id) {
                    row.push(Span::styled(
                        format!("{}{cost}", if row.is_empty() { "" } else { "  " }),
                        Style::new().fg(t.faint),
                    ));
                }
                if !row.is_empty() {
                    lines.push(Line::from(row));
                }
            }
        }
        lines
    }

    fn card(&self, f: &mut Frame, area: Rect, lines: Vec<Line<'static>>, selected: bool) {
        self.card_styled(f, area, lines, selected, false);
    }

    /// A rounded card; quiet cards (backlog, done) get a fainter border.
    fn card_styled(&self, f: &mut Frame, area: Rect, lines: Vec<Line<'static>>, selected: bool, quiet: bool) {
        let t = &self.ui.theme;
        let mut title_lines = lines;
        if selected {
            if let Some(first) = title_lines.first_mut() {
                first.spans.iter_mut().for_each(|s| s.style = s.style.add_modifier(Modifier::BOLD));
            }
        }
        let block = self
            .bordered()
            .border_style(Style::new().fg(if selected {
                t.accent
            } else if quiet {
                t.selection
            } else {
                t.border
            }))
            .padding(Padding::horizontal(1));
        // Fill inside the border only, so the rounded corners stay clean.
        let inside = Rect {
            x: area.x + 1,
            y: area.y + 1,
            width: area.width.saturating_sub(2),
            height: area.height.saturating_sub(2),
        };
        f.render_widget(Block::new().style(Style::new().bg(if selected { t.panel } else { t.bg })), inside);
        f.render_widget(Paragraph::new(title_lines).block(block), area);
    }

    #[allow(clippy::too_many_arguments)]
    fn table<'r>(
        &self,
        f: &mut Frame,
        area: Rect,
        title: &str,
        header: &[&str],
        widths: &[Constraint],
        rows: Vec<Row<'r>>,
        selected: usize,
    ) {
        let t = &self.ui.theme;
        let head = Row::new(header.iter().map(|h| Cell::from(h.to_string())))
            .style(Style::new().fg(t.faint).add_modifier(Modifier::BOLD))
            .bottom_margin(1);
        let count = rows.len();
        // A blank line under every row keeps long tables readable.
        let rows: Vec<Row> = rows.into_iter().map(|r| r.bottom_margin(1)).collect();
        let table = Table::new(rows, widths.to_vec())
            .header(head)
            .column_spacing(2)
            .row_highlight_style(Style::new().bg(t.selection).add_modifier(Modifier::BOLD));
        let mut state = TableState::default().with_selected(Some(selected));
        let block = self.panel(title, true);
        let inner = block.inner(area);
        f.render_widget(block, area);
        f.render_stateful_widget(table, inner, &mut state);
        let room = inner.height.saturating_sub(2).div_ceil(2) as usize;
        for (row, index) in (state.offset()..count).take(room).enumerate() {
            let y = inner.y + 2 + 2 * row as u16;
            self.ui.hit(Rect { x: inner.x, y, width: inner.width, height: 1 }, Hit::Row(index));
        }
    }

    fn stage_cell(&self, task: &Task) -> Cell<'static> {
        let mut spans = vec![Span::styled(
            format!("{} {}", self.icon(task.stage.as_str()), task.stage.label()),
            Style::new().fg(self.stage_color(task.stage)),
        )];
        if task.blocked {
            spans.push(Span::styled(format!(" {}", self.icon("blocked")), Style::new().fg(self.ui.theme.red)));
        }
        Cell::from(Line::from(spans))
    }

    fn list(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        if let Some(msg) = self.nothing_yet() {
            return self.empty(f, area, &msg);
        }
        let rows = ui
            .list_tasks()
            .into_iter()
            .map(|task| {
                Row::new(vec![
                    Cell::from(Span::styled(task.key(), Style::new().fg(self.stage_color(task.stage)))),
                    self.stage_cell(task),
                    Cell::from(Line::from(self.bar(self.task_progress(task), 8, self.stage_color(task.stage)))),
                    Cell::from(Line::from(vec![
                        self.priority_span(task.priority),
                        Span::raw(format!(" {}", task.priority.as_str())),
                    ])),
                    Cell::from(Span::styled(task.kind.as_str(), Style::new().fg(t.muted))),
                    Cell::from(Span::styled(task.stack.as_str(), Style::new().fg(t.muted))),
                    Cell::from(Line::from(self.agent_spans(task.id))),
                    Cell::from(Span::styled(self.cost_of(task.id).unwrap_or_default(), Style::new().fg(t.muted))),
                    Cell::from(task.title.clone()),
                ])
            })
            .collect();
        use Constraint::{Length, Min};
        let widths =
            [Length(6), Length(15), Length(13), Length(9), Length(8), Length(10), Length(22), Length(9), Min(16)];
        self.table(
            f,
            area,
            &format!("Tasks · {}", ui.list_tasks().len()),
            &["ID", "STAGE", "PROGRESS", "PRIORITY", "TYPE", "STACK", "AGENTS", "COST", "TITLE"],
            &widths,
            rows,
            ui.list_row,
        );
    }

    /// A rounded box, or a `+ - |` one in the ASCII tier.
    fn bordered(&self) -> Block<'static> {
        if self.ui.icons.set == IconSet::Ascii {
            Block::bordered().border_set(ratatui::symbols::border::Set {
                top_left: "+",
                top_right: "+",
                bottom_left: "+",
                bottom_right: "+",
                vertical_left: "|",
                vertical_right: "|",
                horizontal_top: "-",
                horizontal_bottom: "-",
            })
        } else {
            Block::bordered().border_type(BorderType::Rounded)
        }
    }

    /// Boxed sections stacked top to bottom and scrolled as one page.
    /// Returns the position (`30/66`) when there is more than one page.
    fn sections(&self, f: &mut Frame, area: Rect, list: Vec<Section>, scroll: usize, spaced: bool) -> Option<String> {
        let t = &self.ui.theme;
        let gap = spaced as u16;
        let inner_width = area.width.saturating_sub(4).max(1) as usize;
        let heights: Vec<u16> = list
            .iter()
            .map(|s| s.lines.iter().map(|l| l.width().max(1).div_ceil(inner_width)).sum::<usize>() as u16 + 2)
            .collect();
        let total: u16 = heights.iter().sum::<u16>() + gap * (heights.len() as u16).saturating_sub(1);
        let mut page = Buffer::empty(Rect::new(0, 0, area.width, total.max(1)));
        page.set_style(page.area, Style::new().bg(t.bg).fg(t.text));
        let max = (total as usize).saturating_sub(area.height as usize);
        let offset = scroll.min(max);
        let mut y = 0;
        for (section, height) in list.into_iter().zip(&heights) {
            for (index, hit) in &section.hits {
                let before: usize =
                    section.lines[..*index].iter().map(|l| l.width().max(1).div_ceil(inner_width)).sum();
                let row = (y as usize + 1 + before).checked_sub(offset).filter(|r| *r < area.height as usize);
                if let Some(row) = row {
                    self.ui.hit(Rect { y: area.y + row as u16, height: 1, ..area }, *hit);
                }
            }
            let mut block = self.panel(&section.title, section.accent).padding(Padding::horizontal(1));
            if spaced {
                // The title sits inset on the top border: ╭─ title ───╮
                let border = Style::new().fg(if section.accent { t.focus } else { t.border });
                let color = if section.accent { t.accent } else { t.text };
                block = self.bordered().border_style(border).padding(Padding::horizontal(1)).title(Line::from(vec![
                    Span::styled("─", border),
                    Span::styled(format!(" {} ", self.icon(&section.title)), Style::new().fg(color)),
                    Span::styled(format!("{} ", section.title), Style::new().fg(color).add_modifier(Modifier::BOLD)),
                ]));
            }
            Paragraph::new(section.lines)
                .wrap(Wrap { trim: false })
                .block(block)
                .render(Rect::new(0, y, area.width, *height), &mut page);
            y += height + gap;
        }
        self.ui.page.set(area.height as usize);
        self.ui.max_scroll.set(max);
        for row in 0..area.height {
            let src = row as usize + offset;
            if src >= total as usize {
                break;
            }
            for x in 0..area.width {
                if let Some(cell) = f.buffer_mut().cell_mut((area.x + x, area.y + row)) {
                    *cell = page[(x, src as u16)].clone();
                }
            }
        }
        (max > 0).then(|| format!("{}/{total}", offset + area.height as usize))
    }

    fn panel(&self, title: &str, focused: bool) -> Block<'static> {
        let t = &self.ui.theme;
        self.bordered()
            .border_style(Style::new().fg(if focused { t.focus } else { t.border }))
            .title(Span::styled(format!(" {title} "), Style::new().fg(if focused { t.accent } else { t.muted })))
            .padding(Padding::horizontal(1))
    }

    fn review(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let tasks = ui.review_tasks();
        if tasks.is_empty() {
            return self.empty(f, area, "Nothing is waiting for review.\nTasks arrive here when their agents submit.");
        }
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(32), Constraint::Percentage(68)]).spacing(2).areas(area);
        let dot = if ui.icons.set == IconSet::Ascii { self.icon("review") } else { "●" };
        let head = Line::from(vec![
            Span::styled(format!(" {dot} "), Style::new().fg(t.magenta)),
            Span::styled("Queue", Style::new().fg(t.text).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {} · by {}", tasks.len(), self.ui.sort_label()), Style::new().fg(t.faint)),
        ]);
        f.render_widget(head, Rect { height: 1, ..left });

        let queue = Rect { y: left.y + 2, height: left.height.saturating_sub(2), ..left };
        let selected_row = ui.review_row.min(tasks.len() - 1);
        let mut y = queue.y;
        for (n, task) in tasks.iter().enumerate() {
            let selected = n == selected_row;
            let submitted = ui
                .sessions_of(task.id)
                .iter()
                .filter_map(|s| s.ended_at)
                .max()
                .map(|at| format!("submitted {}", ago(self.now, at)))
                .unwrap_or_else(|| task.stack.as_str().to_string());
            let width = queue.width.saturating_sub(4) as usize;
            let mut lines = vec![
                Line::from(Span::styled(fit(&task.title, width), Style::new().fg(t.text))),
                Line::from(Span::styled(
                    fit(&format!("{} · {submitted}", task.key()), width),
                    Style::new().fg(t.muted),
                )),
            ];
            if let Some(c) = ui.data.checks.get(&task.id) {
                let good = c.met == c.total && c.failed == 0;
                let (icon, color) = if good { (self.icon("pass"), t.green) } else { (self.icon("warn"), t.yellow) };
                lines.push(Line::from(Span::styled(
                    fit(&format!("{icon} {} of {} criteria", c.met, c.total), width),
                    Style::new().fg(color),
                )));
            }
            let height = lines.len() as u16 + 2;
            if y + height > queue.y + queue.height {
                break;
            }
            self.card(f, Rect { y, height, ..queue }, lines, selected);
            ui.hit(Rect { y, height, ..queue }, Hit::Row(n));
            y += height;
        }

        let Some(task) = tasks.get(selected_row) else { return };
        let mut list: Vec<Section> = Vec::new();
        let mut diff_lines: Vec<Line<'static>> = Vec::new();
        let preview = ui.data.preview.as_ref().filter(|p| p.task == task.id);
        if let Some(d) = preview.and_then(|p| p.detail.as_ref()) {
            let note = d.agents.iter().filter_map(|s| s.note.clone().map(|n| (s.name.clone(), n))).next_back();
            if let Some((name, note)) = note {
                let ascii = ui.icons.set == IconSet::Ascii;
                list.push(Section {
                    title: format!("Summary from {name}"),
                    lines: markdown::render(&note, t, right.width.saturating_sub(4) as usize, ascii),
                    accent: false,
                    hits: Vec::new(),
                });
            }
            let met = d.criteria.iter().filter(|c| c.done).count();
            list.push(Section {
                title: format!("Criteria · {met} of {} met", d.criteria.len()),
                lines: d
                    .criteria
                    .iter()
                    .map(|c| self.criterion_line(c.done, &format!("{}. {}", c.position, c.text), false))
                    .collect(),
                accent: false,
                hits: Vec::new(),
            });
            list.push(Section {
                title: format!("Verification · {}", d.evidence.len()),
                lines: if d.evidence.is_empty() {
                    vec![Line::from(Span::styled("no evidence attached", Style::new().fg(t.orange)))]
                } else {
                    d.evidence
                        .iter()
                        .map(|e| self.verification_line(e, right.width.saturating_sub(4) as usize))
                        .collect()
                },
                accent: false,
                hits: Vec::new(),
            });
        }
        for d in preview.map(|p| p.diffs.as_slice()).unwrap_or_default() {
            diff_lines.push(Line::from(vec![
                Span::styled(
                    format!("{} ", self.icon(if d.stack.as_str() == "be" { "backend" } else { "frontend" })),
                    Style::new().fg(t.cyan),
                ),
                Span::styled(d.repo.clone(), Style::new().fg(t.muted)),
            ]));
            if !d.exists {
                diff_lines.push(Line::from(Span::styled(
                    format!("branch {} does not exist here", d.branch),
                    Style::new().fg(t.orange),
                )));
                continue;
            }
            diff_lines.push(Line::from(Span::styled(
                format!("{} commit(s) on {}", d.commits.len(), d.branch),
                Style::new().fg(t.text),
            )));
            diff_lines.extend(d.stat.lines().map(|l| self.diff_line(&format!(" {l}"), true)));
        }
        let base = ui.data.projects.iter().find(|p| p.id == task.project_id).map_or("main", |p| p.base_branch.as_str());
        list.push(Section {
            title: format!("Changes · {} → {base}", task.branch),
            lines: diff_lines,
            accent: false,
            hits: Vec::new(),
        });
        self.sections(f, Rect { y: right.y + 2, height: right.height.saturating_sub(2), ..right }, list, 0, false);
    }

    fn agents(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let sessions = ui.agent_rows();
        if sessions.is_empty() && ui.agent_needs {
            let key = ui.keymap.hint(Action::NeedsYou);
            return self.empty(f, area, &format!("No agent needs you right now.\nPress {key} to see all agents."));
        }
        if sessions.is_empty() && ui.agent_filtered() {
            return self.empty(f, area, "No agent matches the search or filter.\nPress esc to clear them.");
        }
        if sessions.is_empty() {
            let key = ui.keymap.hint(Action::StartAgents);
            return self.empty(
                f,
                area,
                &format!("No agents have worked here yet.\nSelect a task on the board and press {key} to start some."),
            );
        }
        let grouped = ui.agent_group != super::state::AgentGroup::None;
        let marking = !ui.agent_marks.is_empty();
        let mut last_group = None;
        let rows = sessions
            .iter()
            .map(|s| {
                // A group's label shows on its first row only.
                let key = ui.agent_group_key(s);
                let group = if last_group.as_ref() == Some(&key) { String::new() } else { key.clone() };
                last_group = Some(key);
                let mark = match (marking, ui.agent_marks.contains(&s.name)) {
                    (false, _) => String::new(),
                    (true, true) => "● ".to_string(),
                    (true, false) => "  ".to_string(),
                };
                let status = self.status(s);
                let needs = ui.needs_you.contains(&s.name);
                let (state, color) = if needs {
                    (format!("{} needs you", self.icon("stale")), t.orange)
                } else {
                    (format!("{} {}", self.icon(status.as_str()), status.as_str()), self.status_color(status))
                };
                let (tokens, cost) = session_usage(ui.data.usage.get(&s.task_id), &s.name);
                let context = session_context(ui.data.usage.get(&s.task_id), &s.name);
                let stage = ui.task(s.task_id).map_or(t.yellow, |task| self.stage_color(task.stage));
                let seen = if s.state.is_engaged() {
                    ago(self.now, s.last_seen())
                } else {
                    format!("ended {}", ago(self.now, s.last_seen()))
                };
                let mut cells = vec![Cell::from(Line::from(vec![
                    Span::styled(mark, Style::new().fg(t.accent)),
                    Span::styled(s.name.clone(), Style::new().fg(t.text)),
                ]))];
                if grouped {
                    cells.insert(
                        0,
                        Cell::from(Span::styled(group, Style::new().fg(t.accent).add_modifier(Modifier::BOLD))),
                    );
                }
                cells.extend([
                    Cell::from(Span::styled(format_id(s.task_id), Style::new().fg(t.text))),
                    Cell::from(Span::styled(
                        s.model.as_deref().map(short_model).unwrap_or_else(|| "-".into()),
                        Style::new().fg(t.muted),
                    )),
                    Cell::from(Span::styled(state, Style::new().fg(color))),
                    Cell::from(Line::from(self.bar(s.progress, 8, stage))),
                    Cell::from(Span::styled(
                        seen,
                        Style::new().fg(if status == AgentStatus::Stale { t.orange } else { t.muted }),
                    )),
                    Cell::from(Span::styled(
                        context.map(|c| format!("{c}%")).unwrap_or_default(),
                        // Near full means the agent will compact or stop soon.
                        Style::new().fg(if context.is_some_and(|c| c >= 80) { t.orange } else { t.muted }),
                    )),
                    Cell::from(Span::styled(
                        if tokens == 0 { String::new() } else { format_tokens(tokens) },
                        Style::new().fg(t.muted),
                    )),
                    Cell::from(Span::styled(
                        if tokens == 0 { String::new() } else { format_cost(cost) },
                        Style::new().fg(t.muted),
                    )),
                    Cell::from(Span::styled(s.note.clone().unwrap_or_default(), Style::new().fg(t.muted))),
                ]);
                Row::new(cells)
            })
            .collect();
        use Constraint::{Length, Min};
        let name = sessions.iter().map(|s| s.name.width()).max().unwrap_or(10).clamp(10, 40) as u16
            + if marking { 2 } else { 0 };
        let group_width = sessions.iter().map(|s| ui.agent_group_key(s).width()).max().unwrap_or(0).max(5) as u16;
        let mut widths = vec![
            Length(name),
            Length(5),
            Length(7),
            Length(11),
            Length(13),
            Length(11),
            Length(7),
            Length(7),
            Length(7),
            Min(0),
        ];
        let mut header = vec![
            "SESSION",
            "TASK",
            "MODEL",
            "STATE",
            "PROGRESS",
            "HEARTBEAT",
            "CONTEXT",
            "TOKENS",
            "COST",
            "LAST NOTE",
        ];
        let group_title = ui.agent_group.label().to_uppercase();
        if grouped {
            widths.insert(0, Length(group_width.max(group_title.width() as u16)));
            header.insert(0, &group_title);
        }
        let mut title = format!("{} · {}", if ui.agent_needs { "Needs you" } else { "Sessions" }, sessions.len());
        let (tokens, cost) = sessions.iter().fold((0, None), |(n, c), s| {
            let (sn, sc) = session_usage(ui.data.usage.get(&s.task_id), &s.name);
            (n + sn, add_cost(c, sc))
        });
        if tokens > 0 {
            title.push_str(&format!(" · {} tokens · {}", format_tokens(tokens), format_cost(cost)));
        }
        if grouped {
            title.push_str(&format!(" · by {}", ui.agent_group.label()));
        }
        title.push_str(&format!(" · {}", ui.agent_sort_label()));
        if ui.agent_active {
            title.push_str(" · working");
        }
        if let Some(s) = ui.agent_status {
            title.push_str(&format!(" · {}", s.as_str()));
        }
        if let Some(id) = ui.agent_task {
            title.push_str(&format!(" · {}", format_id(id)));
        }
        if !ui.agent_search.is_empty() {
            title.push_str(&format!(" · “{}”", ui.agent_search));
        }
        if marking {
            title.push_str(&format!(" · {} marked", ui.agent_marks.len()));
        }
        self.table(f, area, &title, &header, &widths, rows, ui.agent_row);
    }

    /// The agents of the open task, one card to a line; the selected one stays in sight.
    fn agent_cards(&self, f: &mut Frame, area: Rect, data: &TaskDetail, selected: usize) {
        const HEIGHT: u16 = 5;
        let ui = self.ui;
        let t = &ui.theme;
        let usage = ui.data.usage.get(&data.task.id);
        let width = area.width.saturating_sub(4) as usize;
        let room = usize::from(area.height / HEIGHT).max(1);
        let first = (selected + 1).saturating_sub(room);
        for (row, (i, s)) in data.agents.iter().enumerate().skip(first).take(room).enumerate() {
            let status = self.status(s);
            let color = self.status_color(status);
            let mut facts = vec![ago(self.now, s.last_seen())];
            facts.extend(s.model.as_deref().map(short_model));
            facts.extend(session_context(usage, &s.name).map(|c| format!("ctx {c}%")));
            let (tokens, cost) = session_usage(usage, &s.name);
            if tokens > 0 {
                facts.push(format!("{} tok", format_tokens(tokens)));
                facts.push(format_cost(cost));
            }
            let mut second = self.bar(s.progress, 12, self.stage_color(data.task.stage));
            second.push(Span::styled(
                fit(&format!(" · {}", facts.join(" · ")), width.saturating_sub(17)),
                Style::new().fg(t.muted),
            ));
            let state = format!("{} {}", self.icon(status.as_str()), status.as_str());
            let note = s.note.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "no note yet".to_string());
            let lines = vec![
                Line::from(vec![
                    Span::styled(format!("{state}  "), Style::new().fg(color)),
                    Span::styled(fit(&s.name, width.saturating_sub(state.width() + 2)), Style::new().fg(t.text)),
                ]),
                Line::from(second),
                Line::from(Span::styled(
                    fit(&note.replace('\n', " "), width),
                    Style::new().fg(t.muted).add_modifier(Modifier::ITALIC),
                )),
            ];
            let rect = Rect { y: area.y + row as u16 * HEIGHT, height: HEIGHT.min(area.height), ..area };
            ui.hit(rect, Hit::Row(i));
            self.card(f, rect, lines, i == selected);
        }
    }

    fn projects(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        if ui.data.projects.is_empty() {
            return self.empty(
                f,
                area,
                &format!("No projects yet.\nPress {} to create the first one.", ui.keymap.hint(Action::New)),
            );
        }
        let rows = ui
            .data
            .projects
            .iter()
            .map(|p| {
                let (open, done) = ui.data.counts.get(&p.id).copied().unwrap_or_default();
                let path = |v: &Option<String>| {
                    Cell::from(Span::styled(v.clone().unwrap_or_else(|| "-".into()), Style::new().fg(t.muted)))
                };
                Row::new(vec![
                    Cell::from(Span::styled(format!("{} {}", self.icon("project"), p.name), Style::new().fg(t.blue))),
                    Cell::from(open.to_string()),
                    Cell::from(Span::styled(done.to_string(), Style::new().fg(t.green))),
                    Cell::from(Span::styled(p.base_branch.clone(), Style::new().fg(t.muted))),
                    Cell::from(Span::styled(p.stack.as_str(), Style::new().fg(t.muted))),
                    path(&p.backend_path),
                    path(&p.frontend_path),
                    Cell::from(Span::styled(p.description.clone(), Style::new().fg(t.muted))),
                ])
            })
            .collect();
        use Constraint::{Length, Min, Percentage};
        let widths =
            [Length(20), Length(5), Length(5), Length(10), Length(11), Percentage(20), Percentage(20), Min(10)];
        self.table(
            f,
            area,
            &format!("Projects · {}", ui.data.projects.len()),
            &["PROJECT", "OPEN", "DONE", "BASE", "STACK", "BACKEND", "FRONTEND", "DESCRIPTION"],
            &widths,
            rows,
            ui.project_row,
        );
    }

    fn config(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let changed_keys = ui.app.cfg.changed();
        let rows = ui.config_rows();
        let count = rows.len();
        let group = rows.get(ui.config_row).map_or("", |r| r.group);
        let mut note = format!("  {group} · {count} settings");
        if let Some(f) = &ui.config_filter {
            note.push_str(&format!(" · {f}"));
        }
        if !ui.config_search.is_empty() {
            note.push_str(&format!(" · “{}”", ui.config_search));
        }
        note.push_str(if ui.config_filtered() { " · esc clears" } else { " · h/l jumps between categories" });
        let head = Line::from(vec![
            Span::styled(" Configuration", Style::new().fg(t.text).add_modifier(Modifier::BOLD)),
            Span::styled(note, Style::new().fg(t.faint)),
        ]);
        f.render_widget(head, Rect { height: 1, ..area });

        // One box per category, its title on the top border, a blank line between boxes.
        let width = area.width.saturating_sub(4) as usize;
        let key_w = 32.min(width / 3);
        let value_w = (width * 3 / 10).max(8);
        let about_w = width.saturating_sub(key_w + value_w + 4);
        let mut list: Vec<Section> = Vec::new();
        // y: the page line of the next row; a new box adds the last one's bottom border, the gap and its top border.
        let (mut sel_y, mut y) = (0usize, 0usize);
        // Icons are a grid of cells; prices a table, one line per model.
        let icon_w = 20;
        let icon_cols = (width / icon_w).max(1);
        let model_w = width.saturating_sub(10 * 6 + 3 + 14).clamp(12, 32);
        let mut in_group = 0;
        let cell = |text: &str, w: usize| format!("{:<w$}", fit(text, w));
        for (index, r) in rows.into_iter().enumerate() {
            if list.last().is_none_or(|s| s.title != r.group) {
                y += if list.is_empty() { 1 } else { 3 };
                list.push(Section { title: r.group.to_string(), lines: Vec::new(), accent: false, hits: Vec::new() });
                in_group = 0;
            }
            let s = list.last_mut().expect("pushed above");
            let selected = index == ui.config_row;
            // Settings the user changed stand out from the defaults.
            let changed = super::state::row_changed(&changed_keys, &r);
            let mut style = Style::new();
            if selected {
                style = style.bg(t.selection).add_modifier(Modifier::BOLD);
                s.accent = true;
            }
            let value_fg = if changed { t.accent } else { t.text };
            let name = r.key.strip_prefix(&format!("{}.", r.group)).unwrap_or(&r.key).to_string();
            match r.group {
                "icons" => {
                    if in_group % icon_cols == 0 {
                        s.hits.push((s.lines.len(), Hit::Row(index)));
                        s.lines.push(Line::default());
                        y += 1;
                    }
                    let glyph = if r.value.is_empty() { self.icon(&name).to_string() } else { r.value.clone() };
                    let line = s.lines.last_mut().expect("pushed above");
                    line.spans.push(Span::styled(format!("{} ", fit(&glyph, 2)), style.fg(value_fg)));
                    line.spans.push(Span::styled(cell(&name, icon_w - 4), style.fg(t.blue)));
                    line.spans.push(Span::raw(" "));
                }
                "pricing" => {
                    let money_w = 10;
                    let bar_w = 14;
                    if s.lines.is_empty() {
                        let hint = "USD per million tokens · faint: not set, the fallback applies · enter edits a model · n adds one · d d removes it";
                        s.lines.push(Line::from(Span::styled(hint, Style::new().fg(t.muted))));
                        let mut head = vec![Span::styled(cell("model", model_w), Style::new().fg(t.faint))];
                        for label in ["input", "output", "cache w", "cache 1h", "cache r", "context"] {
                            head.push(Span::styled(format!("{label:>money_w$}"), Style::new().fg(t.faint)));
                        }
                        head.push(Span::styled(format!("   {:<bar_w$}", "input + output"), Style::new().fg(t.faint)));
                        s.lines.push(Line::from(head));
                        y += 2;
                    }
                    let m = crate::config::edit::price_model(&r.key).unwrap_or_default();
                    let p = ui.app.cfg.pricing.get(&m);
                    // An unset price shows the one it falls back to, faint: (text, set).
                    let money = |v: Option<f64>, fallback: f64| (format!("{:.2}", v.unwrap_or(fallback)), v.is_some());
                    let cells = match p {
                        Some(p) => [
                            money(Some(p.input), 0.0),
                            money(Some(p.output), 0.0),
                            money(p.cache_write, p.input),
                            money(p.cache_write_1h, p.cache_write.unwrap_or(p.input)),
                            money(p.cache_read, p.input),
                            (
                                format_tokens(p.context_window.unwrap_or(crate::domain::usage::DEFAULT_CONTEXT_WINDOW)),
                                p.context_window.is_some(),
                            ),
                        ],
                        None => Default::default(),
                    };
                    // The bar compares what a model costs per token in and out with the dearest one.
                    let dearest = ui.app.cfg.pricing.values().map(|p| p.input + p.output).fold(0.0, f64::max);
                    let frac = p.map_or(0.0, |p| p.input + p.output) / dearest.max(f64::EPSILON);
                    let bar_fg = if frac < 0.34 {
                        t.green
                    } else if frac < 0.67 {
                        t.yellow
                    } else {
                        t.red
                    };
                    let mut spans =
                        vec![Span::styled(cell(&m, model_w), style.fg(if changed { t.accent } else { t.blue }))];
                    for (c, set) in cells {
                        let fg = if set { t.text } else { t.faint };
                        spans.push(Span::styled(format!("{:>money_w$}", fit(&c, money_w - 1)), style.fg(fg)));
                    }
                    spans.push(Span::styled("   ", style));
                    spans.push(Span::styled(bar(frac, bar_w), style.fg(bar_fg)));
                    s.hits.push((s.lines.len(), Hit::Row(index)));
                    s.lines.push(Line::from(spans));
                    y += 1;
                }
                _ => {
                    if !s.lines.is_empty() {
                        s.lines.push(Line::default());
                        y += 1;
                    }
                    let shown = r.value.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
                    s.hits.push((s.lines.len(), Hit::Row(index)));
                    s.lines.push(Line::from(vec![
                        Span::styled(cell(&name, key_w), style.fg(t.blue)),
                        Span::styled("  ", style),
                        Span::styled(cell(shown, value_w), style.fg(value_fg)),
                        Span::styled("  ", style),
                        Span::styled(cell(&r.about, about_w), style.fg(t.muted)),
                    ]));
                    y += 1;
                }
            }
            in_group += 1;
            if selected {
                sel_y = y - 1;
            }
        }
        let body = Rect { y: area.y + 2, height: area.height.saturating_sub(2), ..area };
        // Keep the selected row and the bottom border of its box in view.
        let scroll = (sel_y + 2).saturating_sub(body.height as usize);
        self.sections(f, body, list, scroll, true);
    }

    // ---- task detail -----------------------------------------------------

    fn criterion_line(&self, done: bool, text: &str, selected: bool) -> Line<'static> {
        let t = &self.ui.theme;
        let icon = self.icon(if done { "checked" } else { "unchecked" }).to_string();
        let mut style = Style::new().fg(if done { t.muted } else { t.text });
        if selected {
            style = style.bg(t.selection).add_modifier(Modifier::BOLD);
        }
        Line::from(vec![
            Span::styled(format!("  {icon} "), Style::new().fg(if done { t.green } else { t.faint })),
            Span::styled(text.to_string(), style),
        ])
    }

    fn evidence_line(&self, e: &crate::domain::Evidence) -> Line<'static> {
        let t = &self.ui.theme;
        let (icon, color) = match e.passed {
            Some(true) => ("pass", t.green),
            Some(false) => ("fail", t.red),
            None => ("evidence", t.muted),
        };
        let how = if e.verified { "ran by banai" } else { "reported by the agent" };
        Line::from(vec![
            Span::styled(format!("  {} ", self.icon(icon)), Style::new().fg(color)),
            Span::styled(format!("{} · {}", e.kind.as_str(), e.title), Style::new().fg(t.text)),
            Span::styled(format!(" · {how}"), Style::new().fg(if e.verified { t.cyan } else { t.faint })),
        ])
    }

    /// `✓ test   cargo test -p x   12 passed`: kind, command, outcome.
    fn verification_line(&self, e: &crate::domain::Evidence, width: usize) -> Line<'static> {
        let t = &self.ui.theme;
        let (icon, color) = match e.passed {
            Some(true) => ("pass", t.green),
            Some(false) => ("fail", t.red),
            None => ("evidence", t.muted),
        };
        let outcome = e
            .body
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
            .or_else(|| e.exit_code.map(|c| format!("exit {c}")))
            .unwrap_or_default();
        let what = e.command.clone().unwrap_or_else(|| e.title.clone());
        let outcome = fit(&outcome, 24);
        let room = width.saturating_sub(outcome.width() + 13);
        Line::from(vec![
            Span::styled(format!("{} ", self.icon(icon)), Style::new().fg(color)),
            Span::styled(format!("{:<8}", e.kind.as_str()), Style::new().fg(t.text)),
            Span::styled(format!("{:<room$}", fit(&what, room)), Style::new().fg(t.muted)),
            Span::styled(format!("  {outcome}"), Style::new().fg(t.text)),
        ])
    }

    fn diff_line(&self, line: &str, stat: bool) -> Line<'static> {
        let t = &self.ui.theme;
        let trimmed = line.trim_start();
        let color = if stat {
            t.muted
        } else if trimmed.starts_with("+++")
            || trimmed.starts_with("---")
            || trimmed.starts_with("diff ")
            || trimmed.starts_with("index ")
        {
            t.faint
        } else if trimmed.starts_with('+') {
            t.green
        } else if trimmed.starts_with('-') {
            t.red
        } else if trimmed.starts_with("@@") {
            t.cyan
        } else {
            t.text
        };
        Line::from(Span::styled(line.to_string(), Style::new().fg(color)))
    }

    fn when(&self, at: DateTime<Utc>) -> String {
        self.ui.app.cfg.time.when(at, self.now)
    }

    fn tab_lines(&self, d: &Detail, data: &TaskDetail, width: usize) -> Vec<Line<'static>> {
        let t = &self.ui.theme;
        let faint = |text: String| Line::from(Span::styled(text, Style::new().fg(t.faint)));
        let mut lines = Vec::new();
        match d.tab {
            // Drawn as a table by `detail`.
            Tab::Overview | Tab::Agent => {}
            Tab::Activity => {
                for e in &data.events {
                    let human = e.actor.starts_with("human:");
                    lines.push(Line::from(vec![
                        Span::styled(format!("{}  ", self.when(e.at)), Style::new().fg(t.faint)),
                        Span::styled(
                            format!(
                                "{:<12} ",
                                fit(
                                    &if human { e.actor["human:".len()..].to_string() } else { short_name(&e.actor) },
                                    12
                                )
                            ),
                            Style::new().fg(if human { t.cyan } else { t.magenta }),
                        ),
                        Span::styled(format!("{:<18} ", e.kind), Style::new().fg(t.muted)),
                        Span::raw(e.detail.replace('\n', " ")),
                    ]));
                }
            }
            Tab::Logs => {
                if data.logs.is_empty() {
                    lines.push(faint("No log lines yet. Agents write them with `banai agent log`.".to_string()));
                }
                for l in &data.logs {
                    let color = match l.level {
                        LogLevel::Info => t.muted,
                        LogLevel::Warn => t.yellow,
                        LogLevel::Error => t.red,
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("{}  ", self.when(l.at)), Style::new().fg(t.faint)),
                        Span::styled(format!("{} ", self.icon(l.level.as_str())), Style::new().fg(color)),
                        Span::styled(format!("{}  ", short_name(&l.session)), Style::new().fg(t.cyan)),
                        Span::styled(
                            l.message.replace('\n', " "),
                            Style::new().fg(if l.level == LogLevel::Info { t.text } else { color }),
                        ),
                    ]));
                }
            }
            Tab::Evidence => {
                if data.evidence.is_empty() {
                    lines.push(faint("No evidence yet. Agents attach it with `banai agent evidence`.".to_string()));
                }
                for e in &data.evidence {
                    lines.push(self.evidence_line(e));
                    let exit = e.exit_code.map(|c| format!(" · exit {c}")).unwrap_or_default();
                    lines.push(faint(format!("    {} · {}{exit}", short_name(&e.session), self.when(e.at))));
                    if let Some(cmd) = &e.command {
                        lines.push(Line::from(Span::styled(format!("    $ {cmd}"), Style::new().fg(t.cyan))));
                    }
                    let body: Vec<&str> = e.body.trim_end().lines().collect();
                    let skip = body.len().saturating_sub(8);
                    if skip > 0 {
                        lines.push(faint(format!("    … {skip} earlier lines")));
                    }
                    lines.extend(
                        body.iter()
                            .skip(skip)
                            .map(|l| Line::from(Span::styled(format!("    {l}"), Style::new().fg(t.muted)))),
                    );
                    lines.push(Line::default());
                }
            }
            Tab::Notes => {
                if data.notes.is_empty() {
                    lines.push(faint(format!(
                        "No notes yet — press {} to write one.",
                        self.ui.keymap.hint(Action::New)
                    )));
                }
                for n in &data.notes {
                    let (icon, color) = match n.kind {
                        NoteKind::Note => ("note", t.blue),
                        NoteKind::Decision => ("decision", t.yellow),
                        NoteKind::Feedback => ("feedback", t.orange),
                    };
                    let author = if n.author.starts_with("human:") { n.author.clone() } else { short_name(&n.author) };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{} {}", self.icon(icon), n.kind.as_str()),
                            Style::new().fg(color).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!(" · {author} · {}", self.when(n.at)), Style::new().fg(t.faint)),
                    ]));
                    let ascii = self.ui.icons.set == IconSet::Ascii;
                    for mut line in markdown::render(&n.body, t, width.saturating_sub(2), ascii) {
                        line.spans.insert(0, Span::raw("  "));
                        lines.push(line);
                    }
                    lines.push(Line::default());
                }
            }
        }
        lines
    }

    fn overview_sections(&self, d: &Detail, data: &TaskDetail, width: usize) -> Vec<Section> {
        let t = &self.ui.theme;
        let task = &data.task;
        let mut list = Vec::new();
        let ascii = self.ui.icons.set == IconSet::Ascii;
        let text = |body: &str| markdown::render(body, t, width, ascii);
        if let Some(p) = task.parent_id {
            let title = self.ui.task(p).map_or("", |x| x.title.as_str());
            list.push(Section {
                title: "Follow-up of".to_string(),
                lines: vec![Line::from(Span::styled(format!("{} {title}", format_id(p)), Style::new().fg(t.muted)))],
                accent: false,
                hits: Vec::new(),
            });
        }
        if task.blocked {
            let why = task.blocked_reason.as_deref().unwrap_or("no reason given");
            list.push(Section {
                title: "Blocked".to_string(),
                lines: vec![Line::from(Span::styled(
                    format!("{} {why}", self.icon("blocked")),
                    Style::new().fg(t.red),
                ))],
                accent: false,
                hits: Vec::new(),
            });
        }
        for (title, body) in [
            ("Goal", &task.goal),
            ("Description", &task.description),
            ("Constraints", &task.constraints),
            ("Definition of done", &task.definition_of_done),
        ] {
            if !body.trim().is_empty() {
                list.push(Section { title: title.to_string(), lines: text(body), accent: false, hits: Vec::new() });
            }
        }
        let met = data.criteria.iter().filter(|c| c.done).count();
        let mut lines: Vec<Line<'static>> = data
            .criteria
            .iter()
            .enumerate()
            .map(|(i, c)| self.criterion_line(c.done, &format!("{}. {}", c.position, c.text), i == d.criterion))
            .collect();
        if lines.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("none yet — press {} to add one", self.ui.keymap.hint(Action::AddCriterion)),
                Style::new().fg(t.faint),
            )));
        }
        list.push(Section {
            title: format!("Acceptance criteria · {met} of {}", data.criteria.len()),
            lines,
            accent: true,
            hits: (0..data.criteria.len()).map(|i| (i, Hit::Criterion(i))).collect(),
        });
        list
    }

    /// Draws wrapped lines with a scroll offset and reports the scroll range
    /// back. Returns the position (`30/66`) when there is more than one page.
    fn scrolled(
        &self,
        f: &mut Frame,
        area: Rect,
        lines: Vec<Line<'static>>,
        scroll: usize,
        follow: bool,
    ) -> Option<String> {
        let width = area.width.max(1) as usize;
        let total: usize = lines.iter().map(|l| l.width().max(1).div_ceil(width)).sum();
        let max = total.saturating_sub(area.height as usize);
        self.ui.page.set(area.height as usize);
        self.ui.max_scroll.set(max);
        let offset = if follow { max } else { scroll.min(max) };
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((offset as u16, 0)), area);
        (max > 0).then(|| format!("{}/{total}", offset + area.height as usize))
    }

    fn detail(&self, f: &mut Frame, area: Rect, d: &Detail, data: &TaskDetail) {
        let ui = self.ui;
        let t = &ui.theme;
        let side_width = if area.width >= 100 { (area.width * 37 / 100).clamp(36, 52) } else { 0 };
        let [main, side] =
            Layout::horizontal([Constraint::Min(30), Constraint::Length(side_width)]).spacing(1).areas(area);
        // Tabs, a blank row, then the content.
        let [tabs, _, content] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(main);
        let mut tab_spans = vec![Span::raw(" ")];
        let mut x = tabs.x + 1;
        for tab in Tab::ALL {
            let count = match tab {
                Tab::Overview => None,
                Tab::Agent => Some(data.agents.len()),
                Tab::Activity => Some(data.events.len()),
                Tab::Logs => Some(data.logs.len()),
                Tab::Evidence => Some(data.evidence.len()),
                Tab::Notes => Some(data.notes.len()),
            };
            let active = *tab == d.tab;
            let pill = self.tab_style(active);
            let start = tab_spans.len();
            tab_spans.push(Span::raw(" "));
            tab_spans.push(Span::styled(tab.label(), pill));
            if let Some(n) = count.filter(|n| *n > 0) {
                tab_spans.push(Span::styled(
                    format!(" {n}"),
                    if active { pill.fg(t.muted) } else { Style::new().fg(t.faint) },
                ));
            }
            tab_spans.push(Span::raw(" "));
            let width: u16 = tab_spans[start..].iter().map(|s| s.content.width() as u16).sum();
            ui.hit(Rect { x, y: tabs.y, width, height: 1 }, Hit::Tab(*tab));
            x += width + 1;
            tab_spans.push(Span::raw(" "));
        }
        if d.tab == Tab::Logs && d.follow {
            tab_spans.push(Span::styled("following", Style::new().fg(t.green)));
        }
        f.render_widget(Line::from(tab_spans), tabs);
        let position = if d.tab == Tab::Agent {
            if data.agents.is_empty() {
                let key = ui.keymap.hint(Action::StartAgents);
                self.empty(f, content, &format!("No agents on this task yet.\nPress {key} to start some."));
            } else {
                // The scroll position is the selected card here.
                let last = data.agents.len() - 1;
                ui.max_scroll.set(last);
                self.agent_cards(f, content, data, d.scroll.min(last));
            }
            None
        } else if d.tab == Tab::Overview {
            let width = content.width.saturating_sub(4) as usize;
            self.sections(f, content, self.overview_sections(d, data, width), d.scroll, false)
        } else {
            let content = Rect { x: content.x + 1, width: content.width.saturating_sub(2), ..content };
            let lines = self.tab_lines(d, data, content.width as usize);
            self.scrolled(f, content, lines, d.scroll, d.follow && d.tab == Tab::Logs)
        };
        if let Some(at) = position {
            let line = Line::from(Span::styled(format!("{at} "), Style::new().fg(t.faint))).alignment(Alignment::Right);
            f.render_widget(line, Rect { height: 1, ..tabs });
        }
        if side_width > 0 {
            self.sidebar(f, side, data);
        }
    }

    fn sidebar(&self, f: &mut Frame, area: Rect, data: &TaskDetail) {
        let ui = self.ui;
        let t = &ui.theme;
        let task = &data.task;
        let width = area.width.saturating_sub(4) as usize;
        let row = |label: &str, value: String, color: Color| {
            Line::from(vec![
                Span::styled(format!("{label:<10}"), Style::new().fg(t.muted)),
                Span::styled(fit(&value, width.saturating_sub(10)), Style::new().fg(color)),
            ])
        };
        let or_dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".to_string());
        let repos: Vec<String> = [&data.project.path, &data.project.backend_path, &data.project.frontend_path]
            .iter()
            .filter_map(|p| p.as_deref())
            .map(|p| p.trim_end_matches('/').rsplit('/').next().unwrap_or(p).to_string())
            .collect();
        let details = vec![
            row("project", data.project.name.clone(), t.text),
            row("type", task.kind.as_str().to_string(), t.text),
            row("stack", task.stack.as_str().to_string(), t.text),
            row("priority", task.priority.as_str().to_string(), t.text),
            row("branch", task.branch.clone(), t.cyan),
            row("repos", if repos.is_empty() { "-".to_string() } else { repos.join(" · ") }, t.text),
            row("runner", or_dash(&task.runner), t.text),
            row("model", or_dash(&task.model), t.text),
            row("link", or_dash(&task.link), if task.link.is_some() { t.accent } else { t.text }),
            row("created", self.when(task.created_at), t.muted),
        ];

        let live = data.agents.iter().filter(|s| s.is_live(self.now, ui.app.ctx().lease)).count();
        let mut agents = Vec::new();
        // First line of each agent, for clicks.
        let mut starts = Vec::new();
        for s in &data.agents {
            let status = self.status(s);
            let color = self.status_color(status);
            if !agents.is_empty() {
                agents.push(Line::default());
            }
            starts.push(agents.len());
            agents.push(Line::from(vec![
                Span::styled(format!("{} ", self.icon(status.as_str())), Style::new().fg(color)),
                Span::styled(fit(&s.name, width.saturating_sub(2)), Style::new().fg(t.text)),
            ]));
            let model = s.model.as_deref().map(|m| format!(" · {}", short_model(m))).unwrap_or_default();
            let context = session_context(ui.data.usage.get(&task.id), &s.name)
                .map(|c| format!("ctx {c}% · "))
                .unwrap_or_default();
            let mut second = vec![Span::raw("  ")];
            second.extend(self.bar_plain(s.progress, 12, self.stage_color(task.stage)));
            second.push(Span::styled(
                fit(&format!(" {}%{model} · {}", s.progress, ago(self.now, s.last_seen())), width.saturating_sub(14)),
                Style::new().fg(t.muted),
            ));
            agents.push(Line::from(second));
            let note = s.note.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| status.as_str().to_string());
            agents.push(Line::from(Span::styled(
                fit(&format!("  {context}{note}"), width),
                Style::new().fg(t.muted).add_modifier(Modifier::ITALIC),
            )));
        }
        if agents.is_empty() {
            agents.push(Line::from(Span::styled(
                format!("none yet · {} starts some", ui.keymap.hint(Action::StartAgents)),
                Style::new().fg(t.faint),
            )));
        }
        let agents_title =
            if live > 0 { format!("Agents · {live} running") } else { format!("Agents · {}", data.agents.len()) };

        let summary = ui.data.usage.get(&task.id).cloned().unwrap_or_default();
        let tok = |label: &str, n: u64| {
            Line::from(vec![
                Span::styled(format!("{label:<13}"), Style::new().fg(t.muted)),
                Span::styled(format!("{:>8}", format_tokens(n)), Style::new().fg(t.text)),
            ])
        };
        let mut usage = vec![
            tok("input", summary.tokens.input),
            tok("output", summary.tokens.output),
            tok("cache write", summary.tokens.cache_write + summary.tokens.cache_write_1h),
            tok("cache read", summary.tokens.cache_read),
        ];
        let mut per_session: Vec<(String, u64, Option<f64>)> = Vec::new();
        for r in &summary.rows {
            if !per_session.iter().any(|(n, ..)| *n == r.session) {
                let (n, c) = session_usage(Some(&summary), &r.session);
                per_session.push((r.session.clone(), n, c));
            }
        }
        for (n, tok, c) in &per_session {
            let text = format!("{} · {} tok · {}", short_name(n), format_tokens(*tok), format_cost(*c));
            usage.push(Line::from(Span::styled(fit(&text, width), Style::new().fg(t.muted))));
        }
        if !summary.unpriced.is_empty() {
            usage.push(Line::from(Span::styled(
                fit(&format!("no price for {}", summary.unpriced.join(", ")), width),
                Style::new().fg(t.orange),
            )));
        }
        let usage_title = match (summary.tokens.total(), summary.cost) {
            (0, _) => "Usage".to_string(),
            (n, Some(_)) => format!("Usage · {} tokens · {} est.", format_tokens(n), format_cost(summary.cost)),
            (n, None) => format!("Usage · {} tokens", format_tokens(n)),
        };

        let details_h = details.len() as u16 + 2;
        let usage_h = usage.len() as u16 + 2;
        let agents_h = (agents.len() as u16 + 2).min(area.height.saturating_sub(details_h + usage_h)).max(3);
        let [a, b, c, _] = Layout::vertical([
            Constraint::Length(details_h),
            Constraint::Length(agents_h),
            Constraint::Length(usage_h),
            Constraint::Min(0),
        ])
        .areas(area);
        f.render_widget(Paragraph::new(details).block(self.panel("Details", false)), a);
        for (i, start) in starts.into_iter().enumerate() {
            // Three lines per agent, inside the border.
            for line in start..start + 3 {
                let y = b.y + 1 + line as u16;
                if y + 1 < b.y + b.height {
                    ui.hit(Rect { y, height: 1, ..b }, Hit::Agent(i));
                }
            }
        }
        f.render_widget(Paragraph::new(agents).block(self.panel(&agents_title, false)), b);
        f.render_widget(Paragraph::new(usage).block(self.panel(&usage_title, false)), c);
    }

    // ---- dialogs ---------------------------------------------------------

    fn popup(&self, f: &mut Frame, area: Rect, title: &str, w: u16, h: u16) -> Rect {
        let t = &self.ui.theme;
        let rect = centered(area, w, h);
        self.ui.hit(rect, Hit::Dialog);
        f.render_widget(Clear, rect);
        let block = self.panel(title, true).style(Style::new().bg(t.panel).fg(t.text));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        inner
    }

    /// `enter save · esc cancel` as key caps.
    fn caps(&self, text: &str) -> Vec<Span<'static>> {
        let t = &self.ui.theme;
        let mut spans = Vec::new();
        let parts: Vec<&str> = text.split(" · ").collect();
        for (n, part) in parts.iter().enumerate() {
            let (key, label) = part.split_once(' ').unwrap_or((part, ""));
            let gap = if n + 1 == parts.len() { " " } else { "   " };
            spans.extend(self.pill(format!(" {key} "), Style::new().bg(t.selection).fg(t.text)));
            spans.push(Span::styled(format!(" {label}{gap}"), Style::new().fg(t.muted)));
        }
        spans
    }

    fn keys_line(&self, f: &mut Frame, inner: Rect, text: &str) {
        // Too wide: the first hints go, so what is drawn is what is clicked.
        let mut parts: Vec<&str> = text.split(" · ").collect();
        let width =
            |parts: &[&str]| self.caps(&parts.join(" · ")).iter().map(|s| s.content.width() as u16).sum::<u16>();
        while parts.len() > 1 && width(&parts) > inner.width {
            parts.remove(0);
        }
        let text = parts.join(" · ");
        let spans = self.caps(&text);
        let total: u16 = spans.iter().map(|s| s.content.width() as u16).sum();
        let y = inner.y + inner.height.saturating_sub(1);
        // Each cap is clickable and acts like its key.
        let mut x = (inner.x + inner.width).saturating_sub(total).max(inner.x);
        for (n, part) in parts.iter().enumerate() {
            // Same widths as `caps`: the cap is the key plus two, then a space, the label and its gap.
            let (key, label) = part.split_once(' ').unwrap_or((part, ""));
            let (cap, label) = (key.width() as u16 + 2, label.width() as u16 + 1);
            if let Ok(key) = Key::parse(key) {
                self.ui.hit(Rect { x, y, width: cap + label, height: 1 }, Hit::Press(key));
            }
            x += cap + label + if n + 1 == parts.len() { 1 } else { 3 };
        }
        f.render_widget(Line::from(spans).alignment(Alignment::Right), Rect { y, height: 1, ..inner });
    }

    fn form(&self, f: &mut Frame, area: Rect, form: &Form) {
        let t = &self.ui.theme;
        let table = form.fields.iter().any(|x| x.key == "role.0");
        let plain: Vec<(usize, &super::form::Field)> =
            form.fields.iter().enumerate().filter(|(_, x)| !x.hidden && !(table && is_agent_cell(&x.key))).collect();
        let label_width = plain.iter().map(|(_, x)| x.label.width()).max().unwrap_or(0);
        // Wide enough for the longest label and its choices side by side, when the screen allows.
        let choices = plain
            .iter()
            .filter_map(|(_, x)| match &x.kind {
                FieldKind::Choice { options, .. } if options.len() <= 8 => {
                    Some(options.iter().map(|(_, l)| l.width() + 3).sum::<usize>())
                }
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let need = u16::try_from(label_width + choices + 10).unwrap_or(u16::MAX);
        let width = (if table { 112 } else { 76 }).max(need).min(area.width.saturating_sub(4));
        let message_color = if form.error.is_some() { t.red } else { t.muted };
        let message = form.error.clone().or_else(|| form.focused().map(|field| field.hint.clone())).unwrap_or_default();
        let wrap = (width as usize).saturating_sub(4).max(1);
        let message_rows = message.lines().map(|l| l.width().max(1).div_ceil(wrap)).sum::<usize>().clamp(1, 4) as u16;
        let agents = if table {
            (0..).take_while(|i| form.fields.iter().any(|x| x.key == format!("role.{i}"))).count()
        } else {
            0
        };
        let head_rows: u16 = if form.subtitle.is_some() { 2 } else { 0 };
        let table_rows: u16 = if table { agents as u16 + 2 } else { 0 };
        let room = area.height.saturating_sub(message_rows + head_rows + table_rows + 8).max(1);
        // Multi-line fields get a text box and fields a blank line between them; on short
        // screens the gaps go first, then the boxes shrink, down to the compact one-row form.
        let layout = |rows: u16, gap: u16| {
            let heights: Vec<u16> =
                plain.iter().map(|(_, x)| if x.is_multiline() && !is_files(&x.key) { rows } else { 1 }).collect();
            let all = heights.iter().sum::<u16>() + gap * heights.len().saturating_sub(1) as u16;
            (heights, gap, all)
        };
        let (heights, gap, _) = [(TEXT_BOX_ROWS, 1), (3, 1), (2, 1), (3, 0), (2, 0), (1, 1)]
            .into_iter()
            .map(|(rows, gap)| layout(rows, gap))
            .find(|(.., all)| *all <= room)
            .unwrap_or_else(|| layout(1, 0));
        let span = |from: usize, to: usize| heights[from..=to].iter().sum::<u16>() + gap * (to - from) as u16;
        let focus_pos = plain.iter().position(|(i, _)| *i == form.focus).unwrap_or(0);
        // Show the fields around the focus: as many before it as fit, then after it.
        let mut first = focus_pos;
        while first > 0 && span(first - 1, focus_pos) <= room {
            first -= 1;
        }
        let mut last = focus_pos;
        while last + 1 < plain.len() && span(first, last + 1) <= room {
            last += 1;
        }
        let visible = if plain.is_empty() { 1 } else { span(first, last).min(room) };
        let inner = self.popup(f, area, &form.title, width, head_rows + visible + table_rows + message_rows + 5);
        let mut y = inner.y;
        let row_rect = |y: u16| Rect { y, height: 1, ..inner };

        if let Some((name, facts)) = &form.subtitle {
            let line = Line::from(vec![
                Span::styled(fit(name, inner.width as usize / 2), Style::new().fg(t.text).add_modifier(Modifier::BOLD)),
                Span::styled(format!("   {facts}"), Style::new().fg(t.muted)),
            ]);
            f.render_widget(line, row_rect(y));
            y += 2;
        }

        // Label and value rows.
        let value_width = (inner.width as usize).saturating_sub(label_width + 6);
        let mut ry = y;
        for (n, (i, field)) in plain.iter().enumerate().take(last + 1).skip(first) {
            let focused = *i == form.focus;
            let height = heights[n];
            self.ui.hit(Rect { y: ry, height, ..inner }, Hit::Field(*i));
            let mut spans = vec![Span::styled(
                format!(" {:<label_width$}  ", field.label.to_lowercase()),
                Style::new().fg(if focused { t.text } else { t.muted }),
            )];
            // Short choices show every option, the chosen one as a pill.
            let inline = match &field.kind {
                FieldKind::Choice { options, .. } => {
                    options.len() > 1
                        && options.len() <= 8
                        && options.iter().map(|(_, l)| l.width() + 3).sum::<usize>() <= value_width
                }
                FieldKind::Text { .. } => false,
            };
            match &field.kind {
                FieldKind::Choice { options, index } if inline => {
                    let mut x = inner.x + 1 + label_width as u16 + 2;
                    for (n, (_, label)) in options.iter().enumerate() {
                        let style = match (n == *index, focused) {
                            (true, true) => Style::new().bg(t.accent).fg(t.bg).add_modifier(Modifier::BOLD),
                            (true, false) => Style::new().bg(t.selection).fg(t.text).add_modifier(Modifier::BOLD),
                            (false, _) => Style::new().fg(t.muted),
                        };
                        let width = label.width() as u16 + 2;
                        self.ui.hit(Rect { x, width, ..row_rect(ry) }, Hit::Choice(*i, n));
                        x += width + 1;
                        spans.extend(self.pill(format!(" {label} "), style));
                        spans.push(Span::raw(" "));
                    }
                }
                FieldKind::Choice { options, .. } => {
                    let shown = fit(&field.display(), value_width.saturating_sub(4));
                    if focused && options.len() > 1 {
                        spans.push(Span::styled(
                            format!("‹ {shown} ›"),
                            Style::new().fg(t.accent).add_modifier(Modifier::BOLD),
                        ));
                    } else {
                        spans.push(Span::styled(shown, Style::new().fg(t.text)));
                        if options.len() > 1 {
                            spans.push(Span::styled(" ▾", Style::new().fg(t.faint)));
                        }
                    }
                }
                FieldKind::Text { input, .. } if is_files(&field.key) => {
                    spans.extend(self.file_tags(&input.value(), value_width, focused));
                }
                FieldKind::Text { input, multiline: true } => {
                    // A text box under the value column, filled darker like an input well.
                    let x = inner.x + label_width as u16 + 3;
                    let well = Rect { x, y: ry, width: (inner.x + inner.width).saturating_sub(x + 1), height };
                    let (rows, (row, col)) =
                        wrap_text(&input.value(), well.width.saturating_sub(1) as usize, input.cursor());
                    let top = if focused { row.saturating_sub(height as usize - 1) } else { 0 };
                    let lines: Vec<Line> = if rows.iter().all(String::is_empty) && !focused {
                        vec![Line::from(Span::styled("-", Style::new().fg(t.faint)))]
                    } else {
                        rows.into_iter().skip(top).map(Line::from).collect()
                    };
                    let fill = if focused { t.selection } else { t.bg };
                    f.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(t.panel)), row_rect(ry));
                    f.render_widget(Paragraph::new(lines).style(Style::new().bg(fill).fg(t.text)), well);
                    if focused {
                        f.set_cursor_position(Position::new(x + col as u16, ry + (row - top) as u16));
                    }
                    ry += height + gap;
                    continue;
                }
                FieldKind::Text { input, .. } => {
                    let (piece, col) = self.text_window(field, input, focused, value_width);
                    if piece.is_empty() && !focused {
                        spans.push(Span::styled("-", Style::new().fg(t.faint)));
                    } else {
                        spans.push(Span::styled(piece, Style::new().fg(t.text)));
                    }
                    if focused {
                        f.set_cursor_position(Position::new(inner.x + (label_width + 3 + col) as u16, ry));
                    }
                }
            }
            let bg = if focused { t.selection } else { t.panel };
            f.render_widget(Paragraph::new(Line::from(spans)).style(Style::new().bg(bg)), row_rect(ry));
            if focused {
                self.round_ends(f, row_rect(ry), bg, t.panel);
            }
            ry += height + gap;
        }
        y += visible;

        // Agents as one table: role, side, model and the session name that follows.
        if table {
            y += 1;
            // The files column shows only while attaching is on.
            let files = form.fields.iter().any(|x| x.key == "files.0" && !x.hidden);
            let sided = form.fields.iter().any(|x| x.key == "side.0" && !x.hidden);
            let mut columns: Vec<(&str, u16, &str)> = vec![
                ("role", 12, "ROLE"),
                ("side", 6, "SIDE"),
                ("runner", 12, "RUNNER"),
                ("model", 12, "MODEL"),
                ("prompt", 14, "PROMPT"),
                ("extra", 18, "EXTRA PROMPT"),
            ];
            if files {
                columns.push(("files", 18, "FILES"));
            }
            if !sided {
                columns.retain(|c| c.0 != "side");
            }
            let cols: Vec<u16> = std::iter::once(4u16).chain(columns.iter().map(|c| c.1)).collect();
            let titles: String = std::iter::once(("", 4u16, "#"))
                .chain(columns.iter().copied())
                .map(|(_, w, title)| format!("{title:<w$}", w = w as usize))
                .collect();
            let head = Line::from(Span::styled(
                format!(" {titles}SESSION NAME"),
                Style::new().fg(t.faint).add_modifier(Modifier::BOLD),
            ));
            f.render_widget(head, row_rect(y));
            y += 1;
            let branch = form.branch.clone().unwrap_or_default();
            for n in 0..agents {
                let ry = y + n as u16;
                let mut x = inner.x + 1;
                let current = form.focused().map(|x| x.key.clone()).unwrap_or_default();
                f.render_widget(
                    Span::styled(format!("{}", n + 1), Style::new().fg(t.muted)),
                    Rect { x, width: cols[0], ..row_rect(ry) },
                );
                x += cols[0];
                for (k, key) in columns.iter().map(|c| c.0).enumerate() {
                    let id = format!("{key}.{n}");
                    let Some(index) = form.fields.iter().position(|x| x.key == id) else { continue };
                    let field = &form.fields[index];
                    let focused = current == id;
                    let w = cols[k + 1] - 1;
                    let cell = Rect { x, width: w, ..row_rect(ry) };
                    self.ui.hit(cell, Hit::Field(index));
                    let style = Style::new().fg(t.text).bg(if focused { t.selection } else { t.panel });
                    match &field.kind {
                        FieldKind::Choice { options, .. } => {
                            // Always marked: a select with one option today gets more from the config view.
                            let mark = " ▾";
                            let text = if focused && options.len() > 1 {
                                format!("‹ {} ›", field.display())
                            } else {
                                format!("{}{mark}", field.display())
                            };
                            f.render_widget(
                                Paragraph::new(format!(" {}", fit(&text, w as usize - 1))).style(style),
                                cell,
                            );
                        }
                        FieldKind::Text { input, .. } if key == "files" => {
                            let mut tags = vec![Span::raw(" ")];
                            tags.extend(self.file_tags(&input.value(), w as usize - 1, focused));
                            f.render_widget(Paragraph::new(Line::from(tags)).style(style), cell);
                        }
                        FieldKind::Text { input, .. } => {
                            let (piece, col) = self.text_window(field, input, focused, w as usize - 2);
                            if piece.is_empty() && !focused && matches!(key, "model" | "extra" | "files") {
                                let shown = if key == "model" { " default" } else { " -" };
                                let hint = Span::styled(shown, Style::new().fg(t.faint).bg(t.panel));
                                f.render_widget(Paragraph::new(Line::from(hint)).style(style), cell);
                            } else {
                                f.render_widget(Paragraph::new(format!(" {piece}")).style(style), cell);
                            }
                            if focused {
                                f.set_cursor_position(Position::new(x + 1 + col as u16, ry));
                            }
                        }
                    }
                    x += cols[k + 1];
                }
                let role = form.get(&format!("role.{n}"));
                let side = form.get(&format!("side.{n}")).parse().ok().filter(|_| sided);
                let name = crate::domain::SessionName::new(&role, &branch, side, 1).map_or(role, |s| s.to_string());
                let room = (inner.x + inner.width).saturating_sub(x) as usize;
                f.render_widget(
                    Span::styled(fit(&name, room), Style::new().fg(t.cyan)),
                    Rect { x, width: room as u16, ..row_rect(ry) },
                );
            }
            y += agents as u16;
        }

        let below = Rect { y: y + 1, height: message_rows.min(inner.height.saturating_sub(y - inner.y + 2)), ..inner };
        f.render_widget(
            Paragraph::new(format!(" {message}")).wrap(Wrap { trim: true }).style(Style::new().fg(message_color)),
            below,
        );

        // Bottom line: the primary button on the left, key caps on the right.
        let last = inner.y + inner.height.saturating_sub(1);
        if let Some(label) = &form.button {
            let btn = self.pill(format!(" {label} "), Style::new().bg(t.accent).fg(t.bg).add_modifier(Modifier::BOLD));
            let width = btn.iter().map(|s| s.content.width() as u16).sum();
            if let Ok(save) = Key::parse("ctrl-s") {
                self.ui.hit(Rect { x: inner.x + 1, y: last, width, height: 1 }, Hit::Press(save));
            }
            let mut line = vec![Span::raw(" ")];
            line.extend(btn);
            f.render_widget(Line::from(line), Rect { y: last, height: 1, ..inner });
        }
        self.keys_line(f, inner, &form.footer);
    }

    /// The visible slice of a text field and the cursor column inside it.
    fn text_window(
        &self,
        field: &super::form::Field,
        input: &super::form::TextInput,
        focused: bool,
        width: usize,
    ) -> (String, usize) {
        let shown = field.display();
        let chars: Vec<char> = shown.chars().collect();
        let cursor = if focused {
            input.value().chars().take(input.cursor()).collect::<String>().replace('\n', " ⏎ ").chars().count()
        } else {
            0
        };
        let start = cursor.saturating_sub(width.saturating_sub(1));
        let piece = fit(&chars.iter().skip(start).collect::<String>(), width);
        let before: String = chars.iter().skip(start).take(cursor - start).collect();
        (piece, before.width())
    }

    fn picker(&self, f: &mut Frame, area: Rect, p: &Picker) {
        if p.purpose == PickPurpose::Leader {
            return self.leader_menu(f, area, p);
        }
        let t = &self.ui.theme;
        let items = p.visible();
        let extra = if p.filter.is_some() { 2 } else { 0 };
        let label_width = items.iter().map(|i| i.label.width() + 2).max().unwrap_or(10);
        let detail_width = items.iter().map(|i| i.detail.width()).max().unwrap_or(0);
        let width =
            ((label_width + detail_width + 10).max(p.title.width() + 6).max(if p.marks.is_some() { 48 } else { 36 })
                as u16)
                .min(area.width.saturating_sub(4));
        let rows = (p.items.len() as u16).min(area.height.saturating_sub(8)).max(1);
        let inner = self.popup(f, area, &p.title, width, rows + extra + 3);
        let mut y = inner.y;
        if let Some(filter) = &p.filter {
            let line = Line::from(vec![
                Span::styled(format!("{} ", self.icon("search")), Style::new().fg(t.accent)),
                Span::raw(filter.value()),
            ]);
            f.render_widget(line, Rect { y, height: 1, ..inner });
            let prefix = self.icon("search").width() + 1;
            let typed: String = filter.value().chars().take(filter.cursor()).collect();
            f.set_cursor_position(Position::new(inner.x + (prefix + typed.width()) as u16, y));
            y += 2;
        }
        let offset = p.selected.saturating_sub(rows as usize - 1);
        for (row, item) in items.iter().skip(offset).take(rows as usize).enumerate() {
            let selected = row + offset == p.selected;
            let style = if selected { Style::new().bg(t.selection).add_modifier(Modifier::BOLD) } else { Style::new() };
            let marker = if selected { self.icon("selected") } else { " " };
            let room = (inner.width as usize).saturating_sub(3);
            let label = match &p.marks {
                Some(m) if m.contains(&item.value) => format!("● {}", item.label),
                Some(_) => format!("○ {}", item.label),
                None => item.label.clone(),
            };
            let label = fit(&label, room);
            let gap = room.saturating_sub(label.width() + item.detail.width()).max(1);
            let line = Line::from(vec![
                Span::styled(format!("{marker} "), Style::new().fg(t.accent)),
                Span::styled(label, Style::new().fg(t.text)),
                Span::raw(" ".repeat(gap)),
                Span::styled(fit(&item.detail, room.saturating_sub(gap)), Style::new().fg(t.faint)),
            ]);
            let rect = Rect { y: y + row as u16, height: 1, ..inner };
            self.ui.hit(rect, Hit::Item(row + offset));
            f.render_widget(Paragraph::new(line).style(style), rect);
        }
        if items.is_empty() {
            f.render_widget(
                Span::styled("  nothing matches", Style::new().fg(t.faint)),
                Rect { y, height: 1, ..inner },
            );
        }
        let mark = self.ui.keymap.hint(Action::ToggleCriterion);
        let keys = if p.marks.is_some() {
            let go = if p.purpose == PickPurpose::TranscriptFilter { "apply" } else { "open" };
            format!("{mark} mark · enter {go} · esc cancel")
        } else {
            "enter choose · esc cancel".into()
        };
        self.keys_line(f, inner, &keys);
    }

    /// The leader menu: actions in their groups, each a key cap, a name and
    /// faded help, with an accent bar on the selected one.
    fn leader_menu(&self, f: &mut Frame, area: Rect, p: &Picker) {
        let t = &self.ui.theme;
        let items = p.visible();
        // A heading before each group, a blank line between groups.
        enum Row {
            Gap,
            Head(&'static str),
            Item(usize),
        }
        let mut lines = Vec::new();
        let mut group = "";
        for (i, item) in items.iter().enumerate() {
            let g = Action::from_name(&item.value).map_or("", |a| self.ui.menu_group(a).1);
            if g != group {
                if !group.is_empty() {
                    lines.push(Row::Gap);
                }
                lines.push(Row::Head(g));
                group = g;
            }
            lines.push(Row::Item(i));
        }
        let key_w = items.iter().map(|i| i.label.width()).max().unwrap_or(1).max(3);
        let name_w = items
            .iter()
            .map(|i| Action::from_name(&i.value).map_or(String::new(), |a| self.ui.menu_label(a)).width())
            .max()
            .unwrap_or(0);
        let width = 84.min(area.width.saturating_sub(4));
        let rows = (lines.len() as u16).min(area.height.saturating_sub(8)).max(1);
        // One blank row above and below the list, then the keys line.
        let inner = self.popup(f, area, &format!("{} {}", self.icon("logo"), p.title), width, rows + 5);
        let at = lines.iter().position(|r| matches!(r, Row::Item(i) if *i == p.selected)).unwrap_or(0);
        // Keep the selected row in view, with its heading when it fits.
        let offset = at.saturating_sub(rows as usize - 1);
        for (n, line) in lines.iter().skip(offset).take(rows as usize).enumerate() {
            let rect = Rect { y: inner.y + 1 + n as u16, height: 1, ..inner };
            let line = match line {
                Row::Gap => continue,
                Row::Head(g) => {
                    let head = format!("  {} ", g.to_uppercase());
                    let rule = "─".repeat((rect.width as usize).saturating_sub(head.width() + 1));
                    Line::from(vec![
                        Span::styled(head, Style::new().fg(t.accent).add_modifier(Modifier::BOLD)),
                        Span::styled(rule, Style::new().fg(t.border)),
                    ])
                }
                Row::Item(i) => {
                    let (item, selected) = (items[*i], *i == p.selected);
                    let cap = if selected {
                        Style::new().bg(t.accent).fg(t.panel).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().bg(t.selection).fg(t.accent).add_modifier(Modifier::BOLD)
                    };
                    let name = Action::from_name(&item.value).map_or(String::new(), |a| self.ui.menu_label(a));
                    let help = if item.value.starts_with("view-") && item.detail == name {
                        format!("Go to the {} view", name.to_lowercase())
                    } else {
                        item.detail.clone()
                    };
                    let used = 2 + key_w + 2 + 2 + name_w + 2;
                    let mut spans = vec![Span::styled(if selected { "▌ " } else { "  " }, Style::new().fg(t.accent))];
                    // The cap hugs its key; the column is padded outside it so caps line up on the right.
                    spans.push(Span::raw(" ".repeat(key_w - item.label.width())));
                    spans.extend(self.pill(format!(" {} ", item.label), cap));
                    let name_style = if selected {
                        Style::new().fg(t.text).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(t.text)
                    };
                    spans.push(Span::styled(format!("  {name:<name_w$}  "), name_style));
                    spans.push(Span::styled(
                        fit(&help, (rect.width as usize).saturating_sub(used)),
                        Style::new().fg(t.faint).add_modifier(Modifier::ITALIC),
                    ));
                    self.ui.hit(rect, Hit::Item(*i));
                    let bg = if selected { Style::new().bg(t.selection) } else { Style::new() };
                    Line::from(spans).style(bg)
                }
            };
            f.render_widget(Paragraph::new(line), rect);
        }
        if items.is_empty() {
            let rect = Rect { y: inner.y + 1, height: 1, ..inner };
            f.render_widget(Span::styled("  nothing to do here", Style::new().fg(t.faint)), rect);
        }
        self.keys_line(f, inner, "h/l group · j/k move · enter run · esc close");
    }

    fn confirm(&self, f: &mut Frame, area: Rect, c: &Confirm) {
        let t = &self.ui.theme;
        let width = 64.min(area.width.saturating_sub(4));
        let mut lines: Vec<Line> = c.lines.iter().map(|l| Line::from(fit(l, width as usize - 4))).collect();
        if let ConfirmPurpose::Approve(id) = &c.purpose {
            let branch = self.ui.task(*id).map(|t| t.branch.clone()).unwrap_or_default();
            lines.push(Line::default());
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{} ", self.icon(if c.merge { "checked" } else { "unchecked" })),
                    Style::new().fg(if c.merge { t.green } else { t.faint }),
                ),
                Span::raw(fit(&format!("also merge {branch} locally"), width as usize - 14)),
                Span::styled("  (m)", Style::new().fg(t.accent)),
            ]));
            lines.push(Line::from(Span::styled("  Nothing is ever pushed.", Style::new().fg(t.faint))));
        }
        let inner = self.popup(f, area, &c.title, width, lines.len() as u16 + 4);
        f.render_widget(Paragraph::new(lines), inner);
        let keys = if matches!(c.purpose, ConfirmPurpose::Reuse(_)) {
            "y/enter use it · n new branch · esc cancel"
        } else {
            "y yes · n no"
        };
        self.keys_line(f, inner, keys);
    }

    fn text(&self, f: &mut Frame, area: Rect, view: &TextView) {
        let longest = view.lines.iter().map(|l| l.width()).max().unwrap_or(20);
        let width = ((longest + 6).max(44) as u16).min(area.width.saturating_sub(4));
        let wrap = width.saturating_sub(4).max(1) as usize;
        let wrapped: usize = view.lines.iter().map(|l| l.width().max(1).div_ceil(wrap)).sum();
        let height = (wrapped as u16 + 4).min(area.height.saturating_sub(2));
        let inner = self.popup(f, area, &view.title, width, height);
        let body = Rect { height: inner.height.saturating_sub(2), ..inner };
        let lines =
            view.lines.iter().map(|l| if view.diff { self.diff_line(l, false) } else { self.help_line(l) }).collect();
        let at = self.scrolled(f, body, lines, view.scroll, false);
        let down = self.ui.keymap.hint(Action::Down);
        let up = self.ui.keymap.hint(Action::Up);
        self.keys_line(f, inner, &format!("{down}/{up} scroll · esc close"));
        if let Some(at) = at {
            let y = inner.y + inner.height.saturating_sub(1);
            f.render_widget(Span::styled(at, Style::new().fg(self.ui.theme.faint)), Rect { y, height: 1, ..inner });
        }
    }

    /// A watched conversation: each kind of entry in its own style, the
    /// cursor's row highlighted, search matches marked.
    /// The watch view: conversations side by side, the focused one
    /// highlighted, boxed in a window or on the whole screen, its keys below.
    fn watch(&self, f: &mut Frame, area: Rect, focused: &Transcript) {
        let ui = self.ui;
        let mut panes: Vec<(&Transcript, bool)> = ui.panes.iter().map(|p| (p, false)).collect();
        panes.insert(ui.watch_focus.min(panes.len()), (focused, true));
        if ui.watch_zoom {
            panes.retain(|(_, on)| *on);
        }
        let (rects, keys) = self.pane_frame(f, area, panes.len());
        let first = if ui.watch_zoom { ui.watch_focus } else { 0 };
        for (n, ((tr, on), rect)) in panes.iter().zip(rects).enumerate() {
            ui.hit(rect, Hit::Pane(first + n));
            self.transcript(f, rect, tr, *on);
        }
        let k = |a: Action| ui.keymap.hint(a);
        // Line moves go without saying; the rest are what this view adds.
        let mut line = format!(
            "{}/{} turn · {} {} · {} details · {} outline · {} search · {} filter",
            k(Action::Left),
            k(Action::Right),
            k(Action::ToggleLive),
            if focused.live { "pause" } else { "live" },
            k(Action::ToggleDetails),
            k(Action::Tree),
            k(Action::Search),
            k(Action::Filter)
        );
        if !focused.query.is_empty() {
            line.push_str(" · n/N match");
        }
        if !ui.panes.is_empty() {
            let zoom = if ui.watch_zoom { "all" } else { "zoom" };
            line.push_str(&format!(" · {} pane · {} {zoom}", k(Action::NextTab), k(Action::ZoomPane)));
        }
        let full = if ui.watch_full { "boxed" } else { "fullscreen" };
        let close = if ui.from_live.is_empty() {
            "esc close".to_string()
        } else {
            format!("{} terminals", k(Action::WatchAgent))
        };
        line.push_str(&format!(" · {} {full} · {} menu · {close}", k(Action::Fullscreen), k(Action::Leader)));
        self.keys_line(f, keys, &line);
    }

    /// The frame both the watch view and live terminals sit in: boxed in a
    /// window or the whole screen, `n` panes two to a row, a keys row below.
    fn pane_frame(&self, f: &mut Frame, area: Rect, n: usize) -> (Vec<Rect>, Rect) {
        let ui = self.ui;
        let outer = if ui.watch_full {
            area
        } else {
            let most = if n > 1 { area.width } else { 150 };
            centered(area, area.width.saturating_sub(4).clamp(20, most), area.height.saturating_sub(2))
        };
        ui.hit(outer, Hit::Dialog);
        f.render_widget(Clear, outer);
        f.render_widget(Block::new().style(Style::new().bg(ui.theme.panel).fg(ui.theme.text)), outer);
        let [body, keys] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(outer);
        (pane_grid(body, n), keys)
    }

    /// Running agents' terminals as tmux last showed them, the focused one
    /// with its cursor; the view's keys are alt and a watch key.
    fn live(&self, f: &mut Frame, area: Rect, live: &Live) {
        let ui = self.ui;
        let t = &ui.theme;
        let mut terms: Vec<(usize, &Term)> = live.terms.iter().enumerate().collect();
        if ui.watch_zoom {
            terms.retain(|(n, _)| *n == live.focus);
        }
        let (rects, keys) = self.pane_frame(f, area, terms.len());
        for ((n, term), rect) in terms.into_iter().zip(rects) {
            ui.hit(rect, Hit::Pane(n));
            let focused = n == live.focus;
            let note = if term.gone { "ended" } else { "live terminal" };
            let block =
                self.panel(&format!("{} · {note}", term.name), focused).style(Style::new().bg(t.panel).fg(t.text));
            let inner = block.inner(rect);
            f.render_widget(block, rect);
            term.size.set((inner.width, inner.height));
            let lines: Vec<Line<'static>> =
                term.lines.iter().take(inner.height as usize).map(|l| ansi::line(l)).collect();
            f.render_widget(Paragraph::new(lines), inner);
            if let Some((x, y)) = term.cursor.filter(|_| focused && ui.dialog.is_none()) {
                if x < inner.width && y < inner.height {
                    f.set_cursor_position(Position::new(inner.x + x, inner.y + y));
                }
            }
        }
        let k = |a: Action| format!("alt-{}", ui.keymap.hint(a));
        let mut line = String::new();
        if live.terms.len() > 1 {
            let zoom = if ui.watch_zoom { "all" } else { "zoom" };
            line.push_str(&format!("{} pane · {} {zoom} · ", k(Action::NextTab), k(Action::ZoomPane)));
        }
        // Shells have no conversation, so watch mode is offered only beside an agent.
        if live.terms.iter().any(|t| !t.is_shell()) {
            line.push_str(&format!("{} watch · ", k(Action::WatchAgent)));
        }
        let full = if ui.watch_full { "boxed" } else { "fullscreen" };
        line.push_str(&format!(
            "{} {full} · {} menu · {} real tmux · ctrl-q detach",
            k(Action::Fullscreen),
            k(Action::Leader),
            k(Action::Attach)
        ));
        self.keys_line(f, keys, &line);
    }

    /// One conversation in its pane: each kind of entry in its own style,
    /// the cursor's row highlighted in the focused pane, matches marked.
    fn transcript(&self, f: &mut Frame, rect: Rect, tr: &Transcript, focused: bool) {
        let t = &self.ui.theme;
        let mut notes = Vec::new();
        if tr.live {
            notes.push("● live".to_string());
        }
        if tr.details() {
            notes.push("details".to_string());
        }
        // The details have their own note; hiding anything else is the filter.
        let details = crate::tui::transcript::DETAILS;
        if tr.only_matches || tr.hidden.iter().any(|k| !details.contains(k)) {
            notes.push("filtered".to_string());
        }
        if !tr.query.is_empty() {
            notes.push(format!("/{}", tr.query));
        }
        notes.insert(0, "read-only".to_string());
        let title = format!("{} · {}", tr.agent, notes.join(" · "));
        let block = self.panel(&title, focused).style(Style::new().bg(t.panel).fg(t.text));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let body = Rect { height: inner.height.saturating_sub(1), ..inner };
        let rows = tr.rows();
        let w = body.width as usize;
        let h = body.height as usize;
        if focused {
            self.ui.page.set(h);
        }
        // Only the rows on screen are wrapped and styled, however long the conversation.
        let ascii = self.ui.icons.set == IconSet::Ascii;
        let hit = Style::new().bg(t.yellow).fg(t.bg);
        // A prompt sits in a faded box of the accent colour, padded, its corners rounded by half blocks.
        let tint = blend(t.accent, t.panel, 0.16);
        let code_bg = Style::new().bg(t.bg);
        let render = |n: usize| -> Vec<Line<'static>> {
            let r = &rows[n];
            let (lead, more, style) = self.said_style(r);
            let prompt = r.kind == Kind::Prompt && r.part != Part::Gap;
            let pad = if prompt { 2 } else { 0 };
            let lead_w: usize = lead.iter().map(|s| s.content.width()).sum();
            let room = w.saturating_sub(lead_w + 2 * pad).max(8);
            let text = if r.kind == Kind::Tool { r.text.split_once(' ').map_or("", |(_, rest)| rest) } else { &r.text };
            let markdown =
                matches!(r.kind, Kind::Prompt | Kind::Text | Kind::Summary) && matches!(r.part, Part::Body(_));
            let pieces: Vec<Vec<Span<'static>>> = if r.code {
                // A fence shows its language; the code keeps its spaces on a darker ground.
                let line = match text.trim_start().strip_prefix("```") {
                    Some(lang) => vec![Span::styled(format!(" {}", lang.trim()), code_bg.fg(t.faint))],
                    None => vec![Span::styled(format!(" {}", text.replace('\t', "    ")), code_bg.fg(t.text))],
                };
                markdown::wrap(line, room, true)
                    .into_iter()
                    .map(|mut l| {
                        let used: usize = l.iter().map(|s| s.content.width()).sum();
                        l.push(Span::styled(" ".repeat(room.saturating_sub(used)), code_bg));
                        l
                    })
                    .collect()
            } else if markdown && text.trim_start().starts_with('|') {
                vec![table_row(&rows, n, room, t, ascii)]
            } else if markdown && !text.trim().is_empty() {
                markdown::render(text, t, room, ascii).into_iter().map(|l| l.spans).collect()
            } else {
                word_wrap(text, room).into_iter().map(|p| vec![Span::styled(p, style)]).collect()
            };
            let cursor = n == tr.cursor && focused;
            let ground = if cursor {
                Some(t.selection)
            } else if prompt {
                Some(tint)
            } else {
                None
            };
            let edge = |l: char, mid: char, r: char| {
                let line = if ascii {
                    " ".repeat(w)
                } else {
                    format!("{l}{}{r}", mid.to_string().repeat(w.saturating_sub(2)))
                };
                Line::from(Span::styled(line, if ascii { Style::new().bg(tint) } else { Style::new().fg(tint) }))
            };
            let mut out = Vec::new();
            if prompt && r.part == Part::Head {
                out.push(edge('▗', '▄', '▖'));
            }
            for (k, piece) in pieces.into_iter().enumerate() {
                let mut spans = vec![Span::raw(" ".repeat(pad))];
                spans.extend(if k == 0 { lead.clone() } else { vec![Span::styled(more.clone(), lead[0].style)] });
                spans.extend(mark_spans(piece, &tr.query, hit));
                if let Some(bg) = ground {
                    let used: usize = spans.iter().map(|s| s.content.width()).sum();
                    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
                    // Code and inline code keep their own ground; the rest takes the row's.
                    spans = spans
                        .into_iter()
                        .map(|s| {
                            let st = if cursor || s.style.bg.is_none() { s.style.bg(bg) } else { s.style };
                            s.style(st)
                        })
                        .collect();
                }
                out.push(Line::from(spans));
            }
            if prompt && rows.get(n + 1).is_none_or(|x| x.entry != r.entry) {
                out.push(edge('▝', '▀', '▘'));
            }
            out
        };
        let height = |n: usize| render(n).len();
        // `top` is the first row drawn: scroll only as far as it takes to keep the cursor in view.
        let cursor = tr.cursor.min(rows.len().saturating_sub(1));
        let mut top = tr.top.get().min(cursor);
        let (mut start, mut used) = (cursor, if rows.is_empty() { 0 } else { height(cursor) });
        while start > top && used + height(start - 1) <= h {
            start -= 1;
            used += height(start);
        }
        if start > top {
            top = start;
        }
        // Near the end, earlier rows fill the screen rather than blank space.
        let mut below: usize = 0;
        let mut n = top;
        while n < rows.len() && below < h {
            below += height(n);
            n += 1;
        }
        while top > 0 && below + height(top - 1) <= h {
            top -= 1;
            below += height(top);
        }
        tr.top.set(top);
        let mut shown: Vec<Line<'static>> = Vec::new();
        for n in top..rows.len() {
            if shown.len() >= h {
                break;
            }
            shown.extend(render(n));
        }
        shown.truncate(h);
        f.render_widget(Paragraph::new(shown), body);
        let y = inner.y + inner.height.saturating_sub(1);
        let at = format!("{}/{}", (tr.cursor + 1).min(rows.len()), rows.len());
        f.render_widget(Span::styled(at, Style::new().fg(t.faint)), Rect { y, height: 1, ..inner });
    }

    /// A conversation row's lead on its first screen line, the indent of
    /// its wrapped lines, and the style of its text.
    fn said_style(&self, r: &Said) -> (Vec<Span<'static>>, String, Style) {
        let t = &self.ui.theme;
        let fg = |c: Color| Style::new().fg(c);
        let bar = |c: Color| vec![Span::styled("▍ ", fg(c))];
        match (r.kind, r.part) {
            (_, Part::Gap) => (vec![Span::raw("")], String::new(), Style::new()),
            (Kind::Prompt, Part::Head) => {
                (vec![Span::styled("❯ ", fg(t.accent))], "  ".into(), fg(t.accent).add_modifier(Modifier::BOLD))
            }
            (Kind::Prompt, _) => (vec![Span::raw("")], String::new(), fg(t.text)),
            (Kind::Summary, Part::Head) => (bar(t.green), "▍ ".into(), fg(t.green).add_modifier(Modifier::BOLD)),
            (Kind::Summary, _) => (bar(t.green), "▍ ".into(), fg(t.text)),
            (Kind::Text, Part::Body(true)) => (vec![Span::styled("● ", fg(t.blue))], "  ".into(), fg(t.text)),
            (Kind::Text, _) => (vec![Span::raw("  ")], "  ".into(), fg(t.text)),
            (Kind::Thinking, Part::Head) => {
                (vec![Span::styled("  ✻ ", fg(t.magenta))], "    ".into(), fg(t.magenta).add_modifier(Modifier::ITALIC))
            }
            (Kind::Thinking, _) => {
                (vec![Span::styled("  │ ", fg(t.faint))], "  │ ".into(), fg(t.muted).add_modifier(Modifier::ITALIC))
            }
            (Kind::Tool, _) => {
                let name = r.text.split(' ').next().unwrap_or_default().to_string();
                let lead = vec![
                    Span::styled("  ▸ ", fg(t.yellow)),
                    Span::styled(format!("{name} "), fg(t.cyan).add_modifier(Modifier::BOLD)),
                ];
                (lead, "    ".into(), fg(t.muted))
            }
            (Kind::Output, Part::Body(true)) => {
                (vec![Span::styled("    ⎿ ", fg(t.faint))], "      ".into(), fg(t.muted))
            }
            (Kind::Output, _) => (vec![Span::styled("      ", fg(t.faint))], "      ".into(), fg(t.muted)),
        }
    }

    /// Help and message text: unindented lines are headings.
    fn help_line(&self, line: &str) -> Line<'static> {
        let t = &self.ui.theme;
        if !line.starts_with(' ') && !line.is_empty() && line.width() < 20 {
            Line::from(Span::styled(line.to_string(), Style::new().fg(t.accent).add_modifier(Modifier::BOLD)))
        } else if let Some((keys, what)) = line.strip_prefix("  ").and_then(|l| l.split_at_checked(19)) {
            Line::from(vec![Span::styled(format!("  {keys}"), Style::new().fg(t.yellow)), Span::raw(what.to_string())])
        } else {
            Line::from(line.to_string())
        }
    }
}

/// Where `n` panes go: two to a row, rows stacked, so the third sits below
/// the first and the fourth below the second. One pane takes the whole width.
fn pane_grid(area: Rect, n: usize) -> Vec<Rect> {
    let cols = n.min(2);
    let rows = Layout::vertical(vec![Constraint::Fill(1); n.div_ceil(2).max(1)]).split(area);
    rows.iter()
        .flat_map(|r| Layout::horizontal(vec![Constraint::Fill(1); cols.max(1)]).split(*r).to_vec())
        .take(n)
        .collect()
}

/// Text broken at spaces into lines `width` cells wide; a longer word is cut.
fn word_wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in text.split_inclusive(' ') {
        let last = out.last_mut().expect("never empty");
        if last.width() + word.trim_end().width() > width && !last.is_empty() {
            out.push(String::new());
        }
        for c in word.chars() {
            let last = out.last_mut().expect("never empty");
            if last.width() + c.width().unwrap_or(0) > width && c != ' ' {
                out.push(String::new());
            }
            out.last_mut().expect("never empty").push(c);
        }
    }
    out
}

/// One row of a Markdown table in a conversation, its columns as wide as
/// the widest cell of the table around it; the header is bold and the
/// `|---|` line a rule.
fn table_row(rows: &[Said], n: usize, room: usize, t: &crate::config::theme::Theme, ascii: bool) -> Vec<Span<'static>> {
    let is_table = |r: &Said| !r.code && r.entry == rows[n].entry && r.text.trim_start().starts_with('|');
    let cells = |r: &Said| -> Vec<String> {
        let inner = r.text.trim().trim_start_matches('|').trim_end_matches('|');
        inner.split('|').map(|c| c.trim().to_string()).collect()
    };
    let rule = |r: &Said| cells(r).iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':')));
    let start = (0..=n).rev().take_while(|&i| is_table(&rows[i])).last().unwrap_or(n);
    let end = (n..rows.len()).take_while(|&i| is_table(&rows[i])).last().unwrap_or(n);
    let mut widths: Vec<usize> = Vec::new();
    for r in rows[start..=end].iter().filter(|r| !rule(r)) {
        for (i, c) in cells(r).iter().enumerate() {
            if widths.len() <= i {
                widths.push(0);
            }
            widths[i] = widths[i].max(c.width());
        }
    }
    let faint = Style::new().fg(t.faint);
    let (bar, cross, dash) = if ascii { (" | ", "-+-", "-") } else { (" │ ", "─┼─", "─") };
    let mut spans = Vec::new();
    if rule(&rows[n]) {
        let line = widths.iter().map(|w| dash.repeat(*w)).collect::<Vec<_>>().join(cross);
        spans.push(Span::styled(fit(&line, room), faint));
        return spans;
    }
    let header = rows.get(n + 1).is_some_and(|r| is_table(r) && rule(r));
    let style = if header { Style::new().fg(t.text).add_modifier(Modifier::BOLD) } else { Style::new().fg(t.text) };
    let mut used = 0;
    for (i, c) in cells(&rows[n]).iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(bar, faint));
            used += 3;
        }
        let w = widths.get(i).copied().unwrap_or(0);
        let cell = fit(&format!("{c:<w$}"), room.saturating_sub(used));
        used += cell.width();
        spans.push(Span::styled(cell, style));
    }
    spans
}

/// The screen behind a popup pushed back by `ui.backdrop_effect`, toward
/// `ui.backdrop_color` at `ui.backdrop_opacity`.
fn backdrop(buf: &mut ratatui::buffer::Buffer, ui: &Ui) {
    let (t, cfg) = (&ui.theme, &ui.app.cfg.ui);
    let tint = crate::config::theme::parse_color(&cfg.backdrop_color).unwrap_or(Color::Rgb(0, 0, 0));
    let cover = f32::from(cfg.backdrop_opacity.min(100)) / 100.0;
    // Terminal default colours cannot be mixed; the theme's stand in for them.
    let rgb = |c: Color, or: Color| if matches!(c, Color::Rgb(..)) { c } else { or };
    for cell in buf.content.iter_mut() {
        let (fg, bg) = (rgb(cell.fg, t.text), rgb(cell.bg, t.bg));
        (cell.fg, cell.bg) = match cfg.backdrop_effect.as_str() {
            "fade" => (blend(t.faint, fg, cover), bg),
            "frost" => {
                let bg = blend(tint, bg, cover);
                (blend(fg, bg, 0.22), bg)
            }
            _ => (blend(tint, fg, cover), blend(tint, bg, cover)),
        };
        cell.modifier = Modifier::empty();
    }
}

/// `a` faded into `b`: `amount` of `a`, the rest `b`. Colours that are not
/// RGB cannot be mixed and give `b`.
fn blend(a: Color, b: Color, amount: f32) -> Color {
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let mix = |x: u8, y: u8| (x as f32 * amount + y as f32 * (1.0 - amount)).round() as u8;
            Color::Rgb(mix(r1, r2), mix(g1, g2), mix(b1, b2))
        }
        _ => b,
    }
}

/// Styled spans with every match of `query` marked in `hit`, each span keeping its own style elsewhere.
fn mark_spans(spans: Vec<Span<'static>>, query: &str, hit: Style) -> Vec<Span<'static>> {
    if query.is_empty() {
        return spans;
    }
    spans.into_iter().flat_map(|s| mark(&s.content, s.style, query, hit)).collect()
}

/// Text as spans with every case-insensitive match of `query` in `hit`.
fn mark(text: &str, style: Style, query: &str, hit: Style) -> Vec<Span<'static>> {
    let lower = text.to_lowercase();
    // Lowercasing can change byte offsets outside ASCII; such text is left unmarked.
    if query.is_empty() || lower.len() != text.len() {
        return vec![Span::styled(text.to_string(), style)];
    }
    let needle = query.to_lowercase();
    let mut spans = Vec::new();
    let mut at = 0;
    while let Some(found) = lower[at..].find(&needle).map(|i| i + at) {
        if !text.is_char_boundary(found) || !text.is_char_boundary(found + needle.len()) {
            break;
        }
        spans.push(Span::styled(text[at..found].to_string(), style));
        spans.push(Span::styled(text[found..found + needle.len()].to_string(), hit));
        at = found + needle.len();
    }
    spans.push(Span::styled(text[at..].to_string(), style));
    spans
}

/// A horizontal bar `frac` of `width` cells long, in eighths of a cell.
fn bar(frac: f64, width: usize) -> String {
    let eighths = (frac.clamp(0.0, 1.0) * (width * 8) as f64).round() as usize;
    let mut s = "█".repeat(eighths / 8);
    if !eighths.is_multiple_of(8) {
        s.push(['▏', '▎', '▍', '▌', '▋', '▊', '▉'][eighths % 8 - 1]);
    }
    format!("{s:<width$}")
}

#[cfg(test)]
mod wrap_tests {
    use super::wrap_text;

    #[test]
    fn wraps_at_newlines_and_width_and_tracks_the_cursor() {
        let (rows, at) = wrap_text("abcdef\ngh", 4, 5);
        assert_eq!(rows, ["abcd", "ef", "gh"]);
        assert_eq!(at, (1, 1));
        assert_eq!(wrap_text("abcdef\ngh", 4, 9).1, (2, 2), "at the end, on the last row");
        assert_eq!(wrap_text("abcd", 4, 4).1, (0, 4), "at the end of a full row");
        assert_eq!(wrap_text("ab\n", 4, 3), (vec!["ab".to_string(), String::new()], (1, 0)));
        assert_eq!(wrap_text("", 0, 0), (vec![String::new()], (0, 0)));
        assert_eq!(wrap_text("日本語", 4, 2).0, ["日本", "語"], "wide characters count double");
    }

    #[test]
    fn panes_sit_two_to_a_row() {
        use ratatui::layout::Rect;
        let area = Rect::new(0, 0, 100, 40);
        let at = |n| super::pane_grid(area, n).iter().map(|r| (r.x, r.y, r.width, r.height)).collect::<Vec<_>>();
        assert_eq!(at(1), [(0, 0, 100, 40)]);
        assert_eq!(at(2), [(0, 0, 50, 40), (50, 0, 50, 40)]);
        assert_eq!(at(3), [(0, 0, 50, 20), (50, 0, 50, 20), (0, 20, 50, 20)], "the third below the first");
        assert_eq!(at(4)[3], (50, 20, 50, 20), "the fourth below the second");
        assert_eq!(at(5).len(), 5);
    }

    #[test]
    fn word_wraps_and_marks_matches() {
        use super::{mark, word_wrap};
        use ratatui::style::Style;
        assert_eq!(word_wrap("the quick brown fox", 10), ["the quick ", "brown fox"]);
        assert_eq!(word_wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(word_wrap("", 4), [""]);
        let hit = Style::new().bold();
        let spans = mark("Run cargo TEST and test", Style::new(), "test", hit);
        let marked: Vec<&str> = spans.iter().filter(|s| s.style == hit).map(|s| s.content.as_ref()).collect();
        assert_eq!(marked, ["TEST", "test"]);
    }
}
