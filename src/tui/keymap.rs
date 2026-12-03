//! Key notation and the keymap: single keys and multi-key sequences.

use std::collections::BTreeMap;
use std::fmt;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::action::Action;
use crate::error::{Error, Result};

/// One key press, normalised so that `G` and `shift-g` are the same thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
}

impl Key {
    pub fn plain(code: KeyCode) -> Key {
        Key { code, ctrl: false, alt: false }
    }

    pub fn char(c: char) -> Key {
        Key::plain(KeyCode::Char(c))
    }

    /// Parses one key such as `j`, `G`, `ctrl-d`, `alt-x`, `enter`, `space`.
    pub fn parse(s: &str) -> Result<Key> {
        let bad = || Error::Config(format!("'{s}' is not a key (examples: j, G, ctrl-d, enter, space, shift-tab, f5)"));
        let mut rest = s;
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        loop {
            let lower = rest.to_ascii_lowercase();
            if let Some(r) = lower.strip_prefix("ctrl-").or_else(|| lower.strip_prefix("c-")).filter(|r| !r.is_empty())
            {
                ctrl = true;
                rest = &rest[rest.len() - r.len()..];
            } else if let Some(r) = lower.strip_prefix("alt-").filter(|r| !r.is_empty()) {
                alt = true;
                rest = &rest[rest.len() - r.len()..];
            } else if let Some(r) = lower.strip_prefix("shift-").filter(|r| !r.is_empty()) {
                shift = true;
                rest = &rest[rest.len() - r.len()..];
            } else {
                break;
            }
        }
        let mut chars = rest.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(c), None) if !c.is_control() => KeyCode::Char(if shift {
                c.to_ascii_uppercase()
            } else if ctrl {
                c.to_ascii_lowercase()
            } else {
                c
            }),
            _ => match rest.to_ascii_lowercase().as_str() {
                "enter" | "return" | "cr" => KeyCode::Enter,
                "esc" | "escape" => KeyCode::Esc,
                "tab" if shift => KeyCode::BackTab,
                "tab" => KeyCode::Tab,
                "backtab" => KeyCode::BackTab,
                "space" => KeyCode::Char(' '),
                "backspace" | "bs" => KeyCode::Backspace,
                "delete" | "del" => KeyCode::Delete,
                "insert" | "ins" => KeyCode::Insert,
                "up" => KeyCode::Up,
                "down" => KeyCode::Down,
                "left" => KeyCode::Left,
                "right" => KeyCode::Right,
                "home" => KeyCode::Home,
                "end" => KeyCode::End,
                "pageup" | "pgup" => KeyCode::PageUp,
                "pagedown" | "pgdn" => KeyCode::PageDown,
                f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) => {
                    KeyCode::F(f[1..].parse().map_err(|_| bad())?)
                }
                _ => return Err(bad()),
            },
        };
        Ok(Key { code, ctrl, alt })
    }

    /// Parses a sequence such as `g g` or `y b`.
    pub fn parse_seq(s: &str) -> Result<Vec<Key>> {
        let keys: Vec<Key> = s.split_whitespace().map(Key::parse).collect::<Result<_>>()?;
        if keys.is_empty() {
            return Err(Error::Config("a key binding must not be empty (use [] to unbind an action)".to_string()));
        }
        Ok(keys)
    }
}

impl From<KeyEvent> for Key {
    fn from(e: KeyEvent) -> Key {
        let ctrl = e.modifiers.contains(KeyModifiers::CONTROL);
        let code = match e.code {
            KeyCode::Char(c) if e.modifiers.contains(KeyModifiers::SHIFT) && !ctrl => {
                KeyCode::Char(c.to_ascii_uppercase())
            }
            KeyCode::Char(c) if ctrl => KeyCode::Char(c.to_ascii_lowercase()),
            KeyCode::Tab if e.modifiers.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
            other => other,
        };
        Key { code, ctrl, alt: e.modifiers.contains(KeyModifiers::ALT) }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("ctrl-")?;
        }
        if self.alt {
            f.write_str("alt-")?;
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("space"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::Enter => f.write_str("enter"),
            KeyCode::Esc => f.write_str("esc"),
            KeyCode::Tab => f.write_str("tab"),
            KeyCode::BackTab => f.write_str("shift-tab"),
            KeyCode::Backspace => f.write_str("backspace"),
            KeyCode::Delete => f.write_str("delete"),
            KeyCode::Insert => f.write_str("insert"),
            KeyCode::Up => f.write_str("up"),
            KeyCode::Down => f.write_str("down"),
            KeyCode::Left => f.write_str("left"),
            KeyCode::Right => f.write_str("right"),
            KeyCode::Home => f.write_str("home"),
            KeyCode::End => f.write_str("end"),
            KeyCode::PageUp => f.write_str("pageup"),
            KeyCode::PageDown => f.write_str("pagedown"),
            KeyCode::F(n) => write!(f, "f{n}"),
            _ => f.write_str("?"),
        }
    }
}

