//! Configuration: built-in defaults merged with the user's TOML file.

pub mod edit;
pub mod icons;
pub mod theme;
pub mod time;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::domain::Price;
use crate::error::{Error, Result};
pub use icons::{IconSet, Icons};
pub use theme::{Theme, ThemeDef};
pub use time::TimeConfig;

/// The defaults that ship inside the binary.
pub const DEFAULT_TOML: &str = include_str!("default.toml");

/// Starting prompt templates that ship inside the binary (`templates/*.md`).
pub const BUILTIN_PROMPTS: &[(&str, &str)] = &[
    ("default", include_str!("../../templates/default.md")),
    ("plan-first", include_str!("../../templates/plan-first.md")),
    ("tests-first", include_str!("../../templates/tests-first.md")),
    ("bugfix", include_str!("../../templates/bugfix.md")),
    ("small-steps", include_str!("../../templates/small-steps.md")),
    ("feature", include_str!("../../templates/feature.md")),
    ("refactor", include_str!("../../templates/refactor.md")),
    ("review", include_str!("../../templates/review.md")),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    pub theme: String,
    /// `auto`, `nerd`, `unicode` or `ascii`.
    pub icons: String,
    /// `auto`: clicks, the wheel and key caps; `on`: also focusing and
    /// scrolling the panes of agent terminals and shells; `off`: no mouse.
    pub mouse: String,
    /// How the screen behind a popup is pushed back: `tint` (darkened toward
    /// the backdrop colour), `fade` (its text greyed) or `frost` (tinted, its
    /// text dissolved into soft shapes).
    pub backdrop_effect: String,
    /// Colour laid over the screen behind a popup, as `#rrggbb`.
    pub backdrop_color: String,
    /// How much of that colour covers it, 0 (see-through) to 100 (solid).
    pub backdrop_opacity: u8,
    pub refresh_ms: u64,
    /// Time range of the footer's token and cost total: `all`, `today`, `24h`, `30d` …
    pub usages: String,
    /// How each view opens: `fullscreen` or `boxed` in a window.
    pub attach_view: String,
    pub resume_view: String,
    pub watch_view: String,
    pub shell_view: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    pub lease_secs: i64,
    pub require_evidence: bool,
    pub default_role: String,
    pub default_runner: String,
    /// Name of the entry in `[prompts]` a new agent starts with.
    pub default_prompt: String,
}

/// An agent program started inside tmux.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerConfig {
    pub bin: String,
    pub start: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// Opens a past {conversation} as it is, with no new prompt; what
    /// `banai reopen` runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen: Option<String>,
    /// Models offered in the start dialog. Any other id can still be typed.
    #[serde(default)]
    pub models: Vec<String>,
    /// How token usage is collected: `claude-transcript` or absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    /// One-shot command that prints the answer to {prompt} on stdout; what
    /// rewriting a task's details runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub print: Option<String>,
    /// Where the runner keeps its transcripts, for the usage collector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcripts: Option<String>,
    #[serde(default)]
    pub install_hint: String,
}

/// The agent that turns a task written in plain words into its five sections.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RewriteConfig {
    /// Entry of `[runners]`; its `print` command is run.
    pub runner: String,
    /// Empty: the runner's own default model.
    pub model: String,
    /// Entry of `templates` preselected in the new-task form.
    pub template: String,
    /// name = what the agent is asked; {request} is what the user wrote.
    pub templates: BTreeMap<String, String>,
}

/// The merged configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub ui: UiConfig,
    pub agent: AgentConfig,
    pub time: TimeConfig,
    pub rewrite: RewriteConfig,
    #[serde(default)]
    pub keys: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub icons: BTreeMap<String, String>,
    #[serde(default)]
    pub runners: BTreeMap<String, RunnerConfig>,
    /// Starting prompts: name = template. The chosen one is the first thing
    /// a newly started agent reads.
    #[serde(default)]
    pub prompts: BTreeMap<String, String>,
    #[serde(default)]
    pub pricing: BTreeMap<String, Price>,
    #[serde(default)]
    pub themes: BTreeMap<String, ThemeDef>,
}

