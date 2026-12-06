//! Rewriting a task written in plain words into a title and its five sections with the
//! configured agent (`[rewrite]` and the runner's `print` command).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::error::{Error, Result};
use crate::ports::Shell;
use crate::services::files::section;
use crate::services::template::{fill_text, render};

/// The section headings the agent answers with, in order. All are required.
pub const SECTIONS: [&str; 6] =
    ["Title", "Goal", "Description", "Constraints", "Definition of Done", "Acceptance Criteria"];

/// Longest generated title, so it reads whole on a board card.
pub const TITLE_MAX: usize = 24;

/// The task fields the agent wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rewritten {
    pub title: String,
    pub goal: String,
    pub description: String,
    pub constraints: String,
    pub definition_of_done: String,
    pub criteria: Vec<String>,
}

/// Asks the rewrite agent to structure `request` as the named `template` says, reading the attached
/// `files`, and checks its answer.
pub fn rewrite(cfg: &Config, shell: &dyn Shell, template: &str, request: &str, files: &[String]) -> Result<Rewritten> {
    let request = request.trim();
    if request.is_empty() {
        return Err(Error::Invalid("Write what the task is about first".to_string()));
    }
    let rw = &cfg.rewrite;
    let template = cfg.rewrite_template(template)?;
    let runner = cfg.runner(&rw.runner)?;
    let print = runner.print.as_deref().filter(|p| !p.trim().is_empty()).ok_or_else(|| {
        Error::Config(format!(
            "runners.{}.print is not set: give it a one-shot command such as \"{} -p [--model {{model}}] {{prompt}}\"",
            rw.runner, runner.bin
        ))
    })?;
    if !shell.has(&runner.bin) {
        return Err(Error::MissingTool(format!("{} is not installed. {}", runner.bin, runner.install_hint)));
    }
    // Agents like `claude -p` may only read inside their working folder, so the
    // files are copied into a fresh one the agent runs in.
    let work = if files.is_empty() { None } else { Some(Workdir::with(files)?) };
    let copies = work.as_ref().map_or(&[][..], |w| &w.files[..]);
    let prompt = fill_text(template, &BTreeMap::from([("request", request.to_string())]))? + &section(copies);
    let line = render(print, &BTreeMap::from([("model", rw.model.clone()), ("prompt", prompt)]))?;
    let out = shell.run(&line, work.as_ref().map(|w| w.dir.as_path()), &BTreeMap::new())?;
    if !out.ok() {
        let why = [out.stderr.trim(), out.stdout.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or("no output");
        return Err(Error::Invalid(format!("The {} agent failed (exit {}): {why}", rw.runner, out.code)));
    }
    parse(&out.stdout)
}

/// A temporary working folder holding copies of the attached files; removed when dropped.
struct Workdir {
    dir: PathBuf,
    files: Vec<String>,
}

impl Workdir {
    /// Copies each file to `<dir>/<n>/<name>`, so equal names cannot clash.
    fn with(files: &[String]) -> Result<Workdir> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("banai-rewrite-{}-{stamp}", std::process::id()));
        let mut work = Workdir { dir, files: Vec::new() };
        for (n, file) in files.iter().enumerate() {
            let src = Path::new(file);
            let name = src.file_name().ok_or_else(|| Error::Invalid(format!("{file} is not a file")))?;
            let to = work.dir.join(n.to_string());
            std::fs::create_dir_all(&to)?;
            let to = to.join(name);
            std::fs::copy(src, &to).map_err(|e| Error::Invalid(format!("{file} could not be copied: {e}")))?;
            work.files.push(to.display().to_string());
        }
        Ok(work)
    }
}