/// Renders a sequence the way it is written in the configuration.
pub fn seq_to_string(seq: &[Key]) -> String {
    seq.iter().map(Key::to_string).collect::<Vec<_>>().join(" ")
}

/// Result of feeding one key to the keymap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    /// The keys typed so far complete a binding.
    Action(Action),
    /// The keys typed so far start one or more bindings; wait for more.
    Pending,
    /// Nothing is bound to this.
    Unbound,
}

/// All bindings, defaults plus the user's overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: Vec<(Vec<Key>, Action)>,
}

impl Keymap {
    /// Builds the keymap. Each entry of `overrides` replaces every default
    /// key of that action; an empty list unbinds it.
    pub fn new(overrides: &BTreeMap<String, Vec<String>>) -> Result<Keymap> {
        if let Some(unknown) = overrides.keys().find(|k| Action::from_name(k).is_none()) {
            return Err(Error::Config(format!(
                "keys.{unknown} is not an action (run `tms print-config --keys` for the list)"
            )));
        }
        let mut bindings: Vec<(Vec<Key>, Action)> = Vec::new();
        for &action in Action::ALL {
            let keys: Vec<String> = match overrides.get(action.name()) {
                Some(list) => list.clone(),
                None => action.default_keys().iter().map(|k| k.to_string()).collect(),
            };
            for k in keys {
                let seq = Key::parse_seq(&k).map_err(|e| Error::Config(format!("keys.{}: {e}", action.name())))?;
                for (other, owner) in &bindings {
                    let shared = other.len().min(seq.len());
                    if other[..shared] == seq[..shared] && *owner != action {
                        let what =
                            if other.len() == seq.len() { "is also bound to" } else { "overlaps with a binding of" };
                        return Err(Error::Config(format!(
                            "key '{}' of action '{}' {what} '{}' ('{}'); rebind or unbind one of them",
                            seq_to_string(&seq),
                            action.name(),
                            owner.name(),
                            seq_to_string(other)
                        )));
                    }
                }
                if !bindings.iter().any(|(s, a)| *s == seq && *a == action) {
                    bindings.push((seq, action));
                }
            }
        }
        Ok(Keymap { bindings })
    }

    /// Looks up the keys typed so far.
    pub fn lookup(&self, typed: &[Key]) -> Lookup {
        let mut pending = false;
        for (seq, action) in &self.bindings {
            if seq.as_slice() == typed {
                return Lookup::Action(*action);
            }
            pending |= seq.len() > typed.len() && seq[..typed.len()] == *typed;
        }
        if pending {
            Lookup::Pending
        } else {
            Lookup::Unbound
        }
    }

    /// The keys bound to an action, as written in the configuration.
    pub fn keys_for(&self, action: Action) -> Vec<String> {
        self.bindings.iter().filter(|(_, a)| *a == action).map(|(s, _)| seq_to_string(s)).collect()
    }

