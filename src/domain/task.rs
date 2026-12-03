//! Tasks, their Kanban stage and the rules for moving between stages.

use chrono::{DateTime, Utc};
use serde::Serialize;

use super::agent::AgentStack;
use crate::error::{Error, Result};

/// Numeric task id. Shown to people as `T-<n>`.
pub type TaskId = i64;

/// Formats an id the way people and agents refer to it: `T-42`.
pub fn format_id(id: TaskId) -> String {
    format!("T-{id}")
}

/// Parses `T-42`, `t-42` or `42`.
pub fn parse_id(s: &str) -> Result<TaskId> {
    let t = s.trim();
    let digits = t.strip_prefix("T-").or_else(|| t.strip_prefix("t-")).unwrap_or(t);
    match digits.parse::<TaskId>() {
        Ok(n) if n > 0 && digits.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
        _ => Err(Error::Invalid(format!("'{s}' is not a task id (expected something like T-42)"))),
    }
}

str_enum! {
    /// What kind of change a task is. Decides the branch prefix.
    pub enum TaskType("task type") {
        Feature => "feature" | "feat",
        Fix => "fix" | "bug" | "bugfix",
        Hotfix => "hotfix",
        Refactor => "refactor",
        Chore => "chore",
        Docs => "docs" | "doc",
        Test => "test" | "tests",
        Perf => "perf" | "performance",
    }
}

impl TaskType {
    /// Prefix used in branch names, e.g. `feat` in `feat/t-42-coupon-codes`.
    pub fn branch_prefix(self) -> &'static str {
        match self {
            TaskType::Feature => "feat",
            other => other.as_str(),
        }
    }
}

str_enum! {
    /// Which part of the product a task touches.
    pub enum Stack("stack") {
        Backend => "backend" | "be",
        Frontend => "frontend" | "fe",
        FullStack => "full-stack" | "fullstack" | "full" | "fs",
    }
}

impl Stack {
    /// Agent stacks that may work on a task of this stack.
    pub fn agent_stacks(self) -> &'static [AgentStack] {
        match self {
            Stack::Backend => &[AgentStack::Be],
            Stack::Frontend => &[AgentStack::Fe],
            Stack::FullStack => &[AgentStack::Be, AgentStack::Fe],
        }
    }

    /// Whether an agent of the given stack may claim a task of this stack.
    pub fn allows(self, agent: AgentStack) -> bool {
        self.agent_stacks().contains(&agent)
    }

    /// Short label for tight spaces.
    pub fn short(self) -> &'static str {
        match self {
            Stack::Backend => "be",
            Stack::Frontend => "fe",
            Stack::FullStack => "full",
        }
    }
}

str_enum! {
    /// How urgent a task is. Agents pick the most urgent ready task first.
    pub enum Priority("priority") {
        Low => "low",
        Normal => "normal" | "medium",
        High => "high",
        Urgent => "urgent",
    }
}

impl Priority {
    /// Sort weight; higher means more urgent.
    pub fn weight(self) -> i64 {
        match self {
            Priority::Low => 0,
            Priority::Normal => 1,
            Priority::High => 2,
            Priority::Urgent => 3,
        }
    }

    pub fn from_weight(w: i64) -> Priority {
        match w {
            i64::MIN..=0 => Priority::Low,
            1 => Priority::Normal,
            2 => Priority::High,
            _ => Priority::Urgent,
        }
    }
}

str_enum! {
    /// Kanban stage. `Blocked` is a flag on the task and `Paused` is derived
    /// from its agents, so neither is a stage.
    pub enum Stage("stage") {
        Backlog => "backlog",
        Ready => "ready",
        InProgress => "in-progress" | "in_progress" | "inprogress" | "progress" | "doing",
        Review => "review",
        Done => "done",
    }
}

impl Stage {
    /// Title shown in column headers.
    pub fn label(self) -> &'static str {
        match self {
            Stage::Backlog => "Backlog",
            Stage::Ready => "Ready",
            Stage::InProgress => "In progress",
            Stage::Review => "Review",
            Stage::Done => "Done",
        }
    }

    pub fn index(self) -> usize {
        Stage::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn next(self) -> Option<Stage> {
        Stage::ALL.get(self.index() + 1).copied()
    }

    pub fn prev(self) -> Option<Stage> {
        self.index().checked_sub(1).map(|i| Stage::ALL[i])
    }

    /// Checks a direct move made by a person (not approve / request changes).
    ///
    /// `live_agents` is how many agents currently hold a claim on the task.
    pub fn check_human_move(self, to: Stage, live_agents: usize) -> Result<()> {
        if self == to {
            return Err(Error::NotAllowed(format!("task is already in {}", to.label())));
        }
        if to == Stage::Done {
            return Err(Error::not_allowed(
                "a task reaches Done only by approval: use `tms approve` (or `a` in the TUI)",
            ));
        }
        if self == Stage::Review {
            return Err(Error::not_allowed(
                "a task in Review is decided by review: use `tms approve` or `tms reject` (`a` / `r` in the TUI)",
            ));
        }
        if self == Stage::Done {
            return Err(Error::not_allowed("an approved task cannot be reopened; create a follow-up task instead"));
        }
        if live_agents > 0 && matches!(to, Stage::Backlog | Stage::Ready) {
            return Err(Error::NotAllowed(format!(
                "{live_agents} agent(s) still hold this task; stop them before moving it to {}",
                to.label()
            )));
        }
        Ok(())
    }
}

