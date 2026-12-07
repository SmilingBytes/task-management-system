//! Running agents' terminals drawn inside banai, in panes like the watch view.
//! Their screens are read from tmux and typing is sent back to it.

use std::cell::Cell;

use ratatui::crossterm::event::KeyCode;

use super::keymap::Key;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    /// The agent's session name.
    pub name: String,
    /// Its screen as tmux captured it, colour codes included.
    pub lines: Vec<String>,
    pub cursor: Option<(u16, u16)>,
    /// The size its pane was last drawn at, set while drawing.
    pub size: Cell<(u16, u16)>,
    /// The size its tmux window was given.
    pub sized: (u16, u16),
    /// Its tmux session has ended.
    pub gone: bool,
}

impl Term {
    pub fn new(name: String) -> Term {
        Term { name, lines: Vec::new(), cursor: None, size: Cell::new((0, 0)), sized: (0, 0), gone: false }
    }

    /// A task shell (`Launcher::shell_session` names them `shell-…`), not an agent.
    pub fn is_shell(&self) -> bool {
        self.name.starts_with("shell-")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub terms: Vec<Term>,
    /// The pane that typing goes to.
    pub focus: usize,
}

impl Live {
    /// Moves the focus by `by` panes; panes sit two to a row, so ±2 is up or down.
    pub fn move_focus(&mut self, by: isize) {
        let at = self.focus as isize + by;
        if (0..self.terms.len() as isize).contains(&at) {
            self.focus = at as usize;
        }
    }
}

/// Whether a running Claude Code agent waits on a person: a permission to
/// approve, a question or form to answer. A port of herdr's Claude detection
/// manifest (herdrdev/herdr `src/detect/manifests/claude.toml`): the live
/// bottom of the screen is read and rules are tried by priority, so a turn in
/// progress or the idle prompt box outranks older prompt text still on screen.
// shortcut: Claude Code's screens only, no OSC title; another runner needs rules of its own.
pub fn needs_you(screen: &[String]) -> bool {
    let lines: Vec<String> = screen
        .iter()
        .map(|l| super::ansi::line(l).spans.iter().map(|s| s.content.as_ref()).collect::<String>().to_lowercase())
        .collect();
    let has = |region: &[String], s: &str| region.iter().any(|l| l.contains(s));
    let rules: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].trim_start().starts_with("───")).collect();
    let after_rule = rules.last().map_or(&lines[..], |&i| &lines[i + 1..]);
    let filled: Vec<String> = lines.iter().filter(|l| !l.trim().is_empty()).cloned().collect();
    let bottom = &filled[filled.len().saturating_sub(12)..];

    // Blocked forms: AskUserQuestion, selections and confirmations (priority 980).
    let form_footer = |l: &str| {
        l.contains("esc to cancel")
            && (l.contains("enter to confirm")
                || l.contains("enter to select") && NAVIGATE.iter().any(|n| l.contains(n)))
    };
    let form = has(after_rule, "esc to cancel")
        && (has(after_rule, "enter to confirm")
            || has(after_rule, "enter to select") && NAVIGATE.iter().any(|n| has(after_rule, n)));
    // The same footer above a named session's divider and its task panel.
    let named_form = lines.iter().rposition(|l| form_footer(l)).is_some_and(|at| {
        lines[at + 1..].iter().map(|l| l.trim()).all(|l| {
            l.is_empty() || l.starts_with("───") || l.contains(" tasks (") || l.starts_with(['◻', '◼', '✔', '…'])
        })
    });
    let workflow = has(&lines, "run a dynamic workflow?") && has(&lines, "esc to cancel");
    let mcp = has(&lines, "esc to cancel")
        && lines.iter().any(|l| l.trim().starts_with("mcp server ") && l.trim_end().ends_with("requests your input"))
        && lines.iter().any(|l| {
            let l = l.trim().trim_start_matches('❯').trim_start();
            l.starts_with("accept") || l.starts_with("decline")
        });
    if form || named_form || workflow || mcp {
        return true;
    }
    // A turn in progress (970).
    if bottom.iter().any(|l| working_line(l)) {
        return false;
    }
    // The idle prompt box, between the last two rules (950).
    if let [.., top, end] = rules[..] {
        let body = &lines[top + 1..end];
        let dialog =
            ["enter to select", "esc to cancel", "tab/arrow keys", "arrow keys to navigate", "↑/↓ to navigate"];
        if body.iter().any(|l| l.trim_start().starts_with('❯')) && !dialog.iter().any(|d| has(body, d)) {
            return false;
        }
    }
    // Permission prompts with their numbered choices (850, 840).
    let option = |l: &String| {
        let l = l.trim().trim_start_matches('❯').trim_start();
        l.starts_with("yes") || ["1. yes", "2. yes", "2. no", "3. no"].iter().any(|o| l.starts_with(o))
    };
    let proceed = has(&lines, "do you want to proceed?");
    let bash = ["bash command", "bash(", "contains expansion", "tab to amend", "ctrl+e to explain"];
    if proceed && bash.iter().any(|b| has(&lines, b)) && lines.iter().any(option) {
        return true;
    }
    if has(after_rule, "do you want to proceed?") && has(after_rule, "esc to cancel") && after_rule.iter().any(option) {
        return true;
    }
    // Older prompt layouts (300), unless an empty prompt line shows Claude waits for typing.
    let asks = |q: &str| has(&lines, q) && (has(&lines, "yes") || has(&lines, "❯"));
    let legacy = asks("do you want to")
        || asks("would you like to")
        || [
            "waiting for permission",
            "do you want to allow this connection?",
            "tab to amend",
            "ctrl+e to explain",
            "review your answers",
            "skip interview and plan immediately",
        ]
        .iter()
        .any(|s| has(&lines, s))
        || proceed && has(&lines, "esc to cancel");
    legacy && !lines.iter().any(|l| l.trim() == "❯")
}

