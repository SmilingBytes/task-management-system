//! Projects group tasks and say where the code lives.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::agent::AgentStack;
use super::task::Stack;
use crate::error::{Error, Result};

str_enum! {
    /// What a project is made of. Decides which repository paths it asks for
    /// and whether its tasks pick a stack.
    pub enum ProjectStack("project stack") {
        Backend => "backend" | "be",
        Frontend => "frontend" | "fe",
        FullStack => "fullstack" | "full-stack" | "full" | "fs",
        /// One repository (also a monorepo): only the project path.
        Standalone => "standalone" | "monorepo",
    }
}

impl ProjectStack {
    /// The stack for a project that only says which repository paths it has.
    pub fn infer(backend: bool, frontend: bool) -> ProjectStack {
        match (backend, frontend) {
            (true, true) => ProjectStack::FullStack,
            (false, true) => ProjectStack::Frontend,
            _ => ProjectStack::Backend,
        }
    }

    /// The stack every task of this project has; `None` when tasks choose.
    pub fn task_stack(self) -> Option<Stack> {
        match self {
            ProjectStack::Backend | ProjectStack::Standalone => Some(Stack::Backend),
            ProjectStack::Frontend => Some(Stack::Frontend),
            ProjectStack::FullStack => None,
        }
    }
}

/// A product or code base that tasks belong to.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub stack: ProjectStack,
    /// The one repository of a standalone project.
    pub path: Option<String>,
    pub backend_path: Option<String>,
    pub frontend_path: Option<String>,
    /// Branch that task branches start from and merge back into.
    pub base_branch: String,
    /// Free-form key/value pairs (team, tracker URL, deploy target, …).
    pub metadata: BTreeMap<String, String>,
    /// Create task worktrees with Worktrunk (`wt`). `None` means auto: on
    /// when `wt` is installed.
    pub worktrunk: Option<bool>,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
}

impl Project {
    /// Repository an agent of the given stack works in.
    pub fn repo_for(&self, stack: AgentStack) -> Result<&str> {
        let (path, flag, label) = match stack {
            _ if self.stack == ProjectStack::Standalone => (&self.path, "--path", "project"),
            AgentStack::Be => (&self.backend_path, "--backend", "backend"),
            AgentStack::Fe => (&self.frontend_path, "--frontend", "frontend"),
        };
        path.as_deref().filter(|p| !p.is_empty()).ok_or_else(|| {
            Error::NotAllowed(format!(
                "project '{}' has no {label} repository path; set one with `banai project edit {} {flag} <path>`",
                self.name, self.name
            ))
        })
    }
}

/// Parses a Worktrunk setting: `auto`, `on` or `off`.
pub fn parse_worktrunk(text: &str) -> Result<Option<bool>> {
    match text.trim().to_ascii_lowercase().as_str() {
        "auto" | "" => Ok(None),
        "on" | "true" | "yes" => Ok(Some(true)),
        "off" | "false" | "no" => Ok(Some(false)),
        other => Err(Error::Invalid(format!("worktrunk setting '{other}' must be auto, on or off"))),
    }
}

/// The label `parse_worktrunk` reads back.
pub fn worktrunk_label(setting: Option<bool>) -> &'static str {
    match setting {
        None => "auto",
        Some(true) => "on",
        Some(false) => "off",
    }
}

/// Validates a project name: short, single line, usable on a command line.
pub fn check_project_name(name: &str) -> Result<String> {
    let n = name.trim();
    let ok = !n.is_empty()
        && n.len() <= 48
        && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        && !n.bytes().all(|b| b.is_ascii_digit());
    if ok {
        Ok(n.to_string())
    } else {
        Err(Error::Invalid(format!(
            "project name '{name}' is not valid: use 1-48 letters, digits, '-', '_' or '.', and at least one non-digit"
        )))
    }
}

/// Parses `key=value` metadata pairs.
pub fn parse_meta(pair: &str) -> Result<(String, String)> {
    match pair.split_once('=') {
        Some((k, v)) if !k.trim().is_empty() => Ok((k.trim().to_string(), v.trim().to_string())),
        _ => Err(Error::Invalid(format!("metadata '{pair}' must look like key=value"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> Project {
        Project {
            id: 1,
            name: "shop".into(),
            description: String::new(),
            stack: ProjectStack::Backend,
            path: None,
            backend_path: Some("/srv/shop-api".into()),
            frontend_path: None,
            base_branch: "main".into(),
            metadata: BTreeMap::new(),
            worktrunk: None,
            archived: false,
            created_at: DateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn repo_lookup() {
        let mut p = project();
        assert_eq!(p.repo_for(AgentStack::Be).unwrap(), "/srv/shop-api");
        let e = p.repo_for(AgentStack::Fe).unwrap_err();
        assert_eq!(e.exit_code(), 4);
        assert!(e.to_string().contains("--frontend"), "{e}");
        p.backend_path = Some(String::new());
        assert!(p.repo_for(AgentStack::Be).unwrap_err().to_string().contains("--backend"));
        p.stack = ProjectStack::Standalone;
        assert!(p.repo_for(AgentStack::Be).unwrap_err().to_string().contains("--path"));
        p.path = Some("/srv/shop".into());
        assert_eq!(p.repo_for(AgentStack::Fe).unwrap(), "/srv/shop");
    }

    #[test]
    fn stacks() {
        assert_eq!(
            ProjectStack::ALL.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            ["backend", "frontend", "fullstack", "standalone"]
        );
        assert_eq!("monorepo".parse::<ProjectStack>().unwrap(), ProjectStack::Standalone);
        assert_eq!(ProjectStack::infer(true, true), ProjectStack::FullStack);
        assert_eq!(ProjectStack::infer(false, true), ProjectStack::Frontend);
        assert_eq!(ProjectStack::infer(false, false), ProjectStack::Backend);
        assert_eq!(ProjectStack::Standalone.task_stack(), Some(Stack::Backend));
        assert_eq!(ProjectStack::FullStack.task_stack(), None);
    }

    #[test]
    fn names() {
        assert_eq!(check_project_name(" shop-api_2.0 ").unwrap(), "shop-api_2.0");
        for bad in ["", "my shop", "a/b", "123", &"x".repeat(49)] {
            assert!(check_project_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn worktrunk_settings_round_trip() {
        for s in [None, Some(true), Some(false)] {
            assert_eq!(parse_worktrunk(worktrunk_label(s)).unwrap(), s);
        }
        assert_eq!(parse_worktrunk(" ON ").unwrap(), Some(true));
        assert_eq!(parse_worktrunk("maybe").unwrap_err().exit_code(), 2);
    }

    #[test]
    fn metadata_pairs() {
        assert_eq!(parse_meta("team = payments").unwrap(), ("team".into(), "payments".into()));
        assert_eq!(parse_meta("url=https://x/?a=b").unwrap().1, "https://x/?a=b");
        assert_eq!(parse_meta("empty=").unwrap().1, "");
        assert!(parse_meta("novalue").is_err());
        assert!(parse_meta("=x").is_err());
    }
}
