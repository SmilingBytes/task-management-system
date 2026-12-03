//! Everything that accumulates on a task: acceptance criteria, the audit
//! trail, execution logs, evidence and notes.

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::task::TaskId;

/// One acceptance criterion.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Criterion {
    pub id: i64,
    pub task_id: TaskId,
    /// 1-based position in the list.
    pub position: u32,
    pub text: String,
    pub done: bool,
    pub done_by: Option<String>,
    pub done_at: Option<DateTime<Utc>>,
}

/// One row of the append-only audit trail.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub id: i64,
    pub task_id: Option<TaskId>,
    pub at: DateTime<Utc>,
    /// `human:<user>`, an agent session name, or `system`.
    pub actor: String,
    /// Dotted name such as `task.created` or `agent.claimed`.
    pub kind: String,
    pub detail: String,
}

str_enum! {
    pub enum LogLevel("log level") {
        Info => "info",
        Warn => "warn" | "warning",
        Error => "error",
    }
}

/// One line of an agent's execution log.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogEntry {
    pub id: i64,
    pub task_id: TaskId,
    pub session: String,
    pub at: DateTime<Utc>,
    pub level: LogLevel,
    pub message: String,
}

str_enum! {
    /// What a piece of completion evidence is.
    pub enum EvidenceKind("evidence kind") {
        /// A test run.
        Test => "test",
        /// Any other command whose result proves something (build, lint, …).
        Command => "command" | "cmd",
        /// A file in the repository (screenshot, report, …).
        File => "file",
        /// A URL (pull request, CI run, preview deploy, …).
        Link => "link" | "url",
        /// A written statement.
        Note => "note",
    }
}

/// Proof that work was done or verified.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evidence {
    pub id: i64,
    pub task_id: TaskId,
    pub session: String,
    pub at: DateTime<Utc>,
    pub kind: EvidenceKind,
    pub title: String,
    /// The command that was run, if any.
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    /// Captured output, a path, a URL or free text.
    pub body: String,
    /// `Some(true)` passed, `Some(false)` failed, `None` not a verification.
    pub passed: Option<bool>,
    /// True when tms itself ran the command and recorded the result.
    pub verified: bool,
}

str_enum! {
    pub enum NoteKind("note kind") {
        Note => "note",
        /// A decision an agent or person made, with its reasoning.
        Decision => "decision",
        /// Review feedback sent back with a change request.
        Feedback => "feedback",
    }
}

/// A note, decision or piece of review feedback.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Note {
    pub id: i64,
    pub task_id: TaskId,
    pub at: DateTime<Utc>,
    pub author: String,
    pub kind: NoteKind,
    pub body: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_strings() {
        assert_eq!("warning".parse::<LogLevel>().unwrap(), LogLevel::Warn);
        assert_eq!("url".parse::<EvidenceKind>().unwrap(), EvidenceKind::Link);
        assert_eq!("cmd".parse::<EvidenceKind>().unwrap(), EvidenceKind::Command);
        assert_eq!(NoteKind::Feedback.as_str(), "feedback");
        assert!("x".parse::<NoteKind>().is_err());
    }
}
