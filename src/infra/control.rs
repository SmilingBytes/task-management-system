//! A tmux control-mode client (`tmux -C`) for one running terminal: tmux
//! tells it when the pane writes (`%output`), and takes commands on the same
//! connection, so a terminal drawn inside banai is read only when it changes
//! and no process is started per read or keypress.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

/// A screen as tmux captured it, colour codes included, and the cursor when shown.
pub type Screen = (Vec<String>, Option<(u16, u16)>);

/// The marker line before the cursor position in a reply.
const CURSOR: &str = "@@banai-cursor";

/// What a command's reply block is for, in the order the commands were sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    Ignore,
    Capture,
    Cursor,
}

/// What the reader thread knows; the UI takes from it.
#[derive(Debug, Default)]
pub struct State {
    /// The pane wrote since the last capture was asked for.
    pub dirty: bool,
    /// A screen not yet taken.
    pub fresh: Option<Screen>,
    /// The session or the connection ended.
    pub gone: bool,
    /// A capture was sent and its reply has not come yet.
    in_flight: bool,
    expect: VecDeque<Reply>,
    block: Option<Vec<String>>,
    capture: Vec<String>,
}

impl State {
    /// Nothing asked and not answered, nothing written and not read, nothing read and not taken.
    pub fn settled(&self) -> bool {
        !self.in_flight && !self.dirty && self.fresh.is_none() && self.expect.is_empty() && self.block.is_none()
    }

    /// Takes one line from tmux.
    pub fn feed(&mut self, line: &str) {
        if let Some(lines) = &mut self.block {
            if line.starts_with("%end ") || line.starts_with("%error ") {
                let lines = self.block.take().unwrap_or_default();
                let ok = line.starts_with("%end ");
                match self.expect.pop_front() {
                    Some(Reply::Capture) => self.capture = if ok { lines } else { Vec::new() },
                    Some(Reply::Cursor) => {
                        self.in_flight = false;
                        if ok {
                            let cursor = lines.last().and_then(|l| l.strip_prefix(CURSOR)).and_then(cursor);
                            self.fresh = Some((std::mem::take(&mut self.capture), cursor));
                        } else {
                            self.gone = true;
                        }
                    }
                    _ => {}
                }
            } else {
                lines.push(line.to_string());
            }
            return;
        }
        if line.starts_with("%begin ") {
            self.block = Some(Vec::new());
        } else if line.starts_with("%output ") || line.starts_with("%extended-output ") {
            self.dirty = true;
        } else if line.starts_with("%exit") {
            self.gone = true;
        }
    }
}

fn cursor(at: &str) -> Option<(u16, u16)> {
    let n: Vec<Option<u16>> = at.split_whitespace().map(|w| w.parse().ok()).collect();
    match n[..] {
        [Some(x), Some(y), Some(1)] => Some((x, y)),
        _ => None,
    }
}

/// `'text'` for tmux's command parser; `None` when the text holds a quote
/// or a line break, which then go another way.
pub fn quote(text: &str) -> Option<String> {
    (!text.contains(['\'', '\n', '\r'])).then(|| format!("'{text}'"))
}

pub struct Control {
    /// The `tmux -C` process; none when the connection is played in tests.
    child: Option<Child>,
    stdin: Box<dyn Write + Send>,
    target: String,
    pub state: Arc<Mutex<State>>,
}

impl Control {
    /// Attaches a control client to tmux `session` (on `socket`, `-L`, when
    /// given) and starts reading what it says.
    pub fn start(socket: Option<&str>, session: &str) -> std::io::Result<Control> {
        let mut cmd = Command::new("tmux");
        if let Some(s) = socket {
            cmd.args(["-L", s]);
        }
        // Inside tmux, $TMUX would make tmux refuse a nested client.
        cmd.args(["-C", "attach-session", "-t", &format!("={session}")])
            .env_remove("TMUX")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        Control::over(Box::new(stdin), stdout, Some(child), session)
    }

