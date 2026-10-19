//! Collector runtime: the provider trait, fast and slow lanes, the frame assembler, the native providers and
//! the inventory snapshots.
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`, `perfy-replay`.

#![forbid(unsafe_code)]
// DEC-136: no panicking construct in shipped service code (AGENTS.md section 15); tests may use them.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod assembler;
pub mod edid;
/// Test support (the fault battery): this crate's tests and builds with the `fault-battery` feature, which
/// only dev-dependencies enable (R28-F01).
#[cfg(any(test, feature = "fault-battery"))]
pub mod fault;
pub mod frametiming;
pub mod groups;
pub mod inventory;
pub mod provider;
pub mod providers;
pub mod register;
pub mod runs;
pub mod runtime;
pub mod schedule;