impl Drop for Workdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Splits the agent's answer into its sections. Text before the first
/// heading and a fence around the whole answer are ignored; a missing,
/// repeated or empty section is an error, so no half-written task is made.
pub fn parse(answer: &str) -> Result<Rewritten> {
    let mut lines: Vec<&str> = answer.trim().lines().collect();
    if lines.first().is_some_and(|l| l.trim_start().starts_with("```")) {
        lines.remove(0);
        if lines.last().is_some_and(|l| l.trim() == "```") {
            lines.pop();
        }
    }
    let mut bodies: [Option<Vec<&str>>; 6] = Default::default();
    let mut current = None;
    let mut guessed_title = false;
    for line in lines {
        let text = line.trim().strip_prefix('#').map(|h| h.trim_start_matches('#').trim().trim_end_matches(':').trim());
        let heading = text.and_then(|h| SECTIONS.iter().position(|s| s.eq_ignore_ascii_case(h)));
        // Agents often skip "# Title" and write the title as the first heading itself.
        if let (None, None, Some(h)) = (heading, current, text) {
            bodies[0] = Some(vec![h]);
            current = Some(0);
            guessed_title = true;
            continue;
        }
        match heading {
            Some(0) if guessed_title => {
                bodies[0] = Some(Vec::new());
                current = Some(0);
                guessed_title = false;
            }
            Some(i) if bodies[i].is_some() => {
                return Err(Error::Invalid(format!(
                    "The agent's answer has \"# {}\" twice; nothing was created",
                    SECTIONS[i]
                )))
            }
            Some(i) => {
                bodies[i] = Some(Vec::new());
                current = Some(i);
            }
            None => {
                if let Some(body) = current.and_then(|i| bodies[i].as_mut()) {
                    body.push(line);
                }
            }
        }
    }
    let text: Vec<String> =
        bodies.iter().map(|b| b.as_ref().map(|l| l.join("\n").trim().to_string()).unwrap_or_default()).collect();
    let missing: Vec<&str> = SECTIONS.iter().zip(&text).filter(|(_, t)| t.is_empty()).map(|(s, _)| *s).collect();
    if !missing.is_empty() {
        return Err(Error::Invalid(format!(
            "The agent's answer has no {}; nothing was created. Try again, or turn rewriting off and fill the fields in",
            missing.join(", ")
        )));
    }
    let criteria = text[5].lines().map(criterion).filter(|c| !c.is_empty()).map(str::to_string).collect();
    let [title, goal, description, constraints, definition_of_done, _] =
        <[String; 6]>::try_from(text).expect("six sections");
    let title = short_title(title.lines().next().unwrap_or_default());
    Ok(Rewritten { title, goal, description, constraints, definition_of_done, criteria })
}

/// The first line of the title without quotes or markup, cut at a word to [`TITLE_MAX`] characters.
fn short_title(line: &str) -> String {
    let t = line.trim().trim_matches(|c: char| "\"'`*_".contains(c)).trim();
    let mut out = String::new();
    for word in t.split_whitespace() {
        let next = if out.is_empty() { word.to_string() } else { format!("{out} {word}") };
        if next.chars().count() > TITLE_MAX {
            if out.is_empty() {
                out = word.chars().take(TITLE_MAX).collect();
            }
            break;
        }
        out = next;
    }
    out
}

