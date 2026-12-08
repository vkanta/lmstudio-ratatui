//! lmstudio-ratatui — an LM Studio-style TUI for remote LM Studio-compatible servers.
//!
//! The crate is split into a library (API clients, app state machine, UI,
//! worker) and a thin binary so integration tests can exercise everything.

pub mod api;
pub mod app;
pub mod config;
pub mod params;
pub mod ui;
pub mod worker;