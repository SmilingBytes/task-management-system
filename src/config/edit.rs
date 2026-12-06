//! Changing the configuration: one setting, one starting prompt template or
//! the whole file. Every change is validated as the merged configuration
//! before anything is written, and the file keeps its comments and layout.

use std::path::Path;

use super::icons::TABLE as ICONS;
use super::{Config, Paths};
use crate::error::{Error, Result};
use crate::tui::action::Action;
use crate::tui::keymap::Keymap;

/// Categories of settings, in the order they are listed. Theme colours are
/// left to the file: there are too many to list one by one.
pub const GROUPS: &[&str] = &["ui", "agent", "rewrite", "runners", "prompts", "keys", "time", "icons", "pricing"];

/// Fields of a price, in the order the configuration view's columns show them.
pub const PRICE_FIELDS: &[&str] = &["input", "output", "cache_write", "cache_write_1h", "cache_read", "context_window"];

/// What the plain settings mean.
const ABOUT: &[(&str, &str)] = &[
    ("ui.theme", "Colour theme"),
    ("ui.icons", "auto, nerd, unicode or ascii"),
    ("ui.mouse", "auto: clicks, wheel, key caps; on: also focus and scroll terminal panes; off: no mouse"),
    ("ui.backdrop_effect", "Screen behind popups: frost (tinted, text dissolved), tint (darkened) or fade (grey text)"),
    ("ui.backdrop_color", "Colour laid over the screen behind popups and boxed views, #rrggbb"),
    ("ui.backdrop_opacity", "How much of it covers that screen: 0 see-through, 100 solid"),
    ("ui.usages", "Footer token and cost total: all, today, or a length such as 1h, 24h, 30d, 90m, 2w"),
    ("ui.attach_view", "Attached agent terminals open fullscreen or boxed"),
    ("ui.resume_view", "Resumed agent terminals open fullscreen or boxed"),
    ("ui.watch_view", "Watched conversations open fullscreen or boxed"),
    ("ui.shell_view", "Task shells open fullscreen or boxed"),
    ("ui.refresh_ms", "How often the TUI looks for changes, in ms (at least 100)"),
    ("agent.lease_secs", "Seconds without a heartbeat before an agent is stale (at least 10)"),
    ("agent.require_evidence", "Agents must attach evidence before they submit"),
    ("agent.default_role", "Role of a newly started agent"),
    ("agent.default_runner", "Agent program a new agent runs"),
    ("agent.default_prompt", "Starting prompt template a new agent gets"),
    ("rewrite.runner", "Agent program that rewrites task details (its `print` command runs)"),
    ("rewrite.model", "Model it uses; empty: the runner's default"),
    ("rewrite.template", "Rewrite template preselected in the new-task form"),
    ("time.date_format", "strftime date pattern: %Y-%m-%d, %d/%m/%Y, %m/%d/%Y, %d %b %Y"),
    ("time.time_format", "24h (14:05) or 12h (2:05 PM)"),
    ("time.timezone", "IANA timezone: UTC, Europe/Berlin, America/New_York, Asia/Dhaka"),
    // Fields of every runner and price, by their last name.
    ("bin", "Program looked up on PATH"),
    ("start", "Command that starts it: {model} {prompt} {conversation} …"),
    ("install_hint", "Shown when the program is missing"),
    ("models", "Models offered when starting (comma separated)"),
    ("resume", "Command that resumes {conversation}"),
    ("reopen", "Command that opens a past {conversation} with no new prompt"),
    ("print", "One-shot command printing the answer to {prompt} ({model}); rewrites task details"),
    ("usage", "How token usage is read: claude-transcript"),
    ("transcripts", "Where the runner keeps its transcripts"),
    ("input", "USD per million input tokens"),
    ("output", "USD per million output tokens"),
    ("cache_write", "USD per million tokens written to the cache"),
    ("cache_write_1h", "USD per million tokens written to the 1-hour cache"),
    ("cache_read", "USD per million tokens read from the cache"),
    ("context_window", "Tokens the model's context holds; agents' context % is measured against it"),
];

/// One setting as the configuration view and `banai config get` show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub group: &'static str,
    /// Dotted key, quoted where TOML needs it: `pricing."model-4.5".input`.
    pub key: String,
    /// Lists are joined with `, `; templates are their whole text.
    pub value: String,
    pub about: String,
}

