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

    #[test]
    fn runs_commands_with_dir_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let env = BTreeMap::from([("TMS_X".to_string(), "hello".to_string())]);
        let out = SystemShell.run("echo $TMS_X; pwd; echo oops >&2; exit 3", Some(dir.path()), &env).unwrap();
        assert_eq!(out.code, 3);
        assert!(out.stdout.starts_with("hello\n"));
        assert!(out.stdout.contains(dir.path().file_name().unwrap().to_str().unwrap()));
        assert_eq!(out.stderr, "oops\n");
        assert!(SystemShell.run("true", None, &BTreeMap::new()).unwrap().ok());
        let gone = dir.path().join("missing");
        assert!(SystemShell.run("true", Some(&gone), &BTreeMap::new()).is_err());
    }
}
