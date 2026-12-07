//! End-to-end tests of the `banai` binary: real process, real SQLite file, real
//! git repositories and (where installed) a real tmux server.

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::{Duration, Instant};

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;
use tempfile::TempDir;

struct Env {
    dir: TempDir,
}

impl Env {
    fn new() -> Env {
        let env = Env { dir: tempfile::tempdir().unwrap() };
        std::fs::create_dir_all(env.path("home")).unwrap();
        std::fs::create_dir_all(env.path("tmux")).unwrap();
        std::fs::create_dir_all(env.path("bin")).unwrap();
        env
    }

    /// Puts an executable shell script named `name` first on the PATH banai sees.
    fn fake_bin(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let file = self.path("bin").join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn banai(&self) -> Command {
        let mut c = Command::cargo_bin("banai").unwrap();
        c.env_clear()
            .env("PATH", format!("{}:{}", self.path("bin").display(), std::env::var("PATH").unwrap()))
            .env("HOME", self.path("home"))
            .env("BANAI_DB", self.path("data/banai.db"))
            .env("BANAI_CONFIG", self.path("config.toml"))
            .env("BANAI_USER", "ada")
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "ada@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "ada@example.com")
            .env("TMUX_TMPDIR", self.path("tmux"))
            .current_dir(self.dir.path());
        // Keep coverage instrumentation working when run under cargo-llvm-cov.
        if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
            c.env("LLVM_PROFILE_FILE", profile);
        }
        c
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.banai().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "banai {args:?} failed: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        serde_json::from_str(&self.ok(&all)).unwrap()
    }