/// Where banai keeps its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    pub db_file: PathBuf,
}

fn env_path(get: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<PathBuf> {
    get(key).filter(|v| !v.trim().is_empty()).map(PathBuf::from)
}

fn xdg_homes(get: &dyn Fn(&str) -> Option<String>) -> (PathBuf, PathBuf) {
    let home = env_path(get, "HOME").unwrap_or_else(|| PathBuf::from("."));
    let config_home = env_path(get, "XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let data_home = env_path(get, "XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
    (config_home, data_home)
}

/// banai used to be called tms. Copies `TMS_*` variables to unset `BANAI_*`
/// ones, then moves the old config and data directories (and `tms.db`) to the
/// new names, once, when the new ones do not exist yet. Call it at startup,
/// before any other thread runs.
pub fn migrate_from_tms() {
    for (key, value) in std::env::vars() {
        if let Some(rest) = key.strip_prefix("TMS_") {
            let new = format!("BANAI_{rest}");
            if std::env::var_os(&new).is_none() {
                std::env::set_var(new, value);
            }
        }
    }
    // Only default paths move: a path set in BANAI_CONFIG or BANAI_DB is the user's own.
    let get = |k: &str| std::env::var(k).ok();
    let (config_home, data_home) = xdg_homes(&get);
    let config_home = env_path(&get, "BANAI_CONFIG").is_none().then_some(config_home);
    let data_home = env_path(&get, "BANAI_DB").is_none().then_some(data_home);
    for warning in move_tms_dirs(config_home.as_deref(), data_home.as_deref()) {
        eprintln!("{warning}");
    }
}

/// Renames `<home>/tms` to `<home>/banai` and `tms.db*` to `banai.db*`
/// in the homes given; returns a warning for each move that failed.
fn move_tms_dirs(config_home: Option<&Path>, data_home: Option<&Path>) -> Vec<String> {
    let mut moves: Vec<(PathBuf, PathBuf)> =
        config_home.map(|h| (h.join("tms"), h.join("banai"))).into_iter().collect();
    if let Some(home) = data_home {
        let dir = home.join("banai");
        moves.push((home.join("tms"), dir.clone()));
        // After the directory move, so the db files are found in the moved directory.
        moves.extend(
            ["", "-wal", "-shm"].map(|ext| (dir.join(format!("tms.db{ext}")), dir.join(format!("banai.db{ext}")))),
        );
    }
    let mut warnings = Vec::new();
    for (old, new) in moves {
        if old.exists() && !new.exists() {
            if let Err(e) = std::fs::rename(&old, &new) {
                warnings.push(format!("banai: could not move {} to {}: {e}", old.display(), new.display()));
            }
        }
    }
    warnings
}

impl Paths {
    /// Resolves paths from the given environment lookup. `BANAI_CONFIG` and
    /// `BANAI_DB` win; otherwise the XDG base directories are used.
    pub fn resolve(get: &dyn Fn(&str) -> Option<String>) -> Paths {
        let (config_home, data_home) = xdg_homes(get);
        Paths {
            config_file: env_path(get, "BANAI_CONFIG").unwrap_or_else(|| config_home.join("banai/config.toml")),
            db_file: env_path(get, "BANAI_DB").unwrap_or_else(|| data_home.join("banai/banai.db")),
        }
    }

    pub fn from_env() -> Paths {
        Paths::resolve(&|k| std::env::var(k).ok())
    }

    /// Directory next to the database for briefs and remembered choices.
    pub fn data_dir(&self) -> PathBuf {
        self.db_file.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config_file.parent().map(|d| d.join("themes")).unwrap_or_else(|| PathBuf::from("themes"))
    }

    /// Directory of the user's starting prompt templates (`<name>.md`).
    pub fn templates_dir(&self) -> PathBuf {
        self.config_file.parent().map(|d| d.join("templates")).unwrap_or_else(|| PathBuf::from("templates"))
    }

    pub fn state_file(&self) -> PathBuf {
        self.data_dir().join("state.toml")
    }
}

fn merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(b), toml::Value::Table(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
}

impl Config {
    /// The built-in defaults.
    pub fn defaults() -> Config {
        Config::from_user_toml("").expect("the embedded default configuration is valid")
    }

    /// Defaults merged with the given user TOML text.
    pub fn from_user_toml(user: &str) -> Result<Config> {
        let cfg = Config::parse(user)?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn parse(user: &str) -> Result<Config> {
        let mut value: toml::Value = toml::from_str(DEFAULT_TOML).map_err(|e| Error::Config(e.to_string()))?;
        let mut over: toml::Value = toml::from_str(user).map_err(|e| Error::Config(e.to_string()))?;
        // Files written before tmux became the only host may still pick one; that choice is gone.
        if let Some(t) = over.as_table_mut() {
            t.remove("hosts");
            if let Some(agent) = t.get_mut("agent").and_then(toml::Value::as_table_mut) {
                agent.remove("default_host");
            }
            // rewrite.prompt became the template named default.
            if let Some(rw) = t.get_mut("rewrite").and_then(toml::Value::as_table_mut) {
                if let Some(v) = rw.remove("prompt") {
                    if let Some(all) =
                        rw.entry("templates").or_insert(toml::Value::Table(Default::default())).as_table_mut()
                    {
                        all.entry("default").or_insert(v);
                    }
                }
            }
            // ui.usages was renamed ui.usages.
            if let Some(ui) = t.get_mut("ui").and_then(toml::Value::as_table_mut) {
                if let Some(v) = ui.remove("usage_range") {
                    ui.entry("usages").or_insert(v);
                }
            }
        }
        merge(&mut value, over);
        let mut cfg: Config = value.try_into().map_err(|e: toml::de::Error| Error::Config(e.to_string()))?;
        for (name, text) in BUILTIN_PROMPTS {
            cfg.prompts.entry(name.to_string()).or_insert_with(|| text.to_string());
        }
        Ok(cfg)
    }

    /// Loads the user's file (if there is one) over the defaults, plus any
    /// theme files next to it.
    pub fn load(paths: &Paths) -> Result<Config> {
        Config::load_text(paths, &Config::read_user(paths)?)
    }

    /// The user's file as it is on disk; empty when there is none.
    pub fn read_user(paths: &Paths) -> Result<String> {
        match std::fs::read_to_string(&paths.config_file) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(Error::Config(format!("cannot read {}: {e}", paths.config_file.display()))),
        }
    }

    /// Like [`Config::load`], with `user` standing in for the file's text.
    pub fn load_text(paths: &Paths, user: &str) -> Result<Config> {
        let in_file = |e: Error| match e {
            Error::Config(m) => Error::Config(format!("{}: {m}", paths.config_file.display())),
            other => other,
        };
        let mut cfg = Config::parse(user).map_err(in_file)?;
        if let Ok(entries) = std::fs::read_dir(paths.themes_dir()) {
            let mut files: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).collect();
            files.sort();
            for file in files {
                let name = file.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
                let text = std::fs::read_to_string(&file)?;
                let def: ThemeDef =
                    toml::from_str(&text).map_err(|e| Error::Config(format!("{}: {e}", file.display())))?;
                cfg.themes.insert(name, def);
            }
        }
        // Template files win over [prompts] entries and built-ins of the same name.
        if let Ok(entries) = std::fs::read_dir(paths.templates_dir()) {
            for file in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")) {
                let Some(name) = file.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
                if name.eq_ignore_ascii_case("readme") {
                    continue;
                }
                let text = std::fs::read_to_string(&file)?;
                let sample: BTreeMap<&str, String> =
                    crate::services::template::PROMPT_VARS.iter().map(|k| (*k, "x".to_string())).collect();
                crate::services::template::fill_text(&text, &sample)
                    .map_err(|e| Error::Config(format!("{}: {e}", file.display())))?;
                cfg.prompts.insert(name, text);
            }
        }
        cfg.validate().map_err(in_file)?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::Config(m));
        if !["auto", "nerd", "unicode", "ascii"].contains(&self.ui.icons.as_str()) {
            return bad(format!("ui.icons = \"{}\" must be auto, nerd, unicode or ascii", self.ui.icons));
        }
        if !["auto", "on", "off"].contains(&self.ui.mouse.as_str()) {
            return bad(format!("ui.mouse = \"{}\" must be auto, on or off", self.ui.mouse));
        }
        if !["tint", "fade", "frost"].contains(&self.ui.backdrop_effect.as_str()) {
            return bad(format!("ui.backdrop_effect = \"{}\" must be tint, fade or frost", self.ui.backdrop_effect));
        }
        for (key, v) in [
            ("attach_view", &self.ui.attach_view),
            ("resume_view", &self.ui.resume_view),
            ("watch_view", &self.ui.watch_view),
            ("shell_view", &self.ui.shell_view),
        ] {
            if !["fullscreen", "boxed"].contains(&v.as_str()) {
                return bad(format!("ui.{key} = \"{v}\" must be fullscreen or boxed"));
            }
        }
        if theme::parse_color(&self.ui.backdrop_color).is_none() {
            return bad(format!("ui.backdrop_color = \"{}\" must be a colour such as #000000", self.ui.backdrop_color));
        }
        if self.ui.backdrop_opacity > 100 {
            return bad("ui.backdrop_opacity must be 0 to 100".to_string());
        }
        if self.agent.lease_secs < 10 {
            return bad("agent.lease_secs must be at least 10".to_string());
        }
        if self.ui.refresh_ms < 100 {
            return bad("ui.refresh_ms must be at least 100".to_string());
        }
        self.time.validate().map_err(Error::Config)?;
        self.time.range_start(&self.ui.usages, chrono::Utc::now()).map_err(Error::Config)?;
        crate::domain::naming::check_role(&self.agent.default_role).map_err(|e| Error::Config(e.to_string()))?;
        for (name, r) in &self.runners {
            if r.bin.trim().is_empty() || r.start.trim().is_empty() {
                return bad(format!("runners.{name} needs both bin and start"));
            }
            if let Some(u) = &r.usage {
                if u != "claude-transcript" {
                    return bad(format!(
                        "runners.{name}.usage = \"{u}\" is not known (expected \"claude-transcript\")"
                    ));
                }
            }
        }
        self.runner(&self.agent.default_runner).map_err(|e| Error::Config(format!("agent.default_runner: {e}")))?;
        self.runner(&self.rewrite.runner).map_err(|e| Error::Config(format!("rewrite.runner: {e}")))?;
        self.rewrite_template(&self.rewrite.template).map_err(|e| Error::Config(format!("rewrite.template: {e}")))?;
        for (name, text) in &self.rewrite.templates {
            if !text.contains("{request}") {
                return bad(format!("rewrite.templates.{name} must contain {{request}}"));
            }
            crate::services::template::fill_text(text, &BTreeMap::from([("request", "x".to_string())]))
                .map_err(|e| Error::Config(format!("rewrite.templates.{name}: {e}")))?;
        }
        self.prompt(&self.agent.default_prompt).map_err(|e| Error::Config(format!("agent.default_prompt: {e}")))?;
        let sample: BTreeMap<&str, String> =
            crate::services::template::PROMPT_VARS.iter().map(|k| (*k, "x".to_string())).collect();
        for (name, text) in &self.prompts {
            if text.trim().is_empty() {
                return bad(format!("prompts.{name} must not be empty"));
            }
            crate::services::template::fill_text(text, &sample)
                .map_err(|e| Error::Config(format!("prompts.{name}: {e}")))?;
        }
        for (model, p) in &self.pricing {
            let all = [Some(p.input), Some(p.output), p.cache_write, p.cache_write_1h, p.cache_read];
            if all.iter().flatten().any(|v| !v.is_finite() || *v < 0.0) {
                return bad(format!("pricing.\"{model}\" has a negative or non-numeric price"));
            }
        }
        self.theme(&self.ui.theme)?;
        crate::tui::keymap::Keymap::new(&self.keys)?;
        Icons::new(IconSet::Ascii, &self.icons)?;
        Ok(())
    }

    /// Resolves a theme by name, following `base` links.
    pub fn theme(&self, name: &str) -> Result<Theme> {
        theme::resolve(&self.themes, name)
    }

    /// Theme names in a stable order, the configured one first.
    pub fn theme_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.themes.keys().filter(|n| **n != self.ui.theme).cloned().collect();
        names.insert(0, self.ui.theme.clone());
        names
    }

    pub fn runner(&self, name: &str) -> Result<&RunnerConfig> {
        self.runners.get(name).ok_or_else(|| {
            Error::Invalid(format!(
                "agent runner '{name}' is not configured (configured: {})",
                self.runners.keys().cloned().collect::<Vec<_>>().join(", ")
            ))
        })
    }

    /// A starting prompt template by name.
    pub fn prompt(&self, name: &str) -> Result<&str> {
        self.prompts.get(name).map(String::as_str).ok_or_else(|| {
            Error::Invalid(format!(
                "starting prompt '{name}' is not configured (configured: {})",
                self.prompts.keys().cloned().collect::<Vec<_>>().join(", ")
            ))
        })
    }

    /// A rewrite template by name.
    pub fn rewrite_template(&self, name: &str) -> Result<&str> {
        self.rewrite.templates.get(name).map(String::as_str).ok_or_else(|| {
            Error::Invalid(format!(
                "rewrite template '{name}' is not configured (configured: {})",
                self.rewrite.templates.keys().cloned().collect::<Vec<_>>().join(", ")
            ))
        })
    }

    /// The merged configuration as TOML, for `banai config`.
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

