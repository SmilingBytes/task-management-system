//! The watch view's model: an agent's conversation as rows with a line
//! cursor, turn jumps, a details toggle, a kind filter and a text search.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

pub use crate::infra::transcript::{Entry, Follow, Kind};

/// Tool output longer than this shows its first lines and a count of the rest.
const OUTPUT_LINES: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// An entry's heading (`You`, `Thinking`, a tool call).
    Head,
    /// A line of an entry's text; `true` on its first line.
    Body(bool),
    /// The empty row before a prompt.
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub entry: usize,
    pub kind: Kind,
    pub part: Part,
    pub text: String,
    /// Inside a fenced code block (fences included): drawn as code, not Markdown.
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    /// The agent's session name, to read its transcript again.
    pub agent: String,
    pub entries: Vec<Entry>,
    /// The transcript is read again as the agent works.
    pub live: bool,
    /// Reads what the agent appends to its transcript.
    pub source: Option<Follow>,
    /// The agent was starting or working when last looked at; live refresh
    /// stops when that ends.
    pub working: bool,
    /// Kinds the filter hides; at first the details.
    pub hidden: BTreeSet<Kind>,
    /// The filter shows only entries that match the search.
    pub only_matches: bool,
    pub query: String,
    /// The selected row.
    pub cursor: usize,
    /// First row drawn, kept by drawing so the cursor stays in view.
    pub top: Cell<usize>,
    /// Bumped whenever `entries` change, so cached rows are built again.
    generation: u64,
    rows_cache: RefCell<Option<(RowsKey, Rc<Vec<Row>>)>>,
}

/// What the rows depend on: the entries' count and generation, details, the filter and the search.
type RowsKey = (usize, u64, BTreeSet<Kind>, bool, String);

/// What the details toggle shows and hides, hidden at first: thinking, tool calls and their output.
pub const DETAILS: [Kind; 3] = [Kind::Thinking, Kind::Tool, Kind::Output];

impl Transcript {
    /// Opens at the last row: the latest turns are what one looks for.
    pub fn new(agent: String, entries: Vec<Entry>) -> Transcript {
        let mut t = Transcript {
            agent,
            entries,
            live: false,
            source: None,
            working: false,
            hidden: DETAILS.into(),
            only_matches: false,
            query: String::new(),
            cursor: 0,
            top: Cell::new(0),
            generation: 0,
            rows_cache: RefCell::new(None),
        };
        t.cursor = t.rows().len().saturating_sub(1);
        t
    }

    /// The details are all shown.
    pub fn details(&self) -> bool {
        DETAILS.iter().all(|k| !self.hidden.contains(k))
    }

    /// Shows the details, or hides them when they are all shown.
    pub fn toggle_details(&mut self) {
        let hide = self.details();
        for k in DETAILS {
            if hide {
                self.hidden.insert(k);
            } else {
                self.hidden.remove(&k);
            }
        }
    }

    pub fn matches(&self, entry: &Entry) -> bool {
        !self.query.is_empty() && entry.text.to_lowercase().contains(&self.query.to_lowercase())
    }

    pub fn shown(&self, i: usize) -> bool {
        let e = &self.entries[i];
        !self.hidden.contains(&e.kind) && (!self.only_matches || self.query.is_empty() || self.matches(e))
    }

    /// What is on screen, one row per line of text before wrapping. Built
    /// once per change: moving and drawing reuse them.
    pub fn rows(&self) -> Rc<Vec<Row>> {
        let key = (self.entries.len(), self.generation, self.hidden.clone(), self.only_matches, self.query.clone());
        if let Some((k, rows)) = &*self.rows_cache.borrow() {
            if *k == key {
                return rows.clone();
            }
        }
        let rows = Rc::new(self.build_rows());
        *self.rows_cache.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    fn build_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (i, e) in self.entries.iter().enumerate().filter(|(i, _)| self.shown(*i)) {
            let row = |part, text: &str| Row { entry: i, kind: e.kind, part, text: text.to_string(), code: false };
            match e.kind {
                Kind::Prompt => {
                    if !rows.is_empty() {
                        rows.push(row(Part::Gap, ""));
                    }
                    rows.push(row(Part::Head, "You"));
                }
                Kind::Summary => rows.push(row(Part::Head, "Summary")),
                Kind::Thinking => rows.push(row(Part::Head, "Thinking")),
                Kind::Tool => {
                    rows.push(row(Part::Head, &e.text));
                    continue;
                }
                Kind::Text | Kind::Output => {}
            }
            let lines: Vec<&str> = e.text.lines().collect();
            let cut = if e.kind == Kind::Output && lines.len() > OUTPUT_LINES { OUTPUT_LINES - 1 } else { lines.len() };
            let mut fenced = false;
            for (n, l) in lines[..cut].iter().enumerate() {
                let fence = l.trim_start().starts_with("```");
                rows.push(Row { code: fenced || fence, ..row(Part::Body(n == 0), l) });
                fenced ^= fence;
            }
            if cut < lines.len() {
                rows.push(row(Part::Body(false), &format!("… {} more lines", lines.len() - cut)));
            }
        }
        rows
    }