    fn as_agent(&self, agent: &str, args: &[&str]) -> String {
        let out = self.banai().env("BANAI_AGENT", agent).args(args).output().unwrap();
        assert!(out.status.success(), "banai {args:?} as {agent} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, args: &[&str], code: i32) -> String {
        let out = self.banai().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "banai {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stderr).unwrap()
    }

    /// Creates a git repository with one commit on `main`.
    fn repo(&self, name: &str) -> PathBuf {
        let dir = self.path(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "hello\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        dir
    }

    /// A project with both repositories and one ready backend task (T-1).
    fn seeded(&self) -> (PathBuf, PathBuf) {
        let (be, fe) = (self.repo("be"), self.repo("fe"));
        self.ok(&[
            "project",
            "add",
            "shop",
            "--backend",
            "be",
            "--frontend",
            "fe",
            "-d",
            "Web shop",
            "--meta",
            "team=core",
            // Plain git worktrees, whether or not this machine has wt.
            "--worktrunk",
            "off",
        ]);
        self.ok(&[
            "task",
            "add",
            "Coupon codes",
            "-p",
            "shop",
            "--stack",
            "backend",
            "--ready",
            "-c",
            "Codes can be redeemed",
            "-c",
            "Expired codes are refused",
            "--goal",
            "Let customers redeem coupons",
            "--dod",
            "Tests pass",
        ]);
        (be, fe)
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

const BE: &str = "dev-feat-t-1-coupon-codes-be";

#[test]
fn help_version_and_completions() {
    let env = Env::new();
    env.banai().arg("--help").assert().success().stdout(predicate::str::contains("Exit status"));
    env.banai().arg("--version").assert().success().stdout(predicate::str::starts_with("banai "));
    for shell in ["bash", "zsh", "fish"] {
        env.banai().args(["completions", shell]).assert().success().stdout(predicate::str::contains("banai"));
    }
    env.fails(&["nonsense"], 2);
    // Nothing was created by commands that need no database.
    assert!(!env.path("data/banai.db").exists());
}

#[test]
fn project_lifecycle() {
    let env = Env::new();
    assert!(env.ok(&["project", "list"]).contains("No projects yet"));
    let be = env.repo("be");
    assert_eq!(
        env.ok(&["project", "add", "shop", "--backend", "be", "--base", "main", "--meta", "team=core"]),
        "Created project shop\n"
    );
    let shown = env.json(&["project", "show", "shop"]);
    assert_eq!(shown["backend_path"], be.display().to_string(), "relative paths become absolute");
    assert_eq!(shown["metadata"]["team"], "core");
    assert_eq!(shown["stack"], "backend", "inferred from the paths given");
    assert!(shown["worktrunk"].is_null(), "auto by default");
    env.ok(&["project", "add", "mono", "--stack", "monorepo", "--path", "be"]);
    let mono = env.json(&["project", "show", "mono"]);
    assert_eq!((mono["stack"].as_str(), mono["path"].as_str()), (Some("standalone"), Some(&*be.display().to_string())));
    env.fails(&["project", "edit", "mono", "--stack", "desktop"], 2);
    env.ok(&["project", "edit", "mono", "--archive"]);
    env.ok(&["project", "edit", "shop", "--worktrunk", "on"]);
    assert_eq!(env.json(&["project", "show", "shop"])["worktrunk"], true);
    assert!(env.ok(&["project", "show", "shop"]).contains("worktrunk    on"));
    env.fails(&["project", "edit", "shop", "--worktrunk", "sometimes"], 2);
    env.ok(&["project", "edit", "shop", "--worktrunk", "auto"]);
    assert!(env.ok(&["project", "show", "shop"]).contains("worktrunk    auto: "));
    let prompts = env.ok(&["prompts"]);
    assert!(prompts.contains("default  (default)") && prompts.contains("plan-first"), "{prompts}");
    let listed = env.json(&["prompts"]);
    assert_eq!(listed.as_array().unwrap().len(), 8, "the built-in templates");
    assert!(listed.as_array().unwrap().iter().any(|p| p["name"] == "default" && p["default"] == true));
    env.ok(&["project", "edit", "shop", "--worktrunk", "off"]);

    env.fails(&["project", "add", "shop"], 2);
    env.fails(&["project", "add", "bad name!"], 2);
    env.fails(&["project", "add", "x", "--meta", "novalue"], 2);
    env.fails(&["project", "show", "nope"], 3);

    env.ok(&[
        "project",
        "edit",
        "shop",
        "--name",
        "store",
        "-d",
        "The store",
        "--frontend",
        "~/fe",
        "--unset-meta",
        "team",
        "--meta",
        "tier=1",
    ]);
    let text = env.ok(&["project", "show", "store"]);
    assert!(text.contains("The store") && text.contains("tier = 1") && !text.contains("team"), "{text}");
    assert!(text.contains(&env.path("home/fe").display().to_string()), "~ expands to HOME: {text}");

    env.ok(&["project", "edit", "store", "--archive"]);
    assert!(env.ok(&["project", "list"]).contains("No projects yet"));
    assert!(env.ok(&["project", "list", "--all"]).contains("archived"));
    env.ok(&["project", "edit", "store", "--restore"]);
    let list = env.json(&["project", "list"]);
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[test]
fn task_lifecycle_for_a_person() {
    let env = Env::new();
    env.seeded();
    assert!(env.ok(&["task", "list", "--stage", "done"]).contains("No tasks match"));
    env.fails(&["task", "add", "x", "-p", "nope"], 3);
    env.fails(&["task", "add", " ", "-p", "shop"], 2);
    env.fails(&["task", "add", "x", "-p", "shop", "--type", "weird"], 2);
    env.fails(&["task", "add", "x", "-p", "shop", "--link", "not a url"], 2);

    let t = env.json(&[
        "task",
        "add",
        "Fix cart total",
        "-p",
        "shop",
        "-t",
        "fix",
        "--priority",
        "high",
        "--link",
        "https://t/1",
        "--model",
        "opus",
    ]);
    assert_eq!(t["id"], 2);
    assert_eq!(t["stage"], "backlog");
    assert_eq!(t["branch"], "fix/t-2-fix-cart-total");
    assert_eq!(t["type"], "fix");

    env.ok(&[
        "task",
        "edit",
        "T-2",
        "--title",
        "Fix cart totals",
        "--stack",
        "frontend",
        "-d",
        "Totals are off",
        "--constraints",
        "No schema change",
        "--model",
        "",
    ]);
    let d = env.json(&["task", "show", "2"]);
    assert_eq!(d["task"]["title"], "Fix cart totals");
    assert_eq!(d["task"]["stack"], "frontend");
    assert_eq!(d["task"]["model"], Value::Null);
    assert_eq!(d["project"]["name"], "shop");

    // Stage moves: a person cannot skip into Done or Review by hand.
    assert!(env.ok(&["task", "move", "T-2", "ready"]).contains("Moved T-2 to Ready"));
    env.fails(&["task", "move", "T-2", "done"], 4);
    env.fails(&["task", "move", "T-2", "nowhere"], 2);
    env.fails(&["task", "move", "T-99", "ready"], 3);
    env.fails(&["task", "show", "abc"], 2);

    env.ok(&["task", "block", "T-2", "-m", "waiting for design"]);
    assert!(env.ok(&["task", "list"]).contains("Ready (blocked)"));
    assert!(env.ok(&["task", "show", "T-2"]).contains("BLOCKED: waiting for design"));
    env.ok(&["task", "unblock", "T-2"]);
    env.ok(&["task", "progress", "T-2", "40"]);
    env.fails(&["task", "progress", "T-2", "140"], 2);

    env.ok(&["task", "criterion", "add", "T-2", "Totals match the invoice"]);
    env.ok(&["task", "criterion", "add", "T-2", "Second"]);
    env.ok(&["task", "criterion", "check", "T-2", "1"]);
    assert!(env.ok(&["task", "show", "T-2"]).contains("[x] 1. Totals match the invoice"));
    env.ok(&["task", "criterion", "uncheck", "T-2", "1"]);
    env.ok(&["task", "criterion", "rm", "T-2", "2"]);
    env.fails(&["task", "criterion", "check", "T-2", "7"], 3);
    env.ok(&["task", "note", "T-2", "Ask Sam about rounding"]);
    let text = env.ok(&["task", "show", "T-2"]);
    assert!(text.contains("Ask Sam about rounding") && text.contains("human:ada"), "{text}");
    assert!(text.contains("Constraints\n  No schema change"), "{text}");

    // Listing filters.
    assert_eq!(env.json(&["task", "list", "--stack", "frontend"]).as_array().unwrap().len(), 1);
    assert_eq!(env.json(&["task", "list", "--search", "coupon"]).as_array().unwrap().len(), 1);
    assert_eq!(env.json(&["task", "list", "-p", "shop", "--stage", "ready"]).as_array().unwrap().len(), 2);
    env.ok(&["task", "archive", "T-2"]);
    assert_eq!(env.json(&["task", "list"]).as_array().unwrap().len(), 1);
    assert!(env.ok(&["task", "list", "--all"]).contains("(archived)"));
    env.ok(&["task", "restore", "T-2"]);

    // Everything above is in the audit trail, attributed to the person.
    let audit = env.ok(&["audit", "T-2"]);
    for kind in [
        "task.created",
        "task.edited",
        "task.moved",
        "task.blocked",
        "task.unblocked",
        "task.archived",
        "task.restored",
    ] {
        assert!(audit.contains(kind), "{kind} missing from:\n{audit}");
    }
    assert!(env.json(&["audit", "T-2"]).as_array().unwrap().iter().all(|e| e["actor"] == "human:ada"));
}

#[test]
fn branches_are_created_in_the_task_repositories() {
    let env = Env::new();
    let (be, fe) = env.seeded();
    env.ok(&["task", "add", "Checkout page", "-p", "shop", "--stack", "full-stack"]);
    let out = env.ok(&["task", "branch", "T-2", "--checkout"]);
    assert!(out.contains("created and checked out"), "{out}");
    for repo in [&be, &fe] {
        assert_eq!(git(repo, &["branch", "--show-current"]).trim(), "feat/t-2-checkout-page");
    }
    assert!(env.ok(&["task", "branch", "T-2"]).contains("already exists"));
    // The branch is locked once it exists.
    env.fails(&["task", "edit", "T-2", "--branch", "feat/other"], 4);
}

#[test]
fn agent_protocol_from_claim_to_merge() {
    let env = Env::new();
    let (be, _) = env.seeded();

    let next = env.ok(&["agent", "next"]);
    assert!(next.contains("T-1") && next.contains("banai agent claim"), "{next}");
    assert_eq!(env.json(&["agent", "next", "--stack", "fe"]).as_array().unwrap().len(), 0);

    // Without an identity, agent commands are refused by the grammar.
    env.fails(&["agent", "heartbeat"], 2);
    env.fails(&["agent", "heartbeat", "--as", "ghost@nope-be"], 3);

    let claimed =
        env.json(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be", "--model", "claude-sonnet-5-5"]);
    assert_eq!(claimed["name"], BE);
    assert_eq!(claimed["state"], "active");
    assert!(env.ok(&["task", "list"]).contains("In progress"));
    // That session name is taken now; a second agent would have to use another one.
    let err = env.fails(&["agent", "claim", "T-1", "--as", BE], 5);
    assert!(err.contains("already claimed by a live agent"), "{err}");
    assert!(env.ok(&["agent", "next"]).contains("No task is ready"));

    let brief = env.ok(&["brief", "T-1", "--as", BE]);
    for part in ["Coupon codes", "Let customers redeem coupons", "Codes can be redeemed", "feat/t-1-coupon-codes", BE] {
        assert!(brief.contains(part), "brief lacks {part}:\n{brief}");
    }

    // Work on the branch in the real repository.
    env.ok(&["task", "branch", "T-1", "--checkout"]);
    std::fs::write(be.join("coupon.txt"), "SAVE10\n").unwrap();
    git(&be, &["add", "."]);
    git(&be, &["commit", "-q", "-m", "feat: coupon codes"]);

    assert_eq!(env.as_agent(BE, &["agent", "heartbeat", "-m", "reading the code"]), "ok\n");
    assert!(env.as_agent(BE, &["agent", "progress", "60", "-m", "model done"]).contains("T-1 is at 60% overall"));
    env.as_agent(BE, &["agent", "log", "ran the migration", "--level", "warn"]);
    env.as_agent(BE, &["agent", "decide", "Store codes upper-case because lookups are case-insensitive"]);
    env.as_agent(BE, &["agent", "criterion", "1"]);

    // Submitting without proof is refused.
    let err = env.banai().env("BANAI_AGENT", BE).args(["agent", "submit", "-m", "done"]).assert().code(4);
    err.stderr(predicate::str::contains("evidence"));

    // A failing run is recorded as failing; banai ran it, the agent cannot dress it up.
    let failed = env.as_agent(
        BE,
        &["agent", "evidence", "--kind", "test", "--title", "unit tests", "--run", "echo boom >&2; exit 3"],
    );
    assert!(failed.contains("FAILED (exit 3)"), "{failed}");
    let ev: Value = serde_json::from_str(&env.as_agent(
        BE,
        &["--json", "agent", "evidence", "--kind", "test", "--title", "unit tests", "--run", "echo 12 passed"],
    ))
    .unwrap();
    assert_eq!(ev["verified"], true);
    assert_eq!(ev["passed"], true);
    assert_eq!(ev["exit_code"], 0);
    assert_eq!(ev["body"], "12 passed\n");
    env.as_agent(
        BE,
        &["agent", "evidence", "--kind", "link", "--title", "preview", "--body", "https://preview/1", "--passed"],
    );
    env.as_agent(
        BE,
        &[
            "agent",
            "usage",
            "--model",
            "claude-sonnet-5-5",
            "--input",
            "1000",
            "--output",
            "500",
            "--cache-read",
            "20000",
            "--cache-write",
            "3000",
            "--id",
            "m1",
        ],
    );

    // Review needs every acceptance criterion met.
    let err = env.banai().env("BANAI_AGENT", BE).args(["agent", "submit", "-m", "Coupons work"]).output().unwrap();
    assert_eq!(err.status.code(), Some(4));
    let err = String::from_utf8_lossy(&err.stderr);
    assert!(err.contains("1 of 2 acceptance criteria are not met (2. Expired codes are refused)"), "{err}");
    env.fails(&["task", "move", "T-1", "review"], 4);
    env.as_agent(BE, &["agent", "criterion", "2"]);
    let submitted = env.as_agent(BE, &["agent", "submit", "-m", "Coupons work"]);
    assert!(submitted.contains("now in Review") && !submitted.contains("unticked"), "{submitted}");
    // After submitting, the agent no longer holds the task.
    env.banai().env("BANAI_AGENT", BE).args(["agent", "progress", "70"]).assert().code(5);

    let shown = env.ok(&["task", "show", "T-1"]);
    for part in [
        "stage     Review",
        "[x] 1.",
        "[x] 2.",
        "unit tests · passed (ran by banai)",
        "unit tests · FAILED (ran by banai)",
        "preview · passed (reported)",
        "decision",
        "ran the migration",
        "submitted",
    ] {
        assert!(shown.contains(part), "task show lacks {part}:\n{shown}");
    }

    // Review: the diff comes from git, not from the agent.
    let diff = env.ok(&["diff", "T-1"]);
    assert!(diff.contains("main..feat/t-1-coupon-codes · 1 commit(s)") && diff.contains("coupon.txt"), "{diff}");
    assert!(env.ok(&["diff", "T-1", "--patch"]).contains("+SAVE10"));
    assert_eq!(env.json(&["diff", "T-1"])[0]["commits"].as_array().unwrap().len(), 1);

    // Agents cannot approve: only a person's command does, and only from Review.
    env.fails(&["reject", "T-1", "-m", "x", "--stage", "done"], 2);
    env.fails(&["reject", "T-1", "-m", "x", "--new", "dev:fe"], 4);
    let rejected = env.ok(&["reject", "T-1", "-m", "Handle expired codes", "--stage", "ready", "--resume", BE]);
    assert!(rejected.contains("back to Ready") && rejected.contains("Nothing was started"), "{rejected}");
    let saved = env.ok(&["feedback", "T-1"]);
    assert!(saved.contains("Feedback #1 by human:ada") && saved.contains(&format!("waiting resume {BE}")), "{saved}");
    assert_eq!(env.json(&["feedback", "T-1"])[0]["status"], "pending");
    env.fails(&["approve", "T-1"], 4);
    assert!(env.ok(&["task", "show", "T-1"]).contains("feedback · human:ada: Handle expired codes"));

    // The same agent picks the task up again and resubmits.
    let again = env.json(&["agent", "claim", "T-1", "--as", BE]);
    assert_eq!(again["name"], BE);
    env.as_agent(BE, &["agent", "criterion", "2"]);
    env.as_agent(BE, &["agent", "evidence", "--title", "tests again", "--run", "true"]);
    assert!(!env.as_agent(BE, &["agent", "submit", "-m", "Expired codes handled"]).contains("unticked"));

    git(&be, &["checkout", "-q", "main"]);
    let approved = env.ok(&["approve", "T-1", "--merge", "-m", "Looks good"]);
    assert!(approved.contains("T-1: Coupon codes is Done") && approved.contains("Nothing was pushed"), "{approved}");
    assert!(be.join("coupon.txt").exists(), "the branch was merged into main");
    assert!(git(&be, &["log", "--oneline", "main"]).contains("coupon codes"));
    env.fails(&["approve", "T-1"], 4);
    env.fails(&["task", "move", "T-1", "ready"], 4);

    let audit = env.ok(&["audit", "T-1"]);
    for kind in [
        "agent.claimed",
        "agent.progress",
        "agent.evidence",
        "agent.submitted",
        "task.changes_requested",
        "task.approved",
        "branch.merged",
    ] {
        assert!(audit.contains(kind), "{kind} missing from:\n{audit}");
    }

    // Usage: 1000 in, 500 out, 3000 cache write, 20000 cache read on Sonnet.
    let usage = env.json(&["usage", "T-1"]);
    assert_eq!(usage["tokens"]["cache_read"], 20000);
    assert!(usage["cost"].as_f64().unwrap() > 0.0);
    let text = env.ok(&["usage", "T-1"]);
    assert!(text.contains("CACHE READ") && text.contains("20.0k") && text.contains('$'), "{text}");
    assert!(env.ok(&["usage"]).contains("T-1"));
    assert!(env.json(&["usage", "--no-collect"])["T-1"]["rows"].as_array().unwrap().len() == 1);
}

#[test]
fn release_gives_the_task_back() {
    let env = Env::new();
    env.seeded();
    env.ok(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be"]);
    let out = env.as_agent(BE, &["agent", "release", "-m", "blocked on credentials"]);
    assert!(out.contains("T-1 is in Ready"), "{out}");
    let next = env.ok(&["agent", "next"]);
    assert!(next.contains("T-1"), "{next}");
    assert!(env.ok(&["agents"]).contains("released"));
    assert!(env.ok(&["agents", "--task", "T-1"]).contains(BE));
    assert_eq!(env.json(&["agents"])[0]["status"], "released");
    // Taking it up again under the same name can switch the model.
    let again = env.json(&["agent", "claim", "T-1", "--as", BE, "--model", "claude-opus-5-5"]);
    assert_eq!((again["state"].as_str(), again["model"].as_str()), (Some("active"), Some("claude-opus-5-5")));
}

#[test]
fn unpriced_models_show_tokens_without_a_cost() {
    let env = Env::new();
    env.seeded();
    env.ok(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be"]);
    env.as_agent(BE, &["agent", "usage", "--model", "mystery-1", "--input", "10", "--output", "5"]);
    let text = env.ok(&["usage", "T-1"]);
    assert!(text.contains("No price is configured for: mystery-1"), "{text}");
    assert!(env.ok(&["usage"]).contains("some models have no configured price"));
    assert_eq!(env.json(&["usage", "T-1"])["cost"], Value::Null);
}

#[test]
fn claude_transcripts_are_collected_into_usage() {
    let env = Env::new();
    let (be, _) = env.seeded();
    env.ok(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be"]);
    // Pretend the session was launched by the claude runner with a known conversation id.
    let db = rusqlite::Connection::open(env.path("data/banai.db")).unwrap();
    db.execute(
        "UPDATE sessions SET runner = 'claude', conversation = 'conv-1', workdir = ?1 WHERE name = ?2",
        (be.display().to_string(), BE),
    )
    .unwrap();
    drop(db);
    let dir = env.path("home/.claude/projects/-some-project");
    std::fs::create_dir_all(&dir).unwrap();
    let line = |id: &str, out: u64| {
        format!(
            r#"{{"type":"assistant","message":{{"id":"{id}","model":"claude-opus-5-5","usage":{{"input_tokens":100,"output_tokens":{out},"cache_creation_input_tokens":2000,"cache_read_input_tokens":50000,"cache_creation":{{"ephemeral_5m_input_tokens":500,"ephemeral_1h_input_tokens":1500}}}}}}}}"#
        )
    };
    // The same response appears twice while streaming; the last line wins.
    std::fs::write(
        dir.join("conv-1.jsonl"),
        format!("{}\n{}\nnot json\n{}\n", line("a", 1), line("a", 40), line("b", 60)),
    )
    .unwrap();

    let usage = env.json(&["usage", "T-1"]);
    assert_eq!(usage["tokens"]["output"], 100);
    assert_eq!(usage["tokens"]["input"], 200);
    assert_eq!(usage["tokens"]["cache_write"], 1000);
    assert_eq!(usage["tokens"]["cache_write_1h"], 3000);
    assert_eq!(usage["tokens"]["cache_read"], 100_000);
    assert!(usage["cost"].as_f64().unwrap() > 0.0);
    // Collecting again does not double count.
    assert_eq!(env.json(&["usage", "T-1"])["tokens"]["output"], 100);
}

#[test]
fn only_one_of_many_concurrent_claims_wins() {
    let env = Env::new();
    env.seeded();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let mut cmd = StdCommand::new(assert_cmd::cargo::cargo_bin("banai"));
            cmd.env("BANAI_DB", env.path("data/banai.db"))
                .env("BANAI_CONFIG", env.path("config.toml"))
                .env("HOME", env.path("home"))
                .env_remove("BANAI_AGENT")
                .env_remove("BANAI_TASK")
                .args(["agent", "claim", "T-1", "--as", BE]);
            std::thread::spawn(move || cmd.output().unwrap().status.code())
        })
        .collect();
    let codes: Vec<Option<i32>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(codes.iter().filter(|c| **c == Some(0)).count(), 1, "{codes:?}");
    assert!(codes.iter().all(|c| matches!(c, Some(0) | Some(5))), "{codes:?}");
    assert_eq!(env.json(&["agents"]).as_array().unwrap().len(), 1);
}

#[test]
fn configuration_commands_and_errors() {
    let env = Env::new();
    let default = env.ok(&["config", "--default"]);
    assert!(default.contains("[runners.claude]") && default.contains("# "), "defaults keep their comments");
    assert!(!default.contains("host"), "no host can be chosen");
    let merged = env.ok(&["config"]);
    assert!(merged.contains("tokyo-night") && merged.contains("lease_secs"));
    let keys = env.ok(&["config", "--keys"]);
    assert!(keys.contains("start-agents") && keys.contains("[Agents]"), "{keys}");
    assert!(env.json(&["config", "--keys"])["back"].as_array().unwrap().iter().any(|k| k == "q"));
    assert!(env.ok(&["config", "--icons"]).contains("NERD"));

    std::fs::write(env.path("config.toml"), "[keys]\nquit = [\"Q\"]\n[ui]\ntheme = \"gruvbox-dark\"\n").unwrap();
    assert_eq!(env.json(&["config", "--keys"])["quit"], serde_json::json!(["Q"]));
    assert!(env.ok(&["config"]).contains("gruvbox-dark"));

    std::fs::write(env.path("config.toml"), "[ui]\ntheme = \"nope\"\n").unwrap();
    let err = env.fails(&["project", "list"], 2);
    assert!(err.contains("config.toml") && err.contains("nope"), "{err}");
    std::fs::write(env.path("config.toml"), "[keys]\nfly = [\"f\"]\n").unwrap();
    assert!(env.fails(&["project", "list"], 2).contains("fly"));
    // The defaults can still be printed to repair a broken file.
    env.ok(&["config", "--default"]);
    // ... and a setting can still be set, which repairs this one.
    std::fs::write(env.path("config.toml"), "# mine\n[ui]\ntheme = \"nope\"\n").unwrap();
    assert!(env.ok(&["config", "set", "ui.theme", "gruvbox-dark"]).contains("Saved ui.theme"));
    assert_eq!(env.ok(&["config", "get", "ui.theme"]), "gruvbox-dark\n");
    assert!(std::fs::read_to_string(env.path("config.toml")).unwrap().starts_with("# mine\n"));

    // Date and time settings are checked and then used for every timestamp.
    let err = env.fails(&["config", "set", "time.timezone", "Mars/Base"], 2);
    assert!(err.contains("not an IANA timezone"), "{err}");
    env.ok(&["config", "set", "time.timezone", "Asia/Dhaka"]);
    env.ok(&["config", "set", "time.time_format", "12h"]);
    env.ok(&["config", "set", "time.date_format", "%d %b %Y"]);
    assert_eq!(env.json(&["config", "get", "time.timezone"]), "Asia/Dhaka");
    env.ok(&["project", "add", "shop"]);
    env.ok(&["task", "add", "--project", "shop", "A task"]);
    let shown = env.ok(&["task", "show", "T-1"]);
    assert!(shown.contains(" AM +06") || shown.contains(" PM +06"), "{shown}");
    assert!(env.ok(&["audit", "T-1"]).contains("WHEN (Asia/Dhaka)"));
    env.ok(&["config", "set", "prompts.hotfix", "Fix {task} fast"]);
    assert_eq!(env.ok(&["config", "get", "prompts.hotfix"]), "Fix {task} fast\n");
    assert!(env.fails(&["config", "set", "themes.mine.accent", "x"], 2).contains("cannot be set here"));
    env.ok(&["config", "set", "keys.quit", "ctrl-c, Z Z"]);
    assert_eq!(env.ok(&["config", "get", "keys.quit"]), "ctrl-c, Z Z\n");
    std::fs::write(env.path("config.toml"), "[keys]\nfly = [\"f\"]\n").unwrap();

    let err = env.fails(&["--config", "missing.toml", "project", "list"], 2);
    assert!(err.contains("missing.toml does not exist"), "{err}");
    let json_err = env.fails(&["--json", "task", "show", "T-1"], 2);
    assert!(json_err.contains("\"code\":\"config\""), "{json_err}");

    // --db and --config override the environment.
    std::fs::write(env.path("other.toml"), "").unwrap();
    env.ok(&["--config", "other.toml", "--db", "other.db", "project", "add", "elsewhere"]);
    assert!(env.path("other.db").exists());
}

#[test]
fn missing_tools_are_reported_plainly() {
    let env = Env::new();
    env.seeded();
    env.fake_bin("tmux", "exit 0");
    std::fs::write(
        env.path("config.toml"),
        r#"
[runners.phantom]
bin = "banai-test-no-such-runner"
start = "banai-test-no-such-runner {prompt}"
"#,
    )
    .unwrap();
    env.fails(&["hosts"], 2);
    env.fails(&["run", "T-1", "--host", "tmux"], 2);
    let err = env.fails(&["run", "T-1", "--runner", "phantom"], 6);
    assert!(err.contains("banai-test-no-such-runner"), "{err}");
    env.fails(&["run", "T-1", "-a", "dev:xx"], 2);
    assert!(env.fails(&["run", "T-1", "--file", "/x/setup.exe"], 2).contains("cannot be attached"));
    // Nothing was started and nothing was saved on the task.
    assert_eq!(env.json(&["agents"]).as_array().unwrap().len(), 0);
    assert_eq!(env.json(&["task", "show", "T-1"])["task"]["runner"], Value::Null);
    env.fails(&["attach", "nobody-x-be"], 3);
    env.fails(&["resume", "T-1"], 4);
}

/// Without tmux, a command that needs it installs it with the package
/// manager first, once; commands that do not need it never install.
#[test]
fn missing_tmux_is_installed_once_then_used() {
    let env = Env::new();
    env.seeded();
    let bin = env.path("bin");
    for tool in ["sh", "chmod"] {
        let real = String::from_utf8(
            StdCommand::new("sh").args(["-c", &format!("command -v {tool}")]).output().unwrap().stdout,
        )
        .unwrap();
        std::os::unix::fs::symlink(real.trim(), bin.join(tool)).unwrap();
    }
    let log = env.path("installs.log");
    env.fake_bin(
        "brew",
        &format!(
            "echo \"$@\" >> {log}\necho installed\nprintf '#!/bin/sh\\nexit 0\\n' > {tmux}\nchmod +x {tmux}",
            log = log.display(),
            tmux = bin.join("tmux").display()
        ),
    );
    let only_bin = |args: &[&str]| env.banai().env("PATH", &bin).args(args).output().unwrap();
    // Agent commands do not need tmux.
    assert!(only_bin(&["task", "list"]).status.success());
    assert!(!log.exists());
    // `resume` needs it: it is installed first, then the command runs (nothing to resume).
    let out = only_bin(&["--json", "resume", "T-1"]);
    assert_eq!(out.status.code(), Some(4), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("Installing it: brew install tmux") && err.contains("installed"), "{err}");
    assert!(out.stdout.is_empty(), "installer output stays off stdout");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "install tmux\n");
    assert!(bin.join("tmux").is_file());
    // Installed now: not installed again.
    assert_eq!(only_bin(&["resume", "T-1"]).status.code(), Some(4));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "install tmux\n");

    // A package manager that fails: the command stops with exit 6 and manual steps.
    std::fs::remove_file(bin.join("tmux")).unwrap();
    env.fake_bin("brew", "exit 1");
    let out = only_bin(&["resume", "T-1"]);
    assert_eq!(out.status.code(), Some(6));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("tmux is not installed") && err.contains("apt-get install tmux"), "{err}");
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Starts two agents for a full-stack task in a real tmux server. The agent
/// program is a shell script that speaks the `banai agent` protocol.
#[test]
fn full_stack_run_in_tmux_with_scripted_agents() {
    if StdCommand::new("tmux").arg("-V").output().is_err() {
        eprintln!("skipped: tmux is not installed");
        return;
    }
    let env = Env::new();
    let (be, fe) = env.seeded();
    let bin = assert_cmd::cargo::cargo_bin("banai");
    let script = env.path("agent.sh");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
set -e
banai="{bin}"
"$banai" agent claim
test -f "$1"
"$banai" agent progress 50 -m "working in $(basename "$PWD") on $(git branch --show-current)"
echo "$BANAI_AGENT" > agent-was-here.txt
"$banai" agent evidence --title "checks" --run "test -f agent-was-here.txt"
"$banai" agent usage --model "$2" --input 100 --output 50
if [ -f "{hold}" ]; then sleep 600; fi
"$banai" agent submit -m "done by $BANAI_AGENT"
"#,
            bin = bin.display(),
            hold = env.path("hold").display()
        ),
    )
    .unwrap();
    std::fs::write(
        env.path("config.toml"),
        format!(
            "[agent]\ndefault_runner = \"script\"\n\n[runners.script]\nbin = \"sh\"\nstart = \"sh {s} {{brief}} {{model}}\"\nresume = \"sh {s} {{brief}} {{model}}\"\n",
            s = script.display()
        ),
    )
    .unwrap();
    env.ok(&["task", "add", "Checkout page", "-p", "shop", "--stack", "full-stack", "--ready"]);

    let (b, f) = ("dev-feat-t-2-checkout-page-be", "ui-feat-t-2-checkout-page-fe");
    let started = env.json(&["run", "T-2", "-a", "dev:be:claude-opus-5-5", "-a", "ui:fe:claude-sonnet-5-5"]);
    assert_eq!(started.as_array().unwrap().len(), 2);
    assert_eq!(started[0]["session"]["name"], b);
    assert_eq!(started[1]["session"]["name"], f);
    assert!(started[0]["attach"].as_str().unwrap().contains("tmux attach-session -t ="));
    assert!(Path::new(started[0]["brief"].as_str().unwrap()).is_file());

    wait_for("both agents to submit", || env.json(&["task", "show", "T-2"])["task"]["stage"] == "review");
    let shown = env.json(&["task", "show", "T-2"]);
    assert_eq!(shown["task"]["runner"], "script");
    assert_eq!(shown["task"]["progress"], 100);
    assert_eq!(shown["agents"].as_array().unwrap().len(), 2);
    assert_eq!(shown["evidence"].as_array().unwrap().len(), 2);
    assert_eq!(shown["usage"]["rows"].as_array().unwrap().len(), 2);
    // Each agent ran in a work tree of its own repository, on the shared
    // branch; the repositories themselves stay on main.
    let tree = |repo: &Path| PathBuf::from(format!("{}.feat-t-2-checkout-page", repo.display()));
    assert_eq!(std::fs::read_to_string(tree(&be).join("agent-was-here.txt")).unwrap().trim(), b);
    assert_eq!(std::fs::read_to_string(tree(&fe).join("agent-was-here.txt")).unwrap().trim(), f);
    for repo in [&be, &fe] {
        assert_eq!(git(&tree(repo), &["branch", "--show-current"]).trim(), "feat/t-2-checkout-page");
        assert_eq!(git(repo, &["branch", "--show-current"]).trim(), "main");
    }
    let text = env.ok(&["agents", "--task", "T-2"]);
    assert!(text.contains("submitted") && text.contains("claude-opus-5-5"), "{text}");

    // Send it back, then resume: the same sessions come back under the same names.
    env.ok(&["reject", "T-2", "-m", "Add a loading state"]);
    std::fs::write(env.path("hold"), "").unwrap();
    let resumed = env.ok(&["resume", "T-2"]);
    assert!(resumed.contains(&format!("Resumed {b}")) && resumed.contains(&format!("Resumed {f}")), "{resumed}");
    wait_for("resumed agents to report in", || {
        env.json(&["agents", "--task", "T-2"])
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["status"] == "working" && a["session"]["progress"] == 50)
    });
    // A running agent is not started twice: resume types the prompt into its terminal
    // (and attaches when run from a terminal).
    let again = env.ok(&["resume", "T-2", b, "-p", "keep going"]);
    assert!(again.contains(&format!("Resumed {b}")), "{again}");

    // Stop one from outside: its tmux session goes away and it becomes resumable.
    let stopped = env.ok(&["stop", b, "-m", "pausing for the day"]);
    assert!(stopped.contains(&format!("Stopped {b}")), "{stopped}");
    let status = |name: &str| {
        let all = env.json(&["agents", "--task", "T-2"]);
        all.as_array().unwrap().iter().find(|a| a["session"]["name"] == name).unwrap()["status"].clone()
    };
    assert_eq!(status(b), "stopped");
    assert_eq!(status(f), "working");
    let tmux_has = |name: &str| {
        let target = format!("={}", name.replace(['.', ':'], "_"));
        StdCommand::new("tmux")
            .env_remove("TMUX")
            .env("TMUX_TMPDIR", env.path("tmux"))
            .args(["has-session", "-t", &target])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!tmux_has(b));
    assert!(tmux_has(f));

    // A session that dies on its own is noticed by the next listing.
    StdCommand::new("tmux")
        .env_remove("TMUX")
        .env("TMUX_TMPDIR", env.path("tmux"))
        .args(["kill-server"])
        .output()
        .unwrap();
    assert_eq!(status(f), "stopped");
    let audit = env.ok(&["audit", "T-2"]);
    for kind in ["agent.started", "agent.resumed", "agent.stopped"] {
        assert!(audit.contains(kind), "{kind} missing from:\n{audit}");
    }
}

#[test]
fn attach_hands_the_terminal_to_tmux() {
    let env = Env::new();
    env.seeded();
    let marker = env.path("attached.txt");
    env.fake_bin("tmux", &format!("[ \"$1\" = attach-session ] && echo \"$3\" > {}\nexit 0", marker.display()));
    std::fs::write(
        env.path("config.toml"),
        "[agent]\ndefault_runner = \"idle\"\n\n[runners.idle]\nbin = \"sh\"\nstart = \"true\"\n",
    )
    .unwrap();
    assert!(env.ok(&["run", "T-1"]).contains(&format!("Started {BE}")));
    env.ok(&["attach", BE]);
    assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), format!("={BE}"));

