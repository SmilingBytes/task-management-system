//! Creating and editing projects.

use std::collections::BTreeMap;

use super::{non_empty, Ctx};
use crate::domain::naming::check_branch;
use crate::domain::project::check_project_name;
use crate::domain::{Project, ProjectStack};
use crate::error::{Error, Result};

/// Fields for a new project.
#[derive(Debug, Clone, Default)]
pub struct ProjectInput {
    pub name: String,
    pub description: String,
    /// `None`: inferred from which repository paths are given.
    pub stack: Option<ProjectStack>,
    /// The one repository of a standalone project.
    pub path: Option<String>,
    pub backend_path: Option<String>,
    pub frontend_path: Option<String>,
    /// Defaults to `main`.
    pub base_branch: Option<String>,
    pub metadata: Vec<(String, String)>,
    /// `None`: auto (on when `wt` is installed).
    pub worktrunk: Option<bool>,
}

/// Changes to an existing project. `None` leaves a field alone; for the
/// optional paths an empty string clears the value.
#[derive(Debug, Clone, Default)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub stack: Option<ProjectStack>,
    pub path: Option<String>,
    pub backend_path: Option<String>,
    pub frontend_path: Option<String>,
    pub base_branch: Option<String>,
    pub set_meta: Vec<(String, String)>,
    pub unset_meta: Vec<String>,
    /// `Some(None)` switches back to auto.
    pub worktrunk: Option<Option<bool>>,
    pub archived: Option<bool>,
}

pub fn create(ctx: &Ctx, actor: &str, input: ProjectInput) -> Result<Project> {
    let base_branch = non_empty(input.base_branch).unwrap_or_else(|| "main".to_string());
    check_branch(&base_branch)?;
    let backend_path = non_empty(input.backend_path);
    let frontend_path = non_empty(input.frontend_path);
    let mut p = Project {
        id: 0,
        name: check_project_name(&input.name)?,
        description: input.description.trim().to_string(),
        stack: input.stack.unwrap_or_else(|| ProjectStack::infer(backend_path.is_some(), frontend_path.is_some())),
        path: non_empty(input.path),
        backend_path,
        frontend_path,
        base_branch,
        metadata: BTreeMap::from_iter(input.metadata),
        worktrunk: input.worktrunk,
        archived: false,
        created_at: ctx.now(),
    };
    ctx.store.tx(|s| {
        p.id = s.insert_project(&p)?;
        ctx.audit(None, actor, "project.created", &p.name)
    })?;
    Ok(p)
}

pub fn edit(ctx: &Ctx, actor: &str, key: &str, patch: ProjectPatch) -> Result<Project> {
    ctx.store.tx(|s| {
        let mut p = s.find_project(key)?;
        let before = p.clone();
        if let Some(name) = patch.name {
            p.name = check_project_name(&name)?;
        }
        if let Some(d) = patch.description {
            p.description = d.trim().to_string();
        }
        if let Some(stack) = patch.stack {
            p.stack = stack;
        }
        if patch.path.is_some() {
            p.path = non_empty(patch.path);
        }
        if patch.backend_path.is_some() {
            p.backend_path = non_empty(patch.backend_path);
        }
        if patch.frontend_path.is_some() {
            p.frontend_path = non_empty(patch.frontend_path);
        }
        if let Some(b) = patch.base_branch {
            check_branch(b.trim())?;
            p.base_branch = b.trim().to_string();
        }
        for key in &patch.unset_meta {
            if p.metadata.remove(key).is_none() {
                return Err(Error::NotFound(format!("metadata key '{key}'")));
            }
        }
        p.metadata.extend(patch.set_meta);
        if let Some(w) = patch.worktrunk {
            p.worktrunk = w;
        }
        if let Some(a) = patch.archived {
            p.archived = a;
        }
        if p != before {
            s.update_project(&p)?;
            ctx.audit(None, actor, "project.edited", describe_changes(&before, &p))?;
        }
        Ok(p)
    })
}

