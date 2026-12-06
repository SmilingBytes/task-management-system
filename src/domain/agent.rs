//! Agent sessions: who is working on a task, and in what state.

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use super::naming::{check_role, short_name};
use super::task::{Stack, TaskId};
use crate::error::{Error, Result};

/// Responses this soon after submitting are the agent's closing reply, not new work.
const AFTER_SUBMIT_GRACE_SECS: i64 = 90;
/// A submitted agent quiet this long counts as submitted again.
const QUIET_SECS: i64 = 300;

str_enum! {
    /// Which repository an agent works in. Forms the session-name suffix.
    pub enum AgentStack("agent stack") {
        Be => "be" | "backend",
        Fe => "fe" | "frontend",
    }
}

str_enum! {
    /// Stored state of an agent session.
    pub enum SessionState("session state") {
        /// Launched by banai; the agent has not checked in yet.
        Starting => "starting",
        /// The agent holds the claim and is working.
        Active => "active",
        /// The agent finished its part and handed over for review.
        Submitted => "submitted",
        /// The agent gave the task back.
        Released => "released",
        /// Stopped by a person, exited, or sent back with change requests.
        Stopped => "stopped",
    }
}

impl SessionState {
    /// Whether the session currently holds a claim on its task.
    pub fn holds_claim(self) -> bool {
        matches!(self, SessionState::Starting | SessionState::Active)
    }

    /// Whether the session still counts towards the task (claimed or submitted).
    pub fn is_engaged(self) -> bool {
        self.holds_claim() || self == SessionState::Submitted
    }

    /// Whether a person can resume the session.
    pub fn is_resumable(self) -> bool {
        matches!(self, SessionState::Released | SessionState::Stopped)
    }
}

str_enum! {
    /// What a person sees: the stored state plus heartbeat freshness.
    pub enum AgentStatus("agent status") {
        Starting => "starting",
        Working => "working",
        /// Holds the claim but has not sent a heartbeat within the lease.
        Stale => "stale",
        Submitted => "submitted",
        Released => "released",
        Stopped => "stopped",
    }
}

/// One agent's engagement with one task.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Session {
    pub id: i64,
    pub task_id: TaskId,
    /// `<role>-<kebab branch>-<stack>[-n]`; unique across the database.
    pub name: String,
    pub role: String,
    pub stack: AgentStack,
    pub seq: u32,
    pub model: Option<String>,
    /// Agent program banai started it with; `None` when claimed by hand.
    pub runner: Option<String>,
    /// The runner's own conversation id, used to resume and to read usage.
    pub conversation: Option<String>,
    pub workdir: Option<String>,
    pub state: SessionState,
    pub progress: u8,
    /// Latest one-line status from the agent or the system.
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub heartbeat_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
}

impl Session {
    /// Compact form for cards: `dev·be`, `dev·be·2`, or `dev`, `dev·2` for an
    /// agent of a standalone project, whose name has no stack.
    pub fn short(&self) -> String {
        match short_name(&self.name) {
            short if short != self.name => short,
            _ if self.seq > 1 => format!("{}·{}", self.role, self.seq),
            _ => self.role.clone(),
        }
    }

    /// Whether banai started it in tmux (a hand-claimed agent has no terminal there).
    pub fn launched(&self) -> bool {
        self.runner.is_some()
    }

    /// Last sign of life: the heartbeat, else the claim, else creation.
    pub fn last_seen(&self) -> DateTime<Utc> {
        self.heartbeat_at.or(self.claimed_at).unwrap_or(self.created_at)
    }

    /// Whether the claim has outlived its lease without a heartbeat.
    pub fn is_stale(&self, now: DateTime<Utc>, lease: Duration) -> bool {
        self.state.holds_claim() && now - self.last_seen() > lease
    }

    /// Holds the claim and has been heard from within the lease.
    pub fn is_live(&self, now: DateTime<Utc>, lease: Duration) -> bool {
        self.state.holds_claim() && !self.is_stale(now, lease)
    }

    /// A submitted agent that was asked for more: it answered well after its
    /// submission (its closing reply comes within seconds, so that one does not
    /// count) and recently. It shows as submitted again once it goes quiet.
    // shortcut: activity is the runner's transcript, read only for runners that record usage.
    pub fn is_back_at_work(&self, now: DateTime<Utc>) -> bool {
        match (self.ended_at, self.heartbeat_at) {
            (Some(ended), Some(seen)) => {
                seen - ended > Duration::seconds(AFTER_SUBMIT_GRACE_SECS) && now - seen < Duration::seconds(QUIET_SECS)
            }
            _ => false,
        }
    }

    pub fn status(&self, now: DateTime<Utc>, lease: Duration) -> AgentStatus {
        match self.state {
            SessionState::Starting | SessionState::Active if self.is_stale(now, lease) => AgentStatus::Stale,
            SessionState::Starting => AgentStatus::Starting,
            SessionState::Active => AgentStatus::Working,
            SessionState::Submitted if self.is_back_at_work(now) => AgentStatus::Working,
            SessionState::Submitted => AgentStatus::Submitted,
            SessionState::Released => AgentStatus::Released,
            SessionState::Stopped => AgentStatus::Stopped,
        }
    }

