//! Markdown to terminal lines: headings, emphasis, lists, task lists, quotes,
//! code blocks, tables, rules and links, already wrapped to a width so callers
//! can measure the height without guessing.

use pulldown_cmark::{Alignment as Align, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::config::theme::Theme;

enum Container {
    Quote,
    List(Option<u64>),
    Item { marker: Span<'static>, shown: bool },
}

#[derive(Default)]
struct Table {
    aligns: Vec<Align>,
    rows: Vec<Vec<Vec<Span<'static>>>>,
    cell: Vec<Span<'static>>,
}

struct Md<'t> {
    t: &'t Theme,
    width: usize,
    ascii: bool,
    out: Vec<Line<'static>>,
    spans: Vec<Span<'static>>,
    styles: Vec<Style>,
    stack: Vec<Container>,
    links: Vec<String>,
    code: Option<(String, String)>,
    table: Option<Table>,
    heading: Option<HeadingLevel>,
    gap: bool,
}

/// Renders `text` as Markdown into lines no wider than `width`.
pub fn render(text: &str, t: &Theme, width: usize, ascii: bool) -> Vec<Line<'static>> {
    let mut md = Md {
        t,
        width: width.max(8),
        ascii,
        out: Vec::new(),
        spans: Vec::new(),
        styles: Vec::new(),
        stack: Vec::new(),
        links: Vec::new(),
        code: None,
        table: None,
        heading: None,
        gap: false,
    };
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(text, options) {
        md.event(event);
    }
    md.flush();
    md.out
}

