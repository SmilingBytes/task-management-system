//! Colour themes.

use std::collections::BTreeMap;

use ratatui::style::Color;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

macro_rules! theme_fields {
    ($($field:ident),+ $(,)?) => {
        /// A theme as written in TOML: every colour optional, plus a base.
        #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct ThemeDef {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub base: Option<String>,
            $(
                #[serde(default, skip_serializing_if = "Option::is_none")]
                pub $field: Option<String>,
            )+
        }

        /// A fully resolved theme.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Theme {
            $(pub $field: Color,)+
        }

        impl ThemeDef {
            /// Fills this definition's gaps from `base`.
            fn inherit(&mut self, base: &ThemeDef) {
                $(if self.$field.is_none() { self.$field = base.$field.clone(); })+
            }

            fn build(&self, name: &str) -> Result<Theme> {
                Ok(Theme {
                    $($field: {
                        let raw = self.$field.as_deref().ok_or_else(|| Error::Config(format!(
                            "theme '{name}' does not define '{}' (set it or name a base theme)", stringify!($field)
                        )))?;
                        parse_color(raw).ok_or_else(|| Error::Config(format!(
                            "theme '{name}': {} = \"{raw}\" is not a colour (expected \"#rrggbb\")", stringify!($field)
                        )))?
                    },)+
                })
            }
        }
    };
}

theme_fields!(
    bg, panel, border, focus, text, muted, faint, accent, selection, green, yellow, red, blue, magenta, cyan, orange
);

/// Parses `#rrggbb` or `#rgb`.
pub fn parse_color(s: &str) -> Option<Color> {
    let hex = s.trim().strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |i: usize, len: usize| u8::from_str_radix(&hex[i..i + len], 16).ok();
    match hex.len() {
        6 => Some(Color::Rgb(channel(0, 2)?, channel(2, 2)?, channel(4, 2)?)),
        3 => Some(Color::Rgb(channel(0, 1)? * 17, channel(1, 1)? * 17, channel(2, 1)? * 17)),
        _ => None,
    }
}

/// Resolves `name` against the table, following `base` links.
pub fn resolve(themes: &BTreeMap<String, ThemeDef>, name: &str) -> Result<Theme> {
    let mut def = themes.get(name).cloned().ok_or_else(|| {
        Error::Config(format!(
            "theme '{name}' is not defined (available: {})",
            themes.keys().cloned().collect::<Vec<_>>().join(", ")
        ))
    })?;
    let mut seen = vec![name.to_string()];
    let mut next = def.base.clone();
    while let Some(base_name) = next {
        if seen.contains(&base_name) {
            return Err(Error::Config(format!(
                "theme '{name}' has a circular base: {} -> {base_name}",
                seen.join(" -> ")
            )));
        }
        let base = themes
            .get(&base_name)
            .ok_or_else(|| Error::Config(format!("theme '{name}' is based on '{base_name}', which is not defined")))?;
        def.inherit(base);
        next = base.base.clone();
        seen.push(base_name);
    }
    def.build(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(base: Option<&str>, accent: Option<&str>) -> ThemeDef {
        ThemeDef { base: base.map(str::to_string), accent: accent.map(str::to_string), ..Default::default() }
    }

    fn full() -> ThemeDef {
        let c = Some("#102030".to_string());
        ThemeDef {
            base: None,
            bg: c.clone(),
            panel: c.clone(),
            border: c.clone(),
            focus: c.clone(),
            text: c.clone(),
            muted: c.clone(),
            faint: c.clone(),
            accent: c.clone(),
            selection: c.clone(),
            green: c.clone(),
            yellow: c.clone(),
            red: c.clone(),
            blue: c.clone(),
            magenta: c.clone(),
            cyan: c.clone(),
            orange: c,
        }
    }

    #[test]
    fn colours() {
        assert_eq!(parse_color("#1a1b26"), Some(Color::Rgb(0x1a, 0x1b, 0x26)));
        assert_eq!(parse_color(" #FFF "), Some(Color::Rgb(255, 255, 255)));
        for bad in ["1a1b26", "#12", "#gggggg", "#1234567", "red", "", "#+12345"] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn bases_chain_and_overrides_win() {
        let mut t = BTreeMap::new();
        t.insert("root".to_string(), full());
        t.insert("mid".to_string(), def(Some("root"), Some("#ff0000")));
        t.insert("leaf".to_string(), ThemeDef { bg: Some("#000".into()), ..def(Some("mid"), None) });
        let leaf = resolve(&t, "leaf").unwrap();
        assert_eq!(leaf.accent, Color::Rgb(255, 0, 0), "inherited from mid");
        assert_eq!(leaf.bg, Color::Rgb(0, 0, 0), "own value");
        assert_eq!(leaf.text, Color::Rgb(0x10, 0x20, 0x30), "inherited from root");
    }

    #[test]
    fn errors_name_the_problem() {
        let mut t = BTreeMap::new();
        t.insert("root".to_string(), full());
        t.insert("a".to_string(), def(Some("b"), None));
        t.insert("b".to_string(), def(Some("a"), None));
        t.insert("orphan".to_string(), def(Some("ghost"), None));
        t.insert("partial".to_string(), def(None, Some("#fff")));
        t.insert("ugly".to_string(), def(Some("root"), Some("pink")));
        t.insert("selfish".to_string(), def(Some("selfish"), None));
        let msg = |n: &str| resolve(&t, n).unwrap_err().to_string();
        assert!(msg("nope").contains("not defined (available: a, b,"));
        assert!(msg("a").contains("circular base: a -> b -> a"));
        assert!(msg("selfish").contains("circular"));
        assert!(msg("orphan").contains("based on 'ghost'"));
        assert!(msg("partial").contains("does not define 'bg'"));
        assert!(msg("ugly").contains("accent = \"pink\" is not a colour"));
    }
}
