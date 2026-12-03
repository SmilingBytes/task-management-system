//! Icons in three tiers: Nerd Font glyphs, plain Unicode, and ASCII.

use std::collections::BTreeMap;

use crate::error::{Error, Result};

/// Which tier of glyphs to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconSet {
    Nerd,
    Unicode,
    Ascii,
}

impl IconSet {
    pub fn as_str(self) -> &'static str {
        match self {
            IconSet::Nerd => "nerd",
            IconSet::Unicode => "unicode",
            IconSet::Ascii => "ascii",
        }
    }

    pub fn parse(s: &str) -> Option<IconSet> {
        match s {
            "nerd" => Some(IconSet::Nerd),
            "unicode" => Some(IconSet::Unicode),
            "ascii" => Some(IconSet::Ascii),
            _ => None,
        }
    }
}

/// `(name, nerd, unicode, ascii)` for every icon the UI draws.
pub const TABLE: &[(&str, &str, &str, &str)] = &[
    ("logo", "\u{f0ae}", "▦", "#"),
    ("backlog", "\u{f01c}", "○", "o"),
    ("ready", "\u{f10c}", "◎", "o"),
    ("in-progress", "\u{f192}", "◐", "*"),
    ("review", "\u{f06e}", "◑", "?"),
    ("done", "\u{f058}", "●", "x"),
    ("blocked", "\u{f05e}", "⊘", "!"),
    ("paused", "\u{f04c}", "⏸", "="),
    ("agent", "\u{f06a9}", "◆", "@"),
    ("working", "\u{f04b}", "▶", ">"),
    ("starting", "\u{f252}", "◌", "~"),
    ("stale", "\u{f071}", "△", "!"),
    ("submitted", "\u{f00c}", "✓", "+"),
    ("stopped", "\u{f04d}", "■", "#"),
    ("released", "\u{f08b}", "↩", "<"),
    ("branch", "\u{e0a0}", "⎇", "Y"),
    ("project", "\u{f07b}", "▣", "#"),
    ("model", "\u{f0e7}", "✦", "*"),
    ("link", "\u{f0c1}", "↗", "^"),
    ("checked", "\u{f046}", "✓", "[x]"),
    ("unchecked", "\u{f096}", "○", "[ ]"),
    ("cost", "\u{f155}", "$", "$"),
    ("tokens", "\u{f1c0}", "≋", "~"),
    ("clock", "\u{f017}", "◷", "@"),
    ("search", "\u{f002}", "⌕", "/"),
    ("note", "\u{f075}", "✎", "-"),
    ("decision", "\u{f0eb}", "◈", "*"),
    ("feedback", "\u{f0e5}", "↺", "<"),
    ("evidence", "\u{f15c}", "▤", "="),
    ("pass", "\u{f00c}", "✓", "ok"),
    ("fail", "\u{f00d}", "✗", "XX"),
    ("info", "\u{f05a}", "·", "."),
    ("warn", "\u{f071}", "▲", "!"),
    ("error", "\u{f057}", "✗", "X"),
    ("urgent", "\u{f06d}", "‼", "!!"),
    ("high", "\u{f062}", "↑", "^"),
    ("normal", "\u{f068}", "–", "-"),
    ("low", "\u{f063}", "↓", "v"),
    ("selected", "\u{f054}", "▸", ">"),
    ("backend", "\u{f233}", "▥", "B"),
    ("frontend", "\u{f108}", "▢", "F"),
    // Configuration categories (agent uses the agent icon above).
    ("ui", "\u{f1fc}", "◐", "%"),
    ("time", "\u{f017}", "◷", "@"),
    ("rewrite", "\u{f0d0}", "✦", "+"),
    ("hosts", "\u{f120}", "▭", "#"),
    ("runners", "\u{f135}", "➤", ">"),
    ("keys", "\u{f11c}", "⊞", "k"),
    ("icons", "\u{f03e}", "◇", "*"),
    ("prompts", "\u{f040}", "✎", "~"),
    ("pricing", "\u{f0d6}", "¤", "$"),
    ("file", "\u{f15b}", "≡", "="),
];

/// Icon lookup for one tier, with the user's overrides applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Icons {
    pub set: IconSet,
    overrides: BTreeMap<String, String>,
}

impl Icons {
    pub fn new(set: IconSet, overrides: &BTreeMap<String, String>) -> Result<Icons> {
        if let Some(unknown) = overrides.keys().find(|k| !TABLE.iter().any(|(n, ..)| n == k)) {
            return Err(Error::Config(format!(
                "icons.{unknown} is not an icon name (run `tms config --icons` for the list)"
            )));
        }
        Ok(Icons { set, overrides: overrides.clone() })
    }

    /// Plain ASCII icons without overrides.
    pub fn ascii() -> Icons {
        Icons { set: IconSet::Ascii, overrides: BTreeMap::new() }
    }

