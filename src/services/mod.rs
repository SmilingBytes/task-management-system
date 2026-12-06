//! Use cases. Each public function is one thing a person or an agent can do;
//! it validates, changes state and writes the audit row in one transaction.

pub mod agents;
pub mod brief;
pub mod files;
pub mod launch;
pub mod projects;
pub mod review;
pub mod rewrite;

pub mod tasks;
pub mod template;
pub mod usage;

use chrono::{DateTime, Duration, Utc};

use crate::config::TimeConfig;
use crate::domain::TaskId;
use crate::error::Result;
use crate::infra::store::Store;
use crate::ports::Clock;

/// What every use case needs: the store, the clock and the agent policy.
pub struct Ctx<'a> {
    pub store: &'a Store,
    pub clock: &'a dyn Clock,
    /// How long a claim stays live without a heartbeat.
    pub lease: Duration,
    /// Whether an agent must attach evidence before it can submit.
    pub require_evidence: bool,
    /// How dates and times are shown in what the services write.
    pub time: TimeConfig,
}

impl<'a> Ctx<'a> {
    pub fn new(store: &'a Store, clock: &'a dyn Clock) -> Self {
        Ctx { store, clock, lease: Duration::seconds(900), require_evidence: true, time: TimeConfig::default() }
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Appends one row to the audit trail.
    pub fn audit(&self, task: Option<TaskId>, actor: &str, kind: &str, detail: impl AsRef<str>) -> Result<()> {
        self.store.add_event(task, self.now(), actor, kind, detail.as_ref())
    }
}

/// Actor name for the person at the keyboard: `human:<user>`.
pub fn human_actor() -> String {
    let user = ["BANAI_USER", "USER", "LOGNAME", "USERNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    format!("human:{user}")
}

/// Turns `Some("")` into `None`; used for optional text fields.
pub(crate) fn non_empty(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::domain::{AgentStack, Stack, Stage, Task};
    use crate::ports::ManualClock;
    use crate::services::agents::ClaimRequest;
    use crate::services::projects::ProjectInput;
    use crate::services::tasks::TaskInput;

    pub const ME: &str = "human:me";

    /// An in-memory store and a clock that stands still.
    pub struct World {
        pub store: Store,
        pub clock: ManualClock,
    }

    impl World {
        pub fn new() -> Self {
            World { store: Store::in_memory().unwrap(), clock: ManualClock::fixed() }
        }

        pub fn ctx(&self) -> Ctx<'_> {
            let mut ctx = Ctx::new(&self.store, &self.clock);
            ctx.lease = Duration::seconds(60);
            ctx
        }

        /// Project `shop` with both repository paths set.
        pub fn project(&self) -> i64 {
            let input = ProjectInput {
                name: "shop".into(),
                backend_path: Some("/srv/shop-api".into()),
                frontend_path: Some("/srv/shop-web".into()),
                ..Default::default()
            };
            projects::create(&self.ctx(), ME, input).unwrap().id
        }

        pub fn task(&self, title: &str, stack: Stack, stage: Stage) -> Task {
            if self.store.find_project("shop").is_err() {
                self.project();
            }
            let input = TaskInput { project: "shop".into(), title: title.into(), stack, ..Default::default() };
            let t = tasks::create(&self.ctx(), ME, input).unwrap();
            if stage == Stage::Backlog {
                t
            } else {
                tasks::move_to(&self.ctx(), ME, t.id, stage).unwrap()
            }
        }

        pub fn claim(&self, task: TaskId, stack: AgentStack) -> String {
            let req = ClaimRequest { role: "dev".into(), stack: Some(stack), ..Default::default() };
            agents::claim(&self.ctx(), task, req).unwrap().name
        }

        pub fn kinds(&self, task: TaskId) -> Vec<String> {
            self.store.events(task).unwrap().into_iter().map(|e| e.kind).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_actor_has_the_prefix() {
        assert!(human_actor().starts_with("human:"));
        assert!(human_actor().len() > "human:".len());
    }

    #[test]
    fn non_empty_trims_and_drops_blanks() {
        assert_eq!(non_empty(Some("  x ".into())), Some("x".into()));
        assert_eq!(non_empty(Some("   ".into())), None);
        assert_eq!(non_empty(None), None);
    }
}
