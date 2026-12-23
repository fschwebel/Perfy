//! Test helpers for Perfy: golden-file assertions (`PERFY_BLESS=1` rewrites), unique temporary
//! directories, a small deterministic property-test runner, the built artefacts of a test run, fixtures
//! built once per test executable and copied by each test (`template`), and scans of a crate's own test sources
//! (`sources`).
//!
//! Allowed dependencies: none (std only). Used as a dev-dependency only. The property runner replaces a
//! third-party property-testing crate to keep the dev dependency tree small (see docs/decisions.md):
//! cases are generated from a seeded PRNG, every failure prints the seed and case index needed to
//! replay it (`PERFY_TEST_SEED`), and `PERFY_TEST_CASES_SCALE` multiplies the case count for slow campaigns.

#![forbid(unsafe_code)]

pub mod built;
pub mod golden;
pub mod prop;
pub mod rng;
pub mod sources;
pub mod tempdir;
pub mod template;

pub use built::built_artifact;
pub use prop::check;
pub use rng::Rng;
pub use tempdir::{TestDir, remove_test_dir};
