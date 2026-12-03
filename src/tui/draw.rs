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
use super::form::{FieldKind, Form};
use super::state::{Confirm, ConfirmPurpose, Detail, Dialog, Picker, Tab, TextView, Ui, View};
use crate::cli::render::ago;
use crate::config::icons::IconSet;
use crate::domain::agent::{combined_progress, is_paused};
use crate::domain::naming::short_name;
use crate::domain::usage::{format_cost, format_tokens};
use crate::domain::{AgentStatus, LogLevel, NoteKind, Priority, Session, Stage, Task, TokenCounts};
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

fn is_agent_cell(key: &str) -> bool {
    key.starts_with("role.") || key.starts_with("side.") || key.starts_with("model.")
}

/// A rectangle of at most `w` × `h` in the middle of `area`.
fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

struct Section {
    title: String,
    lines: Vec<Line<'static>>,
    accent: bool,
}

struct Painter<'u, 'a> {
    ui: &'u Ui<'a>,
    now: DateTime<Utc>,
}

pub fn draw(f: &mut Frame, ui: &Ui) {
    let p = Painter { ui, now: ui.app.clock.now() };
    let t = &ui.theme;
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(t.bg).fg(t.text)), area);
    if area.width < 60 || area.height < 12 {
        let msg =
            Paragraph::new("The window is too small for tms.\nMake it at least 60 × 12.").alignment(Alignment::Center);
        f.render_widget(msg.style(Style::new().fg(t.muted)), centered(area, area.width, 2));
        return;
    }
    let [head, body, foot] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(0), Constraint::Length(1)]).areas(area);
    p.header(f, head);
    let body = Rect { y: body.y + 1, height: body.height.saturating_sub(1), ..body };
    match (&ui.detail, &ui.data.detail) {
        (Some(d), Some(data)) => p.detail(f, body, d, data),
        _ => match ui.view {
            View::Board => p.board(f, body),
            View::List => p.list(f, body),
            View::Review => p.review(f, body),
            View::Agents => p.agents(f, body),
            View::Projects => p.projects(f, body),
        },
    }
    p.footer(f, foot);
    if let Some(dialog) = &ui.dialog {
        // Push the screen behind the dialog back so the dialog reads first.
        for cell in f.buffer_mut().content.iter_mut() {
            cell.set_fg(t.faint);
        }
        match dialog {
            Dialog::Form { form, .. } => p.form(f, area, form),
            Dialog::Picker(picker) => p.picker(f, area, picker),
            Dialog::Confirm(c) => p.confirm(f, area, c),
            Dialog::Text(text) => p.text(f, area, text),
        }
    }
}

impl Painter<'_, '_> {
    fn icon(&self, name: &str) -> &str {
        self.ui.icons.get(name)
    }