/// The navigation hints of Claude Code's selection footers.
const NAVIGATE: &[&str] = &[
    "tab/arrow keys to navigate",
    "arrow keys to navigate",
    "arrows to navigate",
    "↑/↓ to navigate",
    "↑↓ to navigate",
];

/// A line Claude Code shows while a turn runs: the mode line with "esc to
/// interrupt", or a spinner line such as `✻ Baking… (12s · ↓ 3k tokens)`.
fn working_line(l: &str) -> bool {
    let t = l.trim_start();
    if t.starts_with(['⏸', '⏵']) && t.contains("esc to interrupt") {
        return true;
    }
    let mut chars = t.chars();
    let spinner = chars.next().is_some_and(|c| ['*', '·', '✢', '✳', '✶', '✻', '✽'].contains(&c));
    let rest = chars.as_str();
    spinner
        && rest.starts_with([' ', '\t'])
        && rest.split_once('…').is_some_and(|(_, after)| {
            let after = after.trim_start();
            after.is_empty()
                || after.strip_prefix('(').is_some_and(|n| {
                    let digits = n.chars().take_while(char::is_ascii_digit).count();
                    digits > 0 && n[digits..].starts_with(['s', 'm', 'h'])
                })
        })
}

/// A key typed into an agent as tmux `send-keys` words: a key name such as
/// `C-c` or `Enter`, or (`true`) text to type as it is.
pub fn tmux_key(key: Key) -> Option<(String, bool)> {
    let named = match key.code {
        KeyCode::Char(c) if !key.ctrl && !key.alt => return Some((c.to_string(), true)),
        KeyCode::Char(' ') => "Space".to_string(),
        KeyCode::Char(c) => c.to_ascii_lowercase().to_string(),
        KeyCode::Enter => "Enter".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::BackTab => "BTab".into(),
        KeyCode::Backspace => "BSpace".into(),
        KeyCode::Esc => "Escape".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PPage".into(),
        KeyCode::PageDown => "NPage".into(),
        KeyCode::Delete => "DC".into(),
        KeyCode::Insert => "IC".into(),
        KeyCode::F(n) => format!("F{n}"),
        _ => return None,
    };
    let ctrl = if key.ctrl { "C-" } else { "" };
    let alt = if key.alt { "M-" } else { "" };
    Some((format!("{ctrl}{alt}{named}"), false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_tmux_words() {
        let k = |s: &str| tmux_key(Key::parse(s).unwrap());
        assert_eq!(k("a"), Some(("a".into(), true)));
        assert_eq!(k("A"), Some(("A".into(), true)));
        assert_eq!(k("ctrl-c"), Some(("C-c".into(), false)));
        assert_eq!(k("enter"), Some(("Enter".into(), false)));
        assert_eq!(k("esc"), Some(("Escape".into(), false)));
        assert_eq!(k("shift-tab"), Some(("BTab".into(), false)));
        assert_eq!(k("alt-x"), Some(("M-x".into(), false)));
        assert_eq!(k("pagedown"), Some(("NPage".into(), false)));
    }

    fn s(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    const RULE: &str = "────────────────────────────────────────";

    #[test]
    fn permission_prompts_need_you() {
        let bash = s(&format!(
            "⏺ Bash(rm -rf target)\n{RULE}\n Bash command\n   rm -rf target\n   Remove build output\n\n Do you want to proceed?\n \x1b[36m❯\x1b[0m 1. Yes\n   2. Yes, and don't ask again for: rm\n   3. No\n\n Esc to cancel · Tab to amend · ctrl+e to explain"
        ));
        assert!(needs_you(&bash));
        let edit =
            s(&format!("{RULE}\n Edit file\n src/a.rs\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n Esc to cancel"));
        assert!(needs_you(&edit));
    }

    #[test]
    fn questions_and_forms_need_you() {
        let ask = s(&format!(
            "{RULE}\n ☐ Database\n Which database?\n ❯ 1. Postgres\n   2. SQLite\n Enter to select · ↑/↓ to navigate · Esc to cancel"
        ));
        assert!(needs_you(&ask));
        // banai names its agents, so a divider with the name follows the footer.
        let named = s(&format!(
            "{RULE}\n Which database?\n ❯ 1. Postgres\n Enter to select · Tab/Arrow keys to navigate · Esc to cancel\n\n──────── dev-feat-t-1-be ─"
        ));
        assert!(needs_you(&named));
        let mcp = s("MCP server \"github\" requests your input\n ❯ Accept\n   Decline\n Esc to cancel");
        assert!(needs_you(&mcp));
    }

    #[test]
    fn working_and_idle_screens_do_not() {
        let working = s(&format!(
            "✻ Baking… (12s · ↓ 3.1k tokens)\n{RULE}\n❯ \n{RULE}\n  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt"
        ));
        assert!(!needs_you(&working));
        // Claude ended its turn with a question in prose: the prompt box is idle, waiting for typing.
        let idle = s(&format!(
            "  Do you want to keep the old name? Yes or no.\n✻ Worked for 5m 0s · done\n──── dev-feat-t-1-be ─\n❯ \n{RULE}\n  ⏵⏵ auto mode on (shift+tab to cycle)"
        ));
        assert!(!needs_you(&idle));
        // A permission answered earlier, now scrolled above a running turn.
        let answered = s(&format!("Do you want to proceed?\n❯ 1. Yes\n✶ Running tests… (3s)\n{RULE}\n❯ \n{RULE}"));
        assert!(!needs_you(&answered));
        assert!(!needs_you(&[]));
        assert!(working_line("✳ Thinking…"));
        assert!(!working_line("✻ Worked for 5m 0s · done"));
    }

    #[test]
    fn focus_moves_within_the_grid() {
        let mut live = Live { terms: (0..3).map(|n| Term::new(n.to_string())).collect(), focus: 0 };
        live.move_focus(2);
        assert_eq!(live.focus, 2, "down: below the first");
        live.move_focus(1);
        assert_eq!(live.focus, 2, "nothing to the right");
        live.move_focus(-1);
        assert_eq!(live.focus, 1);
        live.move_focus(-2);
        assert_eq!(live.focus, 1, "nothing above");
    }
}
