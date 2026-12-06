//! Token usage and cost per task.

use std::collections::BTreeMap;
use std::path::Path;

use super::Ctx;
use crate::config::Config;
use crate::domain::{Price, SessionState, TaskId, TokenCounts, UsageSummary};
use crate::error::{Error, Result};
use crate::infra::transcript;

/// Pulls usage from the runners' own records into the database for every
/// session of the task. Safe to repeat: rows are keyed by message id.
/// Returns how many model responses were read.
pub fn collect(ctx: &Ctx, cfg: &Config, home: Option<&str>, id: TaskId) -> Result<usize> {
    let mut read = 0;
    for session in ctx.store.sessions_for(id)? {
        let (Some(runner), Some(conversation)) = (&session.runner, &session.conversation) else { continue };
        let Some(rc) = cfg.runners.get(runner) else { continue };
        if rc.usage.as_deref() != Some("claude-transcript") {
            continue;
        }
        let root = transcript::expand_home(rc.transcripts.as_deref().unwrap_or("~/.claude/projects"), home);
        read += import_transcript(ctx, &root, id, &session.name, conversation)?;
    }
    Ok(read)
}

/// An agent's conversation, read straight from the runner's transcript:
/// nothing is started, written or created. The reader it comes with reads
/// on from where it stopped, for watching it live.
pub fn watch(
    ctx: &Ctx,
    cfg: &Config,
    home: Option<&str>,
    name: &str,
) -> Result<(transcript::Follow, Vec<transcript::Entry>)> {
    let session = ctx.store.session(name)?;
    let conversation = session
        .conversation
        .as_deref()
        .ok_or_else(|| Error::NotAllowed(format!("'{name}' has no saved conversation to watch")))?;
    let rc = session.runner.as_deref().and_then(|r| cfg.runners.get(r));
    let Some(rc) = rc.filter(|rc| rc.usage.as_deref() == Some("claude-transcript")) else {
        return Err(Error::NotAllowed(format!("banai cannot read the transcripts of '{name}'s runner")));
    };
    let root = transcript::expand_home(rc.transcripts.as_deref().unwrap_or("~/.claude/projects"), home);
    let missing = || Error::NotFound(format!("no transcript of '{name}' under {}", root.display()));
    let mut follow = transcript::Follow::new(transcript::conversation_file(&root, conversation).ok_or_else(missing)?);
    let mut entries = Vec::new();
    follow.update(&mut entries)?;
    if entries.is_empty() {
        return Err(missing());
    }
    Ok((follow, entries))
}

fn import_transcript(ctx: &Ctx, root: &Path, id: TaskId, session: &str, conversation: &str) -> Result<usize> {
    let records = transcript::read(root, conversation)?;
    if records.is_empty() {
        return Ok(0);
    }
    ctx.store.tx(|s| {
        for r in &records {
            s.upsert_usage(id, session, &r.model, &r.message_id, &r.tokens, r.at.unwrap_or_else(|| ctx.now()))?;
        }
        // A submitted agent cannot report any more, so its transcript is how we see it working again.
        let latest = records.iter().filter_map(|r| r.at).max();
        if let (Some(mut sess), Some(at)) = (s.find_session(session)?, latest) {
            if sess.state == SessionState::Submitted && sess.heartbeat_at.is_none_or(|h| at > h) {
                sess.heartbeat_at = Some(at);
                s.update_session(&sess)?;
            }
        }
        Ok(records.len())
    })
}

/// Tokens and estimated cost of one task, per agent session and model.
pub fn summary(ctx: &Ctx, pricing: &BTreeMap<String, Price>, id: TaskId) -> Result<UsageSummary> {
    ctx.store.task(id)?;
    let rows =
        |all: Vec<(TaskId, String, String, TokenCounts)>| all.into_iter().map(|(_, s, m, t)| (s, m, t)).collect();
    let summary = UsageSummary::build(rows(ctx.store.usage_totals(Some(id), None)?), pricing);
    Ok(summary.with_context(rows(ctx.store.usage_latest(Some(id))?), pricing))
}