impl Md<'_> {
    fn style(&self) -> Style {
        let quoted = self.stack.iter().any(|c| matches!(c, Container::Quote));
        let base = if quoted {
            Style::new().fg(self.t.muted).add_modifier(Modifier::ITALIC)
        } else {
            Style::new().fg(self.t.text)
        };
        self.styles.iter().fold(base, |acc, s| acc.patch(*s))
    }

    fn push(&mut self, span: Span<'static>) {
        match &mut self.table {
            Some(table) => table.cell.push(span),
            None => self.spans.push(span),
        }
    }

    fn event(&mut self, event: Event) {
        let t = self.t;
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, body)) => body.push_str(&text),
                None => {
                    let style = self.style();
                    self.push(Span::styled(text.to_string(), style));
                }
            },
            Event::Code(code) => self.push(Span::styled(code.to_string(), Style::new().fg(t.orange).bg(t.panel))),
            Event::InlineMath(m) | Event::DisplayMath(m) => {
                self.push(Span::styled(m.to_string(), Style::new().fg(t.orange)))
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                let html = html.trim_end_matches('\n').to_string();
                self.push(Span::styled(html, Style::new().fg(t.faint)));
                if self.code.is_none() && self.table.is_none() && self.heading.is_none() {
                    self.push(Span::raw("\n"));
                }
            }
            Event::SoftBreak => self.push(Span::styled(" ", self.style())),
            Event::HardBreak => self.push(Span::raw("\n")),
            Event::Rule => {
                self.flush();
                self.separate();
                let room = self.width.saturating_sub(self.prefix_width());
                let line = if self.ascii { "-" } else { "─" }.repeat(room);
                self.emit(vec![Span::styled(line, Style::new().fg(t.border))]);
                self.gap = true;
            }
            Event::TaskListMarker(done) => {
                let (mark, color) = match (done, self.ascii) {
                    (true, true) => ("[x] ", t.green),
                    (false, true) => ("[ ] ", t.faint),
                    (true, false) => ("✓ ", t.green),
                    (false, false) => ("○ ", t.faint),
                };
                if let Some(Container::Item { marker, .. }) = self.stack.last_mut() {
                    *marker = Span::styled(
                        format!("{}{mark}", " ".repeat(marker.width().saturating_sub(2))),
                        Style::new().fg(color),
                    );
                }
            }
            Event::FootnoteReference(name) => self.push(Span::styled(format!("[{name}]"), Style::new().fg(t.faint))),
        }
    }

    fn start(&mut self, tag: Tag) {
        let t = self.t;
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.flush();
                self.heading = Some(level);
                let style = match level {
                    HeadingLevel::H1 => Style::new().fg(t.accent).add_modifier(Modifier::BOLD),
                    HeadingLevel::H2 => Style::new().fg(t.text).add_modifier(Modifier::BOLD),
                    _ => Style::new().fg(t.muted).add_modifier(Modifier::BOLD),
                };
                self.styles.push(style);
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.separate();
                self.stack.push(Container::Quote);
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(lang) => lang.split([' ', ',']).next().unwrap_or("").to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush();
                if !self.stack.iter().any(|c| matches!(c, Container::List(_))) {
                    self.separate();
                }
                self.stack.push(Container::List(start));
            }
            Tag::Item => {
                self.flush();
                self.gap = false;
                let depth = self.stack.iter().filter(|c| matches!(c, Container::List(_))).count();
                let marker = match self.stack.iter_mut().rev().find(|c| matches!(c, Container::List(_))) {
                    Some(Container::List(Some(n))) => {
                        let m = Span::styled(format!("{n}. "), Style::new().fg(t.accent));
                        *n += 1;
                        m
                    }
                    _ => {
                        let bullets = if self.ascii { ["-", "*", "+"] } else { ["•", "◦", "▪"] };
                        Span::styled(format!("{} ", bullets[(depth + 2) % 3]), Style::new().fg(t.accent))
                    }
                };
                self.stack.push(Container::Item { marker, shown: false });
            }
            Tag::Table(aligns) => {
                self.flush();
                self.separate();
                self.table = Some(Table { aligns, ..Table::default() });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {}
            Tag::Emphasis => self.styles.push(Style::new().add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.styles.push(Style::new().add_modifier(Modifier::BOLD)),
            Tag::Strikethrough => self.styles.push(Style::new().add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { dest_url, .. } => {
                self.links.push(dest_url.to_string());
                self.styles.push(Style::new().fg(t.blue).add_modifier(Modifier::UNDERLINED));
            }
            Tag::Image { dest_url, .. } => {
                self.links.push(dest_url.to_string());
                self.styles.push(Style::new().fg(t.blue));
                self.push(Span::styled("[image: ", Style::new().fg(t.faint)));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        let t = self.t;
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                self.gap = true;
            }
            TagEnd::Heading(level) => {
                self.styles.pop();
                self.heading = None;
                self.separate();
                let width: usize = self.spans.iter().map(|s| s.width()).sum();
                self.flush();
                if level == HeadingLevel::H1 {
                    let room = self.width.saturating_sub(self.prefix_width());
                    let rule = if self.ascii { "=" } else { "━" }.repeat(width.min(room));
                    self.emit(vec![Span::styled(rule, Style::new().fg(t.accent))]);
                }
                self.gap = true;
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.stack.pop();
                self.gap = true;
            }
            TagEnd::CodeBlock => {
                let Some((lang, body)) = self.code.take() else { return };
                self.separate();
                let room = self.width.saturating_sub(self.prefix_width());
                let bg = Style::new().bg(t.panel);
                let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
                if !lang.is_empty() {
                    rows.push(vec![Span::styled(format!(" {lang}"), bg.fg(t.faint))]);
                }
                for line in body.trim_end_matches('\n').split('\n') {
                    let line = line.replace('\t', "    ");
                    for piece in wrap(vec![Span::styled(line, bg.fg(t.text))], room.saturating_sub(2), true) {
                        let mut row = vec![Span::styled(" ", bg)];
                        row.extend(piece);
                        rows.push(row);
                    }
                }
                for mut row in rows {
                    let used: usize = row.iter().map(|s| s.width()).sum();
                    row.push(Span::styled(" ".repeat(room.saturating_sub(used)), bg));
                    self.emit(row);
                }
                self.gap = true;
            }
            TagEnd::List(_) => {
                self.flush();
                self.stack.pop();
                if !self.stack.iter().any(|c| matches!(c, Container::List(_))) {
                    self.gap = true;
                }
            }
            TagEnd::Item => {
                self.flush();
                self.stack.pop();
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.table(table);
                }
                self.gap = true;
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    let cell = std::mem::take(&mut table.cell);
                    if let Some(row) = table.rows.last_mut() {
                        row.push(cell);
                    }
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => {
                self.styles.pop();
                let url = self.links.pop().unwrap_or_default();
                let shown: String = match &self.table {
                    Some(table) => table.cell.iter().map(|s| s.content.as_ref()).collect(),
                    None => self.spans.iter().map(|s| s.content.as_ref()).collect(),
                };
                let plain = url.trim_start_matches("mailto:");
                if !url.is_empty() && !shown.ends_with(plain) && !url.starts_with('#') {
                    self.push(Span::styled(format!(" ({url})"), Style::new().fg(t.faint)));
                }
            }
            TagEnd::Image => {
                self.styles.pop();
                let url = self.links.pop().unwrap_or_default();
                self.push(Span::styled(format!("] ({url})"), Style::new().fg(t.faint)));
            }
            _ => {}
        }
    }

    fn prefix_width(&self) -> usize {
        self.stack
            .iter()
            .map(|c| match c {
                Container::Quote => 2,
                Container::List(_) => 0,
                Container::Item { marker, .. } => marker.width(),
            })
            .sum()
    }

    /// The left margin of the next line: quote bars and list markers.
    fn prefix(&mut self) -> Vec<Span<'static>> {
        let bar = Style::new().fg(self.t.border);
        let quote = if self.ascii { "| " } else { "│ " };
        let mut out = Vec::new();
        for c in &mut self.stack {
            match c {
                Container::Quote => out.push(Span::styled(quote, bar)),
                Container::List(_) => {}
                Container::Item { marker, shown } => {
                    if *shown {
                        out.push(Span::raw(" ".repeat(marker.width())));
                    } else {
                        out.push(marker.clone());
                        *shown = true;
                    }
                }
            }
        }
        out
    }

    fn emit(&mut self, content: Vec<Span<'static>>) {
        let mut spans = self.prefix();
        spans.extend(content);
        self.out.push(Line::from(spans));
    }

    /// A blank line between blocks, keeping quote bars.
    fn separate(&mut self) {
        if self.gap && !self.out.is_empty() {
            let bar = Style::new().fg(self.t.border);
            let quote = if self.ascii { "|" } else { "│" };
            let quotes = self.stack.iter().filter(|c| matches!(c, Container::Quote)).count();
            let spans: Vec<Span> = (0..quotes).map(|_| Span::styled(format!("{quote} "), bar)).collect();
            self.out.push(Line::from(spans));
        }
        self.gap = false;
    }

    fn flush(&mut self) {
        if self.spans.is_empty() {
            return;
        }
        self.separate();
        let spans = std::mem::take(&mut self.spans);
        let room = self.width.saturating_sub(self.prefix_width());
        for line in wrap(spans, room, false) {
            self.emit(line);
        }
    }

    fn table(&mut self, table: Table) {
        let t = self.t;
        let cols = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let cell_width = |c: &Vec<Span>| c.iter().map(|s| s.width()).sum::<usize>();
        let mut widths: Vec<usize> = (0..cols)
            .map(|i| table.rows.iter().filter_map(|r| r.get(i)).map(cell_width).max().unwrap_or(0).max(3))
            .collect();
        let room = self.width.saturating_sub(self.prefix_width()).saturating_sub(3 * (cols - 1));
        while widths.iter().sum::<usize>() > room {
            let Some(widest) = widths.iter_mut().filter(|w| **w > 3).max_by_key(|w| **w) else { break };
            *widest -= 1;
        }
        let (bar, cross, rule) = if self.ascii { ("|", "+", "-") } else { ("│", "┼", "─") };
        let line_style = Style::new().fg(t.border);
        for (n, row) in table.rows.iter().enumerate() {
            let mut spans = Vec::new();
            for (i, width) in widths.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(format!(" {bar} "), line_style));
                }
                let mut cell = row.get(i).cloned().unwrap_or_default();
                if n == 0 {
                    cell.iter_mut().for_each(|s| s.style = s.style.add_modifier(Modifier::BOLD));
                }
                spans.extend(cut(cell, *width, table.aligns.get(i).copied().unwrap_or(Align::None)));
            }
            self.emit(spans);
            if n == 0 {
                let line: Vec<String> = widths.iter().map(|w| rule.repeat(*w)).collect();
                let joint = format!("{rule}{cross}{rule}");
                self.emit(vec![Span::styled(line.join(&joint), line_style)]);
            }
        }
    }
}

