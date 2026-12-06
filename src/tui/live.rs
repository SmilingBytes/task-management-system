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
