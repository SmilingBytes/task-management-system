//! SQLite persistence.
//!
//! One file holds everything. WAL mode lets the TUI read while agents write,
//! and `BEGIN IMMEDIATE` transactions make claims atomic across processes.
//! The audit table is append-only: triggers reject every UPDATE and DELETE.

use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration as StdDuration;

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::domain::{
    AgentStack, Criterion, Dispatch, Event, Evidence, LogEntry, Note, Priority, Project, Session, Stack, Stage, Task,
    TaskId, TokenCounts,
};
use crate::error::{Error, Result};

const SCHEMA_VERSION: i64 = 5;

/// Added in schema 5: the project stack and a standalone project's path.
/// Older projects get the stack their repository paths imply.
const PROJECT_STACK: &str = r#"
ALTER TABLE projects ADD COLUMN stack TEXT NOT NULL DEFAULT 'backend';
ALTER TABLE projects ADD COLUMN path TEXT;
UPDATE projects SET stack = CASE
    WHEN COALESCE(backend_path, '') <> '' AND COALESCE(frontend_path, '') <> '' THEN 'fullstack'
    WHEN COALESCE(frontend_path, '') <> '' THEN 'frontend'
    ELSE 'backend' END;
"#;

/// Added in schema 4: review feedback and the agents chosen to act on it.
const DISPATCHES: &str = r#"
CREATE TABLE dispatches (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id     INTEGER NOT NULL REFERENCES tasks(id),
    note_id     INTEGER NOT NULL REFERENCES notes(id),
    author      TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    targets     TEXT NOT NULL,
    status      TEXT NOT NULL,
    finished_at TEXT
);
CREATE INDEX dispatches_by_task ON dispatches(task_id, id);
"#;

const SCHEMA: &str = r#"
CREATE TABLE projects (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description   TEXT NOT NULL DEFAULT '',
    backend_path  TEXT,
    frontend_path TEXT,
    base_branch   TEXT NOT NULL DEFAULT 'main',
    metadata      TEXT NOT NULL DEFAULT '{}',
    worktrunk     INTEGER,
    archived      INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL
);

CREATE TABLE tasks (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id         INTEGER NOT NULL REFERENCES projects(id),
    title              TEXT NOT NULL,
    kind               TEXT NOT NULL,
    stage              TEXT NOT NULL,
    priority           INTEGER NOT NULL DEFAULT 1,
    stack              TEXT NOT NULL,
    progress           INTEGER NOT NULL DEFAULT 0 CHECK (progress BETWEEN 0 AND 100),
    blocked            INTEGER NOT NULL DEFAULT 0,
    blocked_reason     TEXT,
    model              TEXT,
    link               TEXT,
    branch             TEXT NOT NULL,
    branch_locked      INTEGER NOT NULL DEFAULT 0,
    host               TEXT, -- unused: tmux is the only host
    runner             TEXT,
    description        TEXT NOT NULL DEFAULT '',
    goal               TEXT NOT NULL DEFAULT '',
    constraints        TEXT NOT NULL DEFAULT '',
    definition_of_done TEXT NOT NULL DEFAULT '',
    archived           INTEGER NOT NULL DEFAULT 0,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL,
    parent_id          INTEGER REFERENCES tasks(id)
);
CREATE INDEX tasks_by_stage ON tasks(stage, archived);
CREATE INDEX tasks_by_project ON tasks(project_id);

CREATE TABLE criteria (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id  INTEGER NOT NULL REFERENCES tasks(id),
    position INTEGER NOT NULL,
    text     TEXT NOT NULL,
    done     INTEGER NOT NULL DEFAULT 0,
    done_by  TEXT,
    done_at  TEXT
);
CREATE INDEX criteria_by_task ON criteria(task_id, position);

CREATE TABLE sessions (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id      INTEGER NOT NULL REFERENCES tasks(id),
    name         TEXT NOT NULL UNIQUE,
    role         TEXT NOT NULL,
    stack        TEXT NOT NULL,
    seq          INTEGER NOT NULL DEFAULT 1,
    model        TEXT,
    host         TEXT, -- unused: tmux is the only host
    runner       TEXT,
    conversation TEXT,
    workdir      TEXT,
    state        TEXT NOT NULL,
    progress     INTEGER NOT NULL DEFAULT 0 CHECK (progress BETWEEN 0 AND 100),
    note         TEXT,
    created_at   TEXT NOT NULL,
    claimed_at   TEXT,
    heartbeat_at TEXT,
    ended_at     TEXT
);
CREATE INDEX sessions_by_task ON sessions(task_id);

CREATE TABLE events (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER REFERENCES tasks(id),
    at      TEXT NOT NULL,
    actor   TEXT NOT NULL,
    kind    TEXT NOT NULL,
    detail  TEXT NOT NULL DEFAULT ''
);
CREATE INDEX events_by_task ON events(task_id, id);
CREATE TRIGGER events_no_update BEFORE UPDATE ON events
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;
CREATE TRIGGER events_no_delete BEFORE DELETE ON events
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;

CREATE TABLE logs (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    session TEXT NOT NULL,
    at      TEXT NOT NULL,
    level   TEXT NOT NULL,
    message TEXT NOT NULL
);
CREATE INDEX logs_by_task ON logs(task_id, id);

CREATE TABLE evidence (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id   INTEGER NOT NULL REFERENCES tasks(id),
    session   TEXT NOT NULL,
    at        TEXT NOT NULL,
    kind      TEXT NOT NULL,
    title     TEXT NOT NULL,
    command   TEXT,
    exit_code INTEGER,
    body      TEXT NOT NULL DEFAULT '',
    passed    INTEGER,
    verified  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX evidence_by_task ON evidence(task_id, id);

CREATE TABLE notes (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    at      TEXT NOT NULL,
    author  TEXT NOT NULL,
    kind    TEXT NOT NULL,
    body    TEXT NOT NULL
);
CREATE INDEX notes_by_task ON notes(task_id, id);

CREATE TABLE usage (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id     INTEGER NOT NULL REFERENCES tasks(id),
    session     TEXT NOT NULL,
    model       TEXT NOT NULL,
    message_id  TEXT NOT NULL,
    input       INTEGER NOT NULL DEFAULT 0,
    output      INTEGER NOT NULL DEFAULT 0,
    cache_write INTEGER NOT NULL DEFAULT 0,
    cache_write_1h INTEGER NOT NULL DEFAULT 0,
    cache_read  INTEGER NOT NULL DEFAULT 0,
    at          TEXT NOT NULL,
    UNIQUE (session, message_id)
);
CREATE INDEX usage_by_task ON usage(task_id);
"#;

/// Which tasks to list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskFilter {
    pub project_id: Option<i64>,
    pub stage: Option<Stage>,
    pub stack: Option<Stack>,
    /// Case-insensitive match on title, branch or `T-<id>`.
    pub search: Option<String>,
    pub include_archived: bool,
}