/// Fits a table cell into `width` columns, cutting with … and padding.
fn cut(cell: Vec<Span<'static>>, width: usize, align: Align) -> Vec<Span<'static>> {
    let total: usize = cell.iter().map(|s| s.width()).sum();
    let mut out = Vec::new();
    if total > width {
        let mut used = 0;
        for span in cell {
            let room = width.saturating_sub(used + 1);
            if span.width() <= room {
                used += span.width();
                out.push(span);
                continue;
            }
            let (head, _) = split_at_width(&span.content, room);
            out.push(Span::styled(format!("{head}…"), span.style));
            break;
        }
        return out;
    }
    let pad = width - total;
    let (left, right) = match align {
        Align::Right => (pad, 0),
        Align::Center => (pad / 2, pad - pad / 2),
        _ => (0, pad),
    };
    out.push(Span::raw(" ".repeat(left)));
    out.extend(cell);
    out.push(Span::raw(" ".repeat(right)));
    out
}

/// The longest start of `s` that fits `width` columns, and the rest.
fn split_at_width(s: &str, width: usize) -> (&str, &str) {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
            return s.split_at(i);
        }
        used += w;
    }
    (s, "")
}

/// Splits text into words, runs of spaces and line breaks.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut kind = None;
    for (i, c) in s.char_indices() {
        let k = if c == '\n' { 2 } else { u8::from(c.is_whitespace()) };
        if kind != Some(k) || k == 2 {
            if i > start {
                out.push(&s[start..i]);
            }
            start = i;
            kind = Some(k);
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Word-wraps styled text to `width`. Words longer than a line are split;
/// `keep_space` keeps leading spaces (code) instead of dropping them.
pub fn wrap(spans: Vec<Span<'static>>, width: usize, keep_space: bool) -> Vec<Vec<Span<'static>>> {
    let width = width.max(1);
    let mut lines: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut used = 0;
    for span in spans {
        for token in tokens(&span.content) {
            if token == "\n" {
                lines.push(Vec::new());
                used = 0;
                continue;
            }
            let w = token.width();
            if token.trim().is_empty() && !keep_space {
                if used > 0 && used + w <= width {
                    lines.last_mut().unwrap().push(Span::styled(token.to_string(), span.style));
                    used += w;
                } else if used > 0 {
                    lines.push(Vec::new());
                    used = 0;
                }
                continue;
            }
            if used > 0 && used + w > width && w <= width {
                lines.push(Vec::new());
                used = 0;
            }
            let mut rest = token;
            while !rest.is_empty() {
                let (mut head, mut tail) = split_at_width(rest, width - used);
                if head.is_empty() {
                    if used > 0 {
                        lines.push(Vec::new());
                        used = 0;
                        continue;
                    }
                    // A character wider than the whole line: place it anyway.
                    let end = rest.chars().next().map_or(rest.len(), char::len_utf8);
                    (head, tail) = rest.split_at(end);
                }
                lines.last_mut().unwrap().push(Span::styled(head.to_string(), span.style));
                used += head.width();
                rest = tail;
                if !rest.is_empty() {
                    lines.push(Vec::new());
                    used = 0;
                }
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn text(md: &str, width: usize) -> Vec<String> {
        let theme = Config::defaults().theme("tokyo-night").unwrap();
        render(md, &theme, width, false)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>().trim_end().to_string())
            .collect()
    }

    #[test]
    fn blocks_render_without_markup() {
        let md = "# Title\n\nSome **bold** and `code`.\n\n- one\n- two\n  1. nested\n\n- [x] done\n- [ ] open\n\n> quoted\n\n```rust\nfn main() {}\n```\n\n---\n\nSee [docs](https://x.io).";
        let out = text(md, 40);
        assert_eq!(
            out,
            vec![
                "Title",
                "━━━━━",
                "",
                "Some bold and code.",
                "",
                "• one",
                "• two",
                "  1. nested",
                "✓ done",
                "○ open",
                "",
                "│ quoted",
                "",
                " rust",
                " fn main() {}",
                "",
                "────────────────────────────────────────",
                "",
                "See docs (https://x.io).",
            ]
        );
    }

    #[test]
    fn tables_align_and_shrink() {
        let md = "| Name | Qty |\n|:-----|----:|\n| apple | 3 |\n| a very long product name | 12 |";
        let out = text(md, 40);
        assert_eq!(out[0], "Name                     │ Qty");
        assert!(out[1].starts_with("─────") && out[1].contains('┼'));
        assert_eq!(out[2], "apple                    │   3");
        let narrow = text(md, 16);
        assert!(narrow.iter().all(|l| l.chars().count() <= 16), "{narrow:?}");
        assert!(narrow[3].contains('…'));
    }

    #[test]
    fn long_text_wraps_with_a_hanging_indent() {
        let out = text("- alpha beta gamma delta epsilon", 14);
        assert_eq!(out, vec!["• alpha beta", "  gamma delta", "  epsilon"]);
        let out = text("abcdefghijklmnopqrstuvwxyz", 10);
        assert_eq!(out, vec!["abcdefghij", "klmnopqrst", "uvwxyz"]);
    }
}
