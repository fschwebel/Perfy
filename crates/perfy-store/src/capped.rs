//! Blob columns read with a cap on their size (item 330, BC-3327). Reading a blob column through rusqlite
//! (`get::<Vec<u8>>`, or `get_ref` and `as_blob`) has SQLite read the whole value into memory first, up to its limit
//! of 10^9 bytes, before a decoder's caps can refuse it. A read whose decoder accepts at most a known number of bytes
//! selects the column through [`capped_blob!`] instead: SQLite takes the byte length of a blob or a text from the
//! row's header without reading the value (`OP_Column` with `OPFLAG_BYTELENARG`, the flag of `octet_length`), so a
//! longer value is refused by its length, unread, and [`capped`] gives the reason.
//!
//! The test costs one `octet_length` per row: measured on 2026-12-20 (release build, 50 000 event rows, the statement
//! stepped 15 times, interleaved), 15.6 ms against 15.2 ms for the bare column, where a test of the type and the length
//! (`typeof` and `length`) took 17.0 ms.
//!
//! Readers: the inventory snapshots (`inventory::stored_data!`, cap `inventory::MAX_BLOB`) and the event payloads
//! (`event::event_data!`, cap `event::MAX_PAYLOAD`).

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

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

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
