//! Projects group tasks and say where the code lives.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::agent::AgentStack;
use crate::error::{Error, Result};

/// A product or code base that tasks belong to.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub backend_path: Option<String>,
    pub frontend_path: Option<String>,
    /// Branch that task branches start from and merge back into.
    pub base_branch: String,
    /// Free-form key/value pairs (team, tracker URL, deploy target, …).
    pub metadata: BTreeMap<String, String>,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
}

impl Project {
    /// Repository an agent of the given stack works in.
    pub fn repo_for(&self, stack: AgentStack) -> Result<&str> {
        let (path, flag, label) = match stack {
            AgentStack::Be => (&self.backend_path, "--backend", "backend"),
            AgentStack::Fe => (&self.frontend_path, "--frontend", "frontend"),
        };
        path.as_deref().filter(|p| !p.is_empty()).ok_or_else(|| {
            Error::NotAllowed(format!(
                "project '{}' has no {label} repository path; set one with `tms project edit {} {flag} <path>`",
                self.name, self.name
            ))
        })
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
            backend_path: Some("/srv/shop-api".into()),
            frontend_path: None,
            base_branch: "main".into(),
            metadata: BTreeMap::new(),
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
    }

    #[test]
    fn names() {
        assert_eq!(check_project_name(" shop-api_2.0 ").unwrap(), "shop-api_2.0");
        for bad in ["", "my shop", "a/b", "123", &"x".repeat(49)] {
            assert!(check_project_name(bad).is_err(), "{bad:?}");
        }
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