fn dotted(path: &[&str]) -> String {
    path.iter().map(|p| toml_edit::Key::new(*p).display_repr().into_owned()).collect::<Vec<_>>().join(".")
}

fn text(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        toml::Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

pub(crate) fn about(path: &[&str]) -> String {
    if path.starts_with(&["rewrite", "templates"]) {
        return "What the rewrite agent is asked; {request} is the task as written · n adds one, d d removes"
            .to_string();
    }
    let full = path.join(".");
    let field = path[path.len() - 1];
    ABOUT.iter().find(|(k, _)| *k == full || *k == field).map(|(_, a)| a.to_string()).unwrap_or_default()
}

/// Adds a row per leaf value under `value`.
fn leaves(group: &'static str, path: &mut Vec<String>, value: &toml::Value, out: &mut Vec<Setting>) {
    if let toml::Value::Table(t) = value {
        for (k, v) in t {
            path.push(k.clone());
            leaves(group, path, v, out);
            path.pop();
        }
    } else {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        out.push(Setting { group, key: dotted(&p), value: text(value), about: about(&p) });
    }
}

impl Config {
    /// Every setting, grouped by [`GROUPS`].
    pub fn settings(&self) -> Vec<Setting> {
        let all = toml::Value::try_from(self).unwrap_or(toml::Value::Table(Default::default()));
        let mut out = Vec::new();
        for group in GROUPS {
            match *group {
                "keys" => {
                    let keymap = Keymap::new(&self.keys).unwrap_or_else(|_| Keymap::new(&Default::default()).unwrap());
                    out.extend(Action::ALL.iter().map(|a| Setting {
                        group,
                        key: dotted(&["keys", a.name()]),
                        value: keymap.keys_for(*a).join(", "),
                        about: format!("{} (comma separated; empty: the default)", a.description()),
                    }));
                }
                "icons" => out.extend(ICONS.iter().map(|(name, nerd, unicode, ascii)| Setting {
                    group,
                    key: dotted(&["icons", name]),
                    value: self.icons.get(*name).cloned().unwrap_or_default(),
                    about: format!("Built in: {nerd}  {unicode}  {ascii} (empty: the built-in glyph)"),
                })),
                "prompts" => out.extend(self.prompts.iter().map(|(name, text)| Setting {
                    group,
                    key: dotted(&["prompts", name]),
                    value: text.clone(),
                    about: "Starting prompt template".to_string(),
                })),
                "pricing" => {
                    // Each model's fields in column order, not alphabetically.
                    let models = all.get(group).and_then(|v| v.as_table()).cloned().unwrap_or_default();
                    for (model, price) in &models {
                        for field in PRICE_FIELDS {
                            if let Some(v) = price.get(*field) {
                                let path = ["pricing", model.as_str(), field];
                                out.push(Setting { group, key: dotted(&path), value: text(v), about: about(&path) });
                            }
                        }
                    }
                }
                _ => {
                    if let Some(v) = all.get(group) {
                        leaves(group, &mut vec![group.to_string()], v, &mut out);
                    }
                }
            }
        }
        out
    }

    /// Keys of the settings whose value differs from the built-in default.
    pub fn changed(&self) -> std::collections::BTreeSet<String> {
        let defaults: std::collections::BTreeMap<String, String> =
            Config::defaults().settings().into_iter().map(|s| (s.key, s.value)).collect();
        self.settings()
            .into_iter()
            .filter(|s| defaults.get(&s.key).is_none_or(|d| *d != s.value))
            .map(|s| s.key)
            .collect()
    }

    /// The current value of a setting, by its dotted key.
    pub fn get(&self, key: &str) -> Option<String> {
        let key = normalize(key).ok()?;
        self.settings().into_iter().find(|s| s.key == key).map(|s| s.value)
    }

    /// The values a setting can take, for settings that are a choice.
    pub fn choices(&self, key: &str) -> Option<Vec<String>> {
        let keys = |m: Vec<&String>| Some(m.into_iter().cloned().collect());
        let fixed = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
        match key {
            "ui.theme" => keys(self.themes.keys().collect()),
            "ui.icons" => fixed(&["auto", "nerd", "unicode", "ascii"]),
            "ui.mouse" => fixed(&["auto", "on", "off"]),
            "ui.backdrop_effect" => fixed(&["tint", "fade", "frost"]),
            "ui.attach_view" | "ui.resume_view" | "ui.watch_view" | "ui.shell_view" => fixed(&["fullscreen", "boxed"]),
            "agent.default_runner" | "rewrite.runner" => keys(self.runners.keys().collect()),
            "agent.default_prompt" => keys(self.prompts.keys().collect()),
            "rewrite.template" => keys(self.rewrite.templates.keys().collect()),
            "time.time_format" => fixed(&["24h", "12h"]),
            _ => match self.get(key).as_deref() {
                Some("true" | "false") => fixed(&["true", "false"]),
                _ => None,
            },
        }
    }
}

fn parse_path(key: &str) -> Result<Vec<String>> {
    let path: Vec<String> = toml_edit::Key::parse(key)
        .map_err(|_| Error::Config(format!("'{key}' is not a setting name such as time.timezone")))?
        .iter()
        .map(|k| k.get().to_string())
        .collect();
    Ok(path)
}

fn normalize(key: &str) -> Result<String> {
    let path = parse_path(key)?;
    Ok(dotted(&path.iter().map(String::as_str).collect::<Vec<_>>()))
}

/// The value at `path` in the defaults, or in a built-in sibling with the
/// same field, to learn what type a setting takes.
fn default_type(path: &[String]) -> Option<toml::Value> {
    let all = toml::Value::try_from(Config::defaults()).ok()?;
    let exact = path.iter().try_fold(&all, |v, k| v.get(k));
    if let Some(v) = exact {
        return Some(v.clone());
    }
    let field = path.last()?;
    match path[0].as_str() {
        "keys" => Some(toml::Value::Array(vec![])),
        "pricing" if field == "context_window" => Some(toml::Value::Integer(0)),
        "pricing" => Some(toml::Value::Float(0.0)),
        "runners" => all.get(&path[0])?.as_table()?.values().find_map(|t| t.get(field)).cloned(),
        _ => None,
    }
}

/// Sets one setting (`ui.theme`, `keys.quit`, `pricing.<model>.input`, …)
/// or the template `prompts.<name>` and returns the configuration as it now
/// is. An empty value removes the setting, so its default applies again. A
/// template that lives in `templates/<name>.md` is written back to that file.
pub fn set(paths: &Paths, key: &str, value: &str) -> Result<Config> {
    let path = checked_path(paths, key)?;
    let prompt = path[0] == "prompts";
    if prompt {
        let name = &path[1];
        if path.len() != 2 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(Error::Config(format!("template name '{name}' may only use letters, digits, - and _")));
        }
        let file = paths.templates_dir().join(format!("{name}.md"));
        if file.is_file() {
            let old = std::fs::read_to_string(&file)?;
            write_atomic(&file, value)?;
            return Config::load(paths).inspect_err(|_| {
                let _ = write_atomic(&file, &old);
            });
        }
    }
    let mut doc: toml_edit::DocumentMut = Config::read_user(paths)?
        .parse()
        .map_err(|e| Error::Config(format!("{}: {e}", paths.config_file.display())))?;
    apply(&mut doc, &path, key, value)?;
    // Its old name would otherwise shadow the new one.
    if path == ["ui", "usages"] {
        if let Some(ui) = doc.get_mut("ui").and_then(|t| t.as_table_like_mut()) {
            ui.remove("usage_range");
        }
    }
    save(paths, &doc.to_string())
}

