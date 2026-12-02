//! The naming scheme that ties a task, its git branch and its agents together.
//!
//! * branch: `<type>/t-<id>-<slug>`, e.g. `feat/t-42-coupon-codes`; the same
//!   name is used in the backend and the frontend repository.
//! * agent session: `<role>@<branch>-<stack>`, e.g.
//!   `dev@feat/t-42-coupon-codes-be`; a second agent with the same role and
//!   stack gets `-2`, the third `-3`, and so on.

use std::fmt;

use serde::Serialize;

use super::agent::AgentStack;
use super::task::{TaskId, TaskType};
use crate::error::{Error, Result};

const SLUG_MAX: usize = 40;

/// Lower-case, dash-separated ASCII form of a title, cut at a word boundary.
pub fn slugify(title: &str) -> String {
    let mut slug = String::new();
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug = slug.trim_end_matches('-').to_string();
    if slug.len() > SLUG_MAX {
        let cut = slug[..=SLUG_MAX].rfind('-').filter(|i| *i >= SLUG_MAX / 2).unwrap_or(SLUG_MAX);
        slug.truncate(cut);
        slug = slug.trim_end_matches('-').to_string();
    }
    if slug.is_empty() {
        "task".to_string()
    } else {
        slug
    }
}

/// Default branch name for a task.
pub fn branch_name(kind: TaskType, id: TaskId, title: &str) -> String {
    format!("{}/t-{}-{}", kind.branch_prefix(), id, slugify(title))
}

/// Rejects names git would refuse or that would break session names.
pub fn check_branch(name: &str) -> Result<()> {
    let bad = |why: &str| Err(Error::Invalid(format!("branch name '{name}' is not valid: {why}")));
    if name.is_empty() {
        return bad("it is empty");
    }
    if name.len() > 120 {
        return bad("it is longer than 120 characters");
    }
    if name.starts_with('-') || name.starts_with('/') || name.ends_with('/') || name.ends_with('.') {
        return bad("it must not start with '-' or '/' or end with '/' or '.'");
    }
    if name.ends_with(".lock") || name.contains("..") || name.contains("//") || name.contains("@{") {
        return bad("it must not contain '..', '//' or '@{' or end with '.lock'");
    }
    if let Some(c) =
        name.chars().find(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\@'\"`$;&|<>(){}!#".contains(*c))
    {
        return bad(&format!("it contains '{}'", c.escape_default()));
    }
    if name.split('/').any(|part| part.starts_with('.')) {
        return bad("no path component may start with '.'");
    }
    Ok(())
}

/// Validates an agent role such as `dev`, `qa` or `reviewer`.
pub fn check_role(role: &str) -> Result<()> {
    let ok = !role.is_empty()
        && role.len() <= 24
        && role.starts_with(|c: char| c.is_ascii_lowercase())
        && role.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "role '{role}' is not valid: use 1-24 lower-case letters, digits or '_', starting with a letter"
        )))
    }
}

/// An agent's identity: used for the claim, the audit trail, the terminal
/// session and the CLI `--as` flag.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct SessionName {
    pub role: String,
    pub branch: String,
    pub stack: AgentStack,
    /// 1 for the first agent with this role and stack, 2 for the second, …
    pub seq: u32,
}

impl SessionName {
    pub fn new(role: &str, branch: &str, stack: AgentStack, seq: u32) -> Result<Self> {
        check_role(role)?;
        check_branch(branch)?;
        if seq == 0 {
            return Err(Error::invalid("agent number starts at 1"));
        }
        Ok(SessionName { role: role.to_string(), branch: branch.to_string(), stack, seq })
    }

    /// Parses `role@branch-be`, `role@branch-fe-2`, ….
    pub fn parse(s: &str) -> Result<Self> {
        let bad = || {
            Error::Invalid(format!(
                "'{s}' is not an agent session name (expected <role>@<branch>-<be|fe>, e.g. dev@feat/t-42-coupon-codes-be)"
            ))
        };
        let (role, rest) = s.split_once('@').ok_or_else(bad)?;
        let (rest, seq) = match rest.rsplit_once('-') {
            Some((head, tail))
                if tail.len() <= 4
                    && !tail.is_empty()
                    && tail.bytes().all(|b| b.is_ascii_digit())
                    && (head.ends_with("-be") || head.ends_with("-fe")) =>
            {
                let n: u32 = tail.parse().map_err(|_| bad())?;
                if n < 2 {
                    return Err(bad());
                }
                (head, n)
            }
            _ => (rest, 1),
        };
        let (branch, stack) = rest.rsplit_once('-').ok_or_else(bad)?;
        let stack: AgentStack = match stack {
            "be" => AgentStack::Be,
            "fe" => AgentStack::Fe,
            _ => return Err(bad()),
        };
        SessionName::new(role, branch, stack, seq).map_err(|_| bad())
    }

