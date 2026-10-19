//! AMD GPU sensors for the per-user agent: a verified ADLX loader (vtables from `amd-adlx`) and the ADL PMLog FFI.
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`, `amd-adlx` (types only).
//! `unsafe` is allowed here; every unsafe block carries a `// SAFETY:` justification.
//!
//! The read-only ADLX session ([`adlx`]), the extended metric vtables, the pinned runtime entries ([`pins`]),
//! the capability dump ([`dump`], run by the `adlx_dump` example, M0b.6) and the agent's continuous session
//! ([`monitor`], M4a.3). The ADL PMLog FFI follows.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
// LINT-1 (b), DEC-136: no unchecked indexing in shipped code (AGENTS.md section 15).
#![deny(clippy::indexing_slicing)]
#![cfg_attr(test, allow(clippy::indexing_slicing))]

pub mod adl;
pub mod adlx;
pub mod dump;
mod ext;
pub mod json;
pub mod monitor;
pub mod pins;
pub mod vram;