/// Sets several settings at once and validates them together, so a new
/// `[runners.<name>]` with both `bin` and `start` can be written in one go.
/// Templates kept in their own files are not handled here.
pub fn set_all(paths: &Paths, values: &[(String, String)]) -> Result<Config> {
    let mut doc: toml_edit::DocumentMut = Config::read_user(paths)?
        .parse()
        .map_err(|e| Error::Config(format!("{}: {e}", paths.config_file.display())))?;
    for (key, value) in values {
        apply(&mut doc, &checked_path(paths, key)?, key, value)?;
    }
    save(paths, &doc.to_string())
}

/// The runner a `runners.<name>.…` key belongs to.
pub fn runner_name(key: &str) -> Option<String> {
    let path = parse_path(key).ok()?;
    (path.len() >= 2 && path[0] == "runners").then(|| path[1].clone())
}

/// The key of a model's price table: `pricing."claude-opus-5*"`.
pub fn price_key(model: &str) -> String {
    dotted(&["pricing", model])
}

/// The model a `pricing.<model>.…` key belongs to.
pub fn price_model(key: &str) -> Option<String> {
    let path = parse_path(key).ok()?;
    (path.len() >= 2 && path[0] == "pricing").then(|| path[1].clone())
}

/// A setting's path, refused when it is outside [`GROUPS`].
fn checked_path(paths: &Paths, key: &str) -> Result<Vec<String>> {
    let path = parse_path(key)?;
    if path.len() < 2 || !GROUPS.contains(&path[0].as_str()) {
        return Err(Error::Config(format!(
            "{key} cannot be set here (settable: {}); edit {} for everything else",
            GROUPS.iter().map(|g| format!("{g}.…")).collect::<Vec<_>>().join(", "),
            paths.config_file.display()
        )));
    }
    Ok(path)
}

