//! The naming scheme that ties a task, its git branch and its agents together.
//!
//! * branch: `<type>/t-<id>-<slug>`, e.g. `feat/t-42-coupon-codes`; the same
//!   name is used in the backend and the frontend repository.
//! * agent session: `<role>-<branch>[-<stack>]` in lower-case kebab form, e.g.
//!   `dev-feat-t-42-coupon-codes-be` (`/` and other characters in the branch
//!   become `-`). Agents of a standalone project have no stack segment
//!   (`dev-feat-t-42-coupon-codes`). A second agent with the same role, branch
//!   and stack gets `-2`, the third `-3`, and so on.

use std::fmt;

use serde::Serialize;

use super::agent::AgentStack;
use super::task::{TaskId, TaskType};
use crate::error::{Error, Result};

const SLUG_MAX: usize = 40;

/// Lower-case kebab form: ASCII letters and digits kept, every other run of
/// characters one `-`, none at either end.
pub fn kebab(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Lower-case, dash-separated ASCII form of a title, cut at a word boundary.
pub fn slugify(title: &str) -> String {
    let mut slug = kebab(title);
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
        && role.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "role '{role}' is not valid: use 1-24 lower-case letters or digits, starting with a letter"
        )))
    }
}

/// An agent's identity: used for the claim, the audit trail, the terminal
/// session and the CLI `--as` flag.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct SessionName {
    pub role: String,
    pub branch: String,
    /// `None` for an agent of a standalone project: the name has no stack segment.
    pub stack: Option<AgentStack>,
    /// 1 for the first agent with this role and stack, 2 for the second, …
    pub seq: u32,
}

impl SessionName {
    pub fn new(role: &str, branch: &str, stack: Option<AgentStack>, seq: u32) -> Result<Self> {
        check_role(role)?;
        check_branch(branch)?;
        if seq == 0 {
            return Err(Error::invalid("agent number starts at 1"));
        }
        Ok(SessionName { role: role.to_string(), branch: branch.to_string(), stack, seq })
    }

    /// Parses a name generated for a task on `branch`: `dev-feat-t-1-x-be`,
    /// `qa-feat-t-1-x-fe-2`, or without a stack `dev-feat-t-1-x`, `dev-feat-t-1-x-2`.
    pub fn parse(s: &str, branch: &str) -> Result<Self> {
        let nb = kebab(branch);
        let bad = || {
            Error::Invalid(format!(
                "'{s}' is not an agent session name for branch {branch} (expected <role>-{nb}[-<be|fe>][-<n>], e.g. dev-{nb}-be)"
            ))
        };
        let (role, rest) = s.split_once('-').filter(|_| s == kebab(s)).ok_or_else(bad)?;
        let rest = rest.strip_prefix(nb.as_str()).ok_or_else(bad)?;
        let stack = |p: &str| match p {
            "be" => Some(AgentStack::Be),
            "fe" => Some(AgentStack::Fe),
            _ => None,
        };
        let seq = |p: &str| {
            p.parse::<u32>().ok().filter(|n| p.len() <= 4 && *n >= 2 && p.bytes().all(|b| b.is_ascii_digit()))
        };
        let (st, n) = match rest.split('-').collect::<Vec<_>>()[..] {
            [""] => (None, 1),
            ["", p] if stack(p).is_some() => (stack(p), 1),
            ["", p] => (None, seq(p).ok_or_else(bad)?),
            ["", p, q] if stack(p).is_some() => (stack(p), seq(q).ok_or_else(bad)?),
            _ => return Err(bad()),
        };
        SessionName::new(role, branch, st, n).map_err(|_| bad())
    }

    /// Compact form for cards: `dev·be`, `dev·be·2`.
    pub fn short(&self) -> String {
        let mut out = self.role.clone();
        for part in self.stack.map(|s| s.to_string()).into_iter().chain((self.seq > 1).then(|| self.seq.to_string())) {
            out = format!("{out}·{part}");
        }
        out
    }
}

impl fmt::Display for SessionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.role, kebab(&self.branch))?;
        if let Some(stack) = self.stack {
            write!(f, "-{stack}")?;
        }
        if self.seq > 1 {
            write!(f, "-{}", self.seq)?;
        }
        Ok(())
    }
}

/// Splits a session name into role, kebab branch, stack and number.
fn split(s: &str) -> Option<(&str, &str, AgentStack, u32)> {
    if s != kebab(s) {
        return None;
    }
    let (role, rest) = s.split_once('-')?;
    let (rest, seq) = match rest.rsplit_once('-') {
        Some((head, tail))
            if tail.len() <= 4
                && tail.bytes().all(|b| b.is_ascii_digit())
                && (head.ends_with("-be") || head.ends_with("-fe")) =>
        {
            (head, tail.parse().ok().filter(|n| *n >= 2)?)
        }
        _ => (rest, 1),
    };
    let (branch, stack) = rest.rsplit_once('-')?;
    let stack = match stack {
        "be" => AgentStack::Be,
        "fe" => AgentStack::Fe,
        _ => return None,
    };
    Some((role, branch, stack, seq))
}

