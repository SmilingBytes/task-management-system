//! Everything that accumulates on a task: acceptance criteria, the audit
//! trail, execution logs, evidence and notes.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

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
    /// True when banai itself ran the command and recorded the result.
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

str_enum! {
    /// What a feedback dispatch does with one agent.
    pub enum FeedbackAction("feedback action") {
        /// The agent's own conversation gets the feedback: typed into its
        /// running terminal, or resumed with it when the terminal has ended.
        Resume => "resume",
        /// Ends the agent's terminal and starts it again under the same name
        /// with a fresh conversation.
        Restart => "restart",
        /// Starts a new agent; `agent` is a spec `role:stack[:model][#prompt]`.
        New => "new",
    }
}

str_enum! {
    /// Where a feedback dispatch stands.
    pub enum DispatchStatus("dispatch status") {
        /// Saved; waits to be run by hand (`banai feedback <task> --run`).
        Pending => "pending",
        /// Being delivered right now; a second run is refused.
        Running => "running",
        Done => "done",
        /// Some agents were not reached. Running it again retries only those.
        Failed => "failed",
    }
}

/// One agent a piece of review feedback goes to, and how that went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedbackTarget {
    pub action: FeedbackAction,
    /// Session name, or an agent spec for [`FeedbackAction::New`].
    pub agent: String,
    #[serde(default)]
    pub ok: bool,
    /// What happened on the last attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

impl FeedbackTarget {
    pub fn new(action: FeedbackAction, agent: &str) -> Self {
        FeedbackTarget { action, agent: agent.trim().to_string(), ok: false, outcome: None }
    }
}

/// Review feedback and the agents chosen to act on it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dispatch {
    pub id: i64,
    pub task_id: TaskId,
    /// The feedback note.
    pub note_id: i64,
    pub author: String,
    pub created_at: DateTime<Utc>,
    pub targets: Vec<FeedbackTarget>,
    pub status: DispatchStatus,
    pub finished_at: Option<DateTime<Utc>>,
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