    /// The first key bound to an action, for hints. Empty when unbound.
    pub fn hint(&self, action: Action) -> String {
        self.keys_for(action).into_iter().next().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> Key {
        Key::from(KeyEvent::new(code, mods))
    }

    #[test]
    fn notation_round_trips() {
        for s in [
            "j",
            "G",
            "ctrl-d",
            "alt-x",
            "ctrl-alt-x",
            "enter",
            "esc",
            "tab",
            "shift-tab",
            "space",
            "backspace",
            "delete",
            "insert",
            "up",
            "down",
            "left",
            "right",
            "home",
            "end",
            "pageup",
            "pagedown",
            "f5",
            "/",
            ">",
            "?",
            ":",
        ] {
            assert_eq!(Key::parse(s).unwrap().to_string(), s, "{s}");
        }
        assert_eq!(Key::parse("shift-g").unwrap(), Key::char('G'));
        assert_eq!(Key::parse("C-d").unwrap(), Key::parse("ctrl-d").unwrap());
        assert_eq!(Key::parse("Ctrl-D").unwrap(), Key::parse("ctrl-d").unwrap());
        assert_eq!(Key::parse("return").unwrap().code, KeyCode::Enter);
        assert_eq!(Key::parse("backtab").unwrap().code, KeyCode::BackTab);
        assert_eq!(Key::parse("-").unwrap(), Key::char('-'));
        assert_eq!(Key::plain(KeyCode::Null).to_string(), "?");
        for bad in ["", "ctrl-", "hyper-x", "f13", "f0", "fx", "enterr", "jj"] {
            let e = Key::parse(bad).unwrap_err();
            assert!(e.to_string().contains("is not a key"), "{bad}: {e}");
        }
    }

    #[test]
    fn sequences() {
        assert_eq!(Key::parse_seq("g g").unwrap(), vec![Key::char('g'), Key::char('g')]);
        assert_eq!(seq_to_string(&Key::parse_seq(" y   b ").unwrap()), "y b");
        assert!(Key::parse_seq("  ").is_err());
        assert!(Key::parse_seq("g nope").is_err());
    }

    #[test]
    fn terminal_events_are_normalised() {
        assert_eq!(ev(KeyCode::Char('g'), KeyModifiers::SHIFT), Key::char('G'));
        assert_eq!(ev(KeyCode::Char('G'), KeyModifiers::SHIFT), Key::char('G'));
        assert_eq!(ev(KeyCode::Char('D'), KeyModifiers::CONTROL), Key::parse("ctrl-d").unwrap());
        assert_eq!(ev(KeyCode::Tab, KeyModifiers::SHIFT).code, KeyCode::BackTab);
        assert_eq!(ev(KeyCode::Char('x'), KeyModifiers::ALT), Key::parse("alt-x").unwrap());
        assert_eq!(ev(KeyCode::Enter, KeyModifiers::NONE), Key::plain(KeyCode::Enter));
    }

    #[test]
    fn defaults_resolve_single_keys_and_sequences() {
        let km = Keymap::new(&BTreeMap::new()).unwrap();
        assert_eq!(km.lookup(&[Key::char('j')]), Lookup::Action(Action::Down));
        assert_eq!(km.lookup(&[Key::plain(KeyCode::Down)]), Lookup::Action(Action::Down));
        assert_eq!(km.lookup(&[Key::char('g')]), Lookup::Pending);
        assert_eq!(km.lookup(&[Key::char('g'), Key::char('g')]), Lookup::Action(Action::Top));
        assert_eq!(km.lookup(&[Key::char('g'), Key::char('x')]), Lookup::Unbound);
        assert_eq!(km.lookup(&[Key::char('y')]), Lookup::Pending);
        assert_eq!(km.lookup(&[Key::char('y'), Key::char('b')]), Lookup::Action(Action::CopyBranch));
        assert_eq!(km.lookup(&[Key::char('Z')]), Lookup::Unbound);
        assert_eq!(km.keys_for(Action::Top), vec!["g g", "home"]);
        assert_eq!(km.hint(Action::Approve), "a");
        for a in Action::ALL {
            assert!(!km.keys_for(*a).is_empty(), "{} has no default key", a.name());
        }
    }

    #[test]
    fn overrides_replace_and_unbind() {
        let over = BTreeMap::from([
            ("down".to_string(), vec!["n".to_string(), "ctrl-n".to_string(), "n".to_string()]),
            ("new".to_string(), vec![]),
            ("help".to_string(), vec!["f1".to_string()]),
        ]);
        let km = Keymap::new(&over).unwrap();
        assert_eq!(km.lookup(&[Key::char('n')]), Lookup::Action(Action::Down));
        assert_eq!(km.lookup(&[Key::char('j')]), Lookup::Unbound, "defaults of an overridden action are gone");
        assert_eq!(km.keys_for(Action::Down), vec!["n", "ctrl-n"]);
        assert!(km.keys_for(Action::New).is_empty());
        assert_eq!(km.hint(Action::New), "");
        assert_eq!(km.lookup(&[Key::plain(KeyCode::F(1))]), Lookup::Action(Action::Help));
    }

    #[test]
    fn conflicts_and_mistakes_are_rejected() {
        let cases = [
            (("jump", vec!["x"]), "keys.jump is not an action"),
            (("down", vec!["k"]), "key 'k' of action 'up' is also bound to 'down'"),
            (("down", vec!["g"]), "key 'g g' of action 'top' overlaps with a binding of 'down' ('g')"),
            (("help", vec!["y y y"]), "overlaps with a binding of 'copy-id'"),
            (("help", vec!["hyper-x"]), "keys.help: config: 'hyper-x' is not a key"),
            (("help", vec![""]), "must not be empty"),
        ];
        for ((action, keys), expect) in cases {
            let over = BTreeMap::from([(action.to_string(), keys.iter().map(|k| k.to_string()).collect())]);
            let e = Keymap::new(&over).unwrap_err().to_string();
            assert!(e.contains(expect), "{action} {keys:?}: {e}");
        }
    }
}
