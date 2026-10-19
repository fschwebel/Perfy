//! Storage engine: SQLite schema and migrations, the writer, sealing and compaction, codecs (CRC32C, varint,
//! FOR64), rollups, retention and M4 range queries. See docs/design/storage.md.
//!
//! Allowed dependencies: `perfy-model`, `rusqlite` (bundled, minimal features).

#![forbid(unsafe_code)]
// DEC-136: no panicking construct in shipped service code (AGENTS.md section 15); tests may use them.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod bench_replay;
pub mod bytes;
pub mod catalogue;
pub mod chunk;
pub mod compact;
pub mod crc32c;
pub mod db;
pub mod envelope;
pub mod event;
pub mod failpoint;
pub mod for64;
pub mod format_stats;
pub mod interrupt;
pub mod inventory;
pub mod jobs;
pub mod label_rollup;
pub mod labels;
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
pub mod query;
pub mod reader;
pub mod relabel;
pub mod rollup;
pub mod seal;
pub mod shared_open;
pub mod stage;
pub mod stats;
#[cfg(test)]
pub(crate) mod testutil;
pub mod ticks;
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
