//! Analytics: workload tagging, the limiting-resource classifier, episodes, explanations, the upgrade advisor
//! and report generation.
//!
//! The classifier is specified in docs/design/analytics.md. Its input is one [`SecondInput`] per second,
//! built from plain values, plus the machine [`Inventory`] and the admin [`ClassifierConfig`].
//!
//! Allowed dependencies: `perfy-model`.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

pub mod advice;
pub mod ai;
pub mod compare;
pub mod engine;
pub mod explain;
pub mod inventory;
pub mod label;
pub mod mapper;
pub mod pipeline;
pub mod record;
pub mod score;
pub mod session;
pub mod shares;
pub mod signals;
pub mod synth;
pub mod tags;
pub mod workload;

pub use inventory::{ClassifierConfig, Inventory};
pub use signals::SecondInput;
pub use workload::Workload;
