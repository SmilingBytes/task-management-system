//! Drives the real `banai` TUI inside a real terminal (a detached tmux pane):
//! keys go in with `send-keys`, the screen comes back with `capture-pane`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use tempfile::TempDir;

struct Pane {
    dir: TempDir,
}

impl Pane {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out =
            Command::new("tmux").env("TMUX_TMPDIR", self.path("tmux")).env_remove("TMUX").args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn banai(&self, args: &[&str]) -> String {
        let out = Command::new(assert_cmd::cargo::cargo_bin("banai"))
            .env("BANAI_DB", self.path("banai.db"))
            .env("BANAI_CONFIG", self.path("config.toml"))
            .env("HOME", self.path("home"))
            .env("BANAI_USER", "ada")
            .env_remove("BANAI_AGENT")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "banai {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// Starts `banai` in a detached 140×40 pane.
    fn open(&self, editor: &Path) {
        let command = format!(
            "env BANAI_DB={} BANAI_CONFIG={} HOME={} BANAI_USER=ada BANAI_ICONS=unicode EDITOR={} {}",
            self.path("banai.db").display(),
            self.path("config.toml").display(),
            self.path("home").display(),
            editor.display(),
            assert_cmd::cargo::cargo_bin("banai").display()
        );
        self.tmux(&["new-session", "-d", "-s", "ui", "-x", "140", "-y", "40", &command]);
    }

    fn keys(&self, keys: &[&str]) {
        for key in keys {
            self.tmux(&["send-keys", "-t", "ui", key]);
        }
    }

    fn text(&self, text: &str) {
        self.tmux(&["send-keys", "-t", "ui", "-l", text]);
    }

    fn screen(&self) -> String {
        self.tmux(&["capture-pane", "-p", "-t", "ui"])
    }

    fn wait(&self, what: &str) -> String {
        let start = Instant::now();
        loop {
            let screen = self.screen();
            if screen.contains(what) {
                return screen;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never saw {what:?}; the screen shows:\n{screen}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn alive(&self) -> bool {
        !self.tmux(&["list-sessions", "-F", "#{session_name}"]).lines().all(|l| l != "ui")
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.tmux(&["kill-server"]);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn the_tui_runs_in_a_real_terminal() {
    if Command::new("tmux").arg("-V").output().is_err() {
        eprintln!("skipped: tmux is not installed");
        return;
    }
    let pane = Pane { dir: tempfile::tempdir().unwrap() };
    for dir in ["tmux", "home", "be"] {
        std::fs::create_dir_all(pane.path(dir)).unwrap();
    }
    let be = pane.path("be");
    git(&be, &["init", "-q", "-b", "main"]);
    git(&be, &["commit", "-q", "--allow-empty", "-m", "init"]);
    // The "editor" appends a line, so the test can see the round trip.
    let editor = pane.path("editor.sh");
    std::fs::write(&editor, "#!/bin/sh\necho 'written in the editor' >> \"$1\"\n").unwrap();
    Command::new("chmod").arg("+x").arg(&editor).status().unwrap();
    // The agent the TUI will start: it claims the task and then idles.
    let agent = pane.path("agent.sh");
    let bin = assert_cmd::cargo::cargo_bin("banai");
    std::fs::write(
        &agent,
        format!(
            "#!/bin/sh\n\"{0}\" agent claim\n\"{0}\" agent progress 30 -m 'reading the code'\nsleep 600\n",
            bin.display()
        ),
    )
    .unwrap();
    std::fs::write(
        pane.path("config.toml"),
        format!("[ui]\nrefresh_ms = 200\n\n[agent]\ndefault_runner = \"script\"\n\n[runners.script]\nbin = \"sh\"\nstart = \"sh {}\"\n", agent.display()),
    )
    .unwrap();
    pane.banai(&["project", "add", "shop", "--backend", be.to_str().unwrap()]);

    pane.open(&editor);
    pane.wait("No tasks yet.");

    // Create a task through the form, writing the goal in $EDITOR.
    pane.keys(&["n"]);
    pane.wait("New task");
    // The form opens with "rewrite task details" on; switch it off to fill the fields.
    pane.keys(&["BTab", "l", "Tab", "Tab"]);
    pane.wait("title");
    pane.text("Coupon codes");
    // shop is a backend project, so the form has no stack field.
    pane.keys(&["Tab", "Tab", "Tab", "l"]);
    for _ in 0..5 {
        pane.keys(&["Tab"]);
    }
    pane.wait("ctrl-e opens your editor");
    pane.keys(&["Tab", "C-e"]);
    pane.wait("written in the editor");
    pane.keys(&["Enter"]);
    let board = pane.wait("Created T-1");
    assert!(board.contains("Ready  1") && board.contains("Coupon codes"), "{board}");
    assert!(pane.banai(&["task", "show", "T-1"]).contains("written in the editor"));

    // Start an agent from the dialog: it runs in tmux and reports in.
    pane.keys(&["s"]);
    pane.wait("Start agents on T-1");
    pane.keys(&["Enter"]);
    pane.wait("Started dev-feat-t-1-coupon-codes-be");
    let working = pane.wait("30%");
    assert!(working.contains("In progress  1") && working.contains("▶ dev·be"), "{working}");

    // Effects that leave the UI: clipboard, link opener, attaching.
    pane.keys(&["y", "y"]);
    pane.wait("Copied T-1");
    pane.banai(&["task", "edit", "T-1", "--link", "https://example.test/1"]);
    pane.wait("In progress  1");
    pane.keys(&["C-r"]);
    pane.wait("Refreshed");
    pane.keys(&["o"]);
    pane.wait("example.test/1");
    // Attaching draws the agent's terminal here, over tmux control mode: its
    // output shows, typing reaches it, ctrl-q comes back.
    pane.keys(&["A"]);
    let live = pane.wait("live terminal");
    assert!(live.contains("dev-feat-t-1-coupon-codes-be"), "{live}");
    pane.wait("Claimed T-1");
    let clients = pane.tmux(&["list-clients", "-F", "#{client_control_mode} #{session_name}"]);
    assert!(clients.lines().any(|l| l == "1 dev-feat-t-1-coupon-codes-be"), "no control-mode client: {clients}");
    pane.text("typed into the agent");
    pane.wait("typed into the agent");
    pane.keys(&["C-q"]);
    pane.wait("In progress  1");
    let start = Instant::now();
    while pane.tmux(&["list-clients", "-F", "#{client_control_mode}"]).lines().any(|l| l == "1") {
        assert!(start.elapsed() < Duration::from_secs(2), "the control client ends on leaving");
        std::thread::sleep(Duration::from_millis(20));
    }
    // alt-A hands the terminal to real tmux; this pane has no tmux client, so
    // switching to the agent's session fails and the UI says so instead of dying.
    pane.keys(&["A"]);
    pane.wait("live terminal");
    pane.keys(&["M-A"]);
    pane.wait("tmux ended with");

    // A change made by another process shows up without a key press.
    pane.banai(&["task", "add", "Made elsewhere", "-p", "shop"]);
    pane.wait("Made elsewhere");

    // Detail view, help, theme, then quit.
    pane.keys(&["Enter"]);
    let detail = pane.wait("cache read");
    assert!(detail.contains("reading the code") && detail.contains("written in the editor"), "{detail}");
    pane.keys(&["?"]);
    pane.wait("Jump to the first item");
    pane.keys(&["Escape", "C-t"]);
    pane.wait("Theme: ");
    pane.keys(&["3"]);
    let agents = pane.wait("LAST NOTE");
    assert!(agents.contains("dev-feat-t-1-coupon-codes-be") && agents.contains("working"), "{agents}");
    pane.keys(&["X"]);
    pane.wait("Stop dev-feat-t-1-coupon-codes-be?");
    pane.keys(&["y"]);
    pane.wait("Stopped dev-feat-t-1-coupon-codes-be");

    // q goes back to the board first, then quits from there.
    pane.keys(&["q", "q"]);
    let start = Instant::now();
    while pane.alive() {
        assert!(start.elapsed() < Duration::from_secs(10), "banai did not quit:\n{}", pane.screen());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(pane.banai(&["audit", "T-1"]).contains("agent.stopped"));
}

#[test]
fn without_a_terminal_the_tui_refuses_politely() {
    let dir = tempfile::tempdir().unwrap();
    for args in [vec![], vec!["tui"]] {
        let out = Command::new(assert_cmd::cargo::cargo_bin("banai"))
            .env("BANAI_DB", dir.path().join("banai.db"))
            .env("BANAI_CONFIG", dir.path().join("config.toml"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("needs an interactive terminal"));
    }
}