    // A failing attach command is an error, not a silent success.
    env.fake_bin("tmux", "[ \"$1\" = attach-session ] && exit 9\nexit 0");
    assert!(env.fails(&["attach", BE], 1).contains("exit status: 9"));
}

#[test]
fn less_common_outputs() {
    let env = Env::new();
    assert!(env.ok(&["agents"]).contains("No agent sessions"));
    assert!(env.ok(&["usage"]).contains("No token usage recorded yet."));
    // A project without repositories: planning only.
    env.ok(&["project", "add", "bare"]);
    env.ok(&["task", "add", "Plan the launch", "-p", "bare", "--ready"]);
    assert!(env.ok(&["usage", "T-1"]).contains("T-1: no token usage recorded yet."));
    assert!(env.ok(&["diff", "T-1"]).contains("no repository"));
    assert!(env.ok(&["diff", "T-1", "--patch"]).trim().is_empty());
    let err = env.fails(&["task", "branch", "T-1"], 4);
    assert!(err.contains("banai project edit bare --backend"), "{err}");
    env.ok(&["task", "archive", "T-1"]);
    assert!(env.ok(&["task", "show", "T-1"]).contains("Ready · archived"));
    env.ok(&["task", "restore", "T-1"]);

    const AGENT: &str = "dev-feat-t-1-plan-the-launch-be";
    env.ok(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be"]);
    env.as_agent(AGENT, &["agent", "evidence", "--kind", "note", "--title", "context", "--body", "see the plan"]);
    env.as_agent(AGENT, &["agent", "evidence", "--title", "lint", "--failed"]);
    let both: Value = serde_json::from_str(&env.as_agent(
        AGENT,
        &["--json", "agent", "evidence", "--title", "streams", "--run", "printf out; printf err >&2"],
    ))
    .unwrap();
    assert_eq!(both["body"], "out\nerr");
    let long: Value = serde_json::from_str(&env.as_agent(
        AGENT,
        &["--json", "agent", "evidence", "--title", "noisy", "--run", "printf xx; yes ü | head -c 39998"],
    ))
    .unwrap();
    let body = long["body"].as_str().unwrap();
    assert!(body.starts_with("[… 24001 bytes of earlier output left out …]") && body.len() < 16_100, "{}", body.len());
    let shown = env.ok(&["task", "show", "T-1"]);
    assert!(shown.contains("note · context · - (reported)") && shown.contains("lint · FAILED (reported)"), "{shown}");
    // The failed check has to be redone before the hand-over.
    env.banai().env("BANAI_AGENT", AGENT).args(["agent", "submit", "-m", "planned"]).assert().code(4);
    env.as_agent(AGENT, &["agent", "evidence", "--title", "lint", "--passed"]);
    env.as_agent(AGENT, &["agent", "submit", "-m", "planned"]);
    let approved = env.ok(&["approve", "T-1"]);
    assert_eq!(approved, "Approved T-1: Plan the launch is Done.\n");
}

#[test]
fn a_branch_can_be_created_without_checking_it_out() {
    let env = Env::new();
    let (be, _) = env.seeded();
    let out = env.ok(&["task", "branch", "T-1"]);
    assert!(out.contains("feat/t-1-coupon-codes created") && !out.contains("checked out"), "{out}");
    assert_eq!(git(&be, &["branch", "--show-current"]).trim(), "main");
    // The branch exists but has no commits of its own yet.
    assert!(env.ok(&["diff", "T-1", "--patch"]).trim().is_empty());
    // On another day the listing shows hours and days.
    assert!(env.ok(&["diff", "T-1"]).contains("0 commit(s)"));
}

#[test]
fn evidence_must_pass_and_be_fresh_before_submitting() {
    let env = Env::new();
    env.seeded();
    env.ok(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be"]);

    // A failing run is recorded, and blocks the hand-over.
    env.as_agent(BE, &["agent", "evidence", "--title", "unit tests", "--run", "false"]);
    let err = env.banai().env("BANAI_AGENT", BE).args(["agent", "submit", "-m", "done"]).output().unwrap();
    assert_eq!(err.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&err.stderr).contains("evidence 'unit tests' failed"));
    // A passing run under the same title clears it.
    env.as_agent(BE, &["agent", "evidence", "--title", "unit tests", "--run", "true"]);
    env.as_agent(BE, &["agent", "criterion", "1"]);
    env.as_agent(BE, &["agent", "criterion", "2"]);
    env.as_agent(BE, &["agent", "submit", "-m", "done"]);

    // A task in Review is decided by review, not moved by hand.
    for to in ["in-progress", "ready", "backlog"] {
        assert!(env.fails(&["task", "move", "T-1", to], 4).contains("banai reject"));
    }

    // After feedback, the old evidence no longer counts.
    env.ok(&["reject", "T-1", "-m", "expired codes still apply"]);
    env.ok(&["agent", "claim", "T-1", "--as", BE]);
    let err = env.banai().env("BANAI_AGENT", BE).args(["agent", "submit", "-m", "again"]).output().unwrap();
    assert_eq!(err.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&err.stderr).contains("new evidence for the requested changes"));
    std::thread::sleep(Duration::from_millis(20));
    env.as_agent(BE, &["agent", "evidence", "--title", "unit tests", "--run", "true"]);
    env.as_agent(BE, &["agent", "submit", "-m", "again"]);
    assert_eq!(env.json(&["task", "show", "T-1"])["task"]["stage"], "review");
}

