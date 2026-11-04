//! Replay traces (wire-encoded sample frames) and the `ScenarioBuilder` used by tests and analytics fixtures.
//!
//! - [`trace`]: the trace file format, a streaming writer and a strictly bounded reader.
//! - [`replay`]: replays a trace tick by tick with a manual clock.
//! - [`scenario`]: `ScenarioBuilder` and the named synthetic scenarios, for states that are unsafe or
//!   impractical to produce on this machine.
//! - [`scrub`]: placeholders for machine identifiers and image names, and cuts, before a recorded trace is
//!   committed (`cargo run -p perfy-replay --example trace -- scrub`).
//!
//! The trace reader parses files given on the command line (`--source replay:<trace>`), so it follows the
//! rules for parsers of external input (docs/dev/conventions.md §2.4): bounds-checked reads, caps before
//! allocation, no recursion, no panics, trailing data refused.
//!
//! Allowed dependencies: `perfy-model`, `perfy-wire`.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod replay;
pub mod scenario;
pub mod scrub;
pub mod trace;
