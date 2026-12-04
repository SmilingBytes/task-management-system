//! Reads token usage from Claude Code transcripts.
//!
//! Claude Code writes one JSON object per line to
//! `<transcripts>/<project>/<conversation>.jsonl`; sub-agent transcripts live
//! in `<transcripts>/<project>/<conversation>/**.jsonl`. Assistant lines carry
//! the API response's `usage` block. Streaming repeats a message id with
//! growing numbers, so the last line for each id wins.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::domain::TokenCounts;
use crate::error::Result;

/// Usage of one model response.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    pub message_id: String,
    pub model: String,
    pub tokens: TokenCounts,
    pub at: Option<DateTime<Utc>>,
}

/// Expands a leading `~` using the given home directory.
pub fn expand_home(path: &str, home: Option<&str>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(h)) => Path::new(h).join(rest),
        _ if path == "~" => PathBuf::from(home.unwrap_or("~")),
        _ => PathBuf::from(path),
    }
}

/// Finds every transcript file that belongs to a conversation.
pub fn find_files(root: &Path, conversation: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if conversation.is_empty() || conversation.contains(['/', '\\']) || conversation.contains("..") {
        return files;
    }
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(root) {
        dirs.extend(entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()));
    }
    for dir in dirs {
        let main = dir.join(format!("{conversation}.jsonl"));
        if main.is_file() {
            files.push(main);
            collect_jsonl(&dir.join(conversation), 0, &mut files);
        }
    }
    files.sort();
    files
}

fn collect_jsonl(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for path in entries.flatten().map(|e| e.path()) {
        if path.is_dir() && depth < 4 {
            collect_jsonl(&path, depth + 1, out);
        } else if path.extension().is_some_and(|x| x == "jsonl") {
            out.push(path);
        }
    }
}

fn count(usage: &Value, key: &str) -> u64 {
    usage.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Extracts the usage record from one transcript line, if it has one.
pub fn parse_line(line: &str) -> Option<UsageRecord> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "assistant" {
        return None;
    }
    let msg = v.get("message")?;
    let usage = msg.get("usage")?;
    let model = msg.get("model")?.as_str()?;
    if model.starts_with('<') {
        // Placeholder entries such as "<synthetic>" were never billed.
        return None;
    }
    let created = count(usage, "cache_creation_input_tokens");
    let one_hour = usage.get("cache_creation").map(|c| count(c, "ephemeral_1h_input_tokens")).unwrap_or(0).min(created);
    let tokens = TokenCounts {
        input: count(usage, "input_tokens"),
        output: count(usage, "output_tokens"),
        cache_write: created - one_hour,
        cache_write_1h: one_hour,
        cache_read: count(usage, "cache_read_input_tokens"),
    };
    Some(UsageRecord {
        message_id: msg.get("id")?.as_str()?.to_string(),
        model: model.to_string(),
        tokens,
        at: v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.with_timezone(&Utc)),
    })
}

/// Reads all usage of a conversation, one record per model response.
pub fn read(root: &Path, conversation: &str) -> Result<Vec<UsageRecord>> {
    let mut by_id: BTreeMap<String, UsageRecord> = BTreeMap::new();
    for file in find_files(root, conversation) {
        let text = String::from_utf8_lossy(&std::fs::read(&file)?).into_owned();
        for rec in text.lines().filter_map(parse_line) {
            by_id.insert(rec.message_id.clone(), rec);
        }
    }
    Ok(by_id.into_values().collect())
}

/// What a transcript entry is, for styling, filtering and the outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// What the user typed.
    Prompt,
    /// The agent's words mid-turn.
    Text,
    /// The agent's last words of a turn, before the user speaks again.
    Summary,
    Thinking,
    /// A tool call: its name, a space, then the telling part of its input.
    Tool,
    /// What a tool call returned.
    Output,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Prompt, Kind::Summary, Kind::Text, Kind::Tool, Kind::Output, Kind::Thinking];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Prompt => "Prompts",
            Kind::Text => "Agent messages",
            Kind::Summary => "Summaries",
            Kind::Thinking => "Thinking",
            Kind::Tool => "Tool calls",
            Kind::Output => "Tool output",
        }
    }

    /// Said by the user rather than the agent.
    pub fn is_user(self) -> bool {
        self == Kind::Prompt
    }
}

/// One thing said or done in a conversation; `text` may span lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub text: String,
}