#[test]
fn branches_stay_unique_and_archived_projects_are_frozen() {
    let env = Env::new();
    env.seeded();
    env.ok(&["project", "add", "blog", "--backend", "be"]);

    // Restoring a task whose branch was taken meanwhile is refused.
    env.ok(&["task", "add", "one", "-p", "shop", "--branch", "shared"]);
    env.ok(&["task", "archive", "T-2"]);
    env.ok(&["task", "add", "two", "-p", "shop", "--branch", "shared"]);
    assert!(env.fails(&["task", "restore", "T-2"], 2).contains("branch 'shared' is already used"));
    // So is moving a task to a project where its branch is taken.
    env.ok(&["task", "add", "three", "-p", "blog", "--branch", "shared"]);
    assert!(env.fails(&["task", "edit", "T-4", "-p", "shop"], 2).contains("branch 'shared' is already used"));

    // Titles are found whatever their case, beyond ASCII too.
    env.ok(&["task", "add", "Écran d'accueil", "-p", "shop"]);
    for needle in ["Écran", "écran", "ÉCRAN", "t-5"] {
        assert!(env.ok(&["task", "list", "--search", needle]).contains("T-5"), "{needle}");
    }
    assert!(env.ok(&["task", "list", "--search", "100%"]).contains("No tasks"));

    // An archived project hides its tasks and takes no new work.
    env.ok(&["task", "add", "Old thing", "-p", "blog", "--ready"]);
    env.ok(&["project", "edit", "blog", "--archive"]);
    assert!(!env.ok(&["task", "list"]).contains("T-6"));
    assert!(!env.ok(&["agent", "next"]).contains("T-6"));
    let err = env.fails(&["agent", "claim", "T-6", "--role", "dev", "--stack", "be"], 4);
    assert!(err.contains("project 'blog' is archived"), "{err}");
    assert!(env.ok(&["task", "list", "-p", "blog"]).contains("T-6"), "still reachable by naming the project");

    env.fails(&["agents", "--task", "T-999"], 3);
}

