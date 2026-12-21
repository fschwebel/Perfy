//! Core data model shared by every Perfy component: identifiers, SI units, the time base, sample flags,
//! the metric catalogue and its sources' display names, the configuration schema and parser, reason codes, the
//! logger and output sanitizing.
//!
//! Allowed dependencies: none (std only). This crate runs in every process, including privileged ones.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

pub mod accounts;
pub mod amd_runtime;
pub mod board;
pub mod build;
pub mod change;
pub mod cli;
pub mod config;
pub mod datatree;
pub mod frame;
pub mod identity;
pub mod inventory;
pub mod log;
pub mod metrics;
pub mod nvml_runtime;
pub mod power;
pub mod power_curves;
pub mod process;
pub mod relabel;
pub mod retention;
pub mod rmsdk;
pub mod sanitize;
pub mod source_names;
pub mod status;
pub mod syslog;
pub mod time;
pub mod toml_subset;
pub mod units;