    /// Compact form for cards: `dev·be`, `dev·be·2`.
    pub fn short(&self) -> String {
        if self.seq > 1 {
            format!("{}·{}·{}", self.role, self.stack, self.seq)
        } else {
            format!("{}·{}", self.role, self.stack)
        }
    }
}

impl fmt::Display for SessionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}-{}", self.role, self.branch, self.stack)?;
        if self.seq > 1 {
            write!(f, "-{}", self.seq)?;
        }
        Ok(())
    }
}

/// Compact form of any session name; falls back to the name itself when it
/// does not follow the scheme.
pub fn short_name(full: &str) -> String {
    SessionName::parse(full).map(|n| n.short()).unwrap_or_else(|_| full.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("Coupon codes"), "coupon-codes");
        assert_eq!(slugify("  Fix: login/redirect (Safari)!  "), "fix-login-redirect-safari");
        assert_eq!(slugify("Ünïcödé"), "n-c-d");
        assert_eq!(slugify("!!!"), "task");
        assert_eq!(slugify(""), "task");
        let long = slugify("Add a very long title that keeps going and going beyond the limit");
        assert!(long.len() <= SLUG_MAX, "{long}");
        assert!(!long.ends_with('-'));
        assert_eq!(long, "add-a-very-long-title-that-keeps-going");
        let one_word = slugify(&"a".repeat(80));
        assert_eq!(one_word.len(), SLUG_MAX);
    }

    #[test]
    fn branch_names() {
        assert_eq!(branch_name(TaskType::Feature, 42, "Coupon codes"), "feat/t-42-coupon-codes");
        assert_eq!(branch_name(TaskType::Hotfix, 7, "Crash on login"), "hotfix/t-7-crash-on-login");
        for t in TaskType::ALL {
            check_branch(&branch_name(*t, 1, "Some title")).unwrap();
        }
    }

    #[test]
    fn branch_validation() {
        for ok in ["main", "feat/t-1-x", "release/1.2", "a_b/c-d"] {
            check_branch(ok).unwrap();
        }
        for bad in [
            "", "-x", "/x", "x/", "x.", "x.lock", "a..b", "a//b", "a b", "a~b", "a^b", "a:b", "a?b", "a*b", "a[b",
            "a\\b", "a@b", "a@{b", "a/.b", ".a", "a\tb", "a;b", "a$b",
        ] {
            assert!(check_branch(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(check_branch(&"x".repeat(121)).is_err());
    }

    #[test]
    fn roles() {
        for ok in ["dev", "qa", "reviewer", "dev_2"] {
            check_role(ok).unwrap();
        }
        for bad in ["", "Dev", "2dev", "dev-ops", "dev ops", "d@v", &"x".repeat(25)] {
            assert!(check_role(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn session_names_format_and_parse() {
        let n = SessionName::new("dev", "feat/t-42-coupon-codes", AgentStack::Be, 1).unwrap();
        assert_eq!(n.to_string(), "dev@feat/t-42-coupon-codes-be");
        assert_eq!(n.short(), "dev·be");
        assert_eq!(SessionName::parse(&n.to_string()).unwrap(), n);

        let n2 = SessionName::new("qa", "fix/t-3-x", AgentStack::Fe, 2).unwrap();
        assert_eq!(n2.to_string(), "qa@fix/t-3-x-fe-2");
        assert_eq!(n2.short(), "qa·fe·2");
        assert_eq!(SessionName::parse("qa@fix/t-3-x-fe-2").unwrap(), n2);
    }

    #[test]
    fn session_name_edge_cases() {
        // A branch that itself ends in a number keeps it.
        let n = SessionName::parse("dev@feat/t-9-http-2-be").unwrap();
        assert_eq!(n.branch, "feat/t-9-http-2");
        assert_eq!(n.seq, 1);
        // A branch that ends in "-be" still parses.
        let n = SessionName::parse("dev@feat/t-9-to-be-be").unwrap();
        assert_eq!(n.branch, "feat/t-9-to-be");
        for bad in [
            "dev",
            "dev@",
            "@x-be",
            "dev@branch",
            "dev@branch-xx",
            "Dev@b-be",
            "dev@b-be-1",
            "dev@b-be-0",
            "dev@-be",
            "dev@a b-be",
        ] {
            assert!(SessionName::parse(bad).is_err(), "{bad:?}");
        }
        assert!(SessionName::new("dev", "b", AgentStack::Be, 0).is_err());
        assert!(SessionName::new("Dev", "b", AgentStack::Be, 1).is_err());
        assert!(SessionName::new("dev", "b d", AgentStack::Be, 1).is_err());
    }

    #[test]
    fn short_name_falls_back() {
        assert_eq!(short_name("dev@feat/t-1-x-fe"), "dev·fe");
        assert_eq!(short_name("custom-agent"), "custom-agent");
    }
}