/// A unit of work.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Task {
    pub id: TaskId,
    pub project_id: i64,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: TaskType,
    pub stage: Stage,
    pub priority: Priority,
    pub stack: Stack,
    /// 0..=100.
    pub progress: u8,
    pub blocked: bool,
    pub blocked_reason: Option<String>,
    /// Preferred AI model, if any.
    pub model: Option<String>,
    /// External link (issue tracker, design, …).
    pub link: Option<String>,
    /// Git branch shared by every repository and agent of the task.
    pub branch: String,
    /// Set once the first agent starts; the branch can no longer be renamed.
    pub branch_locked: bool,
    /// Session host chosen when agents were last started.
    pub host: Option<String>,
    /// Agent runner chosen when agents were last started.
    pub runner: Option<String>,
    pub description: String,
    pub goal: String,
    pub constraints: String,
    pub definition_of_done: String,
    /// The task this one follows up on, if any.
    pub parent_id: Option<TaskId>,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Task {
    /// `T-<id>`.
    pub fn key(&self) -> String {
        format_id(self.id)
    }

    /// Whether agents may claim the task right now.
    pub fn check_claimable(&self) -> Result<()> {
        if self.archived {
            return Err(Error::NotAllowed(format!("{} is archived", self.key())));
        }
        if self.blocked {
            let why = self.blocked_reason.as_deref().unwrap_or("no reason given");
            return Err(Error::NotAllowed(format!("{} is blocked: {why}", self.key())));
        }
        match self.stage {
            Stage::Ready | Stage::InProgress => Ok(()),
            other => Err(Error::NotAllowed(format!(
                "{} is in {}; agents can only claim tasks in Ready or In progress",
                self.key(),
                other.label()
            ))),
        }
    }
}

/// Validates a progress percentage.
pub fn check_progress(pct: i64) -> Result<u8> {
    if (0..=100).contains(&pct) {
        Ok(pct as u8)
    } else {
        Err(Error::Invalid(format!("progress must be between 0 and 100, got {pct}")))
    }
}

