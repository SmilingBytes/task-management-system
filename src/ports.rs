//! Interfaces to the outside world. Services depend on these traits, never
//! on a concrete clock, git binary or shell, so they run unchanged in tests.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};

use crate::error::Result;

/// Source of the current time.
pub trait Clock {
    fn now(&self) -> DateTime<Utc>;
}

/// The real clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock that only moves when told to. Used by tests.
#[derive(Debug)]
pub struct ManualClock(Cell<DateTime<Utc>>);

impl ManualClock {
    pub fn new(start: DateTime<Utc>) -> Self {
        ManualClock(Cell::new(start))
    }

    /// Starts at 2026-01-01T00:00:00Z.
    pub fn fixed() -> Self {
        ManualClock::new(DateTime::from_timestamp(1_767_225_600, 0).expect("valid timestamp"))
    }

    pub fn advance(&self, by: Duration) {
        self.0.set(self.0.get() + by);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        self.0.get()
    }
}

/// Result of running a command to completion.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CmdOutput {
    /// Exit status; -1 when the process was killed by a signal.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CmdOutput {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
}

/// Runs shell command lines. Session hosts and agent runners are plain
/// command templates, so this is the only door to them.
pub trait Shell {
    /// Whether an executable with this name is on `PATH`.
    fn has(&self, bin: &str) -> bool;

    /// Runs `sh -c <line>` in `dir` with extra environment and captures output.
    fn run(&self, line: &str, dir: Option<&Path>, env: &BTreeMap<String, String>) -> Result<CmdOutput>;
}

/// The git operations tms needs.
pub trait Git {
    /// Whether `repo` is inside a git work tree.
    fn is_repo(&self, repo: &Path) -> bool;
    fn current_branch(&self, repo: &Path) -> Result<String>;
    fn branch_exists(&self, repo: &Path, branch: &str) -> Result<bool>;
    /// Whether the work tree has no uncommitted changes to tracked files.
    fn is_clean(&self, repo: &Path) -> Result<bool>;
    /// Creates `branch` from `base` without checking it out.
    fn create_branch(&self, repo: &Path, branch: &str, base: &str) -> Result<()>;
    fn checkout(&self, repo: &Path, branch: &str) -> Result<()>;
    /// Directory of the work tree (main or linked) that has `branch` checked out.
    fn worktree_of(&self, repo: &Path, branch: &str) -> Result<Option<String>>;
    /// Adds a linked work tree at `dir` with the existing `branch` checked out.
    fn add_worktree(&self, repo: &Path, dir: &Path, branch: &str) -> Result<()>;
    /// Merges `branch` into `into` with a merge commit; never pushes.
    fn merge(&self, repo: &Path, branch: &str, into: &str, message: &str) -> Result<()>;
    /// `git diff --stat` of what `branch` adds on top of `base`.
    fn diff_stat(&self, repo: &Path, base: &str, branch: &str) -> Result<String>;
    /// Full patch of what `branch` adds on top of `base`.
    fn diff(&self, repo: &Path, base: &str, branch: &str) -> Result<String>;
    /// One line per commit on `branch` that is not on `base`.
    fn commits(&self, repo: &Path, base: &str, branch: &str) -> Result<Vec<String>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_moves_only_when_advanced() {
        let c = ManualClock::fixed();
        let t0 = c.now();
        assert_eq!(c.now(), t0);
        c.advance(Duration::seconds(90));
        assert_eq!(c.now() - t0, Duration::seconds(90));
        assert_eq!(t0.to_rfc3339(), "2026-01-01T00:00:00+00:00");
    }

    #[test]
    fn system_clock_is_close_to_now() {
        let delta = Utc::now() - SystemClock.now();
        assert!(delta.num_seconds().abs() < 5);
    }

    #[test]
    fn cmd_output_ok() {
        assert!(CmdOutput::default().ok());
        assert!(!CmdOutput { code: 2, ..Default::default() }.ok());
    }
}