    /// Whether a person can resume this session now.
    pub fn can_resume(&self, now: DateTime<Utc>, lease: Duration) -> bool {
        self.state.is_resumable() || self.is_stale(now, lease)
    }
}

/// A task is paused when it is in progress but nobody is live on it.
pub fn is_paused(sessions: &[Session], now: DateTime<Utc>, lease: Duration) -> bool {
    !sessions.iter().any(|s| s.is_live(now, lease))
}

/// Mean progress of the sessions that still count towards the task.
pub fn combined_progress(sessions: &[Session]) -> Option<u8> {
    let engaged: Vec<u32> = sessions.iter().filter(|s| s.state.is_engaged()).map(|s| u32::from(s.progress)).collect();
    if engaged.is_empty() {
        None
    } else {
        Some((engaged.iter().sum::<u32>() / engaged.len() as u32) as u8)
    }
}

/// One row of the start dialog: which agent to launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentSpec {
    pub role: String,
    pub stack: AgentStack,
    pub model: Option<String>,
    /// Entry of `[runners]`; `None` uses the run's, the task's or the configured default.
    pub runner: Option<String>,
    /// Starting prompt template; `None` uses the run's or the configured default.
    pub prompt: Option<String>,
    /// Text typed for this agent alone, added after its prompt.
    pub extra: Option<String>,
    /// Absolute paths of files listed in this agent's first prompt.
    pub files: Vec<String>,
}

impl AgentSpec {
    /// Parses `role:stack[:model][@runner][#prompt]`, e.g. `dev:be:sonnet@claude#tests-first`.
    pub fn parse(s: &str) -> Result<Self> {
        Self::parse_for(s, Stack::FullStack)
    }

