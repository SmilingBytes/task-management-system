//! Files attached to a new task (for the rewrite agent) or to a starting agent
//! (for its first prompt). Agents get the paths and read the files themselves.

use crate::error::{Error, Result};
use crate::infra::transcript::expand_home;

/// Extensions refused as attachments; checked by name only.
const REFUSED: [&str; 2] = ["exe", "deb"];

/// Checks the paths written one per line and returns them absolute.
/// A missing file or an `.exe`/`.deb` is an error naming it; blank lines are skipped.
pub fn check(text: &str) -> Result<Vec<String>> {
    let home = std::env::var("HOME").ok();
    let mut out = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let path = expand_home(line, home.as_deref());
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        if REFUSED.contains(&ext.as_str()) {
            return Err(Error::Invalid(format!("{line}: .exe and .deb files cannot be attached")));
        }
        let abs = path.canonicalize().map_err(|e| Error::Invalid(format!("{line}: {e}")))?;
        if !abs.is_file() {
            return Err(Error::Invalid(format!("{line} is not a file")));
        }
        out.push(abs.display().to_string());
    }
    Ok(out)
}

/// The prompt section that hands the files over; empty without files.
pub fn section(files: &[String]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let list: Vec<String> = files.iter().map(|f| format!("- {f}")).collect();
    format!("\n\n## Attached files\n\nRead these files; they are part of the request:\n{}\n", list.join("\n"))
}

/// Claude Code settings (for `--settings`) that let the agent read exactly
/// these files without asking; empty without files. Each path is escaped so
/// glob characters in a name match only that name.
pub fn allow_read(files: &[String]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let escape = |f: &String| {
        f.chars().fold(String::new(), |mut s, c| {
            if "*?[]\\".contains(c) {
                s.push('\\');
            }
            s.push(c);
            s
        })
    };
    // `//` marks an absolute path in a permission rule.
    let rules: Vec<String> = files.iter().map(|f| format!("Read(/{})", escape(f))).collect();
    serde_json::json!({ "permissions": { "allow": rules } }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_paths_and_refuses_exe_and_deb() {
        let dir = tempfile::tempdir().unwrap();
        let ok = dir.path().join("spec.pdf");
        let img = dir.path().join("shot.PNG");
        let deb = dir.path().join("tool.DEB");
        for f in [&ok, &img, &deb] {
            std::fs::write(f, "x").unwrap();
        }
        let text = format!("{}\n\n  {}  \n", ok.display(), img.display());
        let files = check(&text).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files[0].ends_with("spec.pdf") && files[1].ends_with("shot.PNG"));
        assert!(check(&deb.display().to_string()).unwrap_err().to_string().contains("cannot be attached"));
        assert!(
            check("/x/setup.exe").unwrap_err().to_string().contains("cannot be attached"),
            "refused before the disk is read"
        );
        assert!(check(&dir.path().join("nope.txt").display().to_string()).is_err());
        assert!(check(&dir.path().display().to_string()).unwrap_err().to_string().contains("not a file"));
        assert_eq!(check(" \n").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn read_access_names_only_the_given_files() {
        assert_eq!(allow_read(&[]), "");
        let s: serde_json::Value =
            serde_json::from_str(&allow_read(&["/a/b c.pdf".into(), "/d/x[1]*.md".into()])).unwrap();
        assert_eq!(s["permissions"]["allow"], serde_json::json!(["Read(//a/b c.pdf)", r"Read(//d/x\[1\]\*.md)"]));
    }

    #[test]
    fn the_section_lists_every_file() {
        assert_eq!(section(&[]), "");
        let s = section(&["/a/b.pdf".into(), "/c.png".into()]);
        assert!(s.contains("## Attached files") && s.contains("- /a/b.pdf\n- /c.png"), "{s}");
    }
}
