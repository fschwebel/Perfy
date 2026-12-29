//! Reads of stored columns that take a value of another type as unknown instead of failing the whole read (item 635,
//! BC-3804, BC-3747).
//!
//! The tables are STRICT, but SQLite checks the types on write only: a damaged file can hold a real, a text, a blob
//! or NULL in an INTEGER column (one flipped bit of a value's serial type, 6 to 7 for a real), and bytes that are not
//! UTF-8 in a TEXT column. A comparison in the WHERE clause can still select such a row (a real compares as a number),
//! and `get::<i64>` or `get::<String>` then failed the whole read with `?`. On the daily job's path that failed one
//! day's step on every run, its mark stayed, and the raw retention, which waits for the rollup, process-aggregate and
//! label-rollup marks (`jobs::retain`), kept every raw day from then on.

use crate::quarantine::{CorruptRow, Origin};
use perfy_model::time::Timestamp;
use rusqlite::Row;
use rusqlite::types::ValueRef;

/// Column `i` as an integer, `None` for a value of another type.
pub(crate) fn integer_at(r: &Row<'_>, i: usize) -> rusqlite::Result<Option<i64>> {
    Ok(match r.get_ref(i)? {
        ValueRef::Integer(v) => Some(v),
        ValueRef::Null | ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => None,
    })
}

/// A stored time (µs) or mark as the statements that compare it take it: an integer as it is, a finite real at its
/// floor (SQLite compares a real with the integers as a number, so the delete of the day that holds the floor removes
/// the row); `None` for an infinite real, a text, a blob or NULL.
pub(crate) fn time_of(v: ValueRef<'_>) -> Option<i64> {
    match v {
        ValueRef::Integer(t) => Some(t),
        // Saturating: a real past the range of `i64` gives its end.
        ValueRef::Real(f) if f.is_finite() => Some(f.floor() as i64),
        ValueRef::Real(_) | ValueRef::Null | ValueRef::Text(_) | ValueRef::Blob(_) => None,
    }
}

/// Column `i` read by [`time_of`].
pub(crate) fn time_at(r: &Row<'_>, i: usize) -> rusqlite::Result<Option<i64>> {
    Ok(time_of(r.get_ref(i)?))
}

/// Column `i` as a text decoded lossily (a TEXT or a BLOB; empty for a value of another type, which only a damaged
/// file holds): bytes that are not UTF-8 become U+FFFD instead of failing the read. No length bound holds for a
/// damaged or crafted file: the schema sets none on the names and keys read this way, and SQLite's value limit is
/// 10^9 bytes, so a read holds SQLite's copy plus the decoded `String`, up to three times the stored length (U+FFFD
/// takes 3 bytes in UTF-8 for each invalid byte). Item 630 tracks the length caps these reads lack; a column a
/// damaged file can make long and that the readers already cap is cut before it is read
/// (`quarantine::REASON_CHARS`).
pub(crate) fn text_at(r: &Row<'_>, i: usize) -> rusqlite::Result<String> {
    Ok(match r.get_ref(i)? {
        ValueRef::Text(b) | ValueRef::Blob(b) => String::from_utf8_lossy(b).into_owned(),
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => String::new(),
    })
}

/// The corrupt row of a raw or process row (`id`, of `origin`) whose group or block start is not an integer:
/// the read leaves it out, and the daily job moves it to quarantine with its other corrupt rows. `start` is the stored
/// start as [`time_of`] takes it, else `fallback` (the start of the range read).
pub(crate) fn not_integer(
    origin: Origin,
    id: i64,
    start: Option<i64>,
    fallback: Timestamp,
) -> CorruptRow {
    CorruptRow {
        origin,
        id,
        ts: start.map_or(fallback, Timestamp::from_micros),
        reason: NOT_INTEGER.to_owned(),
    }
}

/// The reason of [`not_integer`]'s rows (`quarantine::still_corrupt` checks the row's record for it).
pub(crate) const NOT_INTEGER: &str = "a group or a block start that is not an integer";

/// The SQL expression of the stored time `$col` as [`time_of`] takes it (review 633-correctness-1, BC-3812): an
/// integer as it is, a finite real as it is (SQLite compares it with the integers as a number; [`time_of`] floors it
/// when it is read), NULL for an infinite real, a text, a blob or NULL. `typeof` takes the type from the record
/// header, so a text or a blob, which STRICT lets a damaged file hold (it checks the types on write only), is not
/// read; a CASE evaluates in order, so only a real meets the comparisons with the infinities (`9e999` is infinite in
/// SQLite). For an aggregate or a comparison over a column that no index orders.
macro_rules! time_data {
    ($col:literal) => {
        concat!(
            "CASE typeof(",
            $col,
            ") WHEN 'integer' THEN ",
            $col,
            " WHEN 'real' THEN CASE WHEN ",
            $col,
            " > -9e999 AND ",
            $col,
            " < 9e999 THEN ",
            $col,
            " END END"
        )
    };
}
pub(crate) use time_data;

/// The SQL condition that the stored time `$col` is one [`time_data!`] gives as it is (an integer or a finite real),
/// for a `min()` over a column that an index orders: SQLite then still walks the index from its first entry and
/// stops at the first row that meets the condition (an expression in the `min()` makes it read every entry), and as
/// it ranks every number below every text, it reaches a text only when no number is stored.
macro_rules! is_time {
    ($col:literal) => {
        concat!(
            "(typeof(",
            $col,
            ") = 'integer' OR typeof(",
            $col,
            ") = 'real' AND ",
            $col,
            " > -9e999 AND ",
            $col,
            " < 9e999)"
        )
    };
}
pub(crate) use is_time;
