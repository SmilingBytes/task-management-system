//! Running external commands for real.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::{Error, Result};
use crate::ports::{CmdOutput, Shell};

/// Runs command lines through `sh -c`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemShell;

/// Whether `bin` names an executable file on the given `PATH` (or is itself
/// a path to one).
pub fn on_path(bin: &str, path_var: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let is_exec = |p: &Path| p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false);
    if bin.is_empty() {
        return false;
    }
    if bin.contains('/') {
        return is_exec(Path::new(bin));
    }
    std::env::split_paths(path_var).any(|dir| is_exec(&dir.join(bin)))
}

/// How to install tmux by hand, for when the automatic install fails.
pub const TMUX_INSTALL_HINT: &str =
    "macOS: brew install tmux · Debian/Ubuntu: sudo apt-get install tmux · Fedora: sudo dnf install tmux · Arch: sudo pacman -S tmux";

/// Package managers tried in order, with the command that installs tmux.
const TMUX_INSTALLERS: &[(&str, &str)] = &[
    ("brew", "brew install tmux"),
    ("apt-get", "apt-get install -y tmux"),
    ("dnf", "dnf install -y tmux"),
    ("yum", "yum install -y tmux"),
    ("pacman", "pacman -S --noconfirm tmux"),
    ("zypper", "zypper --non-interactive install tmux"),
    ("apk", "apk add tmux"),
];

/// The command line that installs tmux with the first package manager
/// found; system package managers go through sudo unless already root.
pub fn tmux_install_line(shell: &dyn Shell) -> Option<String> {
    let (bin, cmd) = TMUX_INSTALLERS.iter().find(|(bin, _)| shell.has(bin))?;
    Some(if *bin == "brew" {
        cmd.to_string()
    } else {
        format!("if [ \"$(id -u)\" -ne 0 ] && command -v sudo >/dev/null; then sudo {cmd}; else {cmd}; fi")
    })
}

/// Installs tmux when it is missing. The package manager talks to the
/// terminal (sudo may ask for a password); its output goes to stderr so
/// `--json` output stays clean.
pub fn ensure_tmux(shell: &dyn Shell) -> Result<()> {
    if shell.has("tmux") {
        return Ok(());
    }
    let missing = |why: String| {
        Err(Error::MissingTool(format!(
            "tmux is not installed and {why}.\n  To install it: {TMUX_INSTALL_HINT}\n  Nothing was started."
        )))
    };
    let Some(line) = tmux_install_line(shell) else {
        return missing("no known package manager was found to install it".into());
    };
    eprintln!("banai runs agents in tmux, which is not installed. Installing it: {line}");
    let status = Command::new("sh")
        .arg("-c")
        .arg(&line)
        .stdout(Stdio::from(std::io::stderr()))
        .status()
        .map_err(|e| Error::Io(std::io::Error::new(e.kind(), format!("could not run `{line}`: {e}"))))?;
    if !status.success() || !shell.has("tmux") {
        return missing(format!("installing it failed ({status})"));
    }
    Ok(())
}

impl Shell for SystemShell {
    fn has(&self, bin: &str) -> bool {
        on_path(bin, &std::env::var("PATH").unwrap_or_default())
    }

    fn run(&self, line: &str, dir: Option<&Path>, env: &BTreeMap<String, String>) -> Result<CmdOutput> {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(line).envs(env).stdin(Stdio::null());
        if let Some(d) = dir {
            cmd.current_dir(d);
        }
        let out = cmd
            .output()
            .map_err(|e| Error::Io(std::io::Error::new(e.kind(), format!("could not run `{line}`: {e}"))))?;
        Ok(CmdOutput {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_executables_on_the_path() {
        assert!(SystemShell.has("sh"));
        assert!(!SystemShell.has("definitely-not-a-real-binary-xyz"));
        assert!(!SystemShell.has(""));
        assert!(on_path("/bin/sh", ""));
        assert!(!on_path("/etc/hostname-nope", "/bin"));
        assert!(!on_path("sh", ""));
        // A non-executable file does not count.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool"), "x").unwrap();
        assert!(!on_path("tool", dir.path().to_str().unwrap()));
    }

    /// Has exactly the listed programs.
    struct Bins(&'static [&'static str]);
    impl Shell for Bins {
        fn has(&self, bin: &str) -> bool {
            self.0.contains(&bin)
        }
        fn run(&self, _: &str, _: Option<&Path>, _: &BTreeMap<String, String>) -> Result<CmdOutput> {
            unreachable!()
        }
    }

    #[test]
    fn tmux_is_installed_with_the_first_package_manager_found() {
        assert_eq!(tmux_install_line(&Bins(&["apt-get", "brew"])).unwrap(), "brew install tmux");
        let apt = tmux_install_line(&Bins(&["pacman", "apt-get"])).unwrap();
        assert!(apt.contains("then sudo apt-get install -y tmux; else apt-get install -y tmux; fi"), "{apt}");
        assert_eq!(tmux_install_line(&Bins(&["npm"])), None);
        // Present already: nothing is run.
        ensure_tmux(&Bins(&["tmux"])).unwrap();
        let err = ensure_tmux(&Bins(&[])).unwrap_err();
        assert_eq!(err.exit_code(), 6);
        assert!(err.to_string().contains("no known package manager"), "{err}");
    }

    #[test]
    fn runs_commands_with_dir_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let env = BTreeMap::from([("BANAI_X".to_string(), "hello".to_string())]);
        let out = SystemShell.run("echo $BANAI_X; pwd; echo oops >&2; exit 3", Some(dir.path()), &env).unwrap();
        assert_eq!(out.code, 3);
        assert!(out.stdout.starts_with("hello\n"));
        assert!(out.stdout.contains(dir.path().file_name().unwrap().to_str().unwrap()));
        assert_eq!(out.stderr, "oops\n");
        assert!(SystemShell.run("true", None, &BTreeMap::new()).unwrap().ok());
        let gone = dir.path().join("missing");
        assert!(SystemShell.run("true", Some(&gone), &BTreeMap::new()).is_err());
    }
}
