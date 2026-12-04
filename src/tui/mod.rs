//! The terminal user interface.

pub mod action;
pub mod ansi;
pub mod draw;
pub mod form;
pub mod keymap;
pub mod live;
pub mod markdown;
pub mod state;
pub mod transcript;

#[cfg(test)]
pub(crate) mod tests;

use std::io::{IsTerminal, Write};
use std::process::Command;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::DefaultTerminal;

use crate::cli::App;
use crate::config::{icons, State};
use crate::error::{Error, Result};
use state::{Effect, Ui};

/// Opens the terminal UI and runs it until the user quits. `notice` is
/// shown first (a configuration that could not be loaded, say). When the
/// configuration view saves a change, the configuration is loaded again and
/// the UI rebuilt on it, so the change applies without a restart.
pub fn run(app: &mut App, notice: Option<Error>) -> Result<()> {
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return Err(Error::Io(std::io::Error::other(
            "the terminal UI needs an interactive terminal; in scripts use the commands listed by `tms --help`",
        )));
    }
    let mut terminal = init();
    let mut message: Option<Result<String>> = notice.map(Err);
    let mut kept = None;
    let result = loop {
        let remembered = State::load(&app.paths.state_file());
        let (set, ask) = icons::choose(&app.cfg.ui.icons, remembered.icons.as_deref(), &|k| std::env::var(k).ok());
        let mut ui = match Ui::new(app, set, ask) {
            Ok(ui) => ui,
            Err(e) => break Err(e),
        };
        mouse(&app.cfg);
        if let Some((view, row)) = kept {
            ui.view = view;
            ui.config_row = row;
        }
        match message.take() {
            Some(Ok(text)) => ui.say(text),
            Some(Err(e)) => ui.fail(e),
            None => {}
        }
        match event_loop(&mut terminal, &mut ui) {
            Ok(Some(saved)) => {
                kept = Some((ui.view, ui.config_row));
                drop(ui);
                message = Some(crate::config::Config::load(&app.paths).map(|cfg| {
                    app.cfg = cfg;
                    saved
                }));
            }
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    restore();
    result
}

/// Runs until the user quits (`None`) or the configuration was saved
/// (`Some` with the message to show after reloading it).
fn event_loop(terminal: &mut DefaultTerminal, ui: &mut Ui) -> Result<Option<String>> {
    let interval = Duration::from_millis(ui.app.cfg.ui.refresh_ms.max(100));
    // Live terminals are read more often than the rest refreshes, so they keep up with the agent.
    let mut last_tick = Instant::now();
    let mut last_live = Instant::now();
    // Drawn again only when something may look different, not on every wake.
    let mut redraw = true;
    loop {
        if redraw {
            terminal.draw(|f| draw::draw(f, ui))?;
            redraw = false;
        }
        let mut wait = interval.saturating_sub(last_tick.elapsed());
        if ui.live.is_some() {
            wait = wait.min(ui.live_every().saturating_sub(last_live.elapsed()));
            // Control-mode terminals say when they wrote; looking costs nothing, so look often.
            if ui.live_controlled() {
                wait = wait.min(Duration::from_millis(40));
            }
        }
        if event::poll(wait)? {
            redraw = true;
            let effect = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => ui.handle_key(key.into()),
                Event::Mouse(m) => ui.handle_mouse(m),
                Event::Paste(text) => ui.handle_paste(&text),
                _ => None,
            };
            match effect {
                Some(Effect::Quit) => return Ok(None),
                Some(Effect::Reload(saved)) => return Ok(Some(saved)),
                Some(effect) => perform(terminal, ui, effect)?,
                None => {}
            }
        }
        redraw |= ui.pump_live();
        if ui.live.is_some() && last_live.elapsed() >= ui.live_every() {
            ui.poll_live();
            last_live = Instant::now();
            redraw = true;
        }
        if last_tick.elapsed() >= interval {
            ui.tick();
            last_tick = Instant::now();
            redraw = true;
        }
    }
}

/// Takes over the terminal: alternate screen, raw mode and mouse reports.
/// Shift-drag still selects text natively in most terminals.
fn init() -> DefaultTerminal {
    ratatui::init()
}

/// Mouse reports on, unless `ui.mouse` is off: then the terminal's own
/// selection works. Pastes arrive whole (bracketed), not as typed keys.
fn mouse(cfg: &crate::config::Config) {
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    let _ = if cfg.ui.mouse == "off" {
        execute!(std::io::stdout(), DisableMouseCapture)
    } else {
        execute!(std::io::stdout(), EnableMouseCapture)
    };
}