    /// Rows where the speaker changes: a prompt's heading, or the agent's
    /// first row after a prompt.
    pub fn turns(rows: &[Row]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut last = None;
        for (n, r) in rows.iter().enumerate().filter(|(_, r)| r.part != Part::Gap) {
            let user = r.kind.is_user();
            if last != Some(user) {
                out.push(n);
                last = Some(user);
            }
        }
        out
    }

    /// Moves to the next (or previous) turn boundary.
    pub fn jump_turn(&mut self, forward: bool) {
        let turns = Transcript::turns(&self.rows());
        let at = if forward {
            turns.into_iter().find(|&n| n > self.cursor)
        } else {
            turns.into_iter().rev().find(|&n| n < self.cursor)
        };
        if let Some(at) = at {
            self.cursor = at;
        }
    }

    pub fn move_by(&mut self, by: isize) {
        let max = self.rows().len().saturating_sub(1) as isize;
        self.cursor = (self.cursor as isize).saturating_add(by).clamp(0, max) as usize;
    }

    /// The entry under the cursor.
    pub fn entry(&self) -> Option<usize> {
        self.rows().get(self.cursor).map(|r| r.entry)
    }

    /// Puts the cursor on an entry's first row, showing it first if the
    /// details toggle or the filter hides it.
    pub fn reveal(&mut self, entry: usize) {
        if !self.shown(entry) {
            self.hidden.remove(&self.entries[entry].kind);
            if !self.shown(entry) {
                self.only_matches = false;
            }
        }
        let rows = self.rows();
        self.cursor = rows.iter().position(|r| r.entry == entry && r.part != Part::Gap).unwrap_or(self.cursor);
    }

    /// Keeps the cursor on the same entry, or the nearest one after it,
    /// once the details toggle or the filter has changed the rows.
    pub fn refit(&mut self, entry: Option<usize>) {
        let rows = self.rows();
        let entry = entry.unwrap_or(0);
        self.cursor =
            rows.iter().position(|r| r.entry >= entry && r.part != Part::Gap).unwrap_or(rows.len().saturating_sub(1));
    }

    /// Takes the transcript as read again while the agent works. At the
    /// last row the cursor follows new rows; elsewhere it stays on its line.
    pub fn read_more(&mut self) -> crate::error::Result<bool> {
        let Some(mut source) = self.source.take() else { return Ok(false) };
        let read = if source.grown() { self.keep_place(|e| source.update(e)) } else { Ok(false) };
        self.source = Some(source);
        read
    }

    /// Changes the entries, keeping the cursor's place as `read_more` says.
    fn keep_place<E>(&mut self, change: impl FnOnce(&mut Vec<Entry>) -> Result<bool, E>) -> Result<bool, E> {
        let rows = self.rows();
        let follow = self.cursor + 1 >= rows.len();
        let at = rows
            .get(self.cursor)
            .map(|r| (r.entry, self.cursor - rows.iter().position(|x| x.entry == r.entry).unwrap_or(self.cursor)));
        if !change(&mut self.entries)? {
            return Ok(false);
        }
        self.generation += 1;
        let rows = self.rows();
        self.cursor = match at {
            _ if follow => rows.len().saturating_sub(1),
            // An entry's rows can change (a message becomes its turn's summary), so its line is kept within it.
            Some((entry, offset)) => match rows.iter().position(|r| r.entry == entry) {
                Some(first) => {
                    let last = rows.iter().rposition(|r| r.entry == entry).unwrap_or(first);
                    (first + offset).min(last)
                }
                None => self.cursor.min(rows.len().saturating_sub(1)),
            },
            None => 0,
        };
        Ok(true)
    }

    /// Entries whose text holds the search, in order.
    pub fn found(&self) -> Vec<usize> {
        (0..self.entries.len()).filter(|&i| self.shown(i) && self.matches(&self.entries[i])).collect()
    }

    /// Moves to the next (or previous) match, wrapping around.
    pub fn next_match(&mut self, forward: bool) -> bool {
        let found = self.found();
        let here = self.entry().unwrap_or(0);
        let next = if forward {
            found.iter().find(|&&i| i > here).or(found.first())
        } else {
            found.iter().rev().find(|&&i| i < here).or(found.last())
        };
        match next.copied() {
            Some(i) => {
                self.reveal(i);
                true
            }
            None => false,
        }
    }