#[test]
fn a_failed_launch_changes_nothing_and_paths_keep_their_spaces() {
    let env = Env::new();
    env.seeded();
    let odd = env.repo("odd  repo");
    env.ok(&["project", "add", "odd", "--backend", odd.to_str().unwrap(), "--worktrunk", "off"]);
    env.ok(&["task", "add", "Spaces", "-p", "odd", "--ready"]);
    let log = env.path("started.log");
    std::fs::write(
        env.path("config.toml"),
        r#"
[runners.echo]
bin = "sh"
start = "true {prompt}"

[pricing."odd"]
input = 1.0
output = 1.0
cache_write_1h = -5.0
"#,
    )
    .unwrap();
    let err = env.fails(&["project", "list"], 2);
    assert!(err.contains("pricing.\"odd\""), "{err}");
    let config = std::fs::read_to_string(env.path("config.toml")).unwrap().replace("-5.0", "5.0");
    std::fs::write(env.path("config.toml"), config).unwrap();

    // tmux that fails to start anything: the task is Ready again and the name is free.
    env.fake_bin("tmux", "[ \"$1\" = new-session ] && exit 3\nexit 1");
    for _ in 0..2 {
        env.fails(&["run", "T-1", "--runner", "echo", "-a", "dev:be"], 1);
        assert_eq!(env.json(&["task", "show", "T-1"])["task"]["stage"], "ready");
        let agents = env.json(&["agents", "--task", "T-1"]);
        let names: Vec<&str> =
            agents.as_array().unwrap().iter().map(|a| a["session"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec![BE]);
    }

    // The directory reaches tmux with both of its spaces: new-session -d -s NAME -c DIR COMMAND.
    env.fake_bin("tmux", &format!("[ \"$1\" = new-session ] && cd \"$6\" && pwd > {}\nexit 0", log.display()));
    env.ok(&["run", "T-2", "--runner", "echo", "-a", "dev:be"]);
    let tree = format!("{}.feat-t-2-spaces", odd.canonicalize().unwrap().display());
    assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), tree);
}

#[test]
fn older_opus_models_keep_their_own_price() {
    let env = Env::new();
    env.seeded();
    env.ok(&["agent", "claim", "T-1", "--role", "dev", "--stack", "be"]);
    env.as_agent(BE, &["agent", "usage", "--model", "claude-opus-4-1-20250805", "--input", "1000000"]);
    assert_eq!(env.json(&["usage", "T-1"])["cost"], 15.0);
    env.as_agent(BE, &["agent", "usage", "--model", "claude-opus-4-8", "--input", "1000000"]);
    assert_eq!(env.json(&["usage", "T-1"])["cost"], 20.0);
}