    /// The glyph for `name`, or an empty string for an unknown name.
    pub fn get(&self, name: &str) -> &str {
        if let Some(o) = self.overrides.get(name) {
            return o;
        }
        TABLE
            .iter()
            .find(|(n, ..)| *n == name)
            .map(|(_, nerd, unicode, ascii)| match self.set {
                IconSet::Nerd => *nerd,
                IconSet::Unicode => *unicode,
                IconSet::Ascii => *ascii,
            })
            .unwrap_or("")
    }
}

/// Decides the icon tier from the configured value, the remembered answer
/// and the environment. Returns the tier and whether the first-run question
/// should be asked.
pub fn choose(configured: &str, remembered: Option<&str>, get: &dyn Fn(&str) -> Option<String>) -> (IconSet, bool) {
    if let Some(forced) = get("TMS_ICONS").as_deref().and_then(IconSet::parse) {
        return (forced, false);
    }
    if let Some(set) = IconSet::parse(configured) {
        return (set, false);
    }
    if let Some(set) = remembered.and_then(IconSet::parse) {
        return (set, false);
    }
    let locale =
        ["LC_ALL", "LC_CTYPE", "LANG"].iter().filter_map(|k| get(k)).find(|v| !v.is_empty()).unwrap_or_default();
    let utf8 = locale.to_lowercase().replace('-', "").contains("utf8");
    let console = get("TERM").as_deref() == Some("linux");
    if !utf8 || console {
        (IconSet::Ascii, false)
    } else {
        (IconSet::Nerd, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn every_icon_has_three_tiers_and_ascii_is_ascii() {
        let mut names = std::collections::BTreeSet::new();
        for (name, nerd, unicode, ascii) in TABLE {
            assert!(names.insert(*name), "duplicate icon {name}");
            assert!(!nerd.is_empty() && !unicode.is_empty() && !ascii.is_empty(), "{name}");
            assert!(ascii.is_ascii(), "{name}");
            assert!(unicode.width() <= 2, "{name}");
            assert_eq!(nerd.chars().count(), 1, "{name}");
        }
    }

    #[test]
    fn lookup_by_tier_with_overrides() {
        let none = BTreeMap::new();
        assert_eq!(Icons::new(IconSet::Unicode, &none).unwrap().get("done"), "●");
        assert_eq!(Icons::new(IconSet::Nerd, &none).unwrap().get("done"), "\u{f058}");
        assert_eq!(Icons::ascii().get("done"), "x");
        assert_eq!(Icons::ascii().get("no-such-icon"), "");
        let over = BTreeMap::from([("done".to_string(), "D".to_string())]);
        let icons = Icons::new(IconSet::Nerd, &over).unwrap();
        assert_eq!(icons.get("done"), "D");
        assert_eq!(icons.get("ready"), "\u{f10c}");
        let bad = BTreeMap::from([("dnoe".to_string(), "D".to_string())]);
        assert!(Icons::new(IconSet::Nerd, &bad).unwrap_err().to_string().contains("icons.dnoe"));
    }

    #[test]
    fn tier_names_round_trip() {
        for set in [IconSet::Nerd, IconSet::Unicode, IconSet::Ascii] {
            assert_eq!(IconSet::parse(set.as_str()), Some(set));
        }
        assert_eq!(IconSet::parse("auto"), None);
    }

    #[test]
    fn choosing_a_tier() {
        let utf8 = [("LANG", "en_US.UTF-8"), ("TERM", "xterm-256color")];
        // First run in a capable terminal: assume Nerd and ask.
        assert_eq!(choose("auto", None, &env(&utf8)), (IconSet::Nerd, true));
        // A remembered answer or an explicit setting is final.
        assert_eq!(choose("auto", Some("unicode"), &env(&utf8)), (IconSet::Unicode, false));
        assert_eq!(choose("ascii", Some("unicode"), &env(&utf8)), (IconSet::Ascii, false));
        // The environment variable beats everything.
        let forced = [("LANG", "en_US.UTF-8"), ("TMS_ICONS", "unicode")];
        assert_eq!(choose("nerd", Some("nerd"), &env(&forced)), (IconSet::Unicode, false));
        let junk = [("LANG", "en_US.UTF-8"), ("TMS_ICONS", "sparkles")];
        assert_eq!(choose("auto", None, &env(&junk)), (IconSet::Nerd, true));
        // No UTF-8 or the bare Linux console: fall back to ASCII silently.
        assert_eq!(choose("auto", None, &env(&[("LANG", "C")])), (IconSet::Ascii, false));
        assert_eq!(choose("auto", None, &env(&[])), (IconSet::Ascii, false));
        assert_eq!(choose("auto", None, &env(&[("LANG", "en_US.utf8"), ("TERM", "linux")])), (IconSet::Ascii, false));
        assert_eq!(choose("auto", None, &env(&[("LC_ALL", "C.UTF-8"), ("LANG", "C")])), (IconSet::Nerd, true));
    }
}
