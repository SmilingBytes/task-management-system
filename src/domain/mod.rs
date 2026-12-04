//! Pure business types and rules. Nothing here touches the disk, the clock,
//! git or a terminal.

#[macro_use]
mod macros;

pub mod agent;
pub mod naming;
pub mod project;
pub mod records;
pub mod task;
pub mod usage;

pub use agent::{AgentSpec, AgentStack, AgentStatus, Session, SessionState};
pub use naming::SessionName;
pub use project::{Project, ProjectStack};
pub use records::{
    Criterion, Dispatch, DispatchStatus, Event, Evidence, EvidenceKind, FeedbackAction, FeedbackTarget, LogEntry,
    LogLevel, Note, NoteKind,
};
pub use task::{Priority, Stack, Stage, Task, TaskId, TaskType};
pub use usage::{Price, TokenCounts, UsageRow, UsageSummary};
