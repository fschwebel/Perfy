//! Blob columns read with a cap on their size (item 330, BC-3327). Reading a blob column through rusqlite
//! (`get::<Vec<u8>>`, or `get_ref` and `as_blob`) has SQLite read the whole value into memory first, up to its limit
//! of 10^9 bytes, before a decoder's caps can refuse it. A read whose decoder accepts at most a known number of bytes
//! selects the column through [`capped_blob!`] instead: SQLite takes the byte length of a blob or a text from the
//! row's header without reading the value (`OP_Column` with `OPFLAG_BYTELENARG`, the flag of `octet_length`), so a
//! longer value is refused by its length, unread, and [`capped`] gives the reason.
//!
//! The test costs one `octet_length` per row: measured on 2026-12-20 (release build, 50 000 event rows, the statement
//! stepped 15 times, interleaved), 15.6 ms against 15.2 ms for the bare column, where a test of the type and the length
//! (`typeof` and `length`) took 17.0 ms. Measured again for item 518 (2026-12-21, in-process A/B of the raw reader's
//! statement, which tests two blobs; storage.md §7, "Blob size caps"): its execution takes at most 0.9 µs more per
//! row, within the spread of runs, and its compilation, which each read does, 1.1 to 2.9 µs more (+16 to +35 %). A read
//! that decodes nothing (kept blocks: the relabel, Advice) then costs 4 to 11 µs more, +5 to +9 %, above the 3 % set
//! for a cap on a hot read; a read that decodes its blocks less, in proportion to its work.
//!
//! Readers (item 330): the inventory snapshots (`inventory::stored_data!`, cap `inventory::MAX_BLOB`) and the event
//! payloads (`event::event_data!`, cap `event::MAX_PAYLOAD`). Item 518: the raw ticks and chunks (`ticks::ticks_data!`,
//! `chunk::chunk_data!`; the reader, the relabel, the Ryzen Master repair, the compaction, the label rollups, the
//! format statistics and the blob rewrite), the rollups and the histogram edges (`rollup::rollup_data!`,
//! `rollup::edges_data!`), the stored label rollups (`label_rollup::max_blob` of the level read, bound as a
//! parameter), the episodes' top images and the session summaries (`labels::top_data!`, `labels::summary_data!`), and
//! the copy of a row into quarantine (`quarantine::move_row`, which keeps an empty blob in place of a longer one or of
//! a value that is no blob). Each cap is an upper bound of the longest blob of its kind, computed from the encoder's
//! limits or, where the encoder leaves its counts to its callers, from the decoder's (storage.md §7, "Blob size
//! caps"). The stage rows and the process blocks have no cap: their encoders' limits bound no blob usefully below
//! SQLite's own limit of 10^9 bytes (a stage blob may exceed it, a process block reach about 0.41 GB).

use crate::bytes::DecodeError;
use rusqlite::types::ValueRef;

/// The SQL expression that a read selects in place of the blob column `$col` whose decoder accepts at most `$max`
/// bytes (`$max`: a number or a named parameter, as a string literal): -1 for a value of more than `$max` bytes, the
/// value itself otherwise (a blob, NULL, or a value of another type, which only a damaged file holds: the tables are
/// STRICT). A macro, so that the statements that use it stay constants.
macro_rules! capped_blob {
    ($col:literal, $max:literal) => {
        concat!(
            "CASE WHEN octet_length(",
            $col,
            ") > ",
            $max,
            " THEN -1 ELSE ",
            $col,
            " END"
        )
    };
}
pub(crate) use capped_blob;

/// A value selected through [`capped_blob!`]: the blob, or `None` for NULL. -1 is a value longer than the cap,
/// refused unread with `too_long` (a damaged file's integer -1 reads as one); a value of another type is refused as
/// `Invalid(no_blob)`.
pub(crate) fn capped<'a>(
    value: ValueRef<'a>,
    too_long: DecodeError,
    no_blob: &'static str,
) -> Result<Option<&'a [u8]>, DecodeError> {
    match value {
        ValueRef::Blob(data) => Ok(Some(data)),
        ValueRef::Null => Ok(None),
        ValueRef::Integer(-1) => Err(too_long),
        _ => Err(DecodeError::Invalid(no_blob)),
    }
}

/// A row's blob as a capped read takes it: its bytes, or why the read refused it unread (longer than its kind's cap,
/// or a value that is no blob; item 518).
pub(crate) type CappedBlob = Result<Vec<u8>, DecodeError>;

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    /// Item 518: each kind's capped read states its cap as a number, so that its statements stay constants; that
    /// number is the kind's cap. The constants' assertions fail the build when the limits change the caps; this fails
    /// when a number is left behind.
    #[test]
    fn every_cap_written_as_a_number_is_its_kinds_cap() {
        let states = |sql: &str, cap: usize| sql.contains(&format!(" > {cap} THEN -1 "));
        assert!(
            states(crate::ticks::ticks_data!("data"), crate::ticks::MAX_BLOB)
                && states(crate::chunk::chunk_data!("data"), crate::chunk::MAX_BLOB)
                && states(crate::rollup::rollup_data!("data"), crate::rollup::MAX_BLOB)
                && states(crate::rollup::edges_data!(), crate::rollup::MAX_EDGES_BLOB)
                && states(crate::labels::top_data!(), crate::labels::MAX_TOP_BLOB)
                && states(
                    crate::labels::summary_data!(),
                    crate::labels::MAX_SUMMARY_BLOB
                )
                && states(crate::event::event_data!(), crate::event::MAX_PAYLOAD)
        );
    }

    /// What [`capped_blob!`] selects with a cap of 4 bytes, read through [`capped`]: a blob of at most 4 bytes (an
    /// empty one included) whole, a longer blob or text as too long, NULL as `None`, and a short text, an integer and
    /// a real as no blob.
    #[test]
    fn a_capped_read_selects_blobs_up_to_the_cap_and_refuses_the_rest_with_their_reason() {
        let conn = Connection::open_in_memory().expect("memory");
        conn.execute_batch(
            "CREATE TABLE t (id INTEGER PRIMARY KEY, data); \
             INSERT INTO t (data) VALUES (x'01020304'), (x'0102030405'), (x''), (NULL), ('text'), \
             ('longer text'), (7), (2.5);",
        )
        .expect("table");
        let too_long = DecodeError::TooLarge {
            what: "test blob",
            max: 4,
        };
        let mut st = conn
            .prepare(concat!(
                "SELECT ",
                capped_blob!("data", "4"),
                " FROM t ORDER BY id"
            ))
            .expect("select");
        let mut rows = st.query([]).expect("rows");
        let mut got = Vec::new();
        while let Some(row) = rows.next().expect("row") {
            let value = row.get_ref(0).expect("value");
            got.push(capped(value, too_long.clone(), "no blob").map(|b| b.map(<[u8]>::to_vec)));
        }
        let no_blob = Err(DecodeError::Invalid("no blob"));
        assert_eq!(
            got,
            [
                Ok(Some(vec![1, 2, 3, 4])),
                Err(too_long.clone()),
                Ok(Some(Vec::new())),
                Ok(None),
                no_blob.clone(),
                Err(too_long),
                no_blob.clone(),
                no_blob
            ]
        );
    }
}

#[cfg(test)]
#[path = "capped_tests.rs"]
mod read_tests;
