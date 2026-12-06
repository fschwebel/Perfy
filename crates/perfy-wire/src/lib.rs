//! IPC wire codec for Perfy: length-prefixed frames with explicit little-endian encoding, strictly bounded
//! and canonical decoders (no serde, no proc macros). Rules: docs/design/ipc.md §2.
//!
//! - [`frame`]: `u32` little-endian length prefix; payload caps 64 KiB (requests) and 16 MiB (responses),
//!   checked before allocation.
//! - [`codec`]: canonical varints, bounded lists and texts, the [`codec::Wire`] trait.
//! - [`model`]: encodings of the shared `perfy-model` types.
//! - [`ui`]: the message set of the UI pipe (v7), with the `Hello` handshake.
//! - [`advice`]: the advice and Compare documents of the UI pipe (v2, M7b).
//! - [`processes`], [`timeline`], [`health`]: the process rows, Timeline and Explain documents and the health
//!   counters of the UI pipe (v3); [`sessions`]: the Sessions document (v4); [`settings`]: the history size and
//!   recording state (v7); [`records`]: the records of Now's tiles (v9).
//! - [`agent`]: the message set of the agent pipe (its own protocol 1, M4a), whose handshake reuses the UI `Hello`
//!   layouts.
//! - [`broker`]: the fixed-size messages of the broker pipe and of the broker's helpers (M4b).
//!
//! Every decoder is bounds-checked, caps counts before allocating, uses no recursion, refuses trailing
//! bytes, overlong varints, unknown tags, booleans other than 0 or 1 and non-finite floats, and never
//! panics; for every accepted input `b`, `encode(decode(b)) == b`.
//!
//! Allowed dependencies: `perfy-model`.

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod advice;
pub mod agent;
pub mod broker;
pub mod codec;

/// The build id every Perfy binary of one build sends and expects in its `Hello` (ipc.md §2.3, §8): the product
/// version and the commit of the package (`perfy_model::build`, BC-285). The one definition (BC-72, SG3B-F07):
/// `perfy_ipc::BUILD_ID` re-exports it for the UI pipe, and the broker compares the collector's broker `Hello` with
/// it.
pub const BUILD_ID: &str = perfy_model::build::BUILD_ID;

pub mod frame;
pub mod health;
pub mod model;
pub mod processes;
pub mod records;
pub mod sessions;
pub mod settings;
pub mod timeline;
pub mod ui;
