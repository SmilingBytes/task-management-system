//! The one error type shared by every layer.
//!
//! Each variant maps to a stable process exit code so scripts and agents can
//! branch on the outcome without parsing messages.

use std::io;

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong, grouped by what the caller can do about it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The named thing does not exist.
    #[error("{0} not found")]
    NotFound(String),
    /// The input is malformed or fails validation.
    #[error("{0}")]
    Invalid(String),
    /// The operation is valid in general but not in the task's current state.
    #[error("{0}")]
    NotAllowed(String),
    /// Another agent holds the claim, or this agent's claim is gone.
    #[error("{0}")]
    Conflict(String),
    /// A session host or agent runner is not installed.
    #[error("{0}")]
    MissingTool(String),
    /// A git command failed.
    #[error("git: {0}")]
    Git(String),
    /// The configuration could not be read or is wrong.
    #[error("config: {0}")]
    Config(String),
    /// The database failed.
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    /// The operating system failed.
    #[error("{0}")]
    Io(#[from] io::Error),
}

impl Error {
    /// Process exit code for this error.
    pub fn exit_code(&self) -> i32 {
        match self {
            Error::Invalid(_) | Error::Config(_) => 2,
            Error::NotFound(_) => 3,
            Error::NotAllowed(_) => 4,
            Error::Conflict(_) => 5,
            Error::MissingTool(_) => 6,
            Error::Git(_) | Error::Db(_) | Error::Io(_) => 1,
        }
    }

    /// Short machine-readable name, used in JSON error output.
    pub fn code(&self) -> &'static str {
        match self {
            Error::NotFound(_) => "not_found",
            Error::Invalid(_) => "invalid",
            Error::NotAllowed(_) => "not_allowed",
            Error::Conflict(_) => "conflict",
            Error::MissingTool(_) => "missing_tool",
            Error::Git(_) => "git",
            Error::Config(_) => "config",
            Error::Db(_) => "database",
            Error::Io(_) => "io",
        }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }

    pub fn not_allowed(msg: impl Into<String>) -> Self {
        Error::NotAllowed(msg.into())
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Error::Conflict(msg.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_stable() {
        assert_eq!(Error::invalid("x").exit_code(), 2);
        assert_eq!(Error::Config("x".into()).exit_code(), 2);
        assert_eq!(Error::NotFound("task T-1".into()).exit_code(), 3);
        assert_eq!(Error::not_allowed("x").exit_code(), 4);
        assert_eq!(Error::conflict("x").exit_code(), 5);
        assert_eq!(Error::MissingTool("x".into()).exit_code(), 6);
        assert_eq!(Error::Git("x".into()).exit_code(), 1);
        assert_eq!(Error::Io(io::Error::other("x")).exit_code(), 1);
        assert_eq!(Error::Db(rusqlite::Error::InvalidQuery).exit_code(), 1);
    }

    #[test]
    fn codes_and_messages() {
        let all = [
            (Error::NotFound("task T-9".into()), "not_found", "task T-9 not found"),
            (Error::invalid("bad"), "invalid", "bad"),
            (Error::not_allowed("no"), "not_allowed", "no"),
            (Error::conflict("held"), "conflict", "held"),
            (Error::MissingTool("tmux".into()), "missing_tool", "tmux"),
            (Error::Git("boom".into()), "git", "git: boom"),
            (Error::Config("c".into()), "config", "config: c"),
            (Error::Io(io::Error::other("io")), "io", "io"),
        ];
        for (e, code, msg) in all {
            assert_eq!(e.code(), code);
            assert_eq!(e.to_string(), msg);
        }
        assert_eq!(Error::Db(rusqlite::Error::InvalidQuery).code(), "database");
    }
}