/// Small choices banai remembers between runs (never hand-edited).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Answer to the first-run "do these icons render?" question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icons: Option<String>,
    /// Theme picked with the theme-cycle key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

impl State {
    pub fn load(path: &Path) -> State {
        std::fs::read_to_string(path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, toml::to_string(self).unwrap_or_default())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_usage_range_name_still_loads() {
        assert_eq!(Config::defaults().ui.usages, "today");
        assert_eq!(Config::from_user_toml("[ui]\nusage_range = \"24h\"").unwrap().ui.usages, "24h");
    }

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn defaults_are_valid_and_complete() {
        let c = Config::defaults();
        assert_eq!(c.ui.theme, "tokyo-night");
        assert_eq!(c.ui.icons, "auto");
        assert_eq!(c.agent.lease_secs, 900);
        assert!(c.agent.require_evidence);
        assert!(c.runners["claude"].start.contains("{conversation}"));
        assert!(c.runners["claude"].print.as_deref().unwrap().contains("{prompt}"));
        assert_eq!((c.rewrite.runner.as_str(), c.rewrite.model.as_str()), ("claude", "sonnet"));
        assert_eq!(c.rewrite.template, "default");
        assert_eq!(c.rewrite.templates.keys().collect::<Vec<_>>(), ["bugfix", "default", "refactor", "research"]);
        // A prompt set before there were templates is the default one; a missing default is refused.
        let old = Config::from_user_toml("[rewrite]\nprompt = \"Mine: {request}\"").unwrap();
        assert_eq!(old.rewrite_template("default").unwrap(), "Mine: {request}");
        let e = Config::from_user_toml("[rewrite]\ntemplate = \"gone\"").unwrap_err().to_string();
        assert!(e.contains("rewrite.template: rewrite template 'gone' is not configured"), "{e}");
        assert!(c.pricing.len() >= 8);
        for name in c.themes.keys() {
            c.theme(name).unwrap();
        }
        assert_eq!(c.theme_names()[0], "tokyo-night");
        assert_eq!(c.theme_names().len(), c.themes.len());
    }

    #[test]
    fn user_file_overrides_only_what_it_names() {
        let c = Config::from_user_toml(
            r##"
            [ui]
            theme = "mine"
            [agent]
            lease_secs = 60
            default_host = "x"
            [keys]
            quit = ["Q"]

            [hosts.x]
            bin = "x"
            [pricing."my-model"]
            input = 1.0
            output = 2.0
            [themes.mine]
            base = "tokyo-night"
            accent = "#ff0000"
            "##,
        )
        .unwrap();
        assert_eq!(c.ui.theme, "mine");
        assert_eq!(c.ui.icons, "auto", "untouched keys keep their defaults");
        assert_eq!(c.agent.lease_secs, 60);
        assert_eq!(c.keys["quit"], vec!["Q"]);
        let merged = c.to_toml();
        assert!(
            !merged.contains("default_host") && !merged.contains("[hosts"),
            "host choices of older files are dropped"
        );
        assert_eq!(c.pricing["my-model"].cache_read, None);
        assert_eq!(c.theme("mine").unwrap().accent, ratatui::style::Color::Rgb(255, 0, 0));
        assert_eq!(c.runner("claude").unwrap().bin, "claude");
        assert_eq!(c.runner("nope").unwrap_err().exit_code(), 2);
    }

    #[test]
    fn mistakes_are_reported() {
        let cases = [
            ("[ui]\nthem = \"x\"", "unknown field"),
            ("not toml at all [", "expected"),
            ("[ui]\nicons = \"emoji\"", "auto, nerd, unicode or ascii"),
            ("[ui]\nmouse = \"yes\"", "auto, on or off"),
            ("[ui]\nbackdrop_color = \"dark\"", "a colour such as"),
            ("[ui]\nbackdrop_effect = \"blur\"", "tint, fade or frost"),
            ("[ui]\nbackdrop_opacity = 101", "0 to 100"),
            ("[ui]\nwatch_view = \"window\"", "fullscreen or boxed"),
            ("[ui]\ntheme = \"missing\"", "theme 'missing'"),
            ("[ui]\nrefresh_ms = 5", "at least 100"),
            ("[agent]\nlease_secs = 1", "at least 10"),
            ("[agent]\ndefault_role = \"Dev Ops\"", "role"),
            ("[runners.x]\nbin = \"x\"\nstart = \" \"", "needs both bin and start"),
            ("[runners.claude]\nusage = \"magic\"", "is not known"),
            ("[pricing.m]\ninput = -1.0\noutput = 1.0", "negative"),
            ("[rewrite]\nrunner = \"nope\"", "rewrite.runner"),
            ("[agent]\ndefault_runner = \"nope\"", "agent.default_runner"),
            ("[rewrite]\nprompt = \"no input\"", "must contain {request}"),
            ("[rewrite]\nprompt = \"{request} {tsk}\"", "unknown placeholder {tsk}"),
            ("[pricing.m]\ninput = 1.0\noutput = 1.0\ncached = 2.0", "unknown field"),
            ("[keys]\nfly = [\"x\"]", "keys.fly is not an action"),
            ("[icons]\nsparkle = \"*\"", "icons.sparkle is not an icon name"),
        ];
        for (toml, expect) in cases {
            let err = Config::from_user_toml(toml).unwrap_err();
            assert_eq!(err.exit_code(), 2);
            assert!(err.to_string().contains(expect), "{toml:?} gave: {err}");
        }
    }

    #[test]
    fn printed_config_round_trips() {
        let c = Config::defaults();
        let printed = c.to_toml();
        assert!(printed.contains("[runners.claude]") && printed.contains("[themes.tokyo-night]"));
        assert_eq!(Config::from_user_toml(&printed).unwrap(), c);
    }

    #[test]
    fn paths_follow_xdg_and_overrides() {
        let p = Paths::resolve(&env(&[("HOME", "/home/me")]));
        assert_eq!(p.config_file, PathBuf::from("/home/me/.config/banai/config.toml"));
        assert_eq!(p.db_file, PathBuf::from("/home/me/.local/share/banai/banai.db"));
        assert_eq!(p.data_dir(), PathBuf::from("/home/me/.local/share/banai"));
        assert_eq!(p.themes_dir(), PathBuf::from("/home/me/.config/banai/themes"));
        assert_eq!(p.state_file(), PathBuf::from("/home/me/.local/share/banai/state.toml"));

        let p = Paths::resolve(&env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c"), ("XDG_DATA_HOME", "/d")]));
        assert_eq!(
            (p.config_file, p.db_file),
            (PathBuf::from("/c/banai/config.toml"), PathBuf::from("/d/banai/banai.db"))
        );

        let p = Paths::resolve(&env(&[
            ("HOME", "/h"),
            ("BANAI_CONFIG", "/x/c.toml"),
            ("BANAI_DB", "/y/t.db"),
            ("XDG_DATA_HOME", " "),
        ]));
        assert_eq!((p.config_file, p.db_file), (PathBuf::from("/x/c.toml"), PathBuf::from("/y/t.db")));

        let bare = Paths::resolve(&env(&[]));
        assert_eq!(bare.db_file, PathBuf::from("./.local/share/banai/banai.db"));
        let odd = Paths { config_file: PathBuf::from("/"), db_file: PathBuf::from("/") };
        assert_eq!((odd.data_dir(), odd.themes_dir()), (PathBuf::from("."), PathBuf::from("themes")));
        assert!(Paths::from_env().db_file.ends_with("banai.db") || std::env::var("BANAI_DB").is_ok());
    }

    #[test]
    fn starting_prompts_come_built_in_and_from_the_templates_directory() {
        let c = Config::defaults();
        let names: Vec<&str> = c.prompts.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            vec!["bugfix", "default", "feature", "plan-first", "refactor", "review", "small-steps", "tests-first"]
        );
        assert_eq!(c.agent.default_prompt, "default");
        assert!(c.prompt("default").unwrap().contains("{brief}"));
        assert_eq!(c.prompt("nope").unwrap_err().exit_code(), 2);
        // An inline [prompts] entry overrides a built-in of the same name.
        let c = Config::from_user_toml(
            "[prompts]
bugfix = \"fix {task}\"\n",
        )
        .unwrap();
        assert_eq!(c.prompt("bugfix").unwrap(), "fix {task}");
        for bad in ["[prompts]\nx = \"{tsk}\"", "[prompts]\nx = \" \"", "[agent]\ndefault_prompt = \"gone\""] {
            assert_eq!(Config::from_user_toml(bad).unwrap_err().exit_code(), 2, "{bad}");
        }

        let dir = tempfile::tempdir().unwrap();
        let paths =
            Paths { config_file: dir.path().join("banai/config.toml"), db_file: dir.path().join("data/banai.db") };
        std::fs::create_dir_all(paths.templates_dir()).unwrap();
        std::fs::write(paths.templates_dir().join("hotfix.md"), "Hotfix {task} on {branch}.\n").unwrap();
        std::fs::write(paths.templates_dir().join("default.md"), "Mine: {task}").unwrap();
        std::fs::write(paths.templates_dir().join("README.md"), "{not a template}").unwrap();
        std::fs::write(paths.templates_dir().join("notes.txt"), "{ignored}").unwrap();
        let c = Config::load(&paths).unwrap();
        assert_eq!(c.prompt("hotfix").unwrap(), "Hotfix {task} on {branch}.\n");
        assert_eq!(c.prompt("default").unwrap(), "Mine: {task}", "a file overrides the built-in");
        assert!(!c.prompts.contains_key("README") && !c.prompts.contains_key("notes"));
        std::fs::write(paths.templates_dir().join("broken.md"), "{tsk}").unwrap();
        let e = Config::load(&paths).unwrap_err().to_string();
        assert!(e.contains("broken.md") && e.contains("{tsk}"), "{e}");
    }

    #[test]
    fn load_reads_the_file_and_theme_directory() {
        let dir = tempfile::tempdir().unwrap();
        let paths =
            Paths { config_file: dir.path().join("banai/config.toml"), db_file: dir.path().join("data/banai.db") };
        assert_eq!(Config::load(&paths).unwrap(), Config::defaults(), "a missing file means defaults");

        std::fs::create_dir_all(paths.themes_dir()).unwrap();
        std::fs::write(&paths.config_file, "[ui]\ntheme = \"neon\"\n").unwrap();
        let missing = Config::load(&paths).unwrap_err().to_string();
        assert!(missing.contains("config.toml") && missing.contains("theme 'neon'"), "{missing}");

        std::fs::write(paths.themes_dir().join("neon.toml"), "base = \"gruvbox-dark\"\naccent = \"#00ff00\"\n")
            .unwrap();
        std::fs::write(paths.themes_dir().join("notes.txt"), "ignored").unwrap();
        let c = Config::load(&paths).unwrap();
        assert_eq!(c.theme("neon").unwrap().accent, ratatui::style::Color::Rgb(0, 255, 0));

        std::fs::write(paths.themes_dir().join("broken.toml"), "accent = 5").unwrap();
        assert!(Config::load(&paths).unwrap_err().to_string().contains("broken.toml"));
        std::fs::remove_file(paths.themes_dir().join("broken.toml")).unwrap();

        std::fs::write(&paths.config_file, "[ui\n").unwrap();
        assert!(Config::load(&paths).unwrap_err().to_string().contains("config.toml"));
        std::fs::remove_file(&paths.config_file).unwrap();
        std::fs::create_dir(&paths.config_file).unwrap();
        assert!(Config::load(&paths).unwrap_err().to_string().contains("cannot read"));
    }

    #[test]
    fn state_is_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep/state.toml");
        assert_eq!(State::load(&path), State::default());
        let s = State { icons: Some("unicode".into()), theme: None };
        s.save(&path).unwrap();
        assert_eq!(State::load(&path), s);
        std::fs::write(&path, "garbage [").unwrap();
        assert_eq!(State::load(&path), State::default());
    }