fn describe_changes(a: &Project, b: &Project) -> String {
    let mut parts = vec![b.name.clone()];
    let mut field = |label: &str, changed: bool| {
        if changed {
            parts.push(label.to_string());
        }
    };
    field("name", a.name != b.name);
    field("description", a.description != b.description);
    field("stack", a.stack != b.stack);
    field("project path", a.path != b.path);
    field("backend path", a.backend_path != b.backend_path);
    field("frontend path", a.frontend_path != b.frontend_path);
    field("base branch", a.base_branch != b.base_branch);
    field("metadata", a.metadata != b.metadata);
    field("worktrunk", a.worktrunk != b.worktrunk);
    field(if b.archived { "archived" } else { "restored" }, a.archived != b.archived);
    format!("{}: {}", parts[0], parts[1..].join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::testing::{World, ME};

    #[test]
    fn create_validates_and_audits() {
        let w = World::new();
        let p = create(
            &w.ctx(),
            ME,
            ProjectInput {
                name: " shop ".into(),
                description: " The shop ".into(),
                backend_path: Some(" /srv/api ".into()),
                frontend_path: Some("  ".into()),
                base_branch: None,
                metadata: vec![("team".into(), "core".into())],
                worktrunk: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((p.name.as_str(), p.description.as_str(), p.base_branch.as_str()), ("shop", "The shop", "main"));
        assert_eq!(p.backend_path.as_deref(), Some("/srv/api"));
        assert_eq!(p.frontend_path, None);
        assert_eq!(p.stack, ProjectStack::Backend, "inferred from the paths given");
        assert_eq!(w.store.find_project("shop").unwrap(), p);
        let ev = w.store.recent_events(1).unwrap();
        assert_eq!((ev[0].kind.as_str(), ev[0].actor.as_str(), ev[0].detail.as_str()), ("project.created", ME, "shop"));

        let bad_name = create(&w.ctx(), ME, ProjectInput { name: "my shop".into(), ..Default::default() });
        assert_eq!(bad_name.unwrap_err().exit_code(), 2);
        let bad_branch = create(
            &w.ctx(),
            ME,
            ProjectInput { name: "x".into(), base_branch: Some("a b".into()), ..Default::default() },
        );
        assert!(bad_branch.is_err());
        let dup = create(&w.ctx(), ME, ProjectInput { name: "shop".into(), ..Default::default() });
        assert!(dup.unwrap_err().to_string().contains("already exists"));
        // The failed attempts left no audit rows behind.
        assert_eq!(w.store.recent_events(10).unwrap().len(), 1);
    }

    #[test]
    fn edit_changes_only_what_was_asked() {
        let w = World::new();
        w.project();
        let p = edit(
            &w.ctx(),
            ME,
            "shop",
            ProjectPatch {
                description: Some("new".into()),
                frontend_path: Some(String::new()),
                base_branch: Some("develop".into()),
                set_meta: vec![("tracker".into(), "https://t".into())],
                worktrunk: Some(Some(false)),
                stack: Some(ProjectStack::Standalone),
                path: Some(" /srv/mono ".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!((p.stack, p.path.as_deref()), (ProjectStack::Standalone, Some("/srv/mono")));
        assert_eq!(p.description, "new");
        assert_eq!(p.frontend_path, None);
        assert_eq!(p.backend_path.as_deref(), Some("/srv/shop-api"));
        assert_eq!(p.base_branch, "develop");
        assert_eq!(p.metadata["tracker"], "https://t");
        assert_eq!(p.worktrunk, Some(false));
        let ev = &w.store.recent_events(1).unwrap()[0];
        assert_eq!(ev.kind, "project.edited");
        assert_eq!(
            ev.detail,
            "shop: description, stack, project path, frontend path, base branch, metadata, worktrunk"
        );

        let p = edit(
            &w.ctx(),
            ME,
            "shop",
            ProjectPatch {
                name: Some("store".into()),
                backend_path: Some("/x".into()),
                unset_meta: vec!["tracker".into()],
                archived: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(p.archived && p.metadata.is_empty() && p.name == "store");
        assert!(w.store.recent_events(1).unwrap()[0].detail.contains("archived"));
        let p = edit(&w.ctx(), ME, "store", ProjectPatch { archived: Some(false), ..Default::default() }).unwrap();
        assert!(!p.archived);
        assert!(w.store.recent_events(1).unwrap()[0].detail.contains("restored"));
    }

    #[test]
    fn edit_rejects_bad_input_and_skips_no_ops() {
        let w = World::new();
        w.project();
        let n = w.store.recent_events(50).unwrap().len();
        edit(&w.ctx(), ME, "shop", ProjectPatch::default()).unwrap();
        assert_eq!(w.store.recent_events(50).unwrap().len(), n, "a no-op edit writes no audit row");
        for patch in [
            ProjectPatch { name: Some("bad name".into()), ..Default::default() },
            ProjectPatch { base_branch: Some("..".into()), ..Default::default() },
            ProjectPatch { unset_meta: vec!["missing".into()], ..Default::default() },
        ] {
            assert!(edit(&w.ctx(), ME, "shop", patch).is_err());
        }
        assert_eq!(edit(&w.ctx(), ME, "nope", ProjectPatch::default()).unwrap_err().exit_code(), 3);
    }
}