/// Handle to the database file.
pub struct Store {
    conn: Connection,
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn opt_ts(t: Option<DateTime<Utc>>) -> Option<String> {
    t.map(ts)
}

fn conv_err(idx: usize, e: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, e.to_string().into())
}

fn get_ts(row: &Row<'_>, idx: usize) -> rusqlite::Result<DateTime<Utc>> {
    let s: String = row.get(idx)?;
    DateTime::parse_from_rfc3339(&s).map(|d| d.with_timezone(&Utc)).map_err(|e| conv_err(idx, e))
}

fn get_opt_ts(row: &Row<'_>, idx: usize) -> rusqlite::Result<Option<DateTime<Utc>>> {
    let s: Option<String> = row.get(idx)?;
    s.map(|s| DateTime::parse_from_rfc3339(&s).map(|d| d.with_timezone(&Utc)).map_err(|e| conv_err(idx, e))).transpose()
}

fn get_enum<T: FromStr>(row: &Row<'_>, idx: usize) -> rusqlite::Result<T>
where
    T::Err: std::fmt::Display,
{
    let s: String = row.get(idx)?;
    s.parse().map_err(|e: T::Err| conv_err(idx, e))
}

fn get_pct(row: &Row<'_>, idx: usize) -> rusqlite::Result<u8> {
    Ok(row.get::<_, i64>(idx)?.clamp(0, 100) as u8)
}

const PROJECT_COLS: &str =
    "id, name, description, backend_path, frontend_path, base_branch, metadata, archived, created_at, worktrunk, stack, path";

fn project_row(row: &Row<'_>) -> rusqlite::Result<Project> {
    let meta: String = row.get(6)?;
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        backend_path: row.get(3)?,
        frontend_path: row.get(4)?,
        base_branch: row.get(5)?,
        metadata: serde_json::from_str::<BTreeMap<String, String>>(&meta).map_err(|e| conv_err(6, e))?,
        archived: row.get(7)?,
        created_at: get_ts(row, 8)?,
        worktrunk: row.get(9)?,
        stack: row.get::<_, String>(10)?.parse().map_err(|e| conv_err(10, e))?,
        path: row.get(11)?,
    })
}

const TASK_COLS: &str = "id, project_id, title, kind, stage, priority, stack, progress, blocked, blocked_reason, \
     model, link, branch, branch_locked, runner, description, goal, constraints, definition_of_done, archived, \
     created_at, updated_at, parent_id";

fn task_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        kind: get_enum(row, 3)?,
        stage: get_enum(row, 4)?,
        priority: Priority::from_weight(row.get(5)?),
        stack: get_enum(row, 6)?,
        progress: get_pct(row, 7)?,
        blocked: row.get(8)?,
        blocked_reason: row.get(9)?,
        model: row.get(10)?,
        link: row.get(11)?,
        branch: row.get(12)?,
        branch_locked: row.get(13)?,
        runner: row.get(14)?,
        description: row.get(15)?,
        goal: row.get(16)?,
        constraints: row.get(17)?,
        definition_of_done: row.get(18)?,
        archived: row.get(19)?,
        created_at: get_ts(row, 20)?,
        updated_at: get_ts(row, 21)?,
        parent_id: row.get(22)?,
    })
}

const SESSION_COLS: &str = "id, task_id, name, role, stack, seq, model, runner, conversation, workdir, state, \
     progress, note, created_at, claimed_at, heartbeat_at, ended_at";

fn session_row(row: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        task_id: row.get(1)?,
        name: row.get(2)?,
        role: row.get(3)?,
        stack: get_enum::<AgentStack>(row, 4)?,
        seq: row.get(5)?,
        model: row.get(6)?,
        runner: row.get(7)?,
        conversation: row.get(8)?,
        workdir: row.get(9)?,
        state: get_enum(row, 10)?,
        progress: get_pct(row, 11)?,
        note: row.get(12)?,
        created_at: get_ts(row, 13)?,
        claimed_at: get_opt_ts(row, 14)?,
        heartbeat_at: get_opt_ts(row, 15)?,
        ended_at: get_opt_ts(row, 16)?,
    })
}

fn criterion_row(row: &Row<'_>) -> rusqlite::Result<Criterion> {
    Ok(Criterion {
        id: row.get(0)?,
        task_id: row.get(1)?,
        position: row.get(2)?,
        text: row.get(3)?,
        done: row.get(4)?,
        done_by: row.get(5)?,
        done_at: get_opt_ts(row, 6)?,
    })
}

const DISPATCH_COLS: &str = "id, task_id, note_id, author, created_at, targets, status, finished_at";

fn targets_json(d: &Dispatch) -> String {
    serde_json::to_string(&d.targets).unwrap_or_else(|_| "[]".into())
}

fn dispatch_row(row: &Row<'_>) -> rusqlite::Result<Dispatch> {
    let targets: String = row.get(5)?;
    Ok(Dispatch {
        id: row.get(0)?,
        task_id: row.get(1)?,
        note_id: row.get(2)?,
        author: row.get(3)?,
        created_at: get_ts(row, 4)?,
        targets: serde_json::from_str(&targets).map_err(|e| conv_err(5, e))?,
        status: get_enum(row, 6)?,
        finished_at: get_opt_ts(row, 7)?,
    })
}

fn event_row(row: &Row<'_>) -> rusqlite::Result<Event> {
    Ok(Event {
        id: row.get(0)?,
        task_id: row.get(1)?,
        at: get_ts(row, 2)?,
        actor: row.get(3)?,
        kind: row.get(4)?,
        detail: row.get(5)?,
    })
}

