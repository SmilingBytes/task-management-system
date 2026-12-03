//! Plain-text output for the CLI. No colour and no icons: the text is meant
//! to be readable in a pipe, a log file and by an agent.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use unicode_width::UnicodeWidthStr;

use crate::config::{icons, Config};
use crate::domain::agent::combined_progress;
use crate::domain::task::format_id;
use crate::domain::usage::{format_cost, format_tokens};
use crate::domain::{Dispatch, Event, Project, Session, Task, TaskId, UsageSummary};
use crate::services::agents::Candidate;
use crate::services::launch::{HostStatus, Launched};
use crate::services::review::{BranchReport, RepoDiff};
use crate::services::tasks::TaskDetail;
use crate::tui::action::Action;
use crate::tui::keymap::Keymap;

/// Lays rows out in left-aligned columns, two spaces apart.
pub fn table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|h| h.width()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.width());
            }
        }
    }
    let line = |cells: Vec<&str>| {
        let mut s = String::new();
        for (i, cell) in cells.iter().enumerate() {
            s.push_str(cell);
            if i + 1 < cells.len() {
                s.push_str(&" ".repeat(widths[i].saturating_sub(cell.width()) + 2));
            }
        }
        s.trim_end().to_string()
    };
    let mut out = vec![line(header.to_vec())];
    out.extend(rows.iter().map(|r| line(r.iter().map(String::as_str).collect())));
    out.join("\n")
}

/// `just now`, `5m ago`, `3h ago`, `2d ago`.
pub fn ago(now: DateTime<Utc>, at: DateTime<Utc>) -> String {
    let secs = (now - at).num_seconds().max(0);
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// Local-independent timestamp used in listings: `2026-03-01 14:05`.
pub fn stamp(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M").to_string()
}

fn dash(s: &str) -> String {
    if s.trim().is_empty() {
        "-".to_string()
    } else {
        s.to_string()
    }
}

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
}

pub fn projects(list: &[Project]) -> String {
    if list.is_empty() {
        return "No projects yet. Create one with: tms project add <name> --backend <path> --frontend <path>"
            .to_string();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|p| {
            vec![
                p.name.clone(),
                dash(p.backend_path.as_deref().unwrap_or("")),
                dash(p.frontend_path.as_deref().unwrap_or("")),
                p.base_branch.clone(),
                if p.archived { "archived".to_string() } else { String::new() },
            ]
        })
        .collect();
    table(&["PROJECT", "BACKEND", "FRONTEND", "BASE", ""], &rows)
}

/// `wt_installed` explains what an `auto` Worktrunk setting comes to.
pub fn project(p: &Project, wt_installed: bool) -> String {
    let worktrunk = match p.worktrunk {
        Some(true) => "on".to_string(),
        Some(false) => "off (git worktree)".to_string(),
        None if wt_installed => "auto: on (wt is installed)".to_string(),
        None => "auto: off, using git worktree (wt is not installed)".to_string(),
    };
    let mut out = vec![
        format!("{}{}", p.name, if p.archived { "  (archived)" } else { "" }),
        format!("  description  {}", dash(&p.description)),
        format!("  backend      {}", dash(p.backend_path.as_deref().unwrap_or(""))),
        format!("  frontend     {}", dash(p.frontend_path.as_deref().unwrap_or(""))),
        format!("  base branch  {}", p.base_branch),
        format!("  worktrunk    {worktrunk}"),
    ];
    for (k, v) in &p.metadata {
        out.push(format!("  {k} = {v}"));
    }
    out.join("\n")
}

/// Short text for who is working on a task: `2 active`, `1 stale`, `-`.
fn agent_cell(sessions: &[&Session], now: DateTime<Utc>, lease: Duration) -> String {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for s in sessions.iter().filter(|s| s.state.is_engaged()) {
        *counts.entry(s.status(now, lease).as_str()).or_default() += 1;
    }
    if counts.is_empty() {
        return "-".to_string();
    }
    counts.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(", ")
}