/// Tokens and estimated cost of every task together, of responses at or
/// after `since` (all of them when `None`).
pub fn total_since(
    ctx: &Ctx,
    pricing: &BTreeMap<String, Price>,
    since: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<UsageSummary> {
    let rows = ctx.store.usage_totals(None, since)?.into_iter().map(|(_, s, m, t)| (s, m, t)).collect();
    Ok(UsageSummary::build(rows, pricing))
}

/// Tokens and estimated cost of every task that has usage.
pub fn by_task(ctx: &Ctx, pricing: &BTreeMap<String, Price>) -> Result<BTreeMap<TaskId, UsageSummary>> {
    let mut grouped: BTreeMap<TaskId, Vec<(String, String, TokenCounts)>> = BTreeMap::new();
    for (task, session, model, tokens) in ctx.store.usage_totals(None, None)? {
        grouped.entry(task).or_default().push((session, model, tokens));
    }
    let mut latest: BTreeMap<TaskId, Vec<(String, String, TokenCounts)>> = BTreeMap::new();
    for (task, session, model, tokens) in ctx.store.usage_latest(None)? {
        latest.entry(task).or_default().push((session, model, tokens));
    }
    Ok(grouped
        .into_iter()
        .map(|(id, totals)| {
            let summary = UsageSummary::build(totals, pricing);
            (id, summary.with_context(latest.remove(&id).unwrap_or_default(), pricing))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentStack, Stack, Stage};
    use crate::infra::transcript::tests::line;
    use crate::services::agents::{self, ClaimRequest, LaunchInfo};
    use crate::services::testing::{World, ME};

    fn launch(w: &World, id: TaskId, stack: AgentStack, runner: &str, conversation: &str) -> String {
        let req = ClaimRequest { role: "dev".into(), stack: Some(stack), ..Default::default() };
        let info = LaunchInfo { runner: Some(runner.into()), conversation: Some(conversation.into()), workdir: None };
        agents::register_launch(&w.ctx(), ME, id, req, info).unwrap().name
    }

    #[test]
    fn transcript_activity_after_submitting_counts_as_seen() {
        let w = World::new();
        let cfg = Config::defaults();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = launch(&w, t.id, AgentStack::Be, "claude", "conv-be");
        let ended = chrono::DateTime::parse_from_rfc3339("2026-12-02T19:00:00Z").unwrap().to_utc();
        let mut s = w.ctx().store.find_session(&name).unwrap().unwrap();
        (s.state, s.ended_at, s.heartbeat_at) = (SessionState::Submitted, Some(ended), Some(ended));
        w.ctx().store.update_session(&s).unwrap();

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/projects/-srv-shop-api");
        std::fs::create_dir_all(&dir).unwrap();
        // `line` stamps its record 2026-12-02T19:15:38.983Z, a quarter hour after submitting.
        std::fs::write(dir.join("conv-be.jsonl"), line("m1", "claude-opus-5-5", 10, 10, 0, 0, 0)).unwrap();
        collect(&w.ctx(), &cfg, home.path().to_str(), t.id).unwrap();
        let seen = w.ctx().store.find_session(&name).unwrap().unwrap().heartbeat_at.unwrap();
        assert_eq!(seen.to_rfc3339(), "2026-12-02T19:15:38.983+00:00");
    }

    #[test]
    fn collects_from_transcripts_and_prices_cached_tokens() {
        let w = World::new();
        let cfg = Config::defaults();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        let be = launch(&w, t.id, AgentStack::Be, "claude", "conv-be");
        let fe = launch(&w, t.id, AgentStack::Fe, "claude", "conv-fe");

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/projects/-srv-shop-api");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("conv-be.jsonl"),
            [
                line("m1", "claude-opus-5-5", 1_000_000, 100_000, 0, 1_000_000, 10_000_000),
                line("m2", "claude-opus-5-5", 0, 100_000, 0, 0, 0),
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::write(dir.join("conv-fe.jsonl"), line("m3", "some-local-model", 500, 500, 0, 0, 0)).unwrap();

        let home_str = home.path().to_str();
        assert_eq!(collect(&w.ctx(), &cfg, home_str, t.id).unwrap(), 3);
        // Collecting again reads the same lines but does not double count.
        assert_eq!(collect(&w.ctx(), &cfg, home_str, t.id).unwrap(), 3);

        let s = summary(&w.ctx(), &cfg.pricing, t.id).unwrap();
        assert_eq!(s.rows.len(), 2);
        assert_eq!((s.rows[0].session.as_str(), s.rows[0].model.as_str()), (be.as_str(), "claude-opus-5-5"));
        assert_eq!(s.rows[0].tokens.cache_read, 10_000_000);
        // 1M input x $4 + 0.2M output x $20 + 1M 1h cache write x $8 + 10M cache read x $0.20
        let expected = 4.0 + 4.0 + 8.0 + 2.0;
        assert!((s.rows[0].cost.unwrap() - expected).abs() < 1e-9, "{:?}", s.rows[0].cost);
        assert_eq!((s.rows[1].session.as_str(), s.rows[1].cost), (fe.as_str(), None));
        assert_eq!(s.unpriced, vec!["some-local-model".to_string()]);
        assert!((s.cost.unwrap() - expected).abs() < 1e-9);
        assert_eq!(s.tokens.total(), 12_200_000 + 1_000);

        let all = by_task(&w.ctx(), &cfg.pricing).unwrap();
        assert_eq!(all.keys().copied().collect::<Vec<_>>(), vec![t.id]);
        assert_eq!(all[&t.id], s);
    }

    #[test]
    fn sessions_without_a_collector_are_skipped() {
        let w = World::new();
        let mut cfg = Config::defaults();
        cfg.runners.get_mut("claude").unwrap().usage = None;
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        launch(&w, t.id, AgentStack::Be, "claude", "conv");
        launch(&w, t.id, AgentStack::Fe, "unknown-runner", "conv2");
        w.claim(t.id, AgentStack::Be); // claimed by hand: no runner at all
        assert_eq!(collect(&w.ctx(), &cfg, None, t.id).unwrap(), 0);
        let s = summary(&w.ctx(), &cfg.pricing, t.id).unwrap();
        assert!(s.rows.is_empty() && s.cost.is_none() && s.is_complete());
        assert_eq!(summary(&w.ctx(), &cfg.pricing, 99).unwrap_err().exit_code(), 3);
        assert!(by_task(&w.ctx(), &cfg.pricing).unwrap().is_empty());
    }

    #[test]
    fn reported_usage_is_summarised_the_same_way() {
        let w = World::new();
        let cfg = Config::defaults();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        let name = w.claim(t.id, AgentStack::Be);
        let tokens = TokenCounts { input: 1_000_000, ..Default::default() };
        agents::report_usage(&w.ctx(), &name, "claude-sonnet-5-5", tokens, None).unwrap();
        let s = summary(&w.ctx(), &cfg.pricing, t.id).unwrap();
        assert!((s.cost.unwrap() - 2.0).abs() < 1e-9);
    }
}