    /// The outline: prompts, tool calls and summaries, as entry indices.
    pub fn outline(&self) -> Vec<usize> {
        (0..self.entries.len())
            .filter(|&i| matches!(self.entries[i].kind, Kind::Prompt | Kind::Tool | Kind::Summary))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;

    fn sample() -> Transcript {
        let e = |kind, text: &str| Entry { kind, text: text.to_string() };
        Transcript::new(
            "t".into(),
            vec![
                e(Prompt, "Fix the bug"),
                e(Thinking, "hmm"),
                e(Text, "On it."),
                e(Tool, "Bash cargo test"),
                e(Output, &(1..=20).map(|n| n.to_string()).collect::<Vec<_>>().join("\n")),
                e(Summary, "Fixed.\nAll green."),
                e(Prompt, "Thanks"),
            ],
        )
    }

    #[test]
    fn rows_hide_details_until_toggled_and_cut_long_output() {
        let mut t = sample();
        let rows = t.rows();
        let parts: Vec<(Kind, Part)> = rows.iter().map(|r| (r.kind, r.part)).collect();
        assert_eq!(
            parts,
            [
                (Prompt, Part::Head),
                (Prompt, Part::Body(true)),
                (Text, Part::Body(true)),
                (Summary, Part::Head),
                (Summary, Part::Body(true)),
                (Summary, Part::Body(false)),
                (Prompt, Part::Gap),
                (Prompt, Part::Head),
                (Prompt, Part::Body(true)),
            ]
        );
        assert_eq!(t.cursor, rows.len() - 1, "opens at the end");
        t.toggle_details();
        let rows = t.rows();
        assert!(rows.iter().any(|r| r.kind == Thinking) && rows.iter().any(|r| r.kind == Tool));
        let output: Vec<&Row> = rows.iter().filter(|r| r.kind == Output).collect();
        assert_eq!(output.len(), OUTPUT_LINES);
        assert_eq!(output.last().unwrap().text, "… 9 more lines");
    }

    #[test]
    fn fenced_code_is_marked_with_its_fences() {
        let e = Entry { kind: Text, text: "Run:\n```sh\ncargo test\n```\nDone.".into() };
        let t = Transcript::new("t".into(), vec![e]);
        let code: Vec<bool> = t.rows().iter().map(|r| r.code).collect();
        assert_eq!(code, [false, true, true, true, false]);
    }

    #[test]
    fn turns_alternate_between_user_and_agent() {
        let mut t = sample();
        t.hidden.remove(&Tool);
        assert_eq!(Transcript::turns(&t.rows()), [0, 2, 8]);
        t.cursor = 0;
        t.jump_turn(true);
        assert_eq!(t.cursor, 2);
        t.jump_turn(true);
        assert_eq!(t.cursor, 8);
        t.jump_turn(true);
        assert_eq!(t.cursor, 8, "stays at the last turn");
        t.cursor = 5;
        t.jump_turn(false);
        assert_eq!(t.cursor, 2);
        t.move_by(-100);
        assert_eq!(t.cursor, 0);
    }

    #[test]
    fn search_filter_and_reveal() {
        let mut t = sample();
        t.hidden.remove(&Tool);
        t.query = "TEST".into();
        assert_eq!(t.found(), [3]);
        t.query = "20".into();
        assert!(t.found().is_empty(), "hidden details are not searched");
        t.query = "test".into();
        t.cursor = 0;
        assert!(t.next_match(true));
        assert_eq!(t.entry(), Some(3));
        assert!(t.next_match(true), "wraps around to the only match");
        t.only_matches = true;
        assert!(t.rows().iter().all(|r| r.entry == 3));
        // Reaching a hidden entry shows it.
        t.reveal(4);
        assert!(!t.hidden.contains(&Output) && !t.only_matches && t.rows()[t.cursor].entry == 4);
        t.hidden.insert(Prompt);
        t.refit(Some(0));
        assert_eq!(t.entry(), Some(2), "the nearest entry after hidden ones");
        assert_eq!(t.outline(), [0, 3, 5, 6]);
    }

    #[test]
    fn refresh_follows_the_end_or_keeps_the_line() {
        let mut t = sample();
        let mut more = t.entries.clone();
        more.push(Entry { kind: Summary, text: "You're welcome.".into() });
        t.keep_place(|e| Ok::<_, ()>(std::mem::replace(e, more.clone()) != more)).unwrap();
        assert_eq!(t.entry(), Some(7), "at the end, it follows");
        t.cursor = 6; // "All green." inside the first summary
        let line = t.rows()[6].text.clone();
        // The summary turns into a plain message once the agent says more in that turn.
        more[5].kind = Text;
        more.push(Entry { kind: Prompt, text: "Bye".into() });
        t.keep_place(|e| Ok::<_, ()>(std::mem::replace(e, more.clone()) != more)).unwrap();
        assert_eq!(t.rows()[t.cursor].text, line, "elsewhere it stays on its line");
    }
}