pub fn tasks(list: &[Task], sessions: &[Session], now: DateTime<Utc>, lease: Duration) -> String {
    if list.is_empty() {
        return "No tasks match. Create one with: tms task add <title> --project <name>".to_string();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|t| {
            let mine: Vec<&Session> = sessions.iter().filter(|s| s.task_id == t.id).collect();
            let mut stage = t.stage.label().to_string();
            if t.blocked {
                stage.push_str(" (blocked)");
            }
            if t.archived {
                stage.push_str(" (archived)");
            }
            vec![
                t.key(),
                stage,
                format!("{}%", t.progress),
                t.priority.as_str().to_string(),
                t.kind.as_str().to_string(),
                t.stack.as_str().to_string(),
                agent_cell(&mine, now, lease),
                t.title.clone(),
            ]
        })
        .collect();
    table(&["ID", "STAGE", "DONE", "PRIORITY", "TYPE", "STACK", "AGENTS", "TITLE"], &rows)
}

fn agent_rows(sessions: &[Session], now: DateTime<Utc>, lease: Duration, with_task: bool) -> Vec<Vec<String>> {
    sessions
        .iter()
        .map(|s| {
            let mut row = vec![s.name.to_string()];
            if with_task {
                row.push(format_id(s.task_id));
            }
            row.extend([
                s.status(now, lease).as_str().to_string(),
                format!("{}%", s.progress),
                dash(s.model.as_deref().unwrap_or("")),
                dash(s.host.as_deref().unwrap_or("")),
                ago(now, s.last_seen()),
                s.note.clone().unwrap_or_default(),
            ]);
            row
        })
        .collect()
}

pub fn agents(sessions: &[Session], now: DateTime<Utc>, lease: Duration) -> String {
    if sessions.is_empty() {
        return "No agent sessions. Start some with: tms run <task>".to_string();
    }
    table(
        &["SESSION", "TASK", "STATUS", "DONE", "MODEL", "HOST", "SEEN", "NOTE"],
        &agent_rows(sessions, now, lease, true),
    )
}

pub fn launched(list: &[Launched], verb: &str) -> String {
    let mut out = Vec::new();
    for l in list {
        out.push(format!("{verb} {}", l.session.name));
        out.push(format!("  attach  {}", l.attach));
        out.push(format!("  brief   {}", l.brief));
    }
    out.join("\n")
}

pub fn hosts(list: &[HostStatus], cfg: &Config) -> String {
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|h| {
            let mut notes = Vec::new();
            if h.name == cfg.agent.default_host {
                notes.push("default".to_string());
            }
            if h.untested {
                notes.push("untested preset".to_string());
            }
            if !h.installed {
                if let Some(hint) = cfg.hosts.get(&h.name).map(|c| c.install_hint.trim()).filter(|s| !s.is_empty()) {
                    notes.push(hint.to_string());
                }
            }
            vec![h.name.clone(), if h.installed { "installed" } else { "not installed" }.to_string(), notes.join("; ")]
        })
        .collect();
    table(&["HOST", "STATUS", "NOTES"], &rows)
}

/// A starting prompt, for `tms prompts`.
#[derive(Debug, Clone, Serialize)]
pub struct PromptInfo {
    pub name: String,
    pub default: bool,
    pub text: String,
}

pub fn prompts(list: &[PromptInfo]) -> String {
    if list.is_empty() {
        return "No starting prompts are configured. Add one under [prompts] in your config.".to_string();
    }
    let mut out = Vec::new();
    for p in list {
        out.push(format!("{}{}", p.name, if p.default { "  (default)" } else { "" }));
        out.push(indent(p.text.trim()));
        out.push(String::new());
    }
    out.push("Pick one with: tms run <task> --prompt <name>".to_string());
    out.join(
        "
",
    )
}

