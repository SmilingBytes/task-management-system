//! The terminal user interface.

pub mod action;
pub mod keymap;

/// Opens the terminal UI.
pub fn run(_app: &crate::cli::App) -> crate::Result<()> {
    Err(crate::Error::not_allowed("the terminal UI arrives in the next milestone; use the CLI commands (tms --help)"))
}