/// A criterion line without its list marker: `- `, `* `, `- [ ] `, `1. `, `1) `.
fn criterion(line: &str) -> &str {
    let mut l = line.trim();
    if let Some(rest) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
        l = rest.trim_start();
    } else if let Some(n) = l.find(['.', ')']).filter(|&n| n > 0 && l[..n].bytes().all(|b| b.is_ascii_digit())) {
        l = l[n + 1..].trim_start();
    }
    for tick in ["[ ] ", "[x] ", "[X] "] {
        if let Some(rest) = l.strip_prefix(tick) {
            return rest.trim_start();
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::CmdOutput;
    use std::cell::RefCell;
    use std::path::Path;

    const ANSWER: &str = "Here you go:\n\n# Title\nCoupon codes\n\n# Goal\nCustomers apply coupons.\n\n## Description\nA code field at checkout.\n### Notes\nPercent only.\n\n# Constraints:\n- No new tables\n\n# Definition of done\nShipped behind a flag.\n\n# Acceptance Criteria\n- [ ] A valid code lowers the total\n2. An expired code is refused\n* Codes are case-insensitive\n\n";

    #[test]
    fn answers_split_into_the_five_fields() {
        let r = parse(ANSWER).unwrap();
        assert_eq!(r.title, "Coupon codes");
        assert_eq!(r.goal, "Customers apply coupons.");
        assert_eq!(
            r.description, "A code field at checkout.\n### Notes\nPercent only.",
            "sub-headings stay in the body"
        );
        assert_eq!(r.constraints, "- No new tables");
        assert_eq!(r.definition_of_done, "Shipped behind a flag.");
        assert_eq!(
            r.criteria,
            vec!["A valid code lowers the total", "An expired code is refused", "Codes are case-insensitive"]
        );
        let fenced = format!("```markdown\n{}\n```", ANSWER.trim_start_matches("Here you go:\n"));
        assert_eq!(parse(&fenced).unwrap(), r);
    }

    #[test]
    fn titles_are_one_short_line() {
        let with = |title: &str| parse(&ANSWER.replace("# Title\nCoupon codes\n", title)).unwrap().title;
        assert_eq!(with("# Title\n**\"Checkout coupons\"**\nextra\n"), "Checkout coupons");
        let long = with("## Title:\nLet customers apply percentage coupon codes\n");
        assert_eq!(long, "Let customers apply");
        assert!(parse(&ANSWER.replace("Coupon codes", " ")).unwrap_err().to_string().contains("no Title"));
        assert_eq!(with("# Fix broken feature\n\n"), "Fix broken feature", "title written as the heading");
        assert_eq!(with("# Task brief\n# Title\nCoupons\n"), "Coupons", "a real Title wins");
        assert_eq!(short_title(&"x".repeat(50)).len(), TITLE_MAX);
    }

    #[test]
    fn incomplete_answers_are_refused() {
        let no_dod = ANSWER.replace("# Definition of done\nShipped behind a flag.\n", "");
        let e = parse(&no_dod).unwrap_err().to_string();
        assert!(e.contains("no Definition of Done") && e.contains("nothing was created"), "{e}");
        let empty = ANSWER.replace("Customers apply coupons.", " ");
        assert!(parse(&empty).unwrap_err().to_string().contains("no Goal"));
        assert!(parse("I cannot help with that.").unwrap_err().to_string().contains("Goal, Description, Constraints"));
        let twice = format!("{ANSWER}\n# Goal\nagain");
        assert!(parse(&twice).unwrap_err().to_string().contains("twice"));
    }

    #[derive(Default)]
    struct Agent {
        out: CmdOutput,
        ran: RefCell<Vec<String>>,
        dirs: RefCell<Vec<Option<std::path::PathBuf>>>,
        /// Contents of `<dir>/<n>/spec.pdf` while the agent ran.
        seen: RefCell<Vec<String>>,
    }

    impl Shell for Agent {
        fn has(&self, bin: &str) -> bool {
            bin == "claude"
        }
        fn run(&self, line: &str, dir: Option<&Path>, _: &BTreeMap<String, String>) -> Result<CmdOutput> {
            self.ran.borrow_mut().push(line.to_string());
            self.dirs.borrow_mut().push(dir.map(Path::to_path_buf));
            for n in 0.. {
                let Some(body) = dir.and_then(|d| std::fs::read_to_string(d.join(format!("{n}/spec.pdf"))).ok()) else {
                    break;
                };
                self.seen.borrow_mut().push(body);
            }
            Ok(self.out.clone())
        }
    }

    fn agent(code: i32, stdout: &str) -> Agent {
        Agent { out: CmdOutput { code, stdout: stdout.into(), stderr: String::new() }, ..Default::default() }
    }

    #[test]
    fn the_configured_runner_model_and_prompt_are_used() {
        let cfg = Config::from_user_toml("[rewrite]\nmodel = \"haiku\"\nprompt = \"Structure: {request}\"").unwrap();
        let a = agent(0, ANSWER);
        assert_eq!(
            rewrite(&cfg, &a, "default", "  coupons at checkout ", &[]).unwrap().goal,
            "Customers apply coupons."
        );
        assert_eq!(a.ran.borrow()[0], "claude -p --model haiku 'Structure: coupons at checkout'");
        // The named template is the one used, whatever the default is; an unknown one runs nothing.
        rewrite(&cfg, &a, "bugfix", "total is off", &[]).unwrap();
        assert!(a.ran.borrow()[1].starts_with("claude -p --model haiku 'Turn the bug report"), "{}", a.ran.borrow()[1]);
        assert!(rewrite(&cfg, &a, "gone", "x", &[]).unwrap_err().to_string().contains("rewrite template 'gone'"));
        assert_eq!(a.ran.borrow().len(), 2);
        let a = agent(0, ANSWER);
        rewrite(&cfg, &a, "default", "x", &[]).unwrap();

        let cfg = Config::from_user_toml("[rewrite]\nmodel = \"\"").unwrap();
        rewrite(&cfg, &a, "default", "x", &[]).unwrap();
        assert!(a.ran.borrow()[1].starts_with("claude -p 'Turn the request"), "an empty model is left out");
        let src = tempfile::tempdir().unwrap();
        let (one, two) = (src.path().join("a/spec.pdf"), src.path().join("b/spec.pdf"));
        for (f, body) in [(&one, "first"), (&two, "second")] {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, body).unwrap();
        }
        let files = [one.display().to_string(), two.display().to_string()];
        rewrite(&cfg, &a, "default", "x", &files).unwrap();
        // The agent runs in a folder holding copies, which it lists in the prompt; the folder is gone after.
        let dir = a.dirs.borrow()[2].clone().expect("runs in the copies' folder");
        let line = &a.ran.borrow()[2];
        let (c1, c2) = (dir.join("0/spec.pdf"), dir.join("1/spec.pdf"));
        assert!(line.contains("## Attached files"), "{line}");
        assert!(line.contains(&format!("- {}\n- {}", c1.display(), c2.display())), "{line}");
        assert_eq!(a.seen.borrow().as_slice(), ["first", "second"], "the copies hold the files while the agent runs");
        assert!(!dir.exists(), "the copies are removed afterwards");
        assert_eq!(a.dirs.borrow()[1], None, "without files the agent runs where banai does");
    }

    /// Runs the real `claude` without user settings, so only default permissions apply.
    /// `cargo test real_claude_reads_attached_files -- --ignored`
    #[test]
    #[ignore = "calls the real claude CLI"]
    fn real_claude_reads_attached_files() {
        let cfg = Config::from_user_toml(
            "[runners.claude]\nprint = \"claude -p --setting-sources '' [--model {model}] {prompt} < /dev/null\"",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.txt");
        std::fs::write(&note, "Feature request: add a coupon field. Its code name is PELICAN-7741.").unwrap();
        let request = "Build the feature described in the attached note. Put its code name in the title and the goal.";
        let r = rewrite(&cfg, &crate::infra::shell::SystemShell, "default", request, &[note.display().to_string()])
            .unwrap();
        assert!(format!("{} {}", r.title, r.goal).contains("PELICAN"), "{r:?}");
    }

    #[test]
    fn failures_say_why_and_run_nothing_when_they_can() {
        let cfg = Config::defaults();
        let a = agent(1, "");
        assert!(rewrite(&cfg, &a, "default", " \n", &[])
            .unwrap_err()
            .to_string()
            .contains("Write what the task is about"));
        assert!(a.ran.borrow().is_empty());
        let mut out = a.out.clone();
        out.stderr = "rate limited\n".into();
        let a = Agent { out, ..Default::default() };
        assert_eq!(
            rewrite(&cfg, &a, "default", "x", &[]).unwrap_err().to_string(),
            "The claude agent failed (exit 1): rate limited"
        );
        assert!(rewrite(&cfg, &agent(0, "sure!"), "default", "x", &[])
            .unwrap_err()
            .to_string()
            .contains("no Title, Goal"));

        let mut cfg = Config::defaults();
        cfg.runners.get_mut("claude").unwrap().print = None;
        assert!(rewrite(&cfg, &agent(0, ANSWER), "default", "x", &[])
            .unwrap_err()
            .to_string()
            .contains("runners.claude.print is not set"));
        let mut cfg = Config::defaults();
        cfg.runners.get_mut("claude").unwrap().bin = "nope".into();
        let e = rewrite(&cfg, &agent(0, ANSWER), "default", "x", &[]).unwrap_err();
        assert!(matches!(e, Error::MissingTool(_)), "{e}");
    }
}