pub fn diffs(list: &[RepoDiff]) -> String {
    let mut out = Vec::new();
    for d in list {
        out.push(format!("{} · {}", d.stack.as_str(), d.repo));
        if !d.exists {
            out.push(format!("  branch {} does not exist here yet", d.branch));
            continue;
        }
        out.push(format!("  {}..{} · {} commit(s)", d.base, d.branch, d.commits.len()));
        out.extend(d.commits.iter().map(|c| format!("    {c}")));
        if !d.stat.trim().is_empty() {
            out.push(indent(d.stat.trim_end()));
        }
    }
    if list.is_empty() {
        out.push("This task's project has no repository for its stack.".to_string());
    }
    out.join("\n")
}

pub fn dispatch(d: &Dispatch) -> String {
    let mut out = vec![format!("Feedback #{} by {} at {} · {}", d.id, d.author, stamp(d.created_at), d.status)];
    for t in &d.targets {
        let mark = if t.ok {
            "ok"
        } else if t.outcome.is_some() {
            "FAILED"
        } else {
            "waiting"
        };
        let outcome = t.outcome.as_deref().map(|o| format!(" — {o}")).unwrap_or_default();
        out.push(format!("  {mark:<7} {} {}{outcome}", t.action, t.agent));
    }
    out.join("\n")
}

pub fn events(list: &[Event]) -> String {
    let rows: Vec<Vec<String>> =
        list.iter().map(|e| vec![stamp(e.at), e.actor.clone(), e.kind.clone(), e.detail.replace('\n', " ")]).collect();
    table(&["WHEN (UTC)", "ACTOR", "EVENT", "DETAIL"], &rows)
}

fn usage_rows(s: &UsageSummary) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = s
        .rows
        .iter()
        .map(|r| {
            vec![
                r.session.clone(),
                r.model.clone(),
                format_tokens(r.tokens.input),
                format_tokens(r.tokens.output),
                format_tokens(r.tokens.cache_write + r.tokens.cache_write_1h),
                format_tokens(r.tokens.cache_read),
                format_cost(r.cost),
            ]
        })
        .collect();
    rows.push(vec![
        "total".to_string(),
        String::new(),
        format_tokens(s.tokens.input),
        format_tokens(s.tokens.output),
        format_tokens(s.tokens.cache_write + s.tokens.cache_write_1h),
        format_tokens(s.tokens.cache_read),
        format_cost(s.cost),
    ]);
    rows
}

fn unpriced_note(s: &UsageSummary) -> Option<String> {
    (!s.unpriced.is_empty()).then(|| {
        format!(
            "No price is configured for: {}. The total leaves them out; add them under [pricing] in the config.",
            s.unpriced.join(", ")
        )
    })
}

pub fn usage(key: &str, s: &UsageSummary) -> String {
    if s.rows.is_empty() {
        return format!("{key}: no token usage recorded yet.");
    }
    let mut out = vec![
        format!("{key} · {} tokens · {}", format_tokens(s.tokens.total()), format_cost(s.cost)),
        table(&["SESSION", "MODEL", "INPUT", "OUTPUT", "CACHE WRITE", "CACHE READ", "COST"], &usage_rows(s)),
    ];
    out.extend(unpriced_note(s));
    out.join("\n")
}