/// Writes one value into the document; an empty one removes the key.
fn apply(doc: &mut toml_edit::DocumentMut, path: &[String], key: &str, value: &str) -> Result<()> {
    let prompt = path[0] == "prompts";
    let raw = value.trim();
    let item = match default_type(path) {
        _ if prompt => Some(toml_edit::value(value)),
        _ if raw.is_empty() => None,
        Some(toml::Value::Boolean(_)) => Some(toml_edit::value(
            raw.parse::<bool>().map_err(|_| Error::Config(format!("{key} must be true or false")))?,
        )),
        Some(toml::Value::Integer(_)) => Some(toml_edit::value(
            raw.parse::<i64>().map_err(|_| Error::Config(format!("{key} must be a whole number")))?,
        )),
        Some(toml::Value::Float(_)) => {
            Some(toml_edit::value(raw.parse::<f64>().map_err(|_| Error::Config(format!("{key} must be a number")))?))
        }
        // shortcut: a list item cannot contain a comma, write the file for that.
        Some(toml::Value::Array(_)) => Some(toml_edit::value(
            raw.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<toml_edit::Array>(),
        )),
        _ => Some(toml_edit::value(raw)),
    };
    let (last, parents) = path.split_last().expect("at least two parts");
    let mut table: &mut dyn toml_edit::TableLike = doc.as_table_mut();
    for (i, seg) in parents.iter().enumerate() {
        if table.get(seg).is_none() {
            let mut t = toml_edit::Table::new();
            // Only the innermost table gets a [header]; the ones above stay implicit.
            t.set_implicit(i + 1 < parents.len());
            table.insert(seg, toml_edit::Item::Table(t));
        }
        table = table
            .get_mut(seg)
            .and_then(toml_edit::Item::as_table_like_mut)
            .ok_or_else(|| Error::Config(format!("{} is a value, not a table", dotted(&[seg]))))?;
    }
    match item {
        Some(item) => {
            table.insert(last, item);
        }
        None => {
            table.remove(last);
        }
    }
    Ok(())
}

/// Replaces the whole file with `text` once it is a valid configuration.
pub fn save(paths: &Paths, text: &str) -> Result<Config> {
    let cfg = Config::load_text(paths, text)?;
    write_atomic(&paths.config_file, text)?;
    Ok(cfg)
}