    fn stage_color(&self, stage: Stage) -> Color {
        let t = &self.ui.theme;
        match stage {
            Stage::Backlog => t.muted,
            Stage::Ready => t.blue,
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
        let (full, empty) = if self.ui.icons.set == IconSet::Ascii { ("=", "-") } else { ("━", "━") };
        let filled = (usize::from(pct.min(100)) * width).div_ceil(100).min(width);
        vec![
            Span::styled(full.repeat(filled), Style::new().fg(color)),
            Span::styled(empty.repeat(width - filled), Style::new().fg(self.ui.theme.faint)),
            Span::styled(format!(" {pct:>3}%"), Style::new().fg(self.ui.theme.muted)),
        ]
    }

    /// A bar without the percentage.
    fn bar_plain(&self, pct: u8, width: usize, color: Color) -> Vec<Span<'static>> {
        let (full, empty) = if self.ui.icons.set == IconSet::Ascii { ("=", "-") } else { ("━", "━") };
        let filled = (usize::from(pct.min(100)) * width).div_ceil(100).min(width);
        vec![
            Span::styled(full.repeat(filled), Style::new().fg(color)),
            Span::styled(empty.repeat(width - filled), Style::new().fg(self.ui.theme.faint)),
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
            spans.push(Span::styled(short_name(&s.name), Style::new().fg(self.ui.theme.muted)));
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

    fn header(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let [top, tabs] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
        let ctx = ui.app.ctx();

        // Row one: who and where, and the state of the work at a glance.
        let project = ui.project.map_or("all projects", |id| ui.project_name(id));
        let left = vec![
            Span::styled(" tms ", Style::new().bg(t.accent).fg(t.bg).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {} {project}", self.icon("project")), Style::new().fg(t.muted)),
        ];
        f.render_widget(Line::from(left), top);

        let live = ui.data.sessions.iter().filter(|s| s.is_live(self.now, ctx.lease)).count();
        let paused = ui.data.tasks.iter().filter(|x| x.stage == Stage::InProgress && self.paused(x.id)).count();
        let total = ui.data.tasks.len();
        let done = ui.data.tasks.iter().filter(|x| x.stage == Stage::Done).count();
        let mut right = Vec::new();
        if live > 0 {
            right.push(Span::styled(format!("{} ", self.icon("working")), Style::new().fg(t.green)));
            right.push(Span::styled(format!("{live} running   "), Style::new().fg(t.muted)));
        }
        if paused > 0 {
            right.push(Span::styled(format!("{} ", self.icon("paused")), Style::new().fg(t.yellow)));
            right.push(Span::styled(format!("{paused} paused   "), Style::new().fg(t.muted)));
        }
        if total > 0 {
            let pct = (done * 100).checked_div(total).unwrap_or(0) as u8;
            right.extend(self.bar_plain(pct, 14, t.green));
            right.push(Span::styled(format!("  {done} of {total} done "), Style::new().fg(t.muted)));
        }
        f.render_widget(Line::from(right).alignment(Alignment::Right), top);

        // Row two: view tabs as pills, filters on the right.
        let mut spans = vec![Span::raw(" ")];
        for (i, view) in View::ALL.iter().enumerate() {
            let count = match view {
                View::Review => ui.review_tasks().len(),
                View::Agents => live,
                _ => 0,
            };
            let active = *view == ui.view;
            let pill = if active {
                Style::new().bg(t.selection).fg(t.text).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(t.muted)
            };
            spans.push(Span::styled(format!(" {} {}", i + 1, view.label()), pill));
            if count > 0 {
                let color = if *view == View::Review { t.magenta } else { t.green };
                spans.push(Span::styled(format!(" {count}"), pill.fg(color).add_modifier(Modifier::BOLD)));
            }
            spans.push(Span::styled(" ", pill));
            spans.push(Span::raw(" "));
        }
        f.render_widget(Line::from(spans), tabs);

        let mut right = Vec::new();
        if !ui.search.is_empty() {
            right.push(Span::styled(format!("{} {}   ", self.icon("search"), ui.search), Style::new().fg(t.yellow)));
        }
        if let Some(stack) = ui.stack {
            right.push(Span::styled(format!("{}   ", stack.as_str()), Style::new().fg(t.cyan)));
        }
        if ui.show_archived {
            right.push(Span::styled("+archived   ", Style::new().fg(t.muted)));
        }
        f.render_widget(Line::from(right).alignment(Alignment::Right), tabs);
    }

    fn hints(&self) -> Vec<(Action, &'static str)> {
        use Action::*;
        if self.ui.detail.is_some() {
            return vec![
                (Right, "tabs"),
                (StartAgents, "start"),
                (Attach, "attach"),
                (AddCriterion, "criterion"),
                (ToggleCriterion, "tick"),
                (Edit, "edit"),
                (Back, "back"),
                (Help, "help"),
            ];
        }
        match self.ui.view {
            View::Board | View::List => vec![
                (New, "new"),
                (Open, "open"),
                (StartAgents, "start agents"),
                (StageNext, "advance"),
                (Search, "search"),
                (PickProject, "project"),
                (Palette, "commands"),
                (Help, "help"),
            ],
            View::Review => vec![
                (Approve, "approve"),
                (RequestChanges, "request changes"),
                (Diff, "diff"),
                (Open, "open"),
                (Help, "help"),
            ],
            View::Agents => vec![
                (Attach, "attach"),
                (StopAgent, "stop"),
                (Resume, "resume"),
                (FollowLog, "log"),
                (Open, "task"),
                (Help, "help"),
            ],
            View::Projects => {
                vec![(New, "new"), (Edit, "edit"), (Open, "show tasks"), (Archive, "archive"), (Help, "help")]
            }
        }
    }

    fn footer(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let mut spans = vec![Span::raw(" ")];
        for (action, label) in self.hints() {
            let key = ui.keymap.hint(action);
            if key.is_empty() {
                continue;
            }
            spans.push(Span::styled(format!(" {key} "), Style::new().bg(t.selection).fg(t.text)));
            spans.push(Span::styled(format!("{label}   "), Style::new().fg(t.muted)));
        }
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        f.render_widget(Line::from(spans), area);
        let room = (area.width as usize).saturating_sub(used + 2);
        let right = if let Some(toast) = &ui.toast {
            Span::styled(
                format!(" {} ", toast.text),
                Style::new().fg(t.bg).bg(if toast.error { t.red } else { t.green }),
            )
        } else if !ui.pending.is_empty() {
            Span::styled(format!(" {} … ", ui.pending_text()), Style::new().fg(t.yellow))
        } else {
            let total = ui.data.usage.values().filter_map(|u| u.cost).fold(0.0, |a, b| a + b);
            let cost = format!("{} {}", self.icon("cost"), format_cost(Some(total)).trim_start_matches('$'));
            let board = ui.detail.is_none() && matches!(ui.view, View::Board | View::List | View::Review);
            let text = match ui.selected_task_id().and_then(|id| ui.task(id)).filter(|_| board) {
                Some(task) => {
                    let live = ui.sessions_of(task.id).iter().filter(|s| s.state.is_engaged()).count();
                    format!(
                        "{} · {} · {live} agent{} · {}% ",
                        task.key(),
                        task.branch,
                        if live == 1 { "" } else { "s" },
                        self.task_progress(task)
                    )
                }
                None => format!("{cost} "),
            };
            let text = if text.width() > room { format!("{cost} ") } else { text };
            Span::styled(text, Style::new().fg(t.muted))
        };
        let width = (right.content.width() as u16).min(area.width);
        let slot = Rect { x: area.x + area.width - width, width, ..area };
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
        let columns = Layout::horizontal([Constraint::Ratio(1, 5); 5]).spacing(2).split(area);
        for (i, stage) in Stage::ALL.iter().enumerate() {
            let col = columns[i];
            let tasks = ui.column_tasks(*stage);
            let focused = i == ui.column;
            let color = self.stage_color(*stage);
            let mut title = Style::new().fg(if focused { t.text } else { t.muted });
            if focused {
                title = title.add_modifier(Modifier::BOLD);
            }
            let dot = if self.ui.icons.set == IconSet::Ascii { self.icon(stage.as_str()) } else { "●" };
            let head = Line::from(vec![
                Span::styled(format!(" {dot} "), Style::new().fg(color)),
                Span::styled(stage.label().to_string(), title),
                Span::styled(format!("  {}", tasks.len()), Style::new().fg(t.faint)),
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
            let selected = if focused { ui.rows[i].min(tasks.len().saturating_sub(1)) } else { 0 };
            let mut first = 0;
            if focused {
                while first < selected && heights[first..=selected].iter().sum::<u16>() > room {
                    first += 1;
                }
            }
            let mut y = cards.y;
            let mut shown = first;
            for n in first..tasks.len() {
                if y + heights[n] > cards.y + room {
                    break;
                }
                let rect = Rect { y, height: heights[n], ..cards };
                self.card(f, rect, rendered[n].clone(), focused && n == selected);
                y += heights[n];
                shown = n + 1;
            }
            if shown < tasks.len() {
                let more = format!(" +{} more", tasks.len() - shown);
                let y = cards.y + cards.height.saturating_sub(1);
                f.render_widget(Span::styled(more, Style::new().fg(t.faint)), Rect { y, height: 1, ..cards });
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

        let mut meta = format!("{} · {} · {}", task.key(), task.kind.branch_prefix(), task.stack.short());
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
                    let when = last.map(|at| format!(" · {}", ago(self.now, at))).unwrap_or_default();
                    row.push(Span::styled(
                        fit(&format!("{} paused{when}", self.icon("paused")), width),
                        Style::new().fg(t.yellow),
                    ));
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
        let t = &self.ui.theme;
        let mut title_lines = lines;
        if selected {
            if let Some(first) = title_lines.first_mut() {
                first.spans.iter_mut().for_each(|s| s.style = s.style.add_modifier(Modifier::BOLD));
            }
        }
        let block = self
            .bordered()
            .border_style(Style::new().fg(if selected { t.accent } else { t.border }))
            .padding(Padding::horizontal(1))
            .style(Style::new().bg(if selected { t.panel } else { t.bg }));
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
            .style(Style::new().fg(t.faint).add_modifier(Modifier::BOLD));
        let table = Table::new(rows, widths.to_vec())
            .header(head.bottom_margin(1))
            .column_spacing(2)
            .row_highlight_style(Style::new().bg(t.selection).add_modifier(Modifier::BOLD))
            .highlight_symbol(if self.ui.icons.set == IconSet::Ascii { "> " } else { "▌ " });
        let mut state = TableState::default().with_selected(Some(selected));
        let block = self.panel(title, true);
        let inner = block.inner(area);
        f.render_widget(block, area);
        f.render_stateful_widget(table, inner, &mut state);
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
    fn sections(&self, f: &mut Frame, area: Rect, list: Vec<Section>, scroll: usize) -> Option<String> {
        let t = &self.ui.theme;
        let inner_width = area.width.saturating_sub(4).max(1) as usize;
        let heights: Vec<u16> = list
            .iter()
            .map(|s| s.lines.iter().map(|l| l.width().max(1).div_ceil(inner_width)).sum::<usize>() as u16 + 2)
            .collect();
        let total: u16 = heights.iter().sum();
        let mut page = Buffer::empty(Rect::new(0, 0, area.width, total.max(1)));
        page.set_style(page.area, Style::new().bg(t.bg).fg(t.text));
        let mut y = 0;
        for (section, height) in list.into_iter().zip(&heights) {
            let block = self.panel(&section.title, section.accent).padding(Padding::horizontal(1));
            Paragraph::new(section.lines)
                .wrap(Wrap { trim: false })
                .block(block)
                .render(Rect::new(0, y, area.width, *height), &mut page);
            y += height;
        }
        let max = (total as usize).saturating_sub(area.height as usize);
        self.ui.page.set(area.height as usize);
        self.ui.max_scroll.set(max);
        let offset = scroll.min(max);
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
            Span::styled(format!("  {} · oldest first", tasks.len()), Style::new().fg(t.faint)),
        ]);
        f.render_widget(head, Rect { height: 1, ..left });

        let preview = ui.data.preview.as_ref().filter(|p| p.task == ui.selected_task_id().unwrap_or(-1));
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
            if let Some(d) = preview.filter(|_| selected).and_then(|p| p.detail.as_ref()) {
                let met = d.criteria.iter().filter(|c| c.done).count();
                let (icon, color) =
                    if met == d.criteria.len() { (self.icon("pass"), t.green) } else { (self.icon("warn"), t.yellow) };
                lines.push(Line::from(Span::styled(
                    format!("{icon} {met} of {} criteria", d.criteria.len()),
                    Style::new().fg(color),
                )));
            }
            let height = lines.len() as u16 + 2;
            if y + height > queue.y + queue.height {
                break;
            }
            self.card(f, Rect { y, height, ..queue }, lines, selected);
            y += height;
        }

        let Some(task) = tasks.get(selected_row) else { return };
        let mut list: Vec<Section> = Vec::new();
        let mut diff_lines: Vec<Line<'static>> = Vec::new();
        let preview = ui.data.preview.as_ref().filter(|p| p.task == task.id);
        if let Some(d) = preview.and_then(|p| p.detail.as_ref()) {
            let note = d.agents.iter().filter_map(|s| s.note.clone().map(|n| (s.name.clone(), n))).next_back();
            if let Some((name, note)) = note {
                list.push(Section {
                    title: format!("Summary from {name}"),
                    lines: note.lines().map(|l| Line::from(l.to_string())).collect(),
                    accent: false,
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
            });
            list.push(Section {
                title: format!("Evidence · {}", d.evidence.len()),
                lines: if d.evidence.is_empty() {
                    vec![Line::from(Span::styled("none attached", Style::new().fg(t.orange)))]
                } else {
                    d.evidence.iter().map(|e| self.evidence_line(e)).collect()
                },
                accent: false,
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
        list.push(Section { title: format!("Changes · {}", task.branch), lines: diff_lines, accent: false });
        self.sections(f, Rect { y: right.y + 2, height: right.height.saturating_sub(2), ..right }, list, 0);
    }

    fn agents(&self, f: &mut Frame, area: Rect) {
        let ui = self.ui;
        let t = &ui.theme;
        let sessions = ui.agent_rows();
        if sessions.is_empty() {
            let key = ui.keymap.hint(Action::StartAgents);
            return self.empty(
                f,
                area,
                &format!("No agents have worked here yet.\nSelect a task on the board and press {key} to start some."),
            );
        }
        let rows = sessions
            .iter()
            .map(|s| {
                let status = self.status(s);
                let color = self.status_color(status);
                let mut tokens = TokenCounts::default();
                let mut cost = None;
                for row in ui
                    .data
                    .usage
                    .get(&s.task_id)
                    .map(|u| u.rows.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .filter(|r| r.session == s.name)
                {
                    tokens.input += row.tokens.total();
                    cost = Some(cost.unwrap_or(0.0) + row.cost.unwrap_or(0.0));
                }
                Row::new(vec![
                    Cell::from(Span::styled(s.name.clone(), Style::new().fg(t.text))),
                    Cell::from(Span::styled(
                        format!("{} {}", self.icon(status.as_str()), status.as_str()),
                        Style::new().fg(color),
                    )),
                    Cell::from(Line::from(self.bar(s.progress, 8, color))),
                    Cell::from(Span::styled(s.model.clone().unwrap_or_else(|| "-".into()), Style::new().fg(t.muted))),
                    Cell::from(Span::styled(s.host.clone().unwrap_or_else(|| "-".into()), Style::new().fg(t.muted))),
                    Cell::from(Span::styled(ago(self.now, s.last_seen()), Style::new().fg(t.muted))),
                    Cell::from(Span::styled(
                        if tokens.is_zero() { String::new() } else { format_tokens(tokens.input) },
                        Style::new().fg(t.muted),
                    )),
                    Cell::from(Span::styled(
                        if tokens.is_zero() { String::new() } else { format_cost(cost) },
                        Style::new().fg(t.muted),
                    )),
                    Cell::from(Span::styled(s.note.clone().unwrap_or_default(), Style::new().fg(t.muted))),
                ])
            })
            .collect();
        use Constraint::{Length, Min};
        let name = sessions.iter().map(|s| s.name.width()).max().unwrap_or(10).clamp(10, 40) as u16;
        let widths =
            [Length(name), Length(11), Length(13), Length(17), Length(6), Length(8), Length(6), Length(7), Min(8)];
        self.table(
            f,
            area,
            &format!("Sessions · {}", sessions.len()),
            &["SESSION", "STATUS", "PROGRESS", "MODEL", "HOST", "SEEN", "TOKENS", "COST", "LAST NOTE"],
            &widths,
            rows,
            ui.agent_row,
        );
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
                    path(&p.backend_path),
                    path(&p.frontend_path),
                    Cell::from(Span::styled(p.description.clone(), Style::new().fg(t.muted))),
                ])
            })
            .collect();
        use Constraint::{Length, Min, Percentage};
        let widths = [Length(20), Length(5), Length(5), Length(10), Percentage(22), Percentage(22), Min(10)];
        self.table(
            f,
            area,
            &format!("Projects · {}", ui.data.projects.len()),
            &["PROJECT", "OPEN", "DONE", "BASE", "BACKEND", "FRONTEND", "DESCRIPTION"],
            &widths,
            rows,
            ui.project_row,
        );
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
        let how = if e.verified { "ran by tms" } else { "reported by the agent" };
        Line::from(vec![
            Span::styled(format!("  {} ", self.icon(icon)), Style::new().fg(color)),
            Span::styled(format!("{} · {}", e.kind.as_str(), e.title), Style::new().fg(t.text)),
            Span::styled(format!(" · {how}"), Style::new().fg(if e.verified { t.cyan } else { t.faint })),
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
        if at.date_naive() == self.now.date_naive() {
            at.format("%H:%M").to_string()
        } else {
            at.format("%m-%d %H:%M").to_string()
        }
    }

    fn tab_lines(&self, d: &Detail, data: &TaskDetail) -> Vec<Line<'static>> {
        let t = &self.ui.theme;
        let faint = |text: String| Line::from(Span::styled(text, Style::new().fg(t.faint)));
        let mut lines = Vec::new();
        match d.tab {
            Tab::Overview => {}
            Tab::Activity => {
                for e in &data.events {
                    let human = e.actor.starts_with("human:");
                    lines.push(Line::from(vec![
                        Span::styled(format!("{}  ", self.when(e.at)), Style::new().fg(t.faint)),
                        Span::styled(
                            format!("{:<12} ", fit(&if human { e.actor.clone() } else { short_name(&e.actor) }, 12)),
                            Style::new().fg(if human { t.blue } else { t.cyan }),
                        ),
                        Span::styled(format!("{:<18} ", e.kind), Style::new().fg(t.muted)),
                        Span::raw(e.detail.replace('\n', " ")),
                    ]));
                }
            }
            Tab::Logs => {
                if data.logs.is_empty() {
                    lines.push(faint("No log lines yet. Agents write them with `tms agent log`.".to_string()));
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
                    lines.push(faint("No evidence yet. Agents attach it with `tms agent evidence`.".to_string()));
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
                    lines.extend(n.body.trim_end().lines().map(|l| Line::from(format!("  {l}"))));
                    lines.push(Line::default());
                }
            }
        }
        lines
    }

    fn overview_sections(&self, d: &Detail, data: &TaskDetail) -> Vec<Section> {
        let t = &self.ui.theme;
        let task = &data.task;
        let mut list = Vec::new();
        let text =
            |body: &str| -> Vec<Line<'static>> { body.trim_end().lines().map(|l| Line::from(l.to_string())).collect() };
        if task.blocked {
            let why = task.blocked_reason.as_deref().unwrap_or("no reason given");
            list.push(Section {
                title: "Blocked".to_string(),
                lines: vec![Line::from(Span::styled(
                    format!("{} {why}", self.icon("blocked")),
                    Style::new().fg(t.red),
                ))],
                accent: false,
            });
        }
        for (title, body) in
            [("Description", &task.description), ("Goal", &task.goal), ("Constraints", &task.constraints)]
        {
            if !body.trim().is_empty() {
                list.push(Section { title: title.to_string(), lines: text(body), accent: false });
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
            title: format!("Acceptance criteria · {met}/{}", data.criteria.len()),
            lines,
            accent: true,
        });
        if !task.definition_of_done.trim().is_empty() {
            list.push(Section {
                title: "Definition of done".to_string(),
                lines: text(&task.definition_of_done),
                accent: false,
            });
        }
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
        let task = &data.task;
        let [title, _, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(area);
        let stage = self.stage_color(task.stage);
        let mut spans = vec![
            Span::styled(format!(" {} ", task.key()), Style::new().bg(stage).fg(t.bg).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {}", task.title), Style::new().fg(t.text).add_modifier(Modifier::BOLD)),
        ];
        if task.archived {
            spans.push(Span::styled("  archived", Style::new().fg(t.faint)));
        }
        f.render_widget(Line::from(spans), title);
        let pill = Line::from(Span::styled(
            format!("{} {} ", self.icon(task.stage.as_str()), task.stage.label()),
            Style::new().fg(stage).add_modifier(Modifier::BOLD),
        ))
        .alignment(Alignment::Right);
        f.render_widget(pill, title);

        let side_width = if area.width >= 96 { 40 } else { 0 };
        let [main, side] =
            Layout::horizontal([Constraint::Min(30), Constraint::Length(side_width)]).spacing(1).areas(body);
        let [tabs, content] = Layout::vertical([Constraint::Length(2), Constraint::Min(0)]).areas(main);
        let mut tab_spans = vec![Span::raw(" ")];
        for tab in Tab::ALL {
            let count = match tab {
                Tab::Overview => None,
                Tab::Activity => Some(data.events.len()),
                Tab::Logs => Some(data.logs.len()),
                Tab::Evidence => Some(data.evidence.len()),
                Tab::Notes => Some(data.notes.len()),
            };
            let active = *tab == d.tab;
            let pill = if active {
                Style::new().bg(t.selection).fg(t.text).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(t.muted)
            };
            tab_spans.push(Span::styled(format!(" {}", tab.label()), pill));
            if let Some(n) = count.filter(|n| *n > 0) {
                tab_spans.push(Span::styled(
                    format!(" {n}"),
                    if active { pill.fg(t.muted) } else { Style::new().fg(t.faint) },
                ));
            }
            tab_spans.push(Span::styled(" ", pill));
            tab_spans.push(Span::raw(" "));
        }
        if d.tab == Tab::Logs && d.follow {
            tab_spans.push(Span::styled("following", Style::new().fg(t.green)));
        }
        f.render_widget(Line::from(tab_spans), tabs);
        let content = Rect { x: content.x + 1, width: content.width.saturating_sub(2), ..content };
        let position = if d.tab == Tab::Overview {
            self.sections(f, content, self.overview_sections(d, data), d.scroll)
        } else {
            self.scrolled(f, content, self.tab_lines(d, data), d.scroll, d.follow && d.tab == Tab::Logs)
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
        let agents_height = (data.agents.len() as u16 * 2 + 2).clamp(3, 12);
        let [details, agents, usage] =
            Layout::vertical([Constraint::Length(11), Constraint::Length(agents_height), Constraint::Length(8)])
                .areas(area);
        let width = details.width.saturating_sub(4) as usize;
        let row = |icon: &str, label: &str, value: String| {
            Line::from(vec![
                Span::styled(format!("{:<2}{label:<9}", self.icon(icon)), Style::new().fg(t.faint)),
                Span::styled(fit(&value, width.saturating_sub(11)), Style::new().fg(t.text)),
            ])
        };
        let or_dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".to_string());
        let mut progress = vec![Span::styled(format!("{:<11}", "  progress"), Style::new().fg(t.faint))];
        let pct = combined_progress(&data.agents).unwrap_or(task.progress);
        progress.extend(self.bar(pct, width.saturating_sub(17).clamp(4, 16), self.stage_color(task.stage)));
        let lines = vec![
            row("project", "project", data.project.name.clone()),
            row("", "type", format!("{} · {}", task.kind.as_str(), task.stack.as_str())),
            row(task.priority.as_str(), "priority", task.priority.as_str().to_string()),
            row("branch", "branch", task.branch.clone()),
            row("model", "model", or_dash(&task.model)),
            row("link", "link", or_dash(&task.link)),
            row("", "host", or_dash(&task.host)),
            row("", "runner", or_dash(&task.runner)),
            Line::from(progress),
        ];
        f.render_widget(Paragraph::new(lines).block(self.panel("Details", false)), details);

        let mut lines = Vec::new();
        for s in &data.agents {
            let status = self.status(s);
            let color = self.status_color(status);
            let mut first = vec![
                Span::styled(format!("{} ", self.icon(status.as_str())), Style::new().fg(color)),
                Span::styled(format!("{:<12}", fit(&short_name(&s.name), 12)), Style::new().fg(t.text)),
            ];
            first.extend(self.bar(s.progress, 8, color));
            lines.push(Line::from(first));
            let note = s.note.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| status.as_str().to_string());
            lines.push(Line::from(Span::styled(
                fit(&format!("  {} · {}", ago(self.now, s.last_seen()), note), width),
                Style::new().fg(t.faint),
            )));
        }
        if lines.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("none — {} starts some", ui.keymap.hint(Action::StartAgents)),
                Style::new().fg(t.faint),
            )));
        }
        f.render_widget(
            Paragraph::new(lines).block(self.panel(&format!("Agents · {}", data.agents.len()), false)),
            agents,
        );

        let summary = ui.data.usage.get(&task.id).cloned().unwrap_or_default();
        let tok = |label: &str, n: u64| {
            Line::from(vec![
                Span::styled(format!("{label:<13}"), Style::new().fg(t.faint)),
                Span::styled(format!("{:>9}", format_tokens(n)), Style::new().fg(t.text)),
            ])
        };
        let mut lines = vec![
            tok("input", summary.tokens.input),
            tok("output", summary.tokens.output),
            tok("cache write", summary.tokens.cache_write + summary.tokens.cache_write_1h),
            tok("cache read", summary.tokens.cache_read),
            Line::from(vec![
                Span::styled(format!("{:<13}", "cost"), Style::new().fg(t.faint)),
                Span::styled(
                    format!("{:>9}", format_cost(summary.cost)),
                    Style::new().fg(t.green).add_modifier(Modifier::BOLD),
                ),
            ]),
        ];
        if !summary.unpriced.is_empty() {
            lines.push(Line::from(Span::styled(
                fit(&format!("no price for {}", summary.unpriced.join(", ")), width),
                Style::new().fg(t.orange),
            )));
        }
        f.render_widget(Paragraph::new(lines).block(self.panel("Tokens and cost", false)), usage);
    }

    // ---- dialogs ---------------------------------------------------------

    fn popup(&self, f: &mut Frame, area: Rect, title: &str, w: u16, h: u16) -> Rect {
        let t = &self.ui.theme;
        let rect = centered(area, w, h);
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
        for part in text.split(" · ") {
            let (key, label) = part.split_once(' ').unwrap_or((part, ""));
            spans.push(Span::styled(format!(" {key} "), Style::new().bg(t.selection).fg(t.text)));
            spans.push(Span::styled(format!("{label}   "), Style::new().fg(t.muted)));
        }
        spans
    }

    fn keys_line(&self, f: &mut Frame, inner: Rect, text: &str) {
        let line = Line::from(self.caps(text)).alignment(Alignment::Right);
        f.render_widget(line, Rect { y: inner.y + inner.height.saturating_sub(1), height: 1, ..inner });
    }

    fn form(&self, f: &mut Frame, area: Rect, form: &Form) {
        let t = &self.ui.theme;
        let table = form.fields.iter().any(|x| x.key == "role.0");
        let plain: Vec<(usize, &super::form::Field)> =
            form.fields.iter().enumerate().filter(|(_, x)| !is_agent_cell(&x.key)).collect();
        let label_width = plain.iter().map(|(_, x)| x.label.width()).max().unwrap_or(0);
        let width = (if table { 92 } else { 76 }).min(area.width.saturating_sub(4));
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
        let room = area.height.saturating_sub(message_rows + head_rows + table_rows + 8);
        let visible = (plain.len() as u16).min(room).max(1);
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
        let focus_pos = plain.iter().position(|(i, _)| *i == form.focus).unwrap_or(0);
        let first = focus_pos.saturating_sub(visible as usize - 1);
        let value_width = (inner.width as usize).saturating_sub(label_width + 6);
        for (row, (i, field)) in plain.iter().skip(first).take(visible as usize).enumerate() {
            let focused = *i == form.focus;
            let ry = y + row as u16;
            let mut spans = vec![Span::styled(
                format!(" {:<label_width$}  ", field.label),
                Style::new().fg(if focused { t.text } else { t.muted }),
            )];
            match &field.kind {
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
        }
        y += visible;

        // Agents as one table: role, side, model and the session name that follows.
        if table {
            y += 1;
            let cols = [4u16, 14, 8, 16];
            let head = Line::from(Span::styled(
                format!(
                    " {:<c0$}{:<c1$}{:<c2$}{:<c3$}SESSION NAME",
                    "#",
                    "ROLE",
                    "SIDE",
                    "MODEL",
                    c0 = cols[0] as usize,
                    c1 = cols[1] as usize,
                    c2 = cols[2] as usize,
                    c3 = cols[3] as usize
                ),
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
                for (k, key) in ["role", "side", "model"].iter().enumerate() {
                    let id = format!("{key}.{n}");
                    let Some(field) = form.fields.iter().find(|x| x.key == id) else { continue };
                    let focused = current == id;
                    let w = cols[k + 1] - 1;
                    let cell = Rect { x, width: w, ..row_rect(ry) };
                    let style = Style::new().fg(t.text).bg(if focused { t.selection } else { t.panel });
                    match &field.kind {
                        FieldKind::Choice { options, .. } => {
                            let mark = if options.len() > 1 { " ▾" } else { "" };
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
                        FieldKind::Text { input, .. } => {
                            let (piece, col) = self.text_window(field, input, focused, w as usize - 2);
                            if piece.is_empty() && !focused && *key == "model" {
                                let hint = Span::styled(" default", Style::new().fg(t.faint).bg(t.panel));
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
                let side = form.get(&format!("side.{n}"));
                let name = format!("{role}@{branch}-{side}");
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
            let btn =
                Span::styled(format!(" {label} "), Style::new().bg(t.accent).fg(t.bg).add_modifier(Modifier::BOLD));
            f.render_widget(Line::from(vec![Span::raw(" "), btn]), Rect { y: last, height: 1, ..inner });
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
        let t = &self.ui.theme;
        let items = p.visible();
        let extra = if p.filter.is_some() { 2 } else { 0 };
        let label_width = items.iter().map(|i| i.label.width()).max().unwrap_or(10);
        let detail_width = items.iter().map(|i| i.detail.width()).max().unwrap_or(0);
        let width = ((label_width + detail_width + 10).max(p.title.width() + 6).max(30) as u16)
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
            let label = fit(&item.label, room);
            let gap = room.saturating_sub(label.width() + item.detail.width()).max(1);
            let line = Line::from(vec![
                Span::styled(format!("{marker} "), Style::new().fg(t.accent)),
                Span::styled(label, Style::new().fg(t.text)),
                Span::raw(" ".repeat(gap)),
                Span::styled(fit(&item.detail, room.saturating_sub(gap)), Style::new().fg(t.faint)),
            ]);
            f.render_widget(Paragraph::new(line).style(style), Rect { y: y + row as u16, height: 1, ..inner });
        }
        if items.is_empty() {
            f.render_widget(
                Span::styled("  nothing matches", Style::new().fg(t.faint)),
                Rect { y, height: 1, ..inner },
            );
        }
        self.keys_line(f, inner, "enter choose · esc cancel");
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
        self.keys_line(f, inner, "y yes · n no");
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
