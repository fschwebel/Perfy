//! Storage engine: SQLite schema and migrations, the writer, sealing and compaction, codecs (CRC32C, varint,
//! FOR64), rollups, retention and M4 range queries. See docs/design/storage.md.
//!
//! Allowed dependencies: `perfy-model`, `rusqlite` (bundled, minimal features).

#![forbid(unsafe_code)]
// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod bench_replay;
pub mod bytes;
pub(crate) mod capped;
pub mod catalogue;
pub mod chunk;
pub mod compact;
pub mod crc32c;
pub mod damaged_key;
pub mod db;
pub mod envelope;
pub mod event;
pub mod failpoint;
pub mod for64;
pub mod format_stats;
pub mod interrupt;
pub mod inventory;
pub mod jobs;
pub mod kept_blocks;
#[cfg(test)]
mod key_damage_tests;
pub mod key_repair;
pub mod label_rollup;
#[cfg(test)]
pub(crate) mod label_rollup_reference;
pub mod labels;
pub mod last_names;
pub mod m4;
pub mod migrate;
pub mod open_block;
pub mod open_column;
pub mod open_procs;
pub mod pcol;
pub mod proc_catalogue;
pub mod proc_jobs;
pub mod proc_query;
pub mod procs;
pub mod quarantine;
pub(crate) mod quarantine_events;
pub mod quarantine_step;
pub mod query;
pub mod reader;
pub mod record;
pub mod relabel;
pub mod retention;
pub mod rmsdk_repair;
pub mod rollup;
pub mod seal;
pub mod sealed_days;
pub mod sealed_label_days;
pub mod shared_open;
pub mod stage;
pub(crate) mod stage_rows;
pub mod stats;
pub mod system_event;
#[cfg(test)]
pub(crate) mod testutil;
pub mod ticks;
pub(crate) mod typed;
pub mod validity;
pub mod view;
pub mod writer;
pub mod writer_thread;

#[cfg(test)]
mod bench_tests;
#[cfg(test)]
mod fault_tests;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod sealed_read_memory_tests;
