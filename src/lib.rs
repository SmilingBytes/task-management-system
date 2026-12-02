//! tms: task management for humans and AI agents.
//!
//! The crate is layered: [`domain`] holds pure types and rules, [`services`]
//! the use cases, [`infra`] the SQLite store and the adapters for git,
//! session hosts and agent runners, and [`cli`] / [`tui`] the two front ends.

pub mod config;
pub mod domain;
pub mod error;
pub mod infra;
pub mod ports;
pub mod services;

pub use error::{Error, Result};