/// One conversation, read-only: prompts, the agent's words, thinking, tool
/// calls and their output, in order. Bookkeeping lines are left out.
pub fn conversation(root: &Path, conversation: &str) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    if let Some(file) = conversation_file(root, conversation) {
        Follow::new(file).update(&mut entries)?;
    }
    Ok(entries)
}

/// The main transcript file of a conversation, without its sub-agents'.
pub fn conversation_file(root: &Path, conversation: &str) -> Option<PathBuf> {
    let name = format!("{conversation}.jsonl");
    find_files(root, conversation).into_iter().find(|f| f.file_name().is_some_and(|n| *n == *name))
}

/// A transcript read up to `offset`. Transcripts only grow, one line at a
/// time, so each update reads just the bytes appended since, line by line:
/// a large file is never held in memory whole, and an unchanged one costs a
/// single `stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Follow {
    pub file: PathBuf,
    offset: u64,
}

impl Follow {
    pub fn new(file: PathBuf) -> Follow {
        Follow { file, offset: 0 }
    }

    /// Whether the file's size differs from what was read: one `stat`.
    pub fn grown(&self) -> bool {
        std::fs::metadata(&self.file).is_ok_and(|m| m.len() != self.offset)
    }

    /// Adds what was appended to the file since the last update; true when
    /// `entries` changed. A file that shrank was rewritten and is read again.
    pub fn update(&mut self, entries: &mut Vec<Entry>) -> Result<bool> {
        use std::io::{BufRead, BufReader, Seek, SeekFrom};
        let len = std::fs::metadata(&self.file)?.len();
        if len == self.offset {
            return Ok(false);
        }
        let mut changed = false;
        if len < self.offset {
            self.offset = 0;
            changed = !entries.is_empty();
            entries.clear();
        }
        let mut file = std::fs::File::open(&self.file)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut reader = BufReader::new(file);
        let before = entries.len();
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            let parsed = serde_json::from_slice::<Value>(&line);
            // A last line without its newline is complete if it parses; otherwise it is still being written.
            if line.last() != Some(&b'\n') && parsed.is_err() {
                break;
            }
            self.offset += n as u64;
            if let Ok(v) = parsed {
                said(&v, entries);
            }
        }
        if entries.len() != before {
            mark_summaries(entries);
            changed = true;
        }
        Ok(changed)
    }
}

/// The entries of one transcript line.
fn said(v: &Value, out: &mut Vec<Entry>) {
    let user = match v.get("type").and_then(Value::as_str) {
        Some("user") if v.get("isMeta").and_then(Value::as_bool) != Some(true) => true,
        Some("assistant") => false,
        _ => return,
    };
    let blocks: Vec<&Value> = match v.pointer("/message/content") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(c @ Value::String(_)) => vec![c],
        _ => return,
    };
    let said = if user { Kind::Prompt } else { Kind::Text };
    for b in blocks {
        let (kind, text) = match (b.as_str(), b.get("type").and_then(Value::as_str)) {
            (Some(text), _) => (said, text.to_string()),
            (None, Some("text")) => (said, b["text"].as_str().unwrap_or_default().to_string()),
            (None, Some("thinking")) => (Kind::Thinking, b["thinking"].as_str().unwrap_or_default().to_string()),
            (None, Some("tool_use")) => {
                (Kind::Tool, format!("{} {}", b["name"].as_str().unwrap_or("tool"), tool_input(&b["input"])))
            }
            (None, Some("tool_result")) => (Kind::Output, result_text(&b["content"])),
            _ => continue,
        };
        let text = text.trim_end();
        if !text.trim().is_empty() {
            out.push(Entry { kind, text: text.to_string() });
        }
    }
}

/// The agent's last words before the user speaks again sum up its turn;
/// marked again after each update, as more words can follow.
fn mark_summaries(out: &mut [Entry]) {
    let mut last_text: Option<usize> = None;
    for i in 0..=out.len() {
        if out.get(i).is_none_or(|e| e.kind.is_user()) {
            if let Some(at) = last_text.take() {
                out[at].kind = Kind::Summary;
            }
        } else if matches!(out[i].kind, Kind::Text | Kind::Summary) {
            if let Some(at) = last_text.replace(i) {
                out[at].kind = Kind::Text;
            }
        }
    }
}

