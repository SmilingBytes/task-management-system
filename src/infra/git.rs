//! Git through the `git` command line, so behaviour matches what the user
//! sees in their own terminal (hooks, config, credential helpers).

use std::path::Path;
use std::process::Command;

use crate::error::{Error, Result};
use crate::ports::{CmdOutput, Git};

/// The real git.
#[derive(Debug, Default, Clone, Copy)]
pub struct GitCli;

fn git(repo: &Path, args: &[&str]) -> Result<CmdOutput> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| Error::Git(format!("could not run git: {e}")))?;
    Ok(CmdOutput {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Runs git and turns a non-zero exit into an error carrying git's message.
fn git_ok(repo: &Path, args: &[&str]) -> Result<String> {
    let out = git(repo, args)?;
    if out.ok() {
        Ok(out.stdout)
    } else {
        let msg = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
        Err(Error::Git(format!("`git {}` failed in {}: {msg}", args.join(" "), repo.display())))
    }
}

impl Git for GitCli {
    fn is_repo(&self, repo: &Path) -> bool {
        repo.is_dir() && git(repo, &["rev-parse", "--is-inside-work-tree"]).map(|o| o.ok()).unwrap_or(false)
    }

    fn current_branch(&self, repo: &Path) -> Result<String> {
        Ok(git_ok(repo, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_string())
    }

    fn branch_exists(&self, repo: &Path, branch: &str) -> Result<bool> {
        Ok(git(repo, &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])?.ok())
    }

    fn is_clean(&self, repo: &Path) -> Result<bool> {
        Ok(git_ok(repo, &["status", "--porcelain", "--untracked-files=no"])?.trim().is_empty())
    }

    fn create_branch(&self, repo: &Path, branch: &str, base: &str) -> Result<()> {
        git_ok(repo, &["branch", "--", branch, base]).map(drop)
    }

    fn checkout(&self, repo: &Path, branch: &str) -> Result<()> {
        git_ok(repo, &["checkout", "--quiet", branch]).map(drop)
    }

    fn worktree_of(&self, repo: &Path, branch: &str) -> Result<Option<String>> {
        let list = git_ok(repo, &["worktree", "list", "--porcelain"])?;
        let want = format!("branch refs/heads/{branch}");
        // Records are blank-line separated; the first line is `worktree <path>`.
        Ok(list
            .split("\n\n")
            .find(|rec| rec.lines().any(|l| l == want))
            .and_then(|rec| rec.lines().next()?.strip_prefix("worktree ").map(str::to_string)))
    }

    fn add_worktree(&self, repo: &Path, dir: &Path, branch: &str) -> Result<()> {
        let dir = dir.to_str().ok_or_else(|| Error::Git(format!("worktree path {} is not UTF-8", dir.display())))?;
        git_ok(repo, &["worktree", "add", "--quiet", dir, branch]).map(drop)
    }

    fn merge(&self, repo: &Path, branch: &str, into: &str, message: &str) -> Result<()> {
        let before = self.current_branch(repo)?;
        self.checkout(repo, into)?;
        let merged = git_ok(repo, &["merge", "--no-ff", "--no-edit", "-m", message, branch]);
        if merged.is_err() {
            // Leave the repository as we found it.
            let _ = git(repo, &["merge", "--abort"]);
            let _ = self.checkout(repo, &before);
        }
        merged.map(drop)
    }

    fn diff_stat(&self, repo: &Path, base: &str, branch: &str) -> Result<String> {
        git_ok(repo, &["diff", "--stat", &format!("{base}...{branch}")])
    }

    fn diff(&self, repo: &Path, base: &str, branch: &str) -> Result<String> {
        git_ok(repo, &["diff", &format!("{base}...{branch}")])
    }

    fn commits(&self, repo: &Path, base: &str, branch: &str) -> Result<Vec<String>> {
        Ok(git_ok(repo, &["log", "--oneline", &format!("{base}..{branch}")])?.lines().map(str::to_string).collect())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// A repository with one commit on `main`.
    pub(crate) fn repo() -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        for args in [
            vec!["init", "--quiet", "--initial-branch=main"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            git_ok(p, &args).unwrap();
        }
        commit(p, "README.md", "hello\n", "initial commit");
        dir
    }

    pub(crate) fn commit(repo: &Path, file: &str, content: &str, message: &str) {
        fs::write(repo.join(file), content).unwrap();
        git_ok(repo, &["add", file]).unwrap();
        git_ok(repo, &["commit", "--quiet", "-m", message]).unwrap();
    }

    #[test]
    fn detects_repositories() {
        let dir = repo();
        assert!(GitCli.is_repo(dir.path()));
        let plain = tempfile::tempdir().unwrap();
        assert!(!GitCli.is_repo(plain.path()));
        assert!(!GitCli.is_repo(&plain.path().join("missing")));
        assert!(GitCli.current_branch(plain.path()).is_err());
    }

    #[test]
    fn branches_can_be_created_and_checked_out() {
        let dir = repo();
        let p = dir.path();
        assert_eq!(GitCli.current_branch(p).unwrap(), "main");
        assert!(!GitCli.branch_exists(p, "feat/t-1-x").unwrap());
        GitCli.create_branch(p, "feat/t-1-x", "main").unwrap();
        assert!(GitCli.branch_exists(p, "feat/t-1-x").unwrap());
        assert_eq!(GitCli.current_branch(p).unwrap(), "main", "creating does not switch");
        GitCli.checkout(p, "feat/t-1-x").unwrap();
        assert_eq!(GitCli.current_branch(p).unwrap(), "feat/t-1-x");

        let dup = GitCli.create_branch(p, "feat/t-1-x", "main").unwrap_err();
        assert!(dup.to_string().contains("already exists"), "{dup}");
        assert_eq!(dup.exit_code(), 1);
        assert!(GitCli.create_branch(p, "other", "no-such-base").is_err());
        assert!(GitCli.checkout(p, "nope").is_err());
    }

    #[test]
    fn worktrees_are_added_and_found_by_branch() {
        let dir = repo();
        let p = dir.path();
        let main = std::fs::canonicalize(p).unwrap().display().to_string();
        assert_eq!(GitCli.worktree_of(p, "main").unwrap().as_deref(), Some(main.as_str()));
        GitCli.create_branch(p, "feat/t-1-x", "main").unwrap();
        assert_eq!(GitCli.worktree_of(p, "feat/t-1-x").unwrap(), None, "a branch without a work tree");
        let side = tempfile::tempdir().unwrap();
        let wt = side.path().join("shop.feat-t-1-x");
        GitCli.add_worktree(p, &wt, "feat/t-1-x").unwrap();
        let found = GitCli.worktree_of(p, "feat/t-1-x").unwrap().unwrap();
        assert_eq!(std::fs::canonicalize(&found).unwrap(), std::fs::canonicalize(&wt).unwrap());
        assert_eq!(GitCli.current_branch(&wt).unwrap(), "feat/t-1-x");
        assert_eq!(GitCli.current_branch(p).unwrap(), "main", "the main work tree did not move");
        assert!(GitCli.add_worktree(p, &side.path().join("again"), "feat/t-1-x").is_err(), "one work tree per branch");
    }

    #[test]
    fn cleanliness_ignores_untracked_files() {
        let dir = repo();
        let p = dir.path();
        assert!(GitCli.is_clean(p).unwrap());
        fs::write(p.join("scratch.txt"), "x").unwrap();
        assert!(GitCli.is_clean(p).unwrap());
        fs::write(p.join("README.md"), "changed\n").unwrap();
        assert!(!GitCli.is_clean(p).unwrap());
    }

    #[test]
    fn diff_log_and_merge() {
        let dir = repo();
        let p = dir.path();
        GitCli.create_branch(p, "feat/t-1-x", "main").unwrap();
        GitCli.checkout(p, "feat/t-1-x").unwrap();
        commit(p, "coupon.rs", "fn coupon() {}\n", "add coupons");

        let stat = GitCli.diff_stat(p, "main", "feat/t-1-x").unwrap();
        assert!(stat.contains("coupon.rs") && stat.contains("1 file changed"), "{stat}");
        assert!(GitCli.diff(p, "main", "feat/t-1-x").unwrap().contains("+fn coupon() {}"));
        let commits = GitCli.commits(p, "main", "feat/t-1-x").unwrap();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].ends_with("add coupons"));
        assert!(GitCli.diff_stat(p, "main", "ghost").is_err());

        GitCli.merge(p, "feat/t-1-x", "main", "Merge T-1").unwrap();
        assert_eq!(GitCli.current_branch(p).unwrap(), "main");
        assert!(p.join("coupon.rs").exists());
        let log = git_ok(p, &["log", "--oneline", "-1"]).unwrap();
        assert!(log.contains("Merge T-1"), "{log}");
        assert!(GitCli.commits(p, "main", "feat/t-1-x").unwrap().is_empty());
    }

    #[test]
    fn a_conflicting_merge_is_aborted_and_the_branch_restored() {
        let dir = repo();
        let p = dir.path();
        GitCli.create_branch(p, "feat/t-1-x", "main").unwrap();
        commit(p, "README.md", "main side\n", "main change");
        GitCli.checkout(p, "feat/t-1-x").unwrap();
        commit(p, "README.md", "feature side\n", "feature change");

        let err = GitCli.merge(p, "feat/t-1-x", "main", "Merge T-1").unwrap_err();
        assert!(err.to_string().to_lowercase().contains("conflict"), "{err}");
        assert_eq!(GitCli.current_branch(p).unwrap(), "feat/t-1-x", "back where we started");
        assert!(GitCli.is_clean(p).unwrap(), "no half-finished merge left behind");
        assert!(GitCli.merge(p, "feat/t-1-x", "no-such-branch", "m").is_err());
    }
}
