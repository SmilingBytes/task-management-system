//! Changing the configuration: one setting, one starting prompt template or
//! the whole file. Every change is validated as the merged configuration
//! before anything is written, and the file keeps its comments and layout.

use std::path::Path;

use super::{Config, Paths};
use crate::error::{Error, Result};

/// Settings that are changed one at a time, with what each one means.
pub const SETTINGS: &[(&str, &str)] = &[
    ("ui.theme", "Colour theme"),
    ("ui.icons", "auto, nerd, unicode or ascii"),
    ("ui.refresh_ms", "How often the TUI looks for changes, in ms (at least 100)"),
    ("agent.lease_secs", "Seconds without a heartbeat before an agent is stale (at least 10)"),
    ("agent.require_evidence", "Agents must attach evidence before they submit"),
    ("agent.default_role", "Role of a newly started agent"),
    ("agent.default_host", "Session host a new agent runs in"),
    ("agent.default_runner", "Agent program a new agent runs"),
    ("agent.default_prompt", "Starting prompt template a new agent gets"),
    ("time.date_format", "strftime date pattern: %Y-%m-%d, %d/%m/%Y, %m/%d/%Y, %d %b %Y"),
    ("time.time_format", "24h (14:05) or 12h (2:05 PM)"),
    ("time.timezone", "IANA timezone: UTC, Europe/Berlin, America/New_York, Asia/Dhaka"),
];

impl Config {
    /// The current value of `section.name` as text, `prompts.<name>` included.
    pub fn get(&self, key: &str) -> Option<String> {
        let (section, name) = key.split_once('.')?;
        let all = toml::Value::try_from(self).ok()?;
        match all.get(section)?.get(name)? {
            toml::Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        }
    }

    /// The values a setting can take, for settings that are a choice.
    pub fn choices(&self, key: &str) -> Option<Vec<String>> {
        let keys = |m: Vec<&String>| Some(m.into_iter().cloned().collect());
        let fixed = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
        match key {
            "ui.theme" => keys(self.themes.keys().collect()),
            "ui.icons" => fixed(&["auto", "nerd", "unicode", "ascii"]),
            "agent.require_evidence" => fixed(&["true", "false"]),
            "agent.default_host" => keys(self.hosts.keys().collect()),
            "agent.default_runner" => keys(self.runners.keys().collect()),
            "agent.default_prompt" => keys(self.prompts.keys().collect()),
            "time.time_format" => fixed(&["24h", "12h"]),
            _ => None,
        }
    }
}

/// Sets one of [`SETTINGS`] or the template `prompts.<name>` and returns the
/// configuration as it now is. A template that lives in
/// `templates/<name>.md` is written back to that file, since it wins.
pub fn set(paths: &Paths, key: &str, value: &str) -> Result<Config> {
    let known = SETTINGS.iter().any(|(k, _)| *k == key);
    let Some((section, name)) = key.split_once('.').filter(|(s, n)| known || (*s == "prompts" && !n.is_empty())) else {
        let all: Vec<&str> = SETTINGS.iter().map(|(k, _)| *k).collect();
        return Err(Error::Config(format!(
            "{key} cannot be set here (settable: {}, prompts.<name>); edit {} for everything else",
            all.join(", "),
            paths.config_file.display()
        )));
    };
    if section == "prompts" {
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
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
    let item = match Config::defaults().get(key).as_deref() {
        _ if section == "prompts" => toml_edit::value(value),
        Some("true" | "false") => toml_edit::value(
            value.trim().parse::<bool>().map_err(|_| Error::Config(format!("{key} must be true or false")))?,
        ),
        Some(d) if d.parse::<i64>().is_ok() => toml_edit::value(
            value.trim().parse::<i64>().map_err(|_| Error::Config(format!("{key} must be a whole number")))?,
        ),
        _ => toml_edit::value(value.trim()),
    };
    let mut doc: toml_edit::DocumentMut = Config::read_user(paths)?
        .parse()
        .map_err(|e| Error::Config(format!("{}: {e}", paths.config_file.display())))?;
    if !doc.contains_key(section) {
        doc[section] = toml_edit::table();
    }
    doc[section][name] = item;
    save(paths, &doc.to_string())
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
        let paths = Paths { config_file: dir.path().join("tms/config.toml"), db_file: dir.path().join("tms.db") };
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
            ("hosts.tmux", "x", "cannot be set here"),
            ("prompts.bad name", "x", "letters, digits"),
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
    fn values_and_choices_for_the_settings() {
        let c = Config::defaults();
        for (key, _) in SETTINGS {
            assert!(c.get(key).is_some(), "{key} has a value");
        }
        assert_eq!(c.get("agent.lease_secs").as_deref(), Some("900"));
        assert_eq!(c.get("nope"), None);
        assert_eq!(c.choices("time.time_format").unwrap(), vec!["24h", "12h"]);
        assert!(c.choices("ui.theme").unwrap().contains(&"tokyo-night".to_string()));
        assert_eq!(c.choices("time.timezone"), None);
    }
}