    #[test]
    fn old_tms_directories_move_to_banai_once() {
        let dir = tempfile::tempdir().unwrap();
        let (config, data) = (dir.path().join("c"), dir.path().join("d"));
        std::fs::create_dir_all(config.join("tms")).unwrap();
        std::fs::write(config.join("tms/config.toml"), "x").unwrap();
        std::fs::create_dir_all(data.join("tms")).unwrap();
        std::fs::write(data.join("tms/tms.db"), "db").unwrap();
        std::fs::write(data.join("tms/tms.db-wal"), "wal").unwrap();
        assert!(move_tms_dirs(Some(&config), Some(&data)).is_empty());
        assert_eq!(std::fs::read_to_string(config.join("banai/config.toml")).unwrap(), "x");
        assert_eq!(std::fs::read_to_string(data.join("banai/banai.db")).unwrap(), "db");
        assert_eq!(std::fs::read_to_string(data.join("banai/banai.db-wal")).unwrap(), "wal");
        assert!(!config.join("tms").exists() && !data.join("tms").exists());
        // A new tms directory made later is left alone: banai already has its own.
        std::fs::create_dir_all(data.join("tms")).unwrap();
        assert!(move_tms_dirs(Some(&config), Some(&data)).is_empty());
        assert!(data.join("tms").exists());
        // A home left out (its path set by BANAI_DB) is not touched.
        std::fs::remove_dir_all(data.join("banai")).unwrap();
        assert!(move_tms_dirs(Some(&config), None).is_empty());
        assert!(data.join("tms").exists() && !data.join("banai").exists());
    }
}