pub fn usage_all(all: &BTreeMap<TaskId, UsageSummary>) -> String {
    if all.is_empty() {
        return "No token usage recorded yet.".to_string();
    }
    let mut total = 0.0;
    let mut unpriced = false;
    let mut rows: Vec<Vec<String>> = all
        .iter()
        .map(|(id, s)| {
            total += s.cost.unwrap_or(0.0);
            unpriced |= !s.is_complete();
            vec![
                format_id(*id),
                format_tokens(s.tokens.input),
                format_tokens(s.tokens.output),
                format_tokens(s.tokens.cache_write + s.tokens.cache_write_1h),
                format_tokens(s.tokens.cache_read),
                format!("{}{}", format_cost(s.cost), if s.is_complete() { "" } else { " *" }),
            ]
        })
        .collect();
    rows.push(vec![
        "total".into(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        format_cost(Some(total)),
    ]);
    let mut out = table(&["TASK", "INPUT", "OUTPUT", "CACHE WRITE", "CACHE READ", "COST"], &rows);
    if unpriced {
        out.push_str("\n* some models have no configured price and are left out of the cost");
    }
    out
}

pub fn keys(km: &Keymap) -> String {
    let mut out = Vec::new();
    let mut group = "";
    for a in Action::ALL {
        if a.group() != group {
            group = a.group();
            if !out.is_empty() {
                out.push(String::new());
            }
            out.push(format!("[{group}]"));
        }
        out.push(format!("{:<18} {:<16} {}", a.name(), km.keys_for(*a).join(", "), a.description()));
    }
    out.join("\n") + "\n"
}

pub fn icons() -> String {
    let rows: Vec<Vec<String>> = icons::TABLE
        .iter()
        .map(|(n, nerd, uni, ascii)| vec![n.to_string(), nerd.to_string(), uni.to_string(), ascii.to_string()])
        .collect();
    table(&["NAME", "NERD", "UNICODE", "ASCII"], &rows) + "\n"
}

pub fn branches(list: &[BranchReport]) -> String {
    if list.is_empty() {
        return "This task's project has no repository for its stack.".to_string();
    }
    list.iter()
        .map(|b| {
            let what = match (b.created, b.checked_out) {
                (true, true) => "created and checked out",
                (true, false) => "created",
                (false, true) => "checked out",
                (false, false) => "already exists",
            };
            let at = b.worktree.as_deref().filter(|w| *w != b.repo).map(|w| format!(" in {w}")).unwrap_or_default();
            format!("{} · {} · {} {what}{at}", b.stack.as_str(), b.repo, b.branch)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn candidates(list: &[Candidate]) -> String {
    if list.is_empty() {
        return "No task is ready to claim.".to_string();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|c| {
            vec![
                c.task.key(),
                c.project.clone(),
                c.task.priority.as_str().to_string(),
                c.open_stacks.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(","),
                if c.paused { "resume".to_string() } else { "new".to_string() },
                c.task.title.clone(),
            ]
        })
        .collect();
    table(&["ID", "PROJECT", "PRIORITY", "OPEN", "KIND", "TITLE"], &rows)
        + "\nClaim one with: tms agent claim <ID> --role <role> --stack <be|fe>"
}

fn section(out: &mut Vec<String>, title: &str, body: &str) {
    if !body.trim().is_empty() {
        out.push(String::new());
        out.push(title.to_string());
        out.push(indent(body.trim_end()));
    }
}

pub fn detail(d: &TaskDetail, u: &UsageSummary, now: DateTime<Utc>, lease: Duration) -> String {
    let t = &d.task;
    let mut out = vec![format!("{} · {}", t.key(), t.title)];
    let mut state = t.stage.label().to_string();
    if t.blocked {
        state.push_str(&format!(" · BLOCKED: {}", t.blocked_reason.as_deref().unwrap_or("no reason given")));
    }
    if t.archived {
        state.push_str(" · archived");
    }
    let progress = combined_progress(&d.agents).unwrap_or(t.progress);
    out.push(format!("  stage     {state}"));
    out.push(format!("  progress  {progress}%"));
    out.push(format!("  project   {}", d.project.name));
    out.push(format!("  type      {} · {} · {} priority", t.kind.as_str(), t.stack.as_str(), t.priority.as_str()));
    out.push(format!("  branch    {}", t.branch));
    out.push(format!("  model     {}", dash(t.model.as_deref().unwrap_or(""))));
    out.push(format!("  link      {}", dash(t.link.as_deref().unwrap_or(""))));
    out.push(format!("  host      {}", dash(t.host.as_deref().unwrap_or(""))));
    out.push(format!("  runner    {}", dash(t.runner.as_deref().unwrap_or(""))));
    out.push(format!("  usage     {} tokens · {}", format_tokens(u.tokens.total()), format_cost(u.cost)));
    out.push(format!("  created   {} UTC · updated {}", stamp(t.created_at), ago(now, t.updated_at)));

    section(&mut out, "Description", &t.description);
    section(&mut out, "Goal", &t.goal);
    section(&mut out, "Constraints", &t.constraints);
    let criteria: Vec<String> =
        d.criteria.iter().map(|c| format!("[{}] {}. {}", if c.done { "x" } else { " " }, c.position, c.text)).collect();
    section(&mut out, "Acceptance criteria", &criteria.join("\n"));
    section(&mut out, "Definition of done", &t.definition_of_done);

    if !d.agents.is_empty() {
        let rows = agent_rows(&d.agents, now, lease, false);
        section(&mut out, "Agents", &table(&["SESSION", "STATUS", "DONE", "MODEL", "HOST", "SEEN", "NOTE"], &rows));
    }
    let evidence: Vec<String> = d
        .evidence
        .iter()
        .map(|e| {
            let result = match e.passed {
                Some(true) => "passed",
                Some(false) => "FAILED",
                None => "-",
            };
            let how = if e.verified { "ran by tms" } else { "reported" };
            let cmd = e.command.as_deref().map(|c| format!(" · `{c}`")).unwrap_or_default();
            format!("#{} {} · {} · {result} ({how}){cmd} · {}", e.id, e.kind.as_str(), e.title, e.session)
        })
        .collect();
    section(&mut out, "Evidence", &evidence.join("\n"));
    let notes: Vec<String> = d
        .notes
        .iter()
        .map(|n| format!("{} · {} · {}: {}", stamp(n.at), n.kind.as_str(), n.author, n.body.replace('\n', " ")))
        .collect();
    section(&mut out, "Notes and decisions", &notes.join("\n"));
    let logs: Vec<String> = d
        .logs
        .iter()
        .rev()
        .take(10)
        .rev()
        .map(|l| format!("{} · {} · {}: {}", stamp(l.at), l.level.as_str(), l.session, l.message.replace('\n', " ")))
        .collect();
    section(&mut out, "Latest log lines", &logs.join("\n"));
    let events: Vec<String> = d
        .events
        .iter()
        .rev()
        .take(10)
        .rev()
        .map(|e| format!("{} · {} · {} {}", stamp(e.at), e.actor, e.kind, e.detail.replace('\n', " ")))
        .collect();
    section(
        &mut out,
        &format!("Latest activity (all {} events: tms audit {})", d.events.len(), t.key()),
        &events.join("\n"),
    );
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn ages_are_rounded_down_to_one_unit() {
        let now = Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();
        let back = |secs: i64| ago(now, now - Duration::seconds(secs));
        assert_eq!(back(0), "just now");
        assert_eq!(back(59), "just now");
        assert_eq!(back(60), "1m ago");
        assert_eq!(back(3599), "59m ago");
        assert_eq!(back(3600), "1h ago");
        assert_eq!(back(86_399), "23h ago");
        assert_eq!(back(86_400 * 3), "3d ago");
        assert_eq!(back(-30), "just now", "a clock that runs ahead is not an error");
        assert_eq!(stamp(now), "2026-03-01 12:00");
    }

    #[test]
    fn tables_align_on_display_width() {
        let rows = vec![
            vec!["T-1".to_string(), "größe".to_string(), "x".to_string()],
            vec!["T-10".to_string(), "日本".to_string(), String::new()],
        ];
        let text = table(&["ID", "NAME", "LAST"], &rows);
        assert_eq!(text, "ID    NAME   LAST\nT-1   größe  x\nT-10  日本");
        // A row with more cells than the header keeps its extra cells.
        assert_eq!(table(&["A"], &[vec!["1".to_string(), "2".to_string()]]), "A\n1  2");
    }
}