    /// A client over any connection that speaks tmux control mode: a tmux
    /// process, or one played in tests.
    pub fn over(
        stdin: Box<dyn Write + Send>,
        stdout: impl Read + Send + 'static,
        child: Option<Child>,
        session: &str,
    ) -> std::io::Result<Control> {
        let target = quote(&format!("={session}:")).ok_or_else(|| std::io::Error::other("odd session name"))?;
        // The attach itself answers with a block first.
        let state = Arc::new(Mutex::new(State { expect: VecDeque::from([Reply::Ignore]), ..State::default() }));
        let reader = state.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Ok(mut s) = reader.lock() {
                    s.feed(&line);
                }
            }
            if let Ok(mut s) = reader.lock() {
                s.gone = true;
            }
        });
        let mut control = Control { child, stdin, target, state };
        control.capture()?;
        Ok(control)
    }

    fn send(&mut self, line: &str, replies: &[Reply]) -> std::io::Result<()> {
        if let Ok(mut s) = self.state.lock() {
            s.expect.extend(replies);
        }
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()
    }

    /// Asks for the screen and cursor, unless a capture is still on its way.
    pub fn capture(&mut self) -> std::io::Result<()> {
        {
            let Ok(mut s) = self.state.lock() else { return Ok(()) };
            if s.in_flight {
                return Ok(());
            }
            s.in_flight = true;
            s.dirty = false;
        }
        let t = &self.target;
        let line =
            format!("capture-pane -p -e -t {t} ; display-message -p -t {t} '{CURSOR} #{{cursor_x}} #{{cursor_y}} #{{cursor_flag}}'");
        self.send(&line, &[Reply::Capture, Reply::Cursor])
    }

    /// The pane's target in commands, quoted: `'=session:'`.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Runs a command whose reply does not matter.
    pub fn command(&mut self, line: &str) -> std::io::Result<()> {
        self.send(line, &[Reply::Ignore])
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_and_output_are_read_in_order() {
        let mut s = State { expect: VecDeque::from([Reply::Ignore]), ..State::default() };
        for l in ["%begin 1 1 0", "%end 1 1 0", "%output %1 hi\\015"] {
            s.feed(l);
        }
        assert!(s.dirty && s.fresh.is_none());
        s.expect.extend([Reply::Capture, Reply::Cursor]);
        s.in_flight = true;
        for l in ["%begin 2 2 1", "line one", "%output %1 more", "%end 2 2 1"] {
            s.feed(l);
        }
        // Inside a block, a %output line is the pane's text, not a notification.
        assert_eq!(s.capture, ["line one", "%output %1 more"]);
        for l in ["%begin 3 3 1", "@@banai-cursor 4 2 1", "%end 3 3 1"] {
            s.feed(l);
        }
        assert_eq!(s.fresh.take(), Some((vec!["line one".to_string(), "%output %1 more".to_string()], Some((4, 2)))));
        assert!(!s.in_flight);
        s.expect.extend([Reply::Capture, Reply::Cursor]);
        for l in ["%begin 4 4 1", "can't find session", "%error 4 4 1", "%begin 5 5 1", "%error 5 5 1"] {
            s.feed(l);
        }
        assert!(s.gone);
        let mut s = State::default();
        s.feed("%exit");
        assert!(s.gone);
    }

    #[test]
    fn quoting_refuses_what_tmux_would_misread() {
        assert_eq!(quote("hi there").as_deref(), Some("'hi there'"));
        assert_eq!(quote("it's"), None);
        assert_eq!(quote("a\nb"), None);
    }

    /// Against a real tmux server of its own; skipped where tmux cannot run.
    #[test]
    fn a_real_tmux_pane_is_read_when_it_writes() {
        let socket = format!("banai-test-{}", std::process::id());
        let tmux = |args: &[&str]| Command::new("tmux").arg("-L").arg(&socket).args(args).status();
        let started = tmux(&["new-session", "-d", "-s", "w", "-x", "40", "-y", "5", "cat"]);
        if !started.is_ok_and(|s| s.success()) {
            eprintln!("skipped: tmux cannot start a server here");
            return;
        }
        let wait = |c: &Control, what: &dyn Fn(&State) -> bool| {
            for _ in 0..100 {
                if c.state.lock().is_ok_and(|s| what(&s)) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        };
        let mut c = Control::start(Some(&socket), "w").unwrap();
        assert!(wait(&c, &|s| s.fresh.is_some()), "the first screen");
        c.state.lock().unwrap().fresh = None;
        let line = format!("send-keys -t {} -l 'hello'", c.target());
        c.command(&line).unwrap();
        assert!(wait(&c, &|s| s.dirty), "tmux says the pane wrote");
        c.capture().unwrap();
        assert!(wait(&c, &|s| s.fresh.as_ref().is_some_and(|f| f.0.iter().any(|l| l.contains("hello")))));
        let _ = tmux(&["kill-server"]);
        assert!(wait(&c, &|s| s.gone), "the end of the session is noticed");
    }
}
