//! `perfy` library: the user interface (egui/eframe, glow backend) shared by the `perfy` executable, its tests and
//! the screenshot example. It talks to the collector over the UI pipe only (docs/design/ui.md).
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`, `perfy-wire`, `perfy-ipc`, `perfy-analyze`, `perfy-replay`,
//! and the UI stack `eframe` (glow), `egui`, `egui_plot` (docs/security/dependencies.md §10.5).

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

pub mod cli;
pub mod ui;

/// The process-creation scanner of the collector's scan, one copy for the scans of the shipped binaries
/// (`ui::local::tests`, BC-2610, N4-PRIV-02).
#[cfg(test)]
#[path = "../../perfy-collector/tests/support/process_scan.rs"]
mod process_scan;
#[cfg(test)]
mod source_scan_tests;
