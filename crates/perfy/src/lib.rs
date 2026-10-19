//! `perfy` library: the user interface (egui/eframe, glow backend) shared by the `perfy` executable, its tests and
//! the screenshot example. It talks to the collector over the UI pipe only (docs/design/ui.md).
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`, `perfy-wire`, `perfy-ipc`, `perfy-analyze`, `perfy-replay`,
//! and the UI stack `eframe` (glow), `egui`, `egui_plot` (docs/security/dependencies.md §10.5).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

pub mod cli;
pub mod ui;

#[cfg(test)]
mod source_scan_tests;
