//! Command-line templates for session hosts and agent runners.
//!
//! `{name}` is replaced by the shell-quoted value. Text in `[square
//! brackets]` is an optional group: it is dropped when any placeholder
//! inside it is empty or unset.

use std::collections::BTreeMap;

use crate::error::{Error, Result};

/// Quotes a value so `sh` reads it as exactly one word.
pub fn shell_quote(value: &str) -> String {
    let safe = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

fn fill(segment: &str, vars: &BTreeMap<&str, String>, template: &str) -> Result<(String, bool)> {
    let mut out = String::new();
    let mut all_set = true;
    let mut rest = segment;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close =
            after.find('}').ok_or_else(|| Error::Config(format!("unclosed '{{' in command template: {template}")))?;
        let name = &after[..close];
        match vars.get(name) {
            Some(v) if !v.is_empty() => out.push_str(&shell_quote(v)),
            Some(_) => all_set = false,
            None => {
                return Err(Error::Config(format!(
                    "unknown placeholder {{{name}}} in command template: {template} (known: {})",
                    vars.keys().map(|k| format!("{{{k}}}")).collect::<Vec<_>>().join(" ")
                )))
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok((out, all_set))
}

/// Renders a template into a shell command line.
pub fn render(template: &str, vars: &BTreeMap<&str, String>) -> Result<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('[') {
        let (text, _) = fill(&rest[..open], vars, template)?;
        out.push_str(&text);
        let after = &rest[open + 1..];
        let close =
            after.find(']').ok_or_else(|| Error::Config(format!("unclosed '[' in command template: {template}")))?;
        let (group, all_set) = fill(&after[..close], vars, template)?;
        if all_set {
            out.push_str(&group);
        }
        rest = &after[close + 1..];
    }
    let (text, _) = fill(rest, vars, template)?;
    out.push_str(&text);
    Ok(out.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Rewrites characters a host does not accept in session names.
pub fn sanitize(name: &str, replace: &BTreeMap<String, String>) -> String {
    replace.iter().fold(name.to_string(), |acc, (from, to)| acc.replace(from.as_str(), to))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&'static str, &str)]) -> BTreeMap<&'static str, String> {
        pairs.iter().map(|(k, v)| (*k, v.to_string())).collect()
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("dev@feat/t-1-x-be"), "dev@feat/t-1-x-be");
        assert_eq!(shell_quote("two words"), "'two words'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
        assert_eq!(shell_quote("a;b"), "'a;b'");
    }

    #[test]
    fn placeholders_are_quoted() {
        let v = vars(&[("session", "dev@feat/t-1-x-be"), ("dir", "/srv/my shop"), ("command", "claude 'hi'")]);
        let line = render("tmux new-session -d -s {session} -c {dir} {command}", &v).unwrap();
        assert_eq!(line, r"tmux new-session -d -s dev@feat/t-1-x-be -c '/srv/my shop' 'claude '\''hi'\'''");
        assert_eq!(render("tmux has-session -t ={session}", &v).unwrap(), "tmux has-session -t =dev@feat/t-1-x-be");
    }

    #[test]
    fn optional_groups_drop_when_empty() {
        let with = vars(&[("model", "opus"), ("prompt", "go")]);
        let without = vars(&[("model", ""), ("prompt", "go")]);
        let t = "claude [--model {model}] {prompt}";
        assert_eq!(render(t, &with).unwrap(), "claude --model opus go");
        assert_eq!(render(t, &without).unwrap(), "claude go");
        // Outside a group an empty value simply disappears.
        assert_eq!(render("run {model} {prompt}", &without).unwrap(), "run go");
        assert_eq!(render("[plain text] x", &with).unwrap(), "plain text x");
    }

    #[test]
    fn template_mistakes_are_config_errors() {
        let v = vars(&[("session", "s")]);
        for (t, expect) in [
            ("x {sesion}", "unknown placeholder {sesion}"),
            ("x {session", "unclosed '{'"),
            ("x [--a {session}", "unclosed '['"),
            ("x [{nope}]", "unknown placeholder"),
        ] {
            let e = render(t, &v).unwrap_err();
            assert_eq!(e.exit_code(), 2);
            assert!(e.to_string().contains(expect), "{t}: {e}");
        }
    }

    #[test]
    fn session_names_are_sanitised_per_host() {
        let map = BTreeMap::from([("/".to_string(), "_".to_string()), ("@".to_string(), "-".to_string())]);
        assert_eq!(sanitize("dev@feat/t-1-x-be", &map), "dev-feat_t-1-x-be");
        assert_eq!(sanitize("dev@feat/t-1-x-be", &BTreeMap::new()), "dev@feat/t-1-x-be");
    }
}