/// Validates a task or project title.
pub fn check_title(title: &str) -> Result<String> {
    let t = title.trim();
    if t.is_empty() {
        return Err(Error::invalid("title must not be empty"));
    }
    if t.chars().count() > 200 {
        return Err(Error::invalid("title must be at most 200 characters"));
    }
    if t.contains('\n') {
        return Err(Error::invalid("title must be a single line"));
    }
    Ok(t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        assert_eq!(format_id(42), "T-42");
        assert_eq!(parse_id("T-42").unwrap(), 42);
        assert_eq!(parse_id("t-7").unwrap(), 7);
        assert_eq!(parse_id(" 3 ").unwrap(), 3);
        for bad in ["", "T-", "T-0", "x", "-4", "T--4", "T-+4", "4.2"] {
            assert!(parse_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn enums_parse_aliases_and_display() {
        assert_eq!("feat".parse::<TaskType>().unwrap(), TaskType::Feature);
        assert_eq!("BUG".parse::<TaskType>().unwrap(), TaskType::Fix);
        assert_eq!(TaskType::Feature.branch_prefix(), "feat");
        assert_eq!(TaskType::Hotfix.branch_prefix(), "hotfix");
        assert_eq!("fullstack".parse::<Stack>().unwrap(), Stack::FullStack);
        assert_eq!(Stack::FullStack.to_string(), "full-stack");
        assert_eq!("doing".parse::<Stage>().unwrap(), Stage::InProgress);
        let err = "nope".parse::<Stage>().unwrap_err().to_string();
        assert!(err.contains("unknown stage 'nope'") && err.contains("backlog"), "{err}");
        assert_eq!(TaskType::ALL.len(), 8);
    }

    #[test]
    fn enums_serde_as_strings() {
        assert_eq!(serde_json::to_string(&Stage::InProgress).unwrap(), "\"in-progress\"");
        let s: Stack = serde_json::from_str("\"be\"").unwrap();
        assert_eq!(s, Stack::Backend);
        assert!(serde_json::from_str::<Stack>("\"zz\"").is_err());
    }

    #[test]
    fn stack_decides_which_agents_fit() {
        assert!(Stack::Backend.allows(AgentStack::Be));
        assert!(!Stack::Backend.allows(AgentStack::Fe));
        assert!(Stack::Frontend.allows(AgentStack::Fe));
        assert!(!Stack::Frontend.allows(AgentStack::Be));
        assert_eq!(Stack::FullStack.agent_stacks().len(), 2);
        assert_eq!(Stack::Backend.short(), "be");
        assert_eq!(Stack::Frontend.short(), "fe");
        assert_eq!(Stack::FullStack.short(), "full");
    }

    #[test]
    fn priority_weights_round_trip() {
        for p in Priority::ALL {
            assert_eq!(Priority::from_weight(p.weight()), *p);
        }
        assert_eq!(Priority::from_weight(-5), Priority::Low);
        assert_eq!(Priority::from_weight(99), Priority::Urgent);
    }

    #[test]
    fn stage_order() {
        assert_eq!(Stage::Backlog.prev(), None);
        assert_eq!(Stage::Backlog.next(), Some(Stage::Ready));
        assert_eq!(Stage::Review.next(), Some(Stage::Done));
        assert_eq!(Stage::Done.next(), None);
        assert_eq!(Stage::Done.prev(), Some(Stage::Review));
        assert_eq!(Stage::InProgress.label(), "In progress");
        assert!(Stage::ALL.iter().all(|s| !s.label().is_empty()));
    }

    #[test]
    fn human_moves() {
        assert!(Stage::Backlog.check_human_move(Stage::Ready, 0).is_ok());
        assert!(Stage::Ready.check_human_move(Stage::InProgress, 0).is_ok());
        for to in [Stage::Backlog, Stage::Ready, Stage::InProgress] {
            let err = Stage::Review.check_human_move(to, 0).unwrap_err();
            assert!(err.to_string().contains("tms reject"), "{err}");
        }
        assert!(Stage::InProgress.check_human_move(Stage::Review, 2).is_ok());
        let same = Stage::Ready.check_human_move(Stage::Ready, 0).unwrap_err();
        assert!(same.to_string().contains("already"));
        let done = Stage::Review.check_human_move(Stage::Done, 0).unwrap_err();
        assert_eq!(done.exit_code(), 4);
        assert!(done.to_string().contains("approv"));
        assert!(Stage::Done.check_human_move(Stage::Ready, 0).is_err());
        let held = Stage::InProgress.check_human_move(Stage::Ready, 1).unwrap_err();
        assert!(held.to_string().contains("1 agent(s)"));
    }

    fn task(stage: Stage) -> Task {
        Task {
            id: 1,
            project_id: 1,
            title: "x".into(),
            kind: TaskType::Feature,
            stage,
            priority: Priority::Normal,
            stack: Stack::Backend,
            progress: 0,
            blocked: false,
            blocked_reason: None,
            model: None,
            link: None,
            branch: "feat/t-1-x".into(),
            branch_locked: false,
            host: None,
            runner: None,
            description: String::new(),
            goal: String::new(),
            constraints: String::new(),
            definition_of_done: String::new(),
            parent_id: None,
            archived: false,
            created_at: DateTime::UNIX_EPOCH,
            updated_at: DateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn claimable_only_when_ready_or_in_progress() {
        assert!(task(Stage::Ready).check_claimable().is_ok());
        assert!(task(Stage::InProgress).check_claimable().is_ok());
        for s in [Stage::Backlog, Stage::Review, Stage::Done] {
            assert_eq!(task(s).check_claimable().unwrap_err().exit_code(), 4);
        }
        let mut t = task(Stage::Ready);
        t.blocked = true;
        assert!(t.check_claimable().unwrap_err().to_string().contains("no reason given"));
        t.blocked_reason = Some("waiting for API keys".into());
        assert!(t.check_claimable().unwrap_err().to_string().contains("API keys"));
        t.blocked = false;
        t.archived = true;
        assert!(t.check_claimable().unwrap_err().to_string().contains("archived"));
        assert_eq!(t.key(), "T-1");
    }

    #[test]
    fn progress_and_title_validation() {
        assert_eq!(check_progress(0).unwrap(), 0);
        assert_eq!(check_progress(100).unwrap(), 100);
        assert!(check_progress(-1).is_err());
        assert!(check_progress(101).is_err());
        assert_eq!(check_title("  Add coupons ").unwrap(), "Add coupons");
        assert!(check_title("   ").is_err());
        assert!(check_title("a\nb").is_err());
        assert!(check_title(&"x".repeat(201)).is_err());
    }
}