    /// Like [`AgentSpec::parse`] for a task of the given stack: the stack may be
    /// left out (`dev`, `dev::sonnet`) when the task has only one side.
    pub fn parse_for(s: &str, task: Stack) -> Result<Self> {
        let part = |p: &str| Some(p.trim()).filter(|p| !p.is_empty()).map(str::to_string);
        let (s, prompt) = match s.rsplit_once('#') {
            Some((head, p)) => (head, part(p)),
            None => (s, None),
        };
        let (s, runner) = match s.rsplit_once('@') {
            Some((head, r)) => (head, part(r)),
            None => (s, None),
        };
        let mut parts = s.splitn(3, ':');
        let role = parts.next().unwrap_or_default().trim();
        let stack = match (parts.next().map(str::trim).filter(|p| !p.is_empty()), task.agent_stacks()) {
            (Some(st), _) => st.parse()?,
            (None, [only]) => *only,
            (None, _) => {
                return Err(Error::Invalid(format!(
                    "agent '{s}' must look like role:stack[:model][@runner][#prompt], e.g. dev:be:sonnet@claude#tests-first"
                )))
            }
        };
        check_role(role)?;
        let model = parts.next().map(str::trim).filter(|m| !m.is_empty()).map(str::to_string);
        Ok(AgentSpec { role: role.to_string(), stack, model, runner, prompt, extra: None, files: Vec::new() })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn short_names_for_cards() {
        let mut s = session(SessionState::Active, 0);
        assert_eq!(s.short(), "dev·be");
        (s.name, s.seq) = ("dev-feat-t-1-x-2".into(), 2);
        assert_eq!(s.short(), "dev·2", "standalone: no stack");
        (s.name, s.seq) = ("dev-feat-t-1-x".into(), 1);
        assert_eq!(s.short(), "dev");
    }

    pub(crate) fn session(state: SessionState, progress: u8) -> Session {
        Session {
            id: 1,
            task_id: 1,
            name: "dev-feat-t-1-x-be".into(),
            role: "dev".into(),
            stack: AgentStack::Be,
            seq: 1,
            model: None,
            runner: None,
            conversation: None,
            workdir: None,
            state,
            progress,
            note: None,
            created_at: DateTime::UNIX_EPOCH,
            claimed_at: None,
            heartbeat_at: None,
            ended_at: None,
        }
    }

    #[test]
    fn state_predicates() {
        use SessionState::*;
        assert!(Starting.holds_claim() && Active.holds_claim());
        assert!(!Submitted.holds_claim() && !Released.holds_claim() && !Stopped.holds_claim());
        assert!(Submitted.is_engaged() && Active.is_engaged());
        assert!(!Released.is_engaged() && !Stopped.is_engaged());
        assert!(Released.is_resumable() && Stopped.is_resumable());
        assert!(!Active.is_resumable() && !Submitted.is_resumable() && !Starting.is_resumable());
    }

    #[test]
    fn staleness_follows_the_lease() {
        let lease = Duration::seconds(60);
        let t0 = DateTime::UNIX_EPOCH;
        let mut s = session(SessionState::Active, 10);
        assert_eq!(s.last_seen(), t0);
        assert!(s.is_live(t0 + Duration::seconds(60), lease));
        assert!(s.is_stale(t0 + Duration::seconds(61), lease));
        assert_eq!(s.status(t0 + Duration::seconds(61), lease), AgentStatus::Stale);
        assert!(s.can_resume(t0 + Duration::seconds(61), lease));
        assert!(!s.can_resume(t0, lease));

        s.claimed_at = Some(t0 + Duration::seconds(100));
        assert_eq!(s.last_seen(), t0 + Duration::seconds(100));
        s.heartbeat_at = Some(t0 + Duration::seconds(200));
        assert_eq!(s.status(t0 + Duration::seconds(210), lease), AgentStatus::Working);

        s.state = SessionState::Starting;
        assert_eq!(s.status(t0 + Duration::seconds(210), lease), AgentStatus::Starting);
        assert_eq!(s.status(t0 + Duration::seconds(999), lease), AgentStatus::Stale);
        for (state, status) in [
            (SessionState::Submitted, AgentStatus::Submitted),
            (SessionState::Released, AgentStatus::Released),
            (SessionState::Stopped, AgentStatus::Stopped),
        ] {
            s.state = state;
            assert_eq!(s.status(t0 + Duration::seconds(9999), lease), status);
            assert!(!s.is_stale(t0 + Duration::seconds(9999), lease));
        }
        assert!(s.can_resume(t0, lease));
    }

    #[test]
    fn a_submitted_agent_shows_working_while_it_is_busy_again() {
        let lease = Duration::seconds(900);
        let t0 = DateTime::UNIX_EPOCH;
        let at = |s: i64| t0 + Duration::seconds(s);
        let mut s = session(SessionState::Submitted, 100);
        s.ended_at = Some(at(0));
        s.heartbeat_at = Some(at(30));
        assert_eq!(s.status(at(40), lease), AgentStatus::Submitted, "the closing reply is not new work");
        s.heartbeat_at = Some(at(600));
        assert_eq!(s.status(at(650), lease), AgentStatus::Working, "asked for more after submitting");
        assert_eq!(s.status(at(600 + 301), lease), AgentStatus::Submitted, "quiet again");
        s.ended_at = None;
        assert_eq!(s.status(at(650), lease), AgentStatus::Submitted);
    }

    #[test]
    fn paused_when_nobody_is_live() {
        let lease = Duration::seconds(60);
        let t0 = DateTime::UNIX_EPOCH;
        assert!(is_paused(&[], t0, lease));
        let live = session(SessionState::Active, 0);
        assert!(!is_paused(std::slice::from_ref(&live), t0, lease));
        assert!(is_paused(std::slice::from_ref(&live), t0 + Duration::seconds(100), lease));
        assert!(is_paused(&[session(SessionState::Stopped, 0)], t0, lease));
    }

    #[test]
    fn progress_is_the_mean_of_engaged_sessions() {
        assert_eq!(combined_progress(&[]), None);
        assert_eq!(combined_progress(&[session(SessionState::Released, 90)]), None);
        let all = [
            session(SessionState::Active, 40),
            session(SessionState::Submitted, 100),
            session(SessionState::Stopped, 5),
        ];
        assert_eq!(combined_progress(&all), Some(70));
    }

    #[test]
    fn agent_spec_parsing() {
        let a = AgentSpec::parse("dev:be:sonnet").unwrap();
        assert_eq!((a.role.as_str(), a.stack, a.model.as_deref()), ("dev", AgentStack::Be, Some("sonnet")));
        let b = AgentSpec::parse("qa:frontend").unwrap();
        assert_eq!((b.stack, b.model), (AgentStack::Fe, None));
        assert_eq!(AgentSpec::parse("qa:fe:").unwrap().model, None);
        // A model id may itself contain colons.
        assert_eq!(AgentSpec::parse("dev:be:vendor:model").unwrap().model.as_deref(), Some("vendor:model"));
        let p = AgentSpec::parse("dev:be:opus#tests-first").unwrap();
        assert_eq!((p.model.as_deref(), p.prompt.as_deref()), (Some("opus"), Some("tests-first")));
        assert_eq!(AgentSpec::parse("dev:be#bugfix").unwrap().prompt.as_deref(), Some("bugfix"));
        assert_eq!(AgentSpec::parse("dev:be#").unwrap().prompt, None);
        let r = AgentSpec::parse("dev:fe:opus@pi#bugfix").unwrap();
        assert_eq!(
            (r.model.as_deref(), r.runner.as_deref(), r.prompt.as_deref()),
            (Some("opus"), Some("pi"), Some("bugfix"))
        );
        assert_eq!(AgentSpec::parse("dev:be@omp").unwrap().runner.as_deref(), Some("omp"));
        assert_eq!(AgentSpec::parse("dev:be:sonnet").unwrap().runner, None);
        assert!(AgentSpec::parse("dev").is_err());
        assert_eq!(AgentSpec::parse_for("dev", Stack::Backend).unwrap().stack, AgentStack::Be);
        assert_eq!(AgentSpec::parse_for("qa::opus", Stack::Frontend).unwrap().model.as_deref(), Some("opus"));
        assert!(AgentSpec::parse_for("dev", Stack::FullStack).is_err());
        assert!(AgentSpec::parse("Dev:be").is_err());
        assert!(AgentSpec::parse("dev:xx").is_err());
    }
}