/// A conversation as plain lines, for the command line: what each side
/// said and the tools the agent called. Unindented lines head each turn
/// (`You`, `Agent`); thinking and tool output are left out.
pub fn plain(entries: &[Entry]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut last = "";
    for e in entries {
        let who = match e.kind {
            Kind::Thinking | Kind::Output => continue,
            Kind::Prompt => "You",
            _ => "Agent",
        };
        if who != last {
            if !out.is_empty() {
                out.push(String::new());
            }
            out.push(who.to_string());
            last = who;
        }
        match e.kind {
            Kind::Tool => out.push(format!("  › {}", e.text)),
            _ => out.extend(e.text.lines().map(|l| format!("  {l}"))),
        }
    }
    out
}

/// The text of a tool result: a string, or text blocks.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            a.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// The telling part of a tool call's input, on one line.
fn tool_input(input: &Value) -> String {
    let main = ["command", "file_path", "pattern", "url", "description"].iter().find_map(|k| input.get(*k)?.as_str());
    let text = main.map_or_else(|| input.to_string(), str::to_string).replace('\n', " ");
    match text.char_indices().nth(120) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A transcript line shaped like the ones Claude Code writes.
    pub(crate) fn line(id: &str, model: &str, input: u64, output: u64, w5m: u64, w1h: u64, read: u64) -> String {
        serde_json::json!({
            "type": "assistant",
            "sessionId": "conv",
            "timestamp": "2026-12-02T19:15:38.983Z",
            "isSidechain": false,
            "message": {
                "id": id,
                "model": model,
                "role": "assistant",
                "usage": {
                    "input_tokens": input,
                    "output_tokens": output,
                    "cache_creation_input_tokens": w5m + w1h,
                    "cache_read_input_tokens": read,
                    "cache_creation": {"ephemeral_5m_input_tokens": w5m, "ephemeral_1h_input_tokens": w1h},
                    "service_tier": "standard"
                }
            }
        })
        .to_string()
    }

    #[test]
    fn parses_assistant_usage_lines() {
        let rec = parse_line(&line("msg_1", "claude-opus-5-5", 2, 339, 100, 19141, 62866)).unwrap();
        assert_eq!(rec.message_id, "msg_1");
        assert_eq!(rec.model, "claude-opus-5-5");
        assert_eq!(
            rec.tokens,
            TokenCounts { input: 2, output: 339, cache_write: 100, cache_write_1h: 19141, cache_read: 62866 }
        );
        assert_eq!(rec.at.unwrap().to_rfc3339(), "2026-12-02T19:15:38.983+00:00");
    }

    #[test]
    fn tolerates_older_and_odd_lines() {
        // No per-lifetime breakdown: all cache writes count at the 5-minute rate.
        let old = r#"{"type":"assistant","message":{"id":"m","model":"x","usage":{"input_tokens":5,"cache_creation_input_tokens":7}}}"#;
        let rec = parse_line(old).unwrap();
        assert_eq!((rec.tokens.cache_write, rec.tokens.cache_write_1h, rec.tokens.output), (7, 0, 0));
        assert_eq!(rec.at, None);
        for skipped in [
            "",
            "not json",
            r#"{"type":"user","message":{"id":"m","model":"x","usage":{}}}"#,
            r#"{"type":"assistant","message":{"id":"m","model":"<synthetic>","usage":{"input_tokens":1}}}"#,
            r#"{"type":"assistant","message":{"id":"m","model":"x"}}"#,
            r#"{"type":"assistant","message":{"model":"x","usage":{}}}"#,
            r#"{"type":"assistant"}"#,
            r#"{"message":{}}"#,
        ] {
            assert!(parse_line(skipped).is_none(), "{skipped}");
        }
    }

    #[test]
    fn reads_a_conversation_with_sub_agents_and_dedupes_streamed_messages() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("-srv-shop-api");
        std::fs::create_dir_all(project.join("conv/subagents")).unwrap();
        let main = [
            line("msg_1", "claude-opus-5-5", 10, 5, 0, 0, 0),
            line("msg_1", "claude-opus-5-5", 10, 50, 0, 0, 0),
            "garbage".to_string(),
            line("msg_2", "claude-opus-5-5", 1, 1, 1, 1, 1),
        ]
        .join("\n");
        std::fs::write(project.join("conv.jsonl"), main).unwrap();
        std::fs::write(project.join("conv/subagents/agent-a.jsonl"), line("msg_3", "claude-haiku-5-5", 7, 7, 0, 0, 0))
            .unwrap();
        std::fs::write(project.join("conv/subagents/notes.txt"), "ignored").unwrap();
        std::fs::write(project.join("other.jsonl"), line("msg_9", "claude-opus-5-5", 999, 999, 0, 0, 0)).unwrap();

        let recs = read(root.path(), "conv").unwrap();
        assert_eq!(recs.iter().map(|r| r.message_id.as_str()).collect::<Vec<_>>(), vec!["msg_1", "msg_2", "msg_3"]);
        assert_eq!(recs[0].tokens.output, 50, "the last line for a message wins");
        assert_eq!(recs[2].model, "claude-haiku-5-5");

        assert!(read(root.path(), "unknown").unwrap().is_empty());
        assert!(read(&root.path().join("missing"), "conv").unwrap().is_empty());
        for unsafe_id in ["", "../conv", "a/b", "a\\b"] {
            assert!(find_files(root.path(), unsafe_id).is_empty());
        }
        // A transcript directly under the root is found too.
        std::fs::write(root.path().join("flat.jsonl"), line("m", "x", 1, 1, 0, 0, 0)).unwrap();
        assert_eq!(read(root.path(), "flat").unwrap().len(), 1);
    }

    #[test]
    fn home_expansion() {
        assert_eq!(expand_home("~/.claude/projects", Some("/home/me")), PathBuf::from("/home/me/.claude/projects"));
        assert_eq!(expand_home("~", Some("/home/me")), PathBuf::from("/home/me"));
        assert_eq!(expand_home("~", None), PathBuf::from("~"));
        assert_eq!(expand_home("/abs/path", Some("/home/me")), PathBuf::from("/abs/path"));
        assert_eq!(expand_home("~/x", None), PathBuf::from("~/x"));
    }

    #[test]
    fn renders_a_conversation_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("-srv-shop");
        std::fs::create_dir_all(project.join("c1")).unwrap();
        let lines = [
            r#"{"type":"user","message":{"content":"Fix the bug"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"<hidden>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"On it.\nReading."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"ok"},{"type":"text","text":"all green"}]}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}"#,
            r#"{"type":"cost-state","totalCostUSD":1}"#,
            "not json",
            r#"{"type":"user","message":{"content":[{"type":"text","text":"Thanks"}]}}"#,
        ];
        std::fs::write(project.join("c1.jsonl"), lines.join("\n")).unwrap();
        std::fs::write(project.join("c1/sub.jsonl"), lines[0]).unwrap();
        let before = std::fs::read(project.join("c1.jsonl")).unwrap();
        let entries = conversation(dir.path(), "c1").unwrap();
        let kinds: Vec<Kind> = entries.iter().map(|e| e.kind).collect();
        use Kind::*;
        assert_eq!(kinds, [Prompt, Thinking, Text, Tool, Output, Summary, Prompt]);
        assert_eq!(entries[5].text, "Done.");
        assert_eq!(entries[4].text, "ok\nall green");
        assert_eq!(
            plain(&entries),
            vec![
                "You",
                "  Fix the bug",
                "",
                "Agent",
                "  On it.",
                "  Reading.",
                "  › Bash cargo test",
                "  Done.",
                "",
                "You",
                "  Thanks"
            ]
        );
        assert_eq!(std::fs::read(project.join("c1.jsonl")).unwrap(), before);
        assert!(conversation(dir.path(), "missing").unwrap().is_empty());
        assert!(tool_input(&serde_json::json!({"x": "y".repeat(200)})).ends_with('…'));

        // Following: only appended, complete lines are read; a rewritten file is read again.
        let file = project.join("c1.jsonl");
        let mut follow = Follow::new(file.clone());
        let mut seen = Vec::new();
        assert!(follow.update(&mut seen).unwrap());
        assert_eq!(seen, entries);
        assert!(!follow.update(&mut seen).unwrap(), "unchanged");
        let more = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Welcome."}]}}"#;
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        std::io::Write::write_all(&mut f, format!("\n{}", &more[..20]).as_bytes()).unwrap();
        assert!(!follow.update(&mut seen).unwrap(), "a half-written line waits");
        std::io::Write::write_all(&mut f, format!("{}\n", &more[20..]).as_bytes()).unwrap();
        assert!(follow.update(&mut seen).unwrap());
        assert_eq!(seen.last().unwrap(), &Entry { kind: Kind::Summary, text: "Welcome.".into() });
        assert_eq!(seen.len(), entries.len() + 1);
        std::fs::write(&file, format!("{}\n", lines[0])).unwrap();
        assert!(follow.update(&mut seen).unwrap());
        assert_eq!(seen, [Entry { kind: Kind::Prompt, text: "Fix the bug".into() }], "rewritten");
    }
}
