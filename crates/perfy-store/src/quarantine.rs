//! Quarantine: a stored row whose blob fails to decode (or whose content contradicts the catalogue) is moved
//! to the `quarantine` table with the reason, and a `Quarantine` event is recorded, in one transaction. The
//! data is kept for inspection; startup and queries continue without it.

use crate::event::{self, Event};
use perfy_model::time::Timestamp;
use rusqlite::Connection;

/// The table a quarantined row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Stage,
    RawTicks,
    RawChunk,
    Rollup,
    ProcBlock,
}

impl Origin {
    pub fn table(self) -> &'static str {
        match self {
            Origin::Stage => "stage",
            Origin::RawTicks => "raw_ticks",
            Origin::RawChunk => "raw_chunk",
            Origin::Rollup => "rollup",
            Origin::ProcBlock => "proc_block",
        }
    }
}

/// A row that failed to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptRow {
    pub origin: Origin,
    pub id: i64,
    /// Where the row's data starts on the timeline (stage t0 or block start).
    pub ts: Timestamp,
    pub reason: String,
}

/// Whether a sealed row (`raw_ticks` or `raw_chunk`, of any group or series) whose block starts in
/// `[from, to)` was moved to quarantine: rollups written before the move hold seconds that the rows no longer have,
/// so they are not written again from what is left (the relabel, N3R-F18).
pub fn holds_sealed_rows(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM quarantine WHERE origin IN ('raw_ticks', 'raw_chunk') \
         AND ts >= ?1 AND ts < ?2)",
        (from.micros(), to.micros()),
        |r| r.get(0),
    )
}

/// Moves `row` to the quarantine table and records the event; returns the quarantine id, or `None` if the
/// row no longer exists (already moved).
pub fn move_row(conn: &Connection, row: &CorruptRow) -> rusqlite::Result<Option<i64>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let table = row.origin.table();
    let copied = tx.execute(
        &format!(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data) \
             SELECT ?1, ?2, id, ?3, data FROM {table} WHERE id = ?4"
        ),
        (row.ts.micros(), table, &row.reason, row.id),
    )?;
    if copied == 0 {
        return Ok(None);
    }
    let quarantine_id = tx.last_insert_rowid();
    tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [row.id])?;
    if row.origin == Origin::Stage {
        // A stage row removed outside the seal: readers' shared open blocks are rebuilt (R8-F02).
        crate::writer::bump_epoch(&tx)?;
    }
    event::insert(
        &tx,
        &Event::Quarantine {
            ts: row.ts,
            quarantine_id,
        },
    )?;
    tx.commit()?;
    Ok(Some(quarantine_id))
}
