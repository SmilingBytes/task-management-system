//! The brief: everything an agent needs to know about a task, as Markdown.

use std::fmt::Write as _;

use super::tasks::{detail, TaskDetail};
use super::Ctx;
use crate::domain::{AgentStack, NoteKind, SessionName, TaskId};
use crate::error::Result;

fn section(out: &mut String, title: &str, body: &str) {
    if !body.trim().is_empty() {
        let _ = write!(out, "\n## {title}\n\n{}\n", body.trim());
    }
}

/// Renders the brief for a task. With `session`, it is addressed to that
/// agent and names its repository.
pub fn render(ctx: &Ctx, id: TaskId, session: Option<&str>) -> Result<String> {
    let d = detail(ctx, id)?;
    Ok(render_detail(ctx, &d, session))
}

fn render_detail(ctx: &Ctx, d: &TaskDetail, session: Option<&str>) -> String {
    let t = &d.task;
    let key = t.key();
    let mut out = format!("# {key}: {}\n\n", t.title);
    let me = session.and_then(|s| SessionName::parse(s, &t.branch).ok());

    let _ = writeln!(out, "- Project: {}", d.project.name);
    let _ = writeln!(out, "- Type: {} · Stack: {} · Priority: {}", t.kind, t.stack, t.priority);
    let _ = writeln!(out, "- Stage: {}{}", t.stage.label(), if t.blocked { " (BLOCKED)" } else { "" });
    let _ = writeln!(out, "- Branch: `{}` (base `{}`)", t.branch, d.project.base_branch);
    if let Some(link) = &t.link {
        let _ = writeln!(out, "- Link: {link}");
    }
    if let Some(name) = session {
        let _ = writeln!(out, "- You are: `{name}`");
    }
    for stack in [AgentStack::Be, AgentStack::Fe] {
        if let Ok(repo) = d.project.repo_for(stack) {
            let mine = if me.as_ref().is_some_and(|m| m.stack.is_none_or(|s| s == stack)) {
                " ← your repository"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "- {} repository: `{repo}`{mine}",
                if stack == AgentStack::Be { "Backend" } else { "Frontend" }
            );
        }
    }
    for (k, v) in &d.project.metadata {
        let _ = writeln!(out, "- {k}: {v}");
    }
    if let Some(reason) = t.blocked_reason.as_deref().filter(|_| t.blocked) {
        let _ = writeln!(out, "- Blocked because: {reason}");
    }

    section(&mut out, "Goal", &t.goal);
    section(&mut out, "Description", &t.description);
    section(&mut out, "Constraints", &t.constraints);
    if !d.criteria.is_empty() {
        out.push_str("\n## Acceptance criteria\n\n");
        for c in &d.criteria {
            let _ = writeln!(out, "{}. [{}] {}", c.position, if c.done { "x" } else { " " }, c.text);
        }
    }
    section(&mut out, "Definition of done", &t.definition_of_done);

    let feedback: Vec<_> = d.notes.iter().filter(|n| n.kind == NoteKind::Feedback).collect();
    if !feedback.is_empty() {
        out.push_str("\n## Review feedback to address\n\n");
        for n in feedback {
            let _ = writeln!(out, "- {} ({}): {}", ctx.time.stamp(n.at), n.author, n.body.replace('\n', "\n  "));
        }
    }
    let decisions: Vec<_> = d.notes.iter().filter(|n| n.kind == NoteKind::Decision).collect();
    if !decisions.is_empty() {
        out.push_str("\n## Decisions so far\n\n");
        for n in decisions {
            let _ = writeln!(out, "- {}: {}", n.author, n.body.replace('\n', "\n  "));
        }
    }
    let human_notes: Vec<_> =
        d.notes.iter().filter(|n| n.kind == NoteKind::Note && n.author.starts_with("human:")).collect();
    if !human_notes.is_empty() {
        out.push_str("\n## Notes from people\n\n");
        for n in human_notes {
            let _ = writeln!(out, "- {}: {}", n.author, n.body.replace('\n', "\n  "));
        }
    }
    let others: Vec<_> = d.agents.iter().filter(|a| Some(a.name.as_str()) != session && a.state.is_engaged()).collect();
    if !others.is_empty() {
        out.push_str("\n## Other agents on this task\n\n");
        let now = ctx.now();
        for a in others {
            let note = a.note.as_deref().map(|n| format!(" — {n}")).unwrap_or_default();
            let _ = writeln!(out, "- `{}`: {}, {}%{note}", a.name, a.status(now, ctx.lease), a.progress);
        }
    }

    let who = session.map(|s| format!(" --as '{s}'")).unwrap_or_else(|| " --as <session>".to_string());
    let _ = write!(
        out,
        "\n## How to work on this task\n\n\
         Report through the `banai` command line. `BANAI_AGENT` and `BANAI_TASK` are set in your\n\
         environment when banai started you, so `--as` can be left out there.\n\n\
         1. Claim: `banai agent claim {key}{who}`\n\
         2. Work only on branch `{branch}` in your repository. Commit there; do not push or merge.\n\
         3. Report as you go:\n   \
            - `banai agent progress <0-100> -m \"what is done\"`\n   \
            - `banai agent log \"what you just did\"`\n   \
            - `banai agent decide \"what you chose and why\"`\n   \
            - `banai agent criterion <n>` when an acceptance criterion is met\n\
         4. Prove it: `banai agent evidence --kind test --title \"unit tests\" --run \"<command>\"`\n   \
            runs the command and records its real output and exit status.\n\
         5. Hand over: `banai agent submit -m \"summary of the change\"`. A person reviews and merges.\n\n\
         If you cannot continue, run `banai agent release -m \"why\"`. Exit status 5 from any\n\
         command means you no longer hold the task: stop and claim again.\n",
        branch = t.branch
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Stack, Stage};
    use crate::services::projects::{self, ProjectPatch};
    use crate::services::testing::{World, ME};
    use crate::services::{agents, tasks};

    #[test]
    fn brief_contains_what_the_agent_needs() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::FullStack, Stage::Ready);
        tasks::edit(
            &w.ctx(),
            ME,
            t.id,
            tasks::TaskPatch {
                goal: Some("Customers can redeem coupons".into()),
                constraints: Some("No schema changes".into()),
                definition_of_done: Some("Tests green".into()),
                link: Some("https://tracker/SHOP-1".into()),
                ..Default::default()
            },
        )
        .unwrap();
        tasks::add_criterion(&w.ctx(), ME, t.id, "valid code applies").unwrap();
        tasks::add_criterion(&w.ctx(), ME, t.id, "expired code is refused").unwrap();
        tasks::check_criterion(&w.ctx(), ME, t.id, 1, true).unwrap();
        tasks::add_note(&w.ctx(), ME, t.id, NoteKind::Note, "Ask Sam about tax").unwrap();
        projects::edit(
            &w.ctx(),
            ME,
            "shop",
            ProjectPatch { set_meta: vec![("team".into(), "payments".into())], ..Default::default() },
        )
        .unwrap();
        let be = w.claim(t.id, AgentStack::Be);
        let fe = w.claim(t.id, AgentStack::Fe);
        agents::decide(&w.ctx(), &be, "Use a join table").unwrap();
        agents::progress(&w.ctx(), &be, 40, Some("endpoints")).unwrap();

        let brief = render(&w.ctx(), t.id, Some(&fe)).unwrap();
        for part in [
            "# T-1: Coupon codes",
            "- Project: shop",
            "- Type: feature · Stack: full-stack · Priority: normal",
            "- Branch: `feat/t-1-coupon-codes` (base `main`)",
            "- Link: https://tracker/SHOP-1",
            "- You are: `dev-feat-t-1-coupon-codes-fe`",
            "- Backend repository: `/srv/shop-api`\n",
            "- Frontend repository: `/srv/shop-web` ← your repository",
            "- team: payments",
            "## Goal\n\nCustomers can redeem coupons",
            "## Constraints\n\nNo schema changes",
            "1. [x] valid code applies",
            "2. [ ] expired code is refused",
            "## Definition of done\n\nTests green",
            "## Decisions so far\n\n- dev-feat-t-1-coupon-codes-be: Use a join table",
            "## Notes from people\n\n- human:me: Ask Sam about tax",
            "## Other agents on this task\n\n- `dev-feat-t-1-coupon-codes-be`: working, 40% — endpoints",
            "banai agent claim T-1 --as 'dev-feat-t-1-coupon-codes-fe'",
            "banai agent submit",
        ] {
            assert!(brief.contains(part), "missing {part:?} in:\n{brief}");
        }
        assert!(!brief.contains("## Description"), "empty sections are left out");
        assert!(!brief.contains("Review feedback"));
    }

    #[test]
    fn brief_shows_feedback_and_blocking() {
        let w = World::new();
        let t = w.task("Coupon codes", Stack::Backend, Stage::Ready);
        tasks::add_note(&w.ctx(), ME, t.id, NoteKind::Feedback, "Expired codes still apply\nsee test").unwrap();
        tasks::set_blocked(&w.ctx(), ME, t.id, Some("waiting for keys")).unwrap();
        let brief = render(&w.ctx(), t.id, None).unwrap();
        assert!(brief.contains("## Review feedback to address"));
        assert!(brief.contains("Expired codes still apply\n  see test"));
        assert!(brief.contains("- Stage: Ready (BLOCKED)"));
        assert!(brief.contains("- Blocked because: waiting for keys"));
        assert!(brief.contains("banai agent claim T-1 --as <session>"));
        assert!(!brief.contains("You are:"));
        assert!(!brief.contains("Other agents"));
        assert_eq!(render(&w.ctx(), 99, None).unwrap_err().exit_code(), 3);
        // Feedback is dated in the configured zone and format, not UTC.
        assert!(brief.contains("- 2026-01-01 00:00 (human:me)"), "{brief}");
        let mut ctx = w.ctx();
        ctx.time = crate::config::TimeConfig {
            date_format: "%d/%m/%Y".into(),
            time_format: "12h".into(),
            timezone: "Asia/Tokyo".into(),
        };
        let brief = render(&ctx, t.id, None).unwrap();
        assert!(brief.contains("- 01/01/2026 9:00 AM (human:me)"), "{brief}");
    }
}