impl Store {
    /// Opens (and if needed creates) the database at `path`.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Store::init(conn)
    }

    /// A private database that lives only as long as the handle. For tests.
    pub fn in_memory() -> Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.busy_timeout(StdDuration::from_secs(10))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        self.tx(|s| {
            let version: i64 = s.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            match version {
                0 => {
                    s.conn.execute_batch(SCHEMA)?;
                    s.conn.execute_batch(DISPATCHES)?;
                    s.conn.execute_batch(PROJECT_STACK)?;
                    s.conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                    Ok(())
                }
                1..=4 => {
                    if version == 1 {
                        s.conn.execute_batch("ALTER TABLE tasks ADD COLUMN parent_id INTEGER REFERENCES tasks(id)")?;
                    }
                    if version <= 2 {
                        s.conn.execute_batch("ALTER TABLE projects ADD COLUMN worktrunk INTEGER")?;
                    }
                    if version <= 3 {
                        s.conn.execute_batch(DISPATCHES)?;
                    }
                    s.conn.execute_batch(PROJECT_STACK)?;
                    s.conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                    Ok(())
                }
                SCHEMA_VERSION => Ok(()),
                newer => Err(Error::Config(format!(
                    "the database was written by a newer banai (schema {newer}, this build understands {SCHEMA_VERSION}); upgrade banai"
                ))),
            }
        })
    }

    /// Runs `f` inside one write transaction: everything it does is committed
    /// together or not at all. Taking the write lock up front (`IMMEDIATE`)
    /// is what makes check-then-write sequences such as claims race-free.
    pub fn tx<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(self) {
            Ok(v) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Changes whenever another connection commits; the TUI polls this to
    /// know when to reload.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self.conn.query_row("PRAGMA data_version", [], |r| r.get(0))?)
    }

    // ---- projects ------------------------------------------------------

    pub fn insert_project(&self, p: &Project) -> Result<i64> {
        let meta = serde_json::to_string(&p.metadata).unwrap_or_else(|_| "{}".into());
        let res = self.conn.execute(
            "INSERT INTO projects (name, description, backend_path, frontend_path, base_branch, metadata, archived, created_at, worktrunk, stack, path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                p.name,
                p.description,
                p.backend_path,
                p.frontend_path,
                p.base_branch,
                meta,
                p.archived,
                ts(p.created_at),
                p.worktrunk,
                p.stack.as_str(),
                p.path
            ],
        );
        match res {
            Ok(_) => Ok(self.conn.last_insert_rowid()),
            Err(e) if is_unique_violation(&e) => {
                Err(Error::Invalid(format!("a project named '{}' already exists", p.name)))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn update_project(&self, p: &Project) -> Result<()> {
        let meta = serde_json::to_string(&p.metadata).unwrap_or_else(|_| "{}".into());
        let res = self.conn.execute(
            "UPDATE projects SET name=?1, description=?2, backend_path=?3, frontend_path=?4, base_branch=?5,
             metadata=?6, archived=?7, worktrunk=?9, stack=?10, path=?11 WHERE id=?8",
            params![
                p.name,
                p.description,
                p.backend_path,
                p.frontend_path,
                p.base_branch,
                meta,
                p.archived,
                p.id,
                p.worktrunk,
                p.stack.as_str(),
                p.path
            ],
        );
        match res {
            Ok(0) => Err(Error::NotFound(format!("project #{}", p.id))),
            Ok(_) => Ok(()),
            Err(e) if is_unique_violation(&e) => {
                Err(Error::Invalid(format!("a project named '{}' already exists", p.name)))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn project(&self, id: i64) -> Result<Project> {
        self.conn
            .query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE id=?1"), [id], project_row)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("project #{id}")))
    }

    /// Looks a project up by name (case-insensitive) or numeric id.
    pub fn find_project(&self, key: &str) -> Result<Project> {
        let by_name = self
            .conn
            .query_row(&format!("SELECT {PROJECT_COLS} FROM projects WHERE name=?1"), [key.trim()], project_row)
            .optional()?;
        match (by_name, key.trim().parse::<i64>()) {
            (Some(p), _) => Ok(p),
            (None, Ok(id)) => self.project(id).map_err(|_| Error::NotFound(format!("project '{key}'"))),
            (None, Err(_)) => Err(Error::NotFound(format!("project '{key}'"))),
        }
    }

    pub fn projects(&self, include_archived: bool) -> Result<Vec<Project>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PROJECT_COLS} FROM projects WHERE archived=0 OR ?1 ORDER BY name COLLATE NOCASE"
        ))?;
        let rows = stmt.query_map([include_archived], project_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- tasks ---------------------------------------------------------

    /// Inserts a task and returns its new id. `t.id` is ignored.
    pub fn insert_task(&self, t: &Task) -> Result<TaskId> {
        self.conn.execute(
            "INSERT INTO tasks (project_id, title, kind, stage, priority, stack, progress, blocked, blocked_reason,
             model, link, branch, branch_locked, runner, description, goal, constraints, definition_of_done,
             archived, created_at, updated_at, parent_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)",
            params![
                t.project_id,
                t.title,
                t.kind.as_str(),
                t.stage.as_str(),
                t.priority.weight(),
                t.stack.as_str(),
                t.progress,
                t.blocked,
                t.blocked_reason,
                t.model,
                t.link,
                t.branch,
                t.branch_locked,
                t.runner,
                t.description,
                t.goal,
                t.constraints,
                t.definition_of_done,
                t.archived,
                ts(t.created_at),
                ts(t.updated_at),
                t.parent_id
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_task(&self, t: &Task) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE tasks SET project_id=?1, title=?2, kind=?3, stage=?4, priority=?5, stack=?6, progress=?7,
             blocked=?8, blocked_reason=?9, model=?10, link=?11, branch=?12, branch_locked=?13,
             runner=?14, description=?15, goal=?16, constraints=?17, definition_of_done=?18, archived=?19,
             updated_at=?20 WHERE id=?21",
            params![
                t.project_id,
                t.title,
                t.kind.as_str(),
                t.stage.as_str(),
                t.priority.weight(),
                t.stack.as_str(),
                t.progress,
                t.blocked,
                t.blocked_reason,
                t.model,
                t.link,
                t.branch,
                t.branch_locked,
                t.runner,
                t.description,
                t.goal,
                t.constraints,
                t.definition_of_done,
                t.archived,
                ts(t.updated_at),
                t.id
            ],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("task T-{}", t.id)));
        }
        Ok(())
    }

    pub fn task(&self, id: TaskId) -> Result<Task> {
        self.conn
            .query_row(&format!("SELECT {TASK_COLS} FROM tasks WHERE id=?1"), [id], task_row)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("task T-{id}")))
    }

    /// Tasks matching the filter, most urgent first, then oldest first.
    /// Tasks of an archived project are hidden with it unless the filter
    /// names that project or includes archived tasks.
    pub fn tasks(&self, f: &TaskFilter) -> Result<Vec<Task>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TASK_COLS} FROM tasks
             WHERE (?1 IS NULL OR project_id=?1)
               AND (?2 IS NULL OR stage=?2)
               AND (?3 IS NULL OR stack=?3)
               AND (archived=0 OR ?4)
               AND (?4 OR ?1 IS NOT NULL OR project_id NOT IN (SELECT id FROM projects WHERE archived=1))
             ORDER BY priority DESC, id ASC"
        ))?;
        let rows = stmt.query_map(
            params![f.project_id, f.stage.map(Stage::as_str), f.stack.map(Stack::as_str), f.include_archived],
            task_row,
        )?;
        let mut tasks: Vec<Task> = rows.collect::<rusqlite::Result<_>>()?;
        // Matched here, not in SQL: SQLite only folds the case of ASCII letters.
        if let Some(needle) = f.search.as_deref().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
            tasks.retain(|t| {
                [t.title.as_str(), t.branch.as_str(), t.key().as_str()]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&needle))
            });
        }
        Ok(tasks)
    }

    /// Whether another task of the same project already uses this branch.
    pub fn branch_in_use(&self, project_id: i64, branch: &str, except: TaskId) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT count(*) FROM tasks WHERE project_id=?1 AND branch=?2 AND id<>?3 AND archived=0",
            params![project_id, branch, except],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    // ---- acceptance criteria -------------------------------------------

    pub fn add_criterion(&self, task_id: TaskId, text: &str) -> Result<Criterion> {
        let position: u32 = self.conn.query_row(
            "SELECT coalesce(max(position), 0) + 1 FROM criteria WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        self.conn.execute(
            "INSERT INTO criteria (task_id, position, text) VALUES (?1, ?2, ?3)",
            params![task_id, position, text],
        )?;
        Ok(Criterion {
            id: self.conn.last_insert_rowid(),
            task_id,
            position,
            text: text.to_string(),
            done: false,
            done_by: None,
            done_at: None,
        })
    }

    pub fn criteria(&self, task_id: TaskId) -> Result<Vec<Criterion>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task_id, position, text, done, done_by, done_at FROM criteria WHERE task_id=?1 ORDER BY position",
        )?;
        let rows = stmt.query_map([task_id], criterion_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_criterion(&self, c: &Criterion) -> Result<()> {
        self.conn.execute(
            "UPDATE criteria SET text=?1, done=?2, done_by=?3, done_at=?4 WHERE id=?5",
            params![c.text, c.done, c.done_by, opt_ts(c.done_at), c.id],
        )?;
        Ok(())
    }

    /// Removes a criterion and closes the gap in the numbering.
    pub fn delete_criterion(&self, c: &Criterion) -> Result<()> {
        self.conn.execute("DELETE FROM criteria WHERE id=?1", [c.id])?;
        self.conn.execute(
            "UPDATE criteria SET position = position - 1 WHERE task_id=?1 AND position > ?2",
            params![c.task_id, c.position],
        )?;
        Ok(())
    }

    // ---- agent sessions ------------------------------------------------

    /// Inserts a session and returns its id. `s.id` is ignored.
    pub fn insert_session(&self, s: &Session) -> Result<i64> {
        let res = self.conn.execute(
            "INSERT INTO sessions (task_id, name, role, stack, seq, model, runner, conversation, workdir, state,
             progress, note, created_at, claimed_at, heartbeat_at, ended_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
            params![
                s.task_id,
                s.name,
                s.role,
                s.stack.as_str(),
                s.seq,
                s.model,
                s.runner,
                s.conversation,
                s.workdir,
                s.state.as_str(),
                s.progress,
                s.note,
                ts(s.created_at),
                opt_ts(s.claimed_at),
                opt_ts(s.heartbeat_at),
                opt_ts(s.ended_at)
            ],
        );
        match res {
            Ok(_) => Ok(self.conn.last_insert_rowid()),
            Err(e) if is_unique_violation(&e) => {
                Err(Error::Conflict(format!("an agent session named '{}' already exists", s.name)))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn update_session(&self, s: &Session) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET model=?1, runner=?2, conversation=?3, workdir=?4, state=?5, progress=?6,
             note=?7, claimed_at=?8, heartbeat_at=?9, ended_at=?10 WHERE id=?11",
            params![
                s.model,
                s.runner,
                s.conversation,
                s.workdir,
                s.state.as_str(),
                s.progress,
                s.note,
                opt_ts(s.claimed_at),
                opt_ts(s.heartbeat_at),
                opt_ts(s.ended_at),
                s.id
            ],
        )?;
        Ok(())
    }

    pub fn find_session(&self, name: &str) -> Result<Option<Session>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT {SESSION_COLS} FROM sessions WHERE name=?1"), [name], session_row)
            .optional()?)
    }

    pub fn session(&self, name: &str) -> Result<Session> {
        self.find_session(name)?.ok_or_else(|| Error::NotFound(format!("agent session '{name}'")))
    }

    pub fn sessions_for(&self, task_id: TaskId) -> Result<Vec<Session>> {
        let mut stmt =
            self.conn.prepare(&format!("SELECT {SESSION_COLS} FROM sessions WHERE task_id=?1 ORDER BY id"))?;
        let rows = stmt.query_map([task_id], session_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every session of every task that is not archived.
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SESSION_COLS} FROM sessions WHERE task_id IN (SELECT id FROM tasks WHERE archived=0) ORDER BY id"
        ))?;
        let rows = stmt.query_map([], session_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- audit trail ---------------------------------------------------

    pub fn add_event(
        &self,
        task_id: Option<TaskId>,
        at: DateTime<Utc>,
        actor: &str,
        kind: &str,
        detail: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO events (task_id, at, actor, kind, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![task_id, ts(at), actor, kind, detail],
        )?;
        Ok(())
    }

    /// The audit trail of one task, oldest first.
    pub fn events(&self, task_id: TaskId) -> Result<Vec<Event>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, task_id, at, actor, kind, detail FROM events WHERE task_id=?1 ORDER BY id")?;
        let rows = stmt.query_map([task_id], event_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest `limit` events across all tasks, newest first.
    pub fn recent_events(&self, limit: u32) -> Result<Vec<Event>> {
        let mut stmt =
            self.conn.prepare("SELECT id, task_id, at, actor, kind, detail FROM events ORDER BY id DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit], event_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- logs, evidence, notes -----------------------------------------

    pub fn add_log(&self, l: &LogEntry) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO logs (task_id, session, at, level, message) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![l.task_id, l.session, ts(l.at), l.level.as_str(), l.message],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn logs(&self, task_id: TaskId) -> Result<Vec<LogEntry>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, task_id, session, at, level, message FROM logs WHERE task_id=?1 ORDER BY id")?;
        let rows = stmt.query_map([task_id], |r| {
            Ok(LogEntry {
                id: r.get(0)?,
                task_id: r.get(1)?,
                session: r.get(2)?,
                at: get_ts(r, 3)?,
                level: get_enum(r, 4)?,
                message: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_evidence(&self, e: &Evidence) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO evidence (task_id, session, at, kind, title, command, exit_code, body, passed, verified)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                e.task_id,
                e.session,
                ts(e.at),
                e.kind.as_str(),
                e.title,
                e.command,
                e.exit_code,
                e.body,
                e.passed,
                e.verified
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn evidence(&self, task_id: TaskId) -> Result<Vec<Evidence>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task_id, session, at, kind, title, command, exit_code, body, passed, verified
             FROM evidence WHERE task_id=?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([task_id], |r| {
            Ok(Evidence {
                id: r.get(0)?,
                task_id: r.get(1)?,
                session: r.get(2)?,
                at: get_ts(r, 3)?,
                kind: get_enum(r, 4)?,
                title: r.get(5)?,
                command: r.get(6)?,
                exit_code: r.get(7)?,
                body: r.get(8)?,
                passed: r.get(9)?,
                verified: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_note(&self, n: &Note) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO notes (task_id, at, author, kind, body) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![n.task_id, ts(n.at), n.author, n.kind.as_str(), n.body],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    // ---- feedback dispatches -------------------------------------------

    pub fn insert_dispatch(&self, d: &Dispatch) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO dispatches (task_id, note_id, author, created_at, targets, status, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                d.task_id,
                d.note_id,
                d.author,
                ts(d.created_at),
                targets_json(d),
                d.status.as_str(),
                opt_ts(d.finished_at)
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Saves the targets, status and finish time.
    pub fn update_dispatch(&self, d: &Dispatch) -> Result<()> {
        self.conn.execute(
            "UPDATE dispatches SET targets=?2, status=?3, finished_at=?4 WHERE id=?1",
            params![d.id, targets_json(d), d.status.as_str(), opt_ts(d.finished_at)],
        )?;
        Ok(())
    }

    pub fn dispatch(&self, id: i64) -> Result<Dispatch> {
        self.conn
            .query_row(&format!("SELECT {DISPATCH_COLS} FROM dispatches WHERE id=?1"), [id], dispatch_row)
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("feedback dispatch {id}")))
    }

    /// A task's dispatches, oldest first.
    pub fn dispatches(&self, task_id: TaskId) -> Result<Vec<Dispatch>> {
        let mut stmt =
            self.conn.prepare(&format!("SELECT {DISPATCH_COLS} FROM dispatches WHERE task_id=?1 ORDER BY id"))?;
        let rows = stmt.query_map([task_id], dispatch_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn notes(&self, task_id: TaskId) -> Result<Vec<Note>> {
        let mut stmt =
            self.conn.prepare("SELECT id, task_id, at, author, kind, body FROM notes WHERE task_id=?1 ORDER BY id")?;
        let rows = stmt.query_map([task_id], |r| {
            Ok(Note {
                id: r.get(0)?,
                task_id: r.get(1)?,
                at: get_ts(r, 2)?,
                author: r.get(3)?,
                kind: get_enum(r, 4)?,
                body: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- token usage ---------------------------------------------------

    /// Records the usage of one model response. Recording the same
    /// `(session, message_id)` again replaces the earlier numbers, so
    /// re-reading a transcript never double counts.
    pub fn upsert_usage(
        &self,
        task_id: TaskId,
        session: &str,
        model: &str,
        message_id: &str,
        t: &TokenCounts,
        at: DateTime<Utc>,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO usage (task_id, session, model, message_id, input, output, cache_write, cache_read, at, cache_write_1h)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (session, message_id) DO UPDATE SET
               model=excluded.model, input=excluded.input, output=excluded.output,
               cache_write=excluded.cache_write, cache_read=excluded.cache_read,
               cache_write_1h=excluded.cache_write_1h",
            params![
                task_id,
                session,
                model,
                message_id,
                t.input as i64,
                t.output as i64,
                t.cache_write as i64,
                t.cache_read as i64,
                ts(at),
                t.cache_write_1h as i64
            ],
        )?;
        Ok(())
    }

    /// Token totals per `(task, session, model)`, for one task or for all,
    /// of responses at or after `since` (all of them when `None`).
    pub fn usage_totals(
        &self,
        task_id: Option<TaskId>,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<(TaskId, String, String, TokenCounts)>> {
        let mut stmt = self.conn.prepare(
            "SELECT task_id, session, model, sum(input), sum(output), sum(cache_write), sum(cache_read), sum(cache_write_1h)
             FROM usage WHERE (?1 IS NULL OR task_id=?1) AND (?2 IS NULL OR at >= ?2)
             GROUP BY task_id, session, model ORDER BY task_id, min(id)",
        )?;
        let rows = stmt.query_map(params![task_id, opt_ts(since)], usage_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The latest response of each session as `(task, session, model, tokens)`,
    /// for one task or for all.
    pub fn usage_latest(&self, task_id: Option<TaskId>) -> Result<Vec<(TaskId, String, String, TokenCounts)>> {
        let mut stmt = self.conn.prepare(
            "SELECT task_id, session, model, input, output, cache_write, cache_read, cache_write_1h
             FROM usage u WHERE (?1 IS NULL OR task_id=?1)
               AND id = (SELECT id FROM usage v WHERE v.session=u.session ORDER BY at DESC, id DESC LIMIT 1)
             ORDER BY task_id, id",
        )?;
        let rows = stmt.query_map([task_id], usage_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// Reads `(task, session, model, input, output, cache_write, cache_read, cache_write_1h)`.
fn usage_row(r: &Row) -> rusqlite::Result<(TaskId, String, String, TokenCounts)> {
    let n = |i: usize| -> rusqlite::Result<u64> { Ok(r.get::<_, i64>(i)?.max(0) as u64) };
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        TokenCounts { input: n(3)?, output: n(4)?, cache_write: n(5)?, cache_read: n(6)?, cache_write_1h: n(7)? },
    ))
}

fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(f, _)
            if f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
                || f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::domain::{EvidenceKind, LogLevel, NoteKind, ProjectStack, SessionState, TaskType};

    pub(crate) fn t0() -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap()
    }

    pub(crate) fn project(name: &str) -> Project {
        Project {
            id: 0,
            name: name.into(),
            description: "desc".into(),
            stack: ProjectStack::Backend,
            path: None,
            backend_path: Some("/srv/api".into()),
            frontend_path: None,
            base_branch: "main".into(),
            metadata: BTreeMap::from([("team".to_string(), "core".to_string())]),
            worktrunk: Some(true),
            archived: false,
            created_at: t0(),
        }
    }

    pub(crate) fn task(project_id: i64, title: &str) -> Task {
        Task {
            id: 0,
            project_id,
            title: title.into(),
            kind: TaskType::Feature,
            stage: Stage::Backlog,
            priority: Priority::Normal,
            stack: Stack::Backend,
            progress: 0,
            blocked: false,
            blocked_reason: None,
            model: Some("sonnet".into()),
            link: None,
            branch: format!("feat/{}", title.to_lowercase().replace(' ', "-")),
            branch_locked: false,
            runner: None,
            description: String::new(),
            goal: "goal".into(),
            constraints: String::new(),
            definition_of_done: String::new(),
            parent_id: None,
            archived: false,
            created_at: t0(),
            updated_at: t0(),
        }
    }

    pub(crate) fn session(task_id: TaskId, name: &str) -> Session {
        Session {
            id: 0,
            task_id,
            name: name.into(),
            role: "dev".into(),
            stack: AgentStack::Be,
            seq: 1,
            model: None,
            runner: Some("claude".into()),
            conversation: Some("c-1".into()),
            workdir: None,
            state: SessionState::Active,
            progress: 10,
            note: None,
            created_at: t0(),
            claimed_at: Some(t0()),
            heartbeat_at: None,
            ended_at: None,
        }
    }

    fn seeded() -> (Store, i64, TaskId) {
        let s = Store::in_memory().unwrap();
        let pid = s.insert_project(&project("shop")).unwrap();
        let tid = s.insert_task(&task(pid, "Coupon codes")).unwrap();
        (s, pid, tid)
    }

    #[test]
    fn projects_round_trip_and_enforce_unique_names() {
        let (s, pid, _) = seeded();
        let mut p = s.project(pid).unwrap();
        assert_eq!(p.name, "shop");
        assert_eq!(p.metadata["team"], "core");
        assert_eq!(p.created_at, t0());

        let dup = s.insert_project(&project("SHOP")).unwrap_err();
        assert_eq!(dup.exit_code(), 2);
        assert!(dup.to_string().contains("already exists"));

        let other = s.insert_project(&project("blog")).unwrap();
        p.name = "blog".into();
        assert!(s.update_project(&p).unwrap_err().to_string().contains("already exists"));
        p.name = "store".into();
        p.frontend_path = Some("/srv/web".into());
        p.archived = true;
        s.update_project(&p).unwrap();
        assert_eq!(s.find_project("STORE").unwrap().frontend_path.as_deref(), Some("/srv/web"));
        assert_eq!(s.find_project(&other.to_string()).unwrap().name, "blog");
        assert_eq!(s.find_project("nope").unwrap_err().exit_code(), 3);
        assert_eq!(s.find_project("999").unwrap_err().exit_code(), 3);
        assert_eq!(s.projects(false).unwrap().len(), 1);
        assert_eq!(s.projects(true).unwrap().len(), 2);
        assert_eq!(s.project(999).unwrap_err().exit_code(), 3);
        p.id = 999;
        assert_eq!(s.update_project(&p).unwrap_err().exit_code(), 3);
    }

    #[test]
    fn tasks_round_trip_filter_and_order() {
        let (s, pid, tid) = seeded();
        let mut t = s.task(tid).unwrap();
        assert_eq!((t.title.as_str(), t.stage, t.model.as_deref()), ("Coupon codes", Stage::Backlog, Some("sonnet")));

        t.stage = Stage::Ready;
        t.priority = Priority::High;
        t.blocked = true;
        t.blocked_reason = Some("waiting".into());
        t.progress = 55;
        t.runner = Some("claude".into());
        t.branch_locked = true;
        s.update_task(&t).unwrap();
        assert_eq!(s.task(tid).unwrap(), t);

        let mut urgent = task(pid, "Urgent thing");
        urgent.priority = Priority::Urgent;
        urgent.stack = Stack::Frontend;
        let uid = s.insert_task(&urgent).unwrap();
        let mut gone = task(pid, "Old idea");
        gone.archived = true;
        s.insert_task(&gone).unwrap();
        let p2 = s.insert_project(&project("blog")).unwrap();
        s.insert_task(&task(p2, "Blog post 100%_done")).unwrap();

        let all = s.tasks(&TaskFilter::default()).unwrap();
        assert_eq!(all.iter().map(|t| t.id).collect::<Vec<_>>(), vec![uid, tid, 4]);
        assert_eq!(s.tasks(&TaskFilter { include_archived: true, ..Default::default() }).unwrap().len(), 4);
        let by = |f: TaskFilter| s.tasks(&f).unwrap().iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(by(TaskFilter { project_id: Some(p2), ..Default::default() }), vec![4]);
        assert_eq!(by(TaskFilter { stage: Some(Stage::Ready), ..Default::default() }), vec![tid]);
        assert_eq!(by(TaskFilter { stack: Some(Stack::Frontend), ..Default::default() }), vec![uid]);
        assert_eq!(by(TaskFilter { search: Some("COUPON".into()), ..Default::default() }), vec![tid]);
        assert_eq!(by(TaskFilter { search: Some("feat/urgent".into()), ..Default::default() }), vec![uid]);
        assert_eq!(by(TaskFilter { search: Some("t-4".into()), ..Default::default() }), vec![4]);
        assert_eq!(by(TaskFilter { search: Some("100%_d".into()), ..Default::default() }), vec![4]);
        assert_eq!(by(TaskFilter { search: Some("%".into()), ..Default::default() }), vec![4]);
        assert_eq!(by(TaskFilter { search: Some("  ".into()), ..Default::default() }).len(), 3);

        assert_eq!(s.task(999).unwrap_err().exit_code(), 3);
        t.id = 999;
        assert_eq!(s.update_task(&t).unwrap_err().exit_code(), 3);
        assert!(s.branch_in_use(pid, "feat/urgent-thing", tid).unwrap());
        assert!(!s.branch_in_use(pid, "feat/urgent-thing", uid).unwrap());
        assert!(!s.branch_in_use(pid, "feat/old-idea", tid).unwrap());
    }

    #[test]
    fn task_needs_an_existing_project() {
        let s = Store::in_memory().unwrap();
        assert!(matches!(s.insert_task(&task(42, "x")), Err(Error::Db(_))));
    }

    #[test]
    fn criteria_keep_their_numbering() {
        let (s, _, tid) = seeded();
        let a = s.add_criterion(tid, "first").unwrap();
        let mut b = s.add_criterion(tid, "second").unwrap();
        let c = s.add_criterion(tid, "third").unwrap();
        assert_eq!((a.position, b.position, c.position), (1, 2, 3));
        b.done = true;
        b.done_by = Some("human:me".into());
        b.done_at = Some(t0());
        s.update_criterion(&b).unwrap();
        assert_eq!(s.criteria(tid).unwrap()[1], b);
        s.delete_criterion(&a).unwrap();
        let left = s.criteria(tid).unwrap();
        assert_eq!(
            left.iter().map(|c| (c.position, c.text.as_str())).collect::<Vec<_>>(),
            vec![(1, "second"), (2, "third")]
        );
    }

    #[test]
    fn sessions_round_trip_and_names_are_unique() {
        let (s, _, tid) = seeded();
        let id = s.insert_session(&session(tid, "dev-feat-x-be")).unwrap();
        let dup = s.insert_session(&session(tid, "dev-feat-x-be")).unwrap_err();
        assert_eq!(dup.exit_code(), 5);
        let mut got = s.session("dev-feat-x-be").unwrap();
        assert_eq!(got.id, id);
        assert_eq!(got.conversation.as_deref(), Some("c-1"));
        got.state = SessionState::Submitted;
        got.progress = 100;
        got.heartbeat_at = Some(t0());
        got.ended_at = Some(t0());
        got.note = Some("done".into());
        s.update_session(&got).unwrap();
        assert_eq!(s.session("dev-feat-x-be").unwrap(), got);
        assert!(s.find_session("nobody").unwrap().is_none());
        assert_eq!(s.session("nobody").unwrap_err().exit_code(), 3);
        assert_eq!(s.sessions_for(tid).unwrap().len(), 1);
        assert_eq!(s.sessions().unwrap().len(), 1);
        let mut t = s.task(tid).unwrap();
        t.archived = true;
        s.update_task(&t).unwrap();
        assert!(s.sessions().unwrap().is_empty());
    }

    #[test]
    fn audit_trail_is_append_only() {
        let (s, _, tid) = seeded();
        s.add_event(Some(tid), t0(), "human:me", "task.created", "Coupon codes").unwrap();
        s.add_event(None, t0(), "system", "db.created", "").unwrap();
        s.add_event(Some(tid), t0(), "human:me", "task.moved", "backlog -> ready").unwrap();
        let ev = s.events(tid).unwrap();
        assert_eq!(ev.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), vec!["task.created", "task.moved"]);
        assert_eq!(s.recent_events(2).unwrap()[0].kind, "task.moved");

        for sql in ["UPDATE events SET detail='tampered'", "DELETE FROM events"] {
            let err = s.conn.execute(sql, []).unwrap_err().to_string();
            assert!(err.contains("append-only"), "{err}");
        }
        assert_eq!(s.events(tid).unwrap(), ev);
    }

    #[test]
    fn logs_evidence_and_notes_round_trip() {
        let (s, _, tid) = seeded();
        let log =
            LogEntry { id: 0, task_id: tid, session: "a".into(), at: t0(), level: LogLevel::Warn, message: "m".into() };
        let lid = s.add_log(&log).unwrap();
        assert_eq!(s.logs(tid).unwrap(), vec![LogEntry { id: lid, ..log }]);

        let ev = Evidence {
            id: 0,
            task_id: tid,
            session: "a".into(),
            at: t0(),
            kind: EvidenceKind::Test,
            title: "unit tests".into(),
            command: Some("cargo test".into()),
            exit_code: Some(0),
            body: "ok".into(),
            passed: Some(true),
            verified: true,
        };
        let eid = s.add_evidence(&ev).unwrap();
        assert_eq!(s.evidence(tid).unwrap(), vec![Evidence { id: eid, ..ev }]);

        let note = Note {
            id: 0,
            task_id: tid,
            at: t0(),
            author: "human:me".into(),
            kind: NoteKind::Decision,
            body: "b".into(),
        };
        let nid = s.add_note(&note).unwrap();
        assert_eq!(s.notes(tid).unwrap(), vec![Note { id: nid, ..note }]);
    }

    #[test]
    fn usage_upserts_per_message_and_totals_per_session_and_model() {
        let (s, pid, tid) = seeded();
        let t = |i, o, w, r| TokenCounts { input: i, output: o, cache_write: w, cache_read: r, cache_write_1h: 0 };
        s.upsert_usage(tid, "a", "m1", "msg1", &t(10, 1, 0, 0), t0()).unwrap();
        s.upsert_usage(tid, "a", "m1", "msg1", &t(10, 5, 2, 3), t0()).unwrap();
        s.upsert_usage(tid, "a", "m1", "msg2", &t(1, 1, 1, 1), t0()).unwrap();
        s.upsert_usage(tid, "a", "m2", "msg3", &t(7, 0, 0, 0), t0()).unwrap();
        s.upsert_usage(tid, "b", "m1", "msg1", &t(100, 0, 0, 0), t0()).unwrap();
        let other = s.insert_task(&task(pid, "Other")).unwrap();
        s.upsert_usage(other, "c", "m1", "x", &t(9, 9, 9, 9), t0()).unwrap();

        let rows = s.usage_totals(Some(tid), None).unwrap();
        assert_eq!(
            rows,
            vec![
                (tid, "a".to_string(), "m1".to_string(), t(11, 6, 3, 4)),
                (tid, "a".to_string(), "m2".to_string(), t(7, 0, 0, 0)),
                (tid, "b".to_string(), "m1".to_string(), t(100, 0, 0, 0)),
            ]
        );
        assert_eq!(s.usage_totals(None, None).unwrap().len(), 4);

        // Latest per session: the newest time wins, then the later insert; a re-recorded message keeps its place.
        s.upsert_usage(tid, "b", "m1", "old", &t(5, 0, 0, 0), t0() - chrono::Duration::seconds(1)).unwrap();
        let latest = s.usage_latest(Some(tid)).unwrap();
        assert_eq!(
            latest,
            vec![
                (tid, "a".to_string(), "m2".to_string(), t(7, 0, 0, 0)),
                (tid, "b".to_string(), "m1".to_string(), t(100, 0, 0, 0)),
            ]
        );
        assert_eq!(s.usage_latest(None).unwrap().len(), 3);
    }

    #[test]
    fn transactions_commit_or_roll_back_as_a_whole() {
        let (s, pid, _) = seeded();
        let err = s
            .tx(|s| {
                s.insert_task(&task(pid, "Half done"))?;
                Err::<(), _>(Error::invalid("boom"))
            })
            .unwrap_err();
        assert_eq!(err.to_string(), "boom");
        assert_eq!(s.tasks(&TaskFilter::default()).unwrap().len(), 1);
        let id = s.tx(|s| s.insert_task(&task(pid, "Whole"))).unwrap();
        assert_eq!(s.task(id).unwrap().title, "Whole");
    }

    #[test]
    fn file_database_persists_and_reports_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/dir/banai.db");
        let a = Store::open(&path).unwrap();
        let b = Store::open(&path).unwrap();
        let before = b.data_version().unwrap();
        let pid = a.insert_project(&project("shop")).unwrap();
        assert_ne!(b.data_version().unwrap(), before);
        assert_eq!(b.project(pid).unwrap().name, "shop");
        let mode: String = a.conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
        drop((a, b));
        assert_eq!(Store::open(&path).unwrap().projects(false).unwrap().len(), 1);
    }

    #[test]
    fn migrates_a_version_1_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("banai.db");
        {
            let conn = Connection::open(&path).unwrap();
            let old = SCHEMA
                .replace(",\n    parent_id          INTEGER REFERENCES tasks(id)", "")
                .replace("\n    worktrunk     INTEGER,", "");
            assert_ne!(old, SCHEMA);
            conn.execute_batch(&old).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        let s = Store::open(&path).unwrap();
        let pid = s.insert_project(&project("shop")).unwrap();
        assert_eq!(s.project(pid).unwrap().worktrunk, Some(true));
        let parent = s.insert_task(&task(pid, "one")).unwrap();
        let child = s.insert_task(&Task { parent_id: Some(parent), ..task(pid, "two") }).unwrap();
        assert_eq!(s.task(child).unwrap().parent_id, Some(parent));
        assert!(s.dispatches(child).unwrap().is_empty(), "schema 4 adds the dispatches table");
        let version: i64 = s.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn migration_to_5_infers_the_project_stack_from_its_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("banai.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA).unwrap();
            conn.execute_batch(DISPATCHES).unwrap();
            conn.pragma_update(None, "user_version", 4).unwrap();
            for (name, be, fe) in [("a", "/be", "/fe"), ("b", "", "/fe"), ("c", "/be", ""), ("d", "", "")] {
                conn.execute(
                    "INSERT INTO projects (name, backend_path, frontend_path, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![name, be, fe, ts(t0())],
                )
                .unwrap();
            }
        }
        let s = Store::open(&path).unwrap();
        let stacks: Vec<_> = ["a", "b", "c", "d"].iter().map(|n| s.find_project(n).unwrap().stack).collect();
        use ProjectStack::*;
        assert_eq!(stacks, [FullStack, Frontend, Backend, Backend]);
        let mut p = s.find_project("d").unwrap();
        (p.stack, p.path) = (Standalone, Some("/mono".into()));
        s.update_project(&p).unwrap();
        assert_eq!(s.find_project("d").unwrap(), p);
    }

    #[test]
    fn refuses_a_database_from_a_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("banai.db");
        Store::open(&path).unwrap().conn.pragma_update(None, "user_version", 99).unwrap();
        let err = Store::open(&path).err().unwrap();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("newer banai"));
    }

    #[test]
    fn corrupt_values_surface_as_errors_not_panics() {
        let (s, _, tid) = seeded();
        s.conn.execute("UPDATE tasks SET stage='limbo' WHERE id=?1", [tid]).unwrap();
        assert!(matches!(s.task(tid), Err(Error::Db(_))));
        s.conn.execute("UPDATE tasks SET stage='ready', created_at='yesterday' WHERE id=?1", [tid]).unwrap();
        assert!(matches!(s.task(tid), Err(Error::Db(_))));
        s.conn.execute("UPDATE projects SET metadata='not json'", []).unwrap();
        assert!(s.projects(true).is_err());
        s.insert_session(&session(tid, "x")).unwrap();
        s.conn.execute("UPDATE sessions SET ended_at='soon'", []).unwrap();
        assert!(s.sessions_for(tid).is_err());
    }
}