fn restore() {
    let _ = execute!(std::io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
}

/// Gives the terminal to another program, then takes it back.
fn outside<T>(terminal: &mut DefaultTerminal, work: impl FnOnce() -> T) -> Result<T> {
    restore();
    let out = work();
    *terminal = init();
    terminal.clear()?;
    Ok(out)
}

fn perform(terminal: &mut DefaultTerminal, ui: &mut Ui, effect: Effect) -> Result<()> {
    match effect {
        Effect::Quit | Effect::Reload(_) => {}
        Effect::Attach(command) => {
            let status = outside(terminal, || Command::new("sh").arg("-c").arg(&command).status())?;
            mouse(&ui.app.cfg);
            match status {
                Ok(s) if s.success() => {}
                Ok(s) => ui.say(format!("tmux ended with {s}")),
                Err(e) => ui.say(format!("Could not run tmux: {e}")),
            }
            ui.reload();
        }
        Effect::Rewrite => {
            ui.say(format!("Rewriting the task with {}…", ui.app.cfg.rewrite.runner));
            terminal.draw(|f| draw::draw(f, ui))?;
            ui.rewrite_task();
            // Keys pressed while the agent ran must not submit the form a second time.
            while event::poll(Duration::ZERO)? {
                event::read()?;
            }
        }
        Effect::PickFiles => {
            ui.say("Choose files in the file chooser window…".to_string());
            terminal.draw(|f| draw::draw(f, ui))?;
            match pick_files() {
                Ok(chosen) => {
                    ui.toast = None;
                    ui.files_picked(&chosen);
                }
                Err(e) => ui.say(e),
            }
            // Keys pressed while the chooser was open belong to it, not the form.
            while event::poll(Duration::ZERO)? {
                event::read()?;
            }
        }
        Effect::Editor(text) => match outside(terminal, || edit(&text)).inspect(|_| mouse(&ui.app.cfg))? {
            Ok(edited) => ui.editor_done(&edited),
            Err(e) => ui.say(format!("Could not open the editor: {e}")),
        },
        Effect::Copy(text) => {
            // OSC 52: the terminal puts the text on the system clipboard.
            let mut out = std::io::stdout();
            write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
            out.flush()?;
        }
        Effect::OpenLink(url) => match opener() {
            Some(bin) => match Command::new(bin)
                .arg(&url)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(_) => ui.say(format!("Opened {url}")),
                Err(e) => ui.say(format!("Could not open the link: {e}")),
            },
            None => ui.say(format!("No opener found (xdg-open or open). The link is {url}")),
        },
    }
    Ok(())
}

/// Runs the desktop file chooser (zenity, else kdialog) and returns the chosen
/// paths, one per line; empty when it was cancelled.
fn pick_files() -> std::result::Result<String, String> {
    const TYPE: &str = "press ctrl-e to write the paths in your editor";
    if ["DISPLAY", "WAYLAND_DISPLAY"].iter().all(|v| std::env::var_os(v).is_none_or(|x| x.is_empty())) {
        return Err(format!("No desktop here to open a file chooser: {TYPE}"));
    }
    let path = std::env::var("PATH").unwrap_or_default();
    let (bin, args): (&str, &[&str]) = if crate::infra::shell::on_path("zenity", &path) {
        ("zenity", &["--file-selection", "--multiple", "--separator=\n", "--title=Attach files"])
    } else if crate::infra::shell::on_path("kdialog", &path) {
        ("kdialog", &["--getopenfilename", ".", "--multiple", "--separate-output", "--title", "Attach files"])
    } else {
        return Err(format!("No file chooser found (zenity or kdialog): {TYPE}"));
    };
    let out = Command::new(bin)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Could not open the file chooser: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn opener() -> Option<&'static str> {
    let path = std::env::var("PATH").unwrap_or_default();
    ["xdg-open", "open"].into_iter().find(|bin| crate::infra::shell::on_path(bin, &path))
}

/// The editor command: `$VISUAL`, then `$EDITOR`, then `vi`.
pub fn editor_command(get: &dyn Fn(&str) -> Option<String>) -> String {
    ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|k| get(k))
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "vi".to_string())
}

/// Opens `text` in the user's editor and returns what they saved.
fn edit(text: &str) -> std::io::Result<String> {
    let file = std::env::temp_dir().join(format!("tms-edit-{}.md", uuid::Uuid::new_v4()));
    std::fs::write(&file, text)?;
    let editor = editor_command(&|k| std::env::var(k).ok());
    // The editor setting may carry arguments ("code -w"), so let the shell split it.
    let status = Command::new("sh").arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(&file).status();
    let result = match status {
        Ok(s) if s.success() => std::fs::read_to_string(&file),
        Ok(s) => Err(std::io::Error::other(format!("`{editor}` ended with {s}"))),
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(&file);
    result
}

/// Standard base64 with padding.
pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |acc, b| (acc << 8) | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn base64_matches_the_standard_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
        assert_eq!(base64("T-12 ✓".as_bytes()), "VC0xMiDinJM=");
    }

    #[test]
    fn editor_prefers_visual_then_editor_then_vi() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
        };
        assert_eq!(editor_command(&env(&[("VISUAL", "nvim"), ("EDITOR", "nano")])), "nvim");
        assert_eq!(editor_command(&env(&[("VISUAL", "  "), ("EDITOR", "nano -w")])), "nano -w");
        assert_eq!(editor_command(&env(&[])), "vi");
    }
}