/// Writes through a temporary file so a crash never leaves half a file.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths { config_file: dir.path().join("banai/config.toml"), db_file: dir.path().join("banai.db") };
        (dir, paths)
    }

    #[test]
    fn settings_are_saved_typed_and_keep_the_rest_of_the_file() {
        let (_d, p) = paths();
        std::fs::create_dir_all(p.config_file.parent().unwrap()).unwrap();
        std::fs::write(&p.config_file, "# my settings\n[ui]\ntheme = \"gruvbox-dark\" # dark\n").unwrap();
        let c = set(&p, "time.timezone", "Europe/Berlin").unwrap();
        assert_eq!(c.time.timezone, "Europe/Berlin");
        set(&p, "ui.refresh_ms", " 500 ").unwrap();
        let c = set(&p, "agent.require_evidence", "false").unwrap();
        assert!(!c.agent.require_evidence && c.ui.refresh_ms == 500);
        let text = std::fs::read_to_string(&p.config_file).unwrap();
        assert!(text.starts_with("# my settings\n[ui]\ntheme = \"gruvbox-dark\" # dark\n"), "{text}");
        assert!(text.contains("refresh_ms = 500") && text.contains("require_evidence = false"), "{text}");
        // What was saved is what the next start loads.
        let again = Config::load(&p).unwrap();
        assert_eq!(again, c);
        assert_eq!(again.get("time.timezone").as_deref(), Some("Europe/Berlin"));
        assert_eq!(again.get("ui.refresh_ms").as_deref(), Some("500"));
    }

    #[test]
    fn invalid_values_are_refused_and_nothing_is_written() {
        let (_d, p) = paths();
        for (key, value, expect) in [
            ("time.timezone", "Mars/Base", "not an IANA timezone"),
            ("time.date_format", "%Q", "not a date pattern"),
            ("time.time_format", "13h", "24h or 12h"),
            ("ui.refresh_ms", "fast", "whole number"),
            ("ui.refresh_ms", "5", "at least 100"),
            ("agent.require_evidence", "maybe", "true or false"),
            ("ui.theme", "nope", "theme 'nope'"),
            ("agent.default_prompt", "gone", "default_prompt"),
            ("runners.claude", "x", "invalid type"),
            ("prompts.\"bad name\"", "x", "letters, digits"),
            ("prompts.x", "{tsk}", "unknown placeholder"),
            ("prompts.x", "  ", "must not be empty"),
        ] {
            let e = set(&p, key, value).unwrap_err();
            assert_eq!(e.exit_code(), 2);
            assert!(e.to_string().contains(expect), "{key}={value}: {e}");
        }
        assert!(!p.config_file.exists());
        assert!(save(&p, "[ui\n").is_err() && !p.config_file.exists());
    }

    #[test]
    fn templates_are_created_and_updated_where_they_live() {
        let (_d, p) = paths();
        let c = set(&p, "prompts.hotfix", "Fix {task} on {branch}.\nKeep it small.").unwrap();
        assert_eq!(c.prompt("hotfix").unwrap(), "Fix {task} on {branch}.\nKeep it small.");
        let c = set(&p, "prompts.hotfix", "Hotfix {task}").unwrap();
        assert_eq!(Config::load(&p).unwrap().prompt("hotfix").unwrap(), "Hotfix {task}");
        // Editing a built-in overrides it in the file.
        set(&p, "prompts.bugfix", "Mine {task}").unwrap();
        assert_eq!(Config::load(&p).unwrap().prompt("bugfix").unwrap(), "Mine {task}");
        assert_eq!(c.prompt("default").unwrap(), Config::defaults().prompt("default").unwrap());
        // A template kept as a file is written back to that file.
        std::fs::create_dir_all(p.templates_dir()).unwrap();
        let file = p.templates_dir().join("review.md");
        std::fs::write(&file, "Review {task}").unwrap();
        set(&p, "prompts.review", "Review {task} twice").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Review {task} twice");
        assert!(!std::fs::read_to_string(&p.config_file).unwrap().contains("twice"));
        assert!(set(&p, "prompts.review", "{oops}").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Review {task} twice", "a bad edit is rolled back");
    }

    #[test]
    fn rewrite_templates_are_added_overridden_and_removed() {
        let (_d, p) = paths();
        let c = set(&p, "rewrite.templates.mine", "Mine:\n{request}").unwrap();
        assert_eq!(c.rewrite_template("mine").unwrap(), "Mine:\n{request}");
        assert_eq!(c.choices("rewrite.template").unwrap().len(), 5);
        let builtin = Config::defaults().rewrite_template("bugfix").unwrap().to_string();
        assert_eq!(
            set(&p, "rewrite.templates.bugfix", "Bug: {request}").unwrap().rewrite.templates["bugfix"],
            "Bug: {request}"
        );
        // Removing an override brings the built-in back; removing a custom one removes it.
        assert_eq!(set(&p, "rewrite.templates.bugfix", "").unwrap().rewrite.templates["bugfix"], builtin);
        assert_eq!(set(&p, "rewrite.template", "mine").unwrap().rewrite.template, "mine");
        for (key, value, expect) in [
            ("rewrite.templates.mine", "", "rewrite template 'mine' is not configured"),
            ("rewrite.templates.x", "no placeholder", "must contain {request}"),
            ("rewrite.template", "gone", "rewrite template 'gone'"),
        ] {
            let e = set(&p, key, value).unwrap_err().to_string();
            assert!(e.contains(expect), "{key}: {e}");
        }
        set(&p, "rewrite.template", "").unwrap();
        assert!(!set(&p, "rewrite.templates.mine", "").unwrap().rewrite.templates.contains_key("mine"));
    }

    #[test]
    fn every_category_is_listed_in_order() {
        let c = Config::defaults();
        let all = c.settings();
        let mut groups: Vec<&str> = all.iter().map(|s| s.group).collect();
        groups.dedup();
        assert_eq!(groups, GROUPS, "each category appears once, in order");
        let get = |k: &str| c.get(k).unwrap_or_else(|| panic!("{k} missing"));
        assert_eq!(get("ui.theme"), "tokyo-night");
        assert_eq!(get("keys.down"), "j, down");
        assert_eq!(get("icons.done"), "", "no override");
        assert_eq!(get("runners.claude.bin"), "claude");
        assert_eq!(get("runners.claude.models"), "sonnet, opus, haiku, fable");
        assert!(get("prompts.default").contains("{brief}"), "templates are whole");
        let price = all.iter().find(|s| s.group == "pricing").unwrap();
        assert!(price.key.starts_with("pricing.") && price.about.contains("USD"), "{price:?}");
        let silent: Vec<&str> = all.iter().filter(|s| s.about.is_empty()).map(|s| s.key.as_str()).collect();
        assert!(silent.is_empty(), "every row says what it is: {silent:?}");
        assert_eq!(c.choices("agent.require_evidence").unwrap(), vec!["true", "false"]);
    }

    #[test]
    fn nested_settings_are_typed_and_an_empty_value_restores_the_default() {
        let (_d, p) = paths();
        let c = set(&p, "keys.quit", "ctrl-c, Z Z").unwrap();
        assert_eq!(c.keys["quit"], vec!["ctrl-c", "Z Z"]);
        set(&p, "icons.done", "D").unwrap();
        set(&p, "runners.claude.install_hint", "ask ops").unwrap();
        // A model id with a dot needs quotes, as in TOML.
        std::fs::write(
            &p.config_file,
            std::fs::read_to_string(&p.config_file).unwrap()
                + "[pricing.\"my-model-4.5\"]\ninput = 1.0\noutput = 2.0\n",
        )
        .unwrap();
        let c = set(&p, "pricing.\"my-model-4.5\".output", "10").unwrap();
        assert_eq!((c.icons["done"].as_str(), c.runners["claude"].install_hint.as_str()), ("D", "ask ops"));
        assert_eq!((c.pricing["my-model-4.5"].input, c.pricing["my-model-4.5"].output), (1.0, 10.0));
        assert!(c.get("pricing.\"my-model-4.5\".output").is_some());
        assert!(c.runners["claude"].start.contains("--session-id"), "the rest of the preset stays");
        let text = std::fs::read_to_string(&p.config_file).unwrap();
        assert!(text.contains("[pricing.\"my-model-4.5\"]") && text.contains("[runners.claude]"), "{text}");
        assert!(!text.contains("[pricing]\n") && !text.contains("[runners]\n"), "parents stay implicit: {text}");
        assert!(set(&p, "keys.quit", "ctrl-q").unwrap().get("keys.quit").unwrap() == "ctrl-q");
        let c = set(&p, "keys.quit", "").unwrap();
        assert!(!c.keys.contains_key("quit") && c.get("keys.quit").unwrap() == "ctrl-c", "back to the default");
        for (key, value, expect) in [
            ("keys.fly", "x", "keys.fly is not an action"),
            ("icons.sparkle", "*", "icons.sparkle"),
            ("pricing.m.input", "cheap", "must be a number"),
            ("themes.mine.accent", "#fff", "cannot be set here"),
            ("ui", "x", "cannot be set here"),
            ("ui..theme", "x", "not a setting name"),
        ] {
            let e = set(&p, key, value).unwrap_err().to_string();
            assert!(e.contains(expect), "{key}: {e}");
        }
    }

    #[test]
    fn values_and_choices_for_the_settings() {
        let c = Config::defaults();
        assert_eq!(c.get("agent.lease_secs").as_deref(), Some("900"));
        assert_eq!(c.get("nope"), None);
        assert_eq!(c.choices("time.time_format").unwrap(), vec!["24h", "12h"]);
        assert!(c.choices("ui.theme").unwrap().contains(&"tokyo-night".to_string()));
        assert_eq!(c.choices("time.timezone"), None);
    }
}