/// Compact form of any session name; falls back to the name itself when it
/// does not follow the scheme.
pub fn short_name(full: &str) -> String {
    match split(full) {
        Some((role, _, stack, 1)) => format!("{role}·{stack}"),
        Some((role, _, stack, seq)) => format!("{role}·{stack}·{seq}"),
        None => full.to_string(),
    }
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
        for ok in ["dev", "qa", "reviewer", "tester", "docs", "dev2"] {
            check_role(ok).unwrap();
        }
        for bad in ["", "Dev", "2dev", "dev-ops", "dev_ops", "dev ops", "d@v", &"x".repeat(25)] {
            assert!(check_role(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn session_names_format_and_parse() {
        let n = SessionName::new("dev", "feat/coupon-codes", Some(AgentStack::Be), 1).unwrap();
        assert_eq!(n.to_string(), "dev-feat-coupon-codes-be");
        assert_eq!(n.short(), "dev·be");
        assert_eq!(SessionName::parse(&n.to_string(), "feat/coupon-codes").unwrap(), n);

        let n2 = SessionName::new("reviewer", "fix/login", Some(AgentStack::Fe), 2).unwrap();
        assert_eq!(n2.to_string(), "reviewer-fix-login-fe-2");
        assert_eq!(n2.short(), "reviewer·fe·2");
        assert_eq!(SessionName::parse("reviewer-fix-login-fe-2", "fix/login").unwrap(), n2);

        // Upper case, dots and underscores in a branch still give lower-case kebab names.
        let n3 = SessionName::new("qa", "Release/1.2_rc", Some(AgentStack::Be), 1).unwrap();
        assert_eq!(n3.to_string(), "qa-release-1-2-rc-be");
        assert_eq!(SessionName::parse("qa-release-1-2-rc-be", "Release/1.2_rc").unwrap(), n3);
    }

    #[test]
    fn standalone_names_have_no_stack() {
        let n = SessionName::new("dev", "feat/coupon-codes", None, 1).unwrap();
        assert_eq!((n.to_string(), n.short()), ("dev-feat-coupon-codes".to_string(), "dev".to_string()));
        assert_eq!(SessionName::parse("dev-feat-coupon-codes", "feat/coupon-codes").unwrap(), n);
        let n2 = SessionName::new("dev", "feat/coupon-codes", None, 2).unwrap();
        assert_eq!((n2.to_string(), n2.short()), ("dev-feat-coupon-codes-2".to_string(), "dev·2".to_string()));
        assert_eq!(SessionName::parse("dev-feat-coupon-codes-2", "feat/coupon-codes").unwrap(), n2);
        // A branch ending in a number is told apart from a counter by the branch itself.
        assert_eq!(SessionName::parse("dev-feat-http-2", "feat/http-2").unwrap().seq, 1);
        assert_eq!(SessionName::parse("dev-feat-http-2-3", "feat/http-2").unwrap().seq, 3);
        assert!(SessionName::parse("dev-feat-coupon-codes-1", "feat/coupon-codes").is_err());
    }

    #[test]
    fn session_names_are_plain_kebab() {
        for (role, branch, stack, seq) in
            [("dev", "feat/t-1-x", AgentStack::Be, 1), ("tester", "a_B/c.d", AgentStack::Fe, 3)]
        {
            let s = SessionName::new(role, branch, Some(stack), seq).unwrap().to_string();
            assert!(s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "{s}");
            assert!(!s.starts_with('-') && !s.ends_with('-') && !s.contains("--"), "{s}");
        }
    }

    #[test]
    fn session_name_edge_cases() {
        // A branch that itself ends in a number keeps it.
        let n = SessionName::parse("dev-feat-t-9-http-2-be", "feat/t-9-http-2").unwrap();
        assert_eq!((n.branch.as_str(), n.seq), ("feat/t-9-http-2", 1));
        // A branch that ends in "-be" still parses.
        let n = SessionName::parse("dev-feat-t-9-to-be-be", "feat/t-9-to-be").unwrap();
        assert_eq!((n.branch.as_str(), n.stack), ("feat/t-9-to-be", Some(AgentStack::Be)));
        for bad in [
            "dev",
            "dev-",
            "-feat-b-be",
            "dev-feat-b-xx",
            "Dev-feat-b-be",
            "dev-feat-b-be-1",
            "dev-feat-b-be-0",
            "dev-be",
            "dev-feat-b be",
            "dev@feat/b-be",
            "dev-feat-other-be",
        ] {
            assert!(SessionName::parse(bad, "feat/b").is_err(), "{bad:?}");
        }
        assert!(SessionName::new("dev", "b", Some(AgentStack::Be), 0).is_err());
        assert!(SessionName::new("Dev", "b", Some(AgentStack::Be), 1).is_err());
        assert!(SessionName::new("dev", "b d", Some(AgentStack::Be), 1).is_err());
    }

    #[test]
    fn short_name_falls_back() {
        assert_eq!(short_name("dev-feat-t-1-x-fe"), "dev·fe");
        assert_eq!(short_name("qa-feat-t-1-x-be-2"), "qa·be·2");
        assert_eq!(short_name("custom_agent"), "custom_agent");
    }
}
