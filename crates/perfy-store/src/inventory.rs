//! Inventory snapshots (docs/design/storage.md section 4, sensors.md section 12): the `inventory_snapshot`
//! table holds a snapshot only when its facts differ from the last stored one, and each differing key gets an
//! `InventoryChange` event in the same transaction, so the change events and the snapshots never disagree.
//!
//! Blob format (version 1): a version byte, the item count (varint, at most `inventory::MAX_ITEMS`), then per
//! item the key and the value, each as a byte length (varint) and UTF-8 bytes. Decoding is bounded like every
//! blob and re-checks the key grammar, the value rules and the key order.
//!
//! BOUND (item 330): a blob has at most [`MAX_BLOB`] bytes, the size of the largest snapshot. Every read of the table
//! refuses a longer one by its length, without reading it into memory ([`stored_data!`]), and holds one blob at a
//! time; [`decode`] refuses a longer slice before reading it. Decoding a blob of `n` bytes allocates its key and value
//! bytes (fewer than `n`) and a list of at most `n / 3` items, at most `inventory::MAX_ITEMS`. A history read keeps
//! what its caller maps each snapshot to ([`history_with`], [`history_with_left_out`], [`history_newest_with`]),
//! never the snapshots themselves (item 517: at most [`MAX_HISTORY`] + 1 of them, about 4.8 GB at the item limits).
//!
//! Refused rows (item 519, BC-3329): each read counts the rows it refuses and keeps the newest one's reason
//! ([`LatestRead`], [`HistoryRead`], `last_names::LastNames`); [`history_with_left_out`] also gives each of them with
//! its time ([`LeftOutRows`], item 517); [`refused_rows`] reads every row, as the check of keys new to the inventory
//! does, for `perfy-collector doctor`.

use crate::bytes::{DecodeError, Reader, Writer, varint_len};
use crate::capped::{Refusals, RowsRefused, capped};
use crate::event::{self, Event};
use perfy_model::inventory::{self, Item, Snapshot};
use perfy_model::time::Timestamp;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, named_params};

/// Version byte of the snapshot blob.
const VERSION: u8 = 1;

/// The largest blob a snapshot encodes (item 330): the version byte, the count of [`inventory::MAX_ITEMS`] items, and
/// that many items whose key and value have the most bytes allowed ([`inventory::MAX_KEY`],
/// [`inventory::MAX_VALUE`]), each after its length: 4 599 811 bytes. A longer blob cannot decode.
pub const MAX_BLOB: usize = 1
    + varint_len(inventory::MAX_ITEMS as u64)
    + inventory::MAX_ITEMS
        * (varint_len(inventory::MAX_KEY as u64)
            + inventory::MAX_KEY
            + varint_len(inventory::MAX_VALUE as u64)
            + inventory::MAX_VALUE);

/// The fewest bytes an item takes in a blob: a key of one byte after its length, and the length of an empty value.
const MIN_ITEM_BYTES: usize = 3;

/// Why a blob longer than [`MAX_BLOB`] is refused.
const TOO_LONG: DecodeError = DecodeError::TooLarge {
    what: "inventory snapshot size in bytes",
    max: MAX_BLOB as u64,
};

/// Why a row whose value is no blob is refused (only a damaged file holds one: the table is STRICT).
const NO_BLOB: &str = "inventory snapshot that is no blob";

/// Why a blob whose item count the rest of it cannot hold is refused (item 330, BC-702).
const COUNT_BEYOND_BLOB: DecodeError = DecodeError::Invalid("inventory item count beyond the blob");

/// The value of a row's `data` that every read of the table selects in its place (item 330, BC-3327), through
/// [`crate::capped::capped_blob!`] with the named parameter `:max_blob` ([`MAX_BLOB`], bound as [`max_blob`]): the
/// blob when it has at most that many bytes, else -1, unread. [`stored`] decodes what it selects. A macro, so
/// that the statements that use it stay constants.
macro_rules! stored_data {
    () => {
        crate::capped::capped_blob!("data", ":max_blob")
    };
}
pub(crate) use stored_data;

/// [`MAX_BLOB`] as the parameter `:max_blob` of [`stored_data!`].
pub(crate) fn max_blob() -> i64 {
    i64::try_from(MAX_BLOB).unwrap_or(i64::MAX)
}

/// The snapshot taken at `ts` (µs) from a row's value as [`stored_data!`] selects it: a blob is decoded; a blob
/// longer than [`MAX_BLOB`] (selected as -1) and a value that is no blob are refused with their reason.
pub(crate) fn stored(ts: i64, value: ValueRef<'_>) -> Result<Snapshot, DecodeError> {
    match capped(value, TOO_LONG, NO_BLOB)? {
        Some(data) => decode(Timestamp::from_micros(ts), data),
        None => Err(DecodeError::Invalid(NO_BLOB)),
    }
}

/// Encodes a snapshot's items.
pub fn encode(snapshot: &Snapshot) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(VERSION);
    w.varint(snapshot.items().len() as u64);
    for item in snapshot.items() {
        for text in [&item.key, &item.value] {
            w.varint(text.len() as u64);
            w.bytes(text.as_bytes());
        }
    }
    w.into_vec()
}

fn text(r: &mut Reader<'_>, what: &'static str, max: usize) -> Result<String, DecodeError> {
    let n = r.count(what, max as u64)?;
    String::from_utf8(r.bytes(n)?.to_vec()).map_err(|_| DecodeError::Invalid(what))
}

#[cfg(test)]
thread_local! {
    /// Snapshots decoded on this thread (R18-F01: the writer must not decode the whole table per snapshot).
    static DECODED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Decodes a stored snapshot taken at `ts`; a blob longer than [`MAX_BLOB`] is refused before it is read.
pub fn decode(ts: Timestamp, data: &[u8]) -> Result<Snapshot, DecodeError> {
    #[cfg(test)]
    DECODED.with(|d| d.set(d.get() + 1));
    if data.len() > MAX_BLOB {
        return Err(TOO_LONG);
    }
    let mut r = Reader::new(data);
    if r.u8()? != VERSION {
        return Err(DecodeError::Invalid("inventory snapshot version"));
    }
    let n = r.count("inventory items", inventory::MAX_ITEMS as u64)?;
    // Item 330 (BC-702): a count that the rest of the blob cannot hold is refused before the list is allocated, so the
    // list grows with the blob's bytes, not with the count it claims.
    if n > r.remaining() / MIN_ITEM_BYTES {
        return Err(COUNT_BEYOND_BLOB);
    }
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        let key = text(&mut r, "inventory key", inventory::MAX_KEY)?;
        let value = text(&mut r, "inventory value", inventory::MAX_VALUE)?;
        items.push(Item { key, value });
    }
    r.finish()?;
    Snapshot::from_sorted(ts, items).map_err(|_| DecodeError::Invalid("inventory item"))
}

/// The 16 newest rows, for [`latest`].
const LATEST_SQL: &str = concat!(
    "SELECT ts, ",
    stored_data!(),
    " FROM inventory_snapshot ORDER BY id DESC LIMIT 16"
);

/// The last stored snapshot that decodes, among the 16 newest rows (a row that does not decode is skipped), or
/// `None` ([`latest_read`]).
pub fn latest(conn: &Connection) -> rusqlite::Result<Option<Snapshot>> {
    Ok(latest_read(conn)?.snapshot)
}

/// What [`latest_read`] read (item 330).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LatestRead {
    /// The last stored snapshot that decodes, among the 16 newest rows.
    pub snapshot: Option<Snapshot>,
    /// The rows refused before it: those newer than `snapshot`, or every row read when none decodes.
    pub refused: u32,
    /// Why the newest refused row was refused.
    pub reason: Option<DecodeError>,
}

/// [`latest`] with the rows it refused and the newest one's reason. The rows are read one at a time, newest first,
/// until one decodes (item 330: the 16 blobs were all read first).
pub fn latest_read(conn: &Connection) -> rusqlite::Result<LatestRead> {
    let mut st = conn.prepare(LATEST_SQL)?;
    let mut rows = st.query(named_params! { ":max_blob": max_blob() })?;
    let mut read = LatestRead::default();
    while let Some(row) = rows.next()? {
        match stored(row.get(0)?, row.get_ref(1)?) {
            Ok(s) => {
                read.snapshot = Some(s);
                break;
            }
            Err(e) => {
                read.refused = read.refused.saturating_add(1);
                read.reason.get_or_insert(e);
            }
        }
    }
    Ok(read)
}

/// Snapshots stored within `[from, to)` at most (a burst of device changes stores a few).
pub const MAX_HISTORY: usize = 1000;

/// What [`history_with`] read, each snapshot already mapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRead<T> {
    /// The last snapshot taken before the range that decodes (among the 16 newest rows before it).
    pub before: Option<T>,
    /// The snapshots taken within the range, by time.
    pub within: Vec<T>,
    /// More than [`MAX_HISTORY`] rows were stored within the range: the read ended at that many rows, counted
    /// before decoding, so a row that does not decode counts.
    pub truncated: bool,
    /// Rows that did not decode (a blob longer than [`MAX_BLOB`] or a value that is no blob among them, refused
    /// unread): within the range, and before it up to the first one that decodes.
    pub skipped: u32,
    /// Item 519 (BC-3329): why the newest of the rows counted in `skipped` (by time, then id) was refused; `None` when
    /// none was.
    pub reason: Option<DecodeError>,
}

/// A row a history read left out (item 517): when it was taken, and why it was refused (`None`: gone between the
/// choice of the rows and the read of its blob).
pub type LeftOutRow = (Timestamp, Option<DecodeError>);

/// What [`history_with_left_out`] left out, row by row (item 517), for a caller that applies the snapshots of the range
/// only up to a time it learns after the read: the relabel's replay steps the tail after its block only while
/// something that began in the block is open, so it names only the rows taken before the last second it stepped.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LeftOutRows {
    /// Each row counted in [`HistoryRead::skipped`], by time and then id. Those before the range are newer than the
    /// snapshot in effect at its start and among the 16 newest rows before it; those within it are among its first
    /// [`MAX_HISTORY`] rows: at most 1 016 in all.
    pub rows: Vec<LeftOutRow>,
    /// When the read was cut ([`HistoryRead::truncated`]): the time of the first row within the range that it did not
    /// read.
    pub unread_from: Option<Timestamp>,
}

/// The rows a history read left out: those it refused, by time and id ([`Refusals`]), and those gone between the choice
/// of the rows and the read of their blob, counted without a reason (nothing deletes an inventory snapshot, storage.md
/// §10); and each of them, by time and id, for [`LeftOutRows`] (at most the 16 rows before the range and the
/// [`MAX_HISTORY`] within it that the read examines).
struct LeftOut {
    refused: Refusals<(i64, i64)>,
    gone: u32,
    rows: Vec<((i64, i64), Option<DecodeError>)>,
}

impl LeftOut {
    fn new() -> LeftOut {
        LeftOut {
            refused: Refusals::new(),
            gone: 0,
            rows: Vec::new(),
        }
    }

    /// Counts the row of time and id `key`, refused for `why` (`None`: gone).
    fn note(&mut self, key: (i64, i64), why: Option<DecodeError>) {
        match &why {
            Some(e) => self.refused.note(key, e.clone()),
            None => self.gone = self.gone.saturating_add(1),
        }
        self.rows.push((key, why));
    }

    /// [`HistoryRead::skipped`], [`HistoryRead::reason`] and [`LeftOutRows::rows`].
    fn into_parts(mut self) -> (u32, Option<DecodeError>, Vec<LeftOutRow>) {
        let (refused, reason) = self.refused.into_parts();
        // The rows before the range come newest first, those within it oldest first.
        self.rows.sort_by_key(|(key, _)| *key);
        let rows = self
            .rows
            .into_iter()
            .map(|((ts, _), why)| (Timestamp::from_micros(ts), why))
            .collect();
        (refused.saturating_add(self.gone), reason, rows)
    }
}

/// The snapshots in effect over `[from, to)`: the last one taken before `from` and those taken within the range (by
/// time, at most [`MAX_HISTORY`]), each mapped by `f` as soon as it is decoded, so that one decoded snapshot is held
/// at a time (each up to about 4.8 MB at the item limits: 4096 items of 96 + 1024 bytes); rows that do not decode are
/// skipped, and the read says what it left out ([`HistoryRead::truncated`], [`HistoryRead::skipped`] and its reason).
pub fn history_with<T>(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    f: impl FnMut(Snapshot) -> T,
) -> rusqlite::Result<HistoryRead<T>> {
    Ok(history_with_left_out(conn, from, to, f)?.0)
}

/// [`history_with`] with each row it left out and the time of the first row within the range that it did not read
/// ([`LeftOutRows`], item 517).
pub fn history_with_left_out<T>(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    mut f: impl FnMut(Snapshot) -> T,
) -> rusqlite::Result<(HistoryRead<T>, LeftOutRows)> {
    let mut left = LeftOut::new();
    let before = before_with(conn, from, &mut f, &mut left)?;
    let (within, unread) = within_with(conn, from, to, false, &mut f, &mut left)?;
    let (skipped, reason, rows) = left.into_parts();
    Ok((
        HistoryRead {
            before,
            within,
            truncated: unread.is_some(),
            skipped,
            reason,
        },
        LeftOutRows {
            rows,
            unread_from: unread.map(Timestamp::from_micros),
        },
    ))
}

/// [`history_with`] for a reader of the latest data (item 483, review R483-F3): with more than [`MAX_HISTORY`] rows
/// within the range, the newest ones are read and the oldest left out, and `before` is `None`, since the snapshot in
/// effect before the oldest row read is one of those left out. `within` is by time as in [`history_with`].
pub fn history_newest_with<T>(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    mut f: impl FnMut(Snapshot) -> T,
) -> rusqlite::Result<HistoryRead<T>> {
    let mut left = LeftOut::new();
    let (mut within, unread) = within_with(conn, from, to, true, &mut f, &mut left)?;
    within.reverse();
    let truncated = unread.is_some();
    let before = if truncated {
        None
    } else {
        before_with(conn, from, &mut f, &mut left)?
    };
    let (skipped, reason, _) = left.into_parts();
    Ok(HistoryRead {
        before,
        within,
        truncated,
        skipped,
        reason,
    })
}

/// The statements that choose the rows of a history read by their time (R476-B2): `id` and `ts` only, so that the
/// scan and the sort of the table, which has no index on `ts` (one would need a new schema version, which every
/// earlier build refuses to open), carry no snapshot blob; the blobs of the rows chosen are then read by id
/// ([`BLOB_SQL`]). They
/// carried every blob of the table through the scan and its sort, overflow pages included: with a fact that changes
/// every 10 minutes, 144 snapshots a day, kept forever.
const BEFORE_SQL: &str =
    "SELECT id, ts FROM inventory_snapshot WHERE ts < ?1 ORDER BY ts DESC, id DESC LIMIT 16";
const WITHIN_OLDEST_SQL: &str =
    "SELECT id, ts FROM inventory_snapshot WHERE ts >= ?1 AND ts < ?2 ORDER BY ts, id LIMIT ?3";
const WITHIN_NEWEST_SQL: &str = "SELECT id, ts FROM inventory_snapshot WHERE ts >= ?1 AND ts < ?2 \
     ORDER BY ts DESC, id DESC LIMIT ?3";
/// The blob of one chosen row (`:id`), as [`stored_data!`] selects it.
const BLOB_SQL: &str = concat!(
    "SELECT ",
    stored_data!(),
    " FROM inventory_snapshot WHERE id = :id"
);

/// The rows `sql` chooses, (id, ts) in its order.
fn chosen(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<(i64, i64)>> {
    let mut st = conn.prepare(sql)?;
    st.query_map(params, |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// The snapshot of the chosen row `id` taken at `ts`, or why it was refused; `None` when the row is gone.
fn chosen_snapshot(
    blob: &mut rusqlite::Statement<'_>,
    (id, ts): (i64, i64),
) -> rusqlite::Result<Option<Result<Snapshot, DecodeError>>> {
    crate::interrupt::check()?;
    let mut rows = blob.query(named_params! { ":id": id, ":max_blob": max_blob() })?;
    match rows.next()? {
        Some(row) => Ok(Some(stored(ts, row.get_ref(0)?))),
        None => Ok(None),
    }
}

/// The snapshot of the chosen row `(id, ts)` mapped by `f`, or `None` when the row is left out: refused (counted in
/// `left` with its reason, keyed by time and id) or gone.
fn chosen_mapped<T>(
    blob: &mut rusqlite::Statement<'_>,
    (id, ts): (i64, i64),
    f: &mut impl FnMut(Snapshot) -> T,
    left: &mut LeftOut,
) -> rusqlite::Result<Option<T>> {
    Ok(match chosen_snapshot(blob, (id, ts))? {
        Some(Ok(s)) => Some(f(s)),
        Some(Err(why)) => {
            left.note((ts, id), Some(why));
            None
        }
        None => {
            left.note((ts, id), None);
            None
        }
    })
}

/// The last snapshot taken before `from` that decodes, among the 16 newest rows before it, mapped by `f`; the newer
/// rows that do not decode are counted in `left`.
fn before_with<T>(
    conn: &Connection,
    from: Timestamp,
    f: &mut impl FnMut(Snapshot) -> T,
    left: &mut LeftOut,
) -> rusqlite::Result<Option<T>> {
    let rows = chosen(conn, BEFORE_SQL, [from.micros()])?;
    let mut blob = conn.prepare(BLOB_SQL)?;
    for row in rows {
        if let Some(mapped) = chosen_mapped(&mut blob, row, f, left)? {
            return Ok(Some(mapped));
        }
    }
    Ok(None)
}

/// The snapshots taken within `[from, to)`, at most [`MAX_HISTORY`] rows, the oldest first, or the newest first with
/// `newest`, each mapped by `f` as it is decoded; rows that do not decode are counted in `left`. With the time (µs) of
/// the first row in that order that was not read, when more rows were stored than read.
fn within_with<T>(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    newest: bool,
    f: &mut impl FnMut(Snapshot) -> T,
    left: &mut LeftOut,
) -> rusqlite::Result<(Vec<T>, Option<i64>)> {
    // One row more than the limit tells a full read from a read of exactly the limit.
    let limit = i64::try_from(MAX_HISTORY.saturating_add(1)).unwrap_or(i64::MAX);
    let sql = if newest {
        WITHIN_NEWEST_SQL
    } else {
        WITHIN_OLDEST_SQL
    };
    let rows = chosen(conn, sql, (from.micros(), to.micros(), limit))?;
    let unread = rows.get(MAX_HISTORY).map(|(_, ts)| *ts);
    let mut blob = conn.prepare(BLOB_SQL)?;
    let mut within = Vec::new();
    for row in rows.into_iter().take(MAX_HISTORY) {
        within.extend(chosen_mapped(&mut blob, row, f, left)?);
    }
    Ok((within, unread))
}

/// Every row of the table, in id order, for [`each_row`].
const EVERY_ROW_SQL: &str = concat!(
    "SELECT id, ts, ",
    stored_data!(),
    " FROM inventory_snapshot ORDER BY id"
);

/// Reads every stored row, one at a time in id order: each snapshot that decodes is given to `f`, and the rows refused
/// (a blob that does not decode, longer than [`MAX_BLOB`] or no blob, refused unread) are counted with the newest one's
/// reason (item 519, BC-3329). The keys new to the inventory ([`KeysSeen`]) and the store's health report
/// ([`refused_rows`]) read the table this way.
fn each_row(conn: &Connection, mut f: impl FnMut(Snapshot)) -> rusqlite::Result<RowsRefused> {
    let mut st = conn.prepare(EVERY_ROW_SQL)?;
    let mut rows = st.query(named_params! { ":max_blob": max_blob() })?;
    let mut read = 0u64;
    let mut refused = Refusals::new();
    while let Some(row) = rows.next()? {
        read = read.saturating_add(1);
        match stored(row.get(1)?, row.get_ref(2)?) {
            Ok(s) => f(s),
            Err(why) => refused.note(row.get::<_, i64>(0)?, why),
        }
    }
    let (refused, reason) = refused.into_parts();
    Ok(RowsRefused {
        read,
        refused,
        reason,
    })
}

/// The rows of the table that every read of it refuses (item 519, BC-3329): the read of the keys new to the inventory
/// ([`KeysSeen`]), which reads every row; the latest snapshot, a history read and the last names leave out those among
/// the rows they read. For `perfy-collector doctor`. Holds one snapshot at a time.
pub fn refused_rows(conn: &Connection) -> rusqlite::Result<RowsRefused> {
    each_row(conn, |_| ())
}

/// The identity of the stored snapshots (R476-B2): the id and time of the newest row, `None` without one. Rows are
/// only ever added (inventory snapshots are kept forever, storage.md §10) and never changed, so a new identity means
/// a new snapshot. Reads one row through the primary key, where [`summary`] counts every row: the `Inventory`
/// request, which the window sends every 5 s, read the count.
pub fn identity(conn: &Connection) -> rusqlite::Result<Option<(i64, Timestamp)>> {
    conn.query_row(
        "SELECT id, ts FROM inventory_snapshot ORDER BY id DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, Timestamp::from_micros(r.get(1)?))),
    )
    .optional()
}

/// The number of stored snapshots and the time of the last one (reports; reads every row).
pub fn summary(conn: &Connection) -> rusqlite::Result<(u64, Option<Timestamp>)> {
    let (n, last): (i64, Option<i64>) = conn.query_row(
        "SELECT count(*), max(ts) FROM inventory_snapshot",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((
        u64::try_from(n).unwrap_or(0),
        last.map(Timestamp::from_micros),
    ))
}

/// What [`record`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Recorded {
    /// A snapshot row was written (its facts differ from the last stored snapshot, or none was stored).
    pub stored: bool,
    /// Change events written (none for the first snapshot).
    pub changes: usize,
    /// The snapshot differed from the stored one only in flapping facts and was not stored ([`Pace`]).
    pub held: bool,
}

/// A key is flapping when its value changed more than this many times within [`FLAP_WINDOW`] (decision 491): the
/// collector offers a snapshot of the agent's facts at most every 10 minutes per source (`FACTS_INTERVAL`, and the
/// Advice refresh on a pace of its own), so a fact can change up to about 12 times an hour; a person changes a setting
/// or plugs a device a few times a day, while more than 4 changes of one key in an hour is a value that alternates (a
/// display link that drops and comes back, a tampered agent, TM-29).
pub const FLAP_CHANGES: usize = 4;
/// The window over which [`FLAP_CHANGES`] are counted.
pub const FLAP_WINDOW_US: i64 = 3_600_000_000;
/// While keys flap, a snapshot that differs from the stored one only in their values is stored at most once per this
/// time (3 h): at most 8 such snapshots a day where a fact changing every 10 minutes stored up to 288 (R476-B2), so the
/// inventory history, kept forever (DEC-185 RS-2), stays bounded under every history size.
pub const FLAP_PACE_US: i64 = 3 * FLAP_WINDOW_US;

/// The pace of flapping inventory facts (decision 491), kept by the writer beside [`KeysSeen`], in memory only. It
/// counts the changes of each key between the snapshots offered to the store (stored or not), by their times. While
/// a key flaps (more than [`FLAP_CHANGES`] in [`FLAP_WINDOW_US`]), a snapshot that differs from the stored one only in
/// the values of flapping keys is held when the stored one is less than [`FLAP_PACE_US`] old; a change of any other
/// key, a key added or removed (a device added or removed among them) or a `*.count` change, and the first snapshot
/// after the keys settle (at most [`FLAP_CHANGES`] changes in the window again) are stored at once, with the current
/// value of every fact. A writer start begins with no history.
#[derive(Debug, Default)]
pub struct Pace {
    /// The last snapshot offered, stored or not.
    offered: Option<Snapshot>,
    /// Per key, the times of its latest changes, oldest first, at most [`FLAP_CHANGES`] + 1.
    changes: std::collections::BTreeMap<String, std::collections::VecDeque<i64>>,
}

impl Pace {
    pub fn new() -> Pace {
        Pace::default()
    }

    /// Counts the keys that changed from the last offered snapshot to `snapshot`, at its time.
    fn observe(&mut self, snapshot: &Snapshot) {
        let now = snapshot.taken_at.micros();
        if let Some(offered) = &self.offered {
            for c in inventory::diff(offered, snapshot) {
                let times = self.changes.entry(c.key).or_default();
                times.push_back(now);
                while times.len() > FLAP_CHANGES.saturating_add(1) {
                    times.pop_front();
                }
            }
        }
        // Keys without a change in the window carry nothing: forgotten, so the map holds the keys that move.
        self.changes.retain(|_, times| {
            times
                .back()
                .is_some_and(|t| now.saturating_sub(*t) < FLAP_WINDOW_US)
        });
        self.offered = Some(snapshot.clone());
    }

    /// Whether `key` changed more than [`FLAP_CHANGES`] times in the window before `now`.
    fn flapping(&self, key: &str, now: i64) -> bool {
        self.changes.get(key).is_some_and(|times| {
            times.len() > FLAP_CHANGES
                && times
                    .front()
                    .is_some_and(|t| now.saturating_sub(*t) < FLAP_WINDOW_US)
        })
    }

    /// Whether `snapshot` waits: it differs from the stored `previous` only in the values of flapping keys (no device
    /// added or removed), and `previous` is less than [`FLAP_PACE_US`] old.
    fn holds(&self, previous: &Snapshot, snapshot: &Snapshot) -> bool {
        let now = snapshot.taken_at.micros();
        if now.saturating_sub(previous.taken_at.micros()) >= FLAP_PACE_US {
            return false;
        }
        let changes = inventory::diff(previous, snapshot);
        !changes.is_empty()
            && changes.iter().all(|c| {
                c.old.is_some()
                    && c.new.is_some()
                    && !c.key.ends_with(".count")
                    && self.flapping(&c.key, now)
            })
    }
}

/// The keys of every stored snapshot, read from the table once and then kept up to date by the snapshots
/// [`record_with`] stores (R18-F01): the check of keys new to the inventory decodes the table once per writer,
/// not once per snapshot that adds a key. In memory only; no schema change.
#[derive(Debug, Default)]
pub struct KeysSeen(Option<std::collections::BTreeSet<String>>);

impl KeysSeen {
    pub fn new() -> KeysSeen {
        KeysSeen(None)
    }

    /// The keys, read from every stored snapshot on the first call, one row at a time ([`each_row`]). A key that only
    /// a refused row holds is taken as new. The read counts the rows it refuses (item 519, BC-3329); the writer has no
    /// reader to tell, and `perfy-collector doctor` runs the same read ([`refused_rows`]) and reports them.
    fn get(&mut self, conn: &Connection) -> rusqlite::Result<&std::collections::BTreeSet<String>> {
        if self.0.is_none() {
            let mut keys = std::collections::BTreeSet::new();
            each_row(conn, |s| {
                keys.extend(s.items().iter().map(|i| i.key.clone()))
            })?;
            self.0 = Some(keys);
        }
        Ok(self.0.get_or_insert_default())
    }

    /// Adds the keys of a snapshot that was stored.
    fn add(&mut self, snapshot: &Snapshot) {
        if let Some(keys) = &mut self.0 {
            keys.extend(snapshot.items().iter().map(|i| i.key.clone()));
        }
    }
}

/// [`record_with`] with keys read from the table for this call only and no pace history (tests, one-off callers).
pub fn record(conn: &mut Connection, snapshot: &Snapshot) -> rusqlite::Result<Recorded> {
    record_with(conn, snapshot, &mut KeysSeen::new(), &mut Pace::new())
}

/// Stores `snapshot` if its facts differ from the last stored snapshot, with one `InventoryChange` event per
/// differing key, in one transaction. No event for: an indexed key that appears while no key of the previous
/// snapshot, nor of any stored snapshot, has its field ([`new_field`]); a key without an index that appears for the first time in any stored
/// snapshot, device counts included ([`new_key`], LUI-08: a release that adds `system.manufacturer`; DEC-171,
/// LV-02: 0.1.798 adding `battery.count`; `seen` holds the stored keys); a
/// `not_available.*` placeholder ([`is_placeholder`]), which records why a fact is missing, not a fact; a key of the
/// untimed families (`inventory::is_untimed`, R430-F04: `usb`, `platform` and `net.virtual_count`, whose changes
/// would date the user's plugging a device in or starting a VPN or a virtual machine). A snapshot that differs only in
/// flapping facts waits for its pace (`pace`, decision 491).
pub fn record_with(
    conn: &mut Connection,
    snapshot: &Snapshot,
    seen: &mut KeysSeen,
    pace: &mut Pace,
) -> rusqlite::Result<Recorded> {
    let tx = conn.transaction()?;
    let previous = latest(&tx)?;
    store_after(tx, previous, snapshot, (seen, pace))
}

/// The facts of some families read again, to be stored onto the latest stored snapshot (LC-06, N3L-F05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamiliesReading {
    /// The families read again (`perfy_model::inventory::in_any_family`, with their `not_available.<family>`
    /// placeholders).
    pub families: Vec<&'static str>,
    /// A snapshot that holds the facts of these families as read, taken at the time of the reading; its other
    /// facts are not stored.
    pub reading: Snapshot,
}

/// Stores the facts of `reading.families` onto the latest stored snapshot, in one transaction: every other fact
/// comes from that snapshot, so a reading built on an older one never stores the older facts again as change
/// events (N3L-F05), and the row is stamped with the reading's time. Nothing is stored without a stored snapshot,
/// when the latest stored snapshot is newer than the reading (its facts are newer), or when the merged facts are
/// those of the latest; otherwise as [`record_with`].
pub fn record_families_with(
    conn: &mut Connection,
    reading: &FamiliesReading,
    seen: &mut KeysSeen,
    pace: &mut Pace,
) -> rusqlite::Result<Recorded> {
    let tx = conn.transaction()?;
    let Some(previous) = latest(&tx)? else {
        return Ok(Recorded::default());
    };
    if previous.taken_at > reading.reading.taken_at {
        return Ok(Recorded::default());
    }
    let merged = previous.with_families_replaced(
        &reading.families,
        reading.reading.items(),
        reading.reading.taken_at,
    );
    store_after(tx, Some(previous), &merged, (seen, pace))
}

/// The body of [`record_with`]: stores `snapshot` after `previous` (the latest stored, read in `tx`) when its facts
/// differ and it does not wait for the pace of flapping facts, with its change events, and commits.
fn store_after(
    tx: rusqlite::Transaction<'_>,
    previous: Option<Snapshot>,
    snapshot: &Snapshot,
    (seen, pace): (&mut KeysSeen, &mut Pace),
) -> rusqlite::Result<Recorded> {
    pace.observe(snapshot);
    if previous.as_ref().is_some_and(|p| p.same_facts(snapshot)) {
        return Ok(Recorded::default());
    }
    if previous.as_ref().is_some_and(|p| pace.holds(p, snapshot)) {
        return Ok(Recorded {
            held: true,
            ..Recorded::default()
        });
    }
    let changes = match previous {
        None => Vec::new(),
        Some(p) => {
            let known = fields(&p);
            let candidates: Vec<inventory::Change> = inventory::diff(&p, snapshot)
                .into_iter()
                .filter(|c| !is_placeholder(&c.key) && !inventory::is_untimed(&c.key))
                .collect();
            // The stored keys are read only when a key without an index appears, or an indexed key whose field
            // the previous snapshot lacks (R19-F01: reading them for every changed snapshot decoded the whole
            // table once per writer, at each service start).
            if candidates
                .iter()
                .any(|c| new_key(c) || new_field(&known, c))
            {
                let stored = seen.get(&tx)?;
                // Item 447 (BC-3251): a field that an earlier snapshot had is a device coming back, not a fact
                // the collector learned: the only display, back from a standby that removed it, was never
                // recorded as added.
                let stored_fields: std::collections::BTreeSet<String> =
                    stored.iter().filter_map(|k| field(k)).collect();
                candidates
                    .into_iter()
                    .filter(|c| !(new_key(c) && !stored.contains(&c.key)))
                    .filter(|c| {
                        !(new_field(&known, c)
                            && field(&c.key).is_none_or(|f| !stored_fields.contains(&f)))
                    })
                    .collect()
            } else {
                candidates
            }
        }
    };
    tx.execute(
        "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
        (snapshot.taken_at.micros(), encode(snapshot)),
    )?;
    for c in &changes {
        event::insert(
            &tx,
            &Event::InventoryChange {
                ts: snapshot.taken_at,
                key: c.key.clone(),
                old: c.old.clone(),
                new: c.new.clone(),
            },
        )?;
    }
    tx.commit()?;
    seen.add(snapshot);
    Ok(Recorded {
        stored: true,
        changes: changes.len(),
        held: false,
    })
}

/// The field of an indexed key, its numeric segments replaced by `#` (`net.0.alias` -> `net.#.alias`); `None`
/// for a key without an index (`net.count`, `pagefile.mode`).
fn field(key: &str) -> Option<String> {
    let mut indexed = false;
    let parts: Vec<&str> = key
        .split('.')
        .map(|p| {
            if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                indexed = true;
                "#"
            } else {
                p
            }
        })
        .collect();
    indexed.then(|| parts.join("."))
}

/// The fields of the indexed keys of `snapshot`.
fn fields(snapshot: &Snapshot) -> std::collections::BTreeSet<String> {
    snapshot
        .items()
        .iter()
        .filter_map(|i| field(&i.key))
        .collect()
}

/// An indexed key added while no key of the previous snapshot had its field: the collector learned a new fact
/// (a release that adds `gpu.N.name` or `net.N.alias`), not a hardware change, so no event is written (CR-R10-F01:
/// the first snapshot after the upgrade wrote one `(absent) -> <alias>` event per interface), unless an earlier
/// stored snapshot had the field: then the device of a kind that had gone is back (BC-3251, checked by the caller
/// with the stored keys). A key without an index follows [`new_key`]; the collector writes each device count whenever its listing succeeds, 0 included, so
/// a first device of a kind changes a count already recorded, which keeps its event.
fn new_field(known: &std::collections::BTreeSet<String>, c: &inventory::Change) -> bool {
    c.old.is_none() && field(&c.key).is_some_and(|f| !known.contains(&f))
}

/// A `not_available.<family>` key: the collector's note that the agent has not reported the family yet (LUI-08).
fn is_placeholder(key: &str) -> bool {
    key.starts_with("not_available.")
}

/// Whether `c` adds a key without an index other than a query error (`x3d.error`, `power.error`; R18-F04: the
/// first error of a family is a change of state, so an event): such a key is new to the inventory (a release that
/// starts collecting it) unless an earlier snapshot had it, and sets its baseline without an event. Device counts
/// follow the rule (DEC-171, LV-02: the 0.1.798 upgrade wrote `battery.count: (absent) -> 0`); a count recorded
/// before that disappears or comes back keeps its events.
fn new_key(c: &inventory::Change) -> bool {
    c.old.is_none() && field(&c.key).is_none() && !c.key.ends_with(".error")
}

/// The id of the last snapshot row, for tests and diagnostics.
pub fn last_id(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    conn.query_row("SELECT max(id) FROM inventory_snapshot", [], |r| r.get(0))
        .optional()
        .map(Option::flatten)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::db::{Access, open};
    use perfy_testkit::TestDir;
    use perfy_testkit::check;

    fn snap(secs: i64, items: &[(&str, &str)]) -> Snapshot {
        Snapshot::new(
            Timestamp::from_secs(secs),
            items
                .iter()
                .map(|(k, v)| Item::new(k, v).expect("item"))
                .collect(),
        )
        .expect("snapshot")
    }

    #[test]
    fn snapshots_round_trip_and_bad_blobs_are_errors() {
        let s = snap(5, &[("gpu.0.bar_max", "256 MiB"), ("wsl.config", "absent")]);
        let blob = encode(&s);
        assert_eq!(decode(s.taken_at, &blob), Ok(s.clone()));
        let mut longer = blob.clone();
        longer.push(0);
        assert!(decode(s.taken_at, &longer).is_err());
        assert!(decode(s.taken_at, &blob[..blob.len() - 1]).is_err());
        assert!(decode(s.taken_at, &[2, 0]).is_err(), "unknown version");
        // Keys out of order are refused.
        let swapped = [1, 2, 1, b'b', 0, 1, b'a', 0];
        assert!(decode(s.taken_at, &swapped).is_err());
        // An item count above the limit is refused before any allocation.
        assert!(decode(s.taken_at, &[1, 0x81, 0x80, 0x01]).is_err());
    }

    /// A store that is offered snapshots as the writer offers them (one `KeysSeen` and one `Pace`), and the stored
    /// row count.
    struct Offers {
        conn: Connection,
        seen: KeysSeen,
        pace: Pace,
    }

    impl Offers {
        fn new(dir: &TestDir) -> Offers {
            Offers {
                conn: open(&dir.join("perfy.db"), Access::ReadWrite).expect("open"),
                seen: KeysSeen::new(),
                pace: Pace::new(),
            }
        }

        fn offer(&mut self, minute: i64, items: &[(&str, &str)]) -> Recorded {
            record_with(
                &mut self.conn,
                &snap(60 * minute, items),
                &mut self.seen,
                &mut self.pace,
            )
            .expect("offer")
        }

        fn stored(&self) -> u64 {
            summary(&self.conn).expect("summary").0
        }
    }

    /// A display's connection that alternates at `minute` (odd minutes HDMI), beside a fixed fact.
    fn flipping(minute: i64) -> [(&'static str, &'static str); 3] {
        [
            ("cpu.name", "Fixture CPU"),
            (
                "display.0.connection",
                if minute % 2 == 1 {
                    "hdmi"
                } else {
                    "displayport"
                },
            ),
            ("display.count", "1"),
        ]
    }

    /// Decision 491 (R476-B2): a display fact that flips every minute for a day stores a bounded number of snapshots:
    /// the first changes, then one every 3 h while it flaps. Every one of the 1441 was stored before.
    #[test]
    fn a_fact_flipping_every_minute_for_a_day_stores_a_bounded_number_of_snapshots() {
        let dir = TestDir::new("store-inventory-flapping-day");
        let mut store = Offers::new(&dir);
        for minute in 0..=24 * 60 {
            store.offer(minute, &flipping(minute));
        }
        let stored = store.stored();
        assert!(
            stored <= 1 + FLAP_CHANGES as u64 + 8,
            "{stored} snapshots stored in a day"
        );
    }

    /// Decision 491: while a fact flaps, a snapshot that differs only in it waits, but a change of another fact and a
    /// device added are stored at once, with the flapping fact's current value. The flapping snapshot was stored before.
    #[test]
    fn another_facts_change_during_flapping_is_stored_at_once() {
        let dir = TestDir::new("store-inventory-flapping-other");
        let mut store = Offers::new(&dir);
        for minute in 0..31 {
            store.offer(minute, &flipping(minute));
        }
        // The stored one (minute 4) says DisplayPort: HDMI differs in the flapping fact only.
        let held = store.offer(31, &flipping(31));
        let mut changed = flipping(32).to_vec();
        changed[0] = ("cpu.name", "Another CPU");
        let other = store.offer(32, &changed);
        let mut added = flipping(33).to_vec();
        added[2] = ("display.count", "2");
        added.push(("display.1.connection", "hdmi"));
        added.sort_unstable();
        let device = store.offer(33, &added);
        assert_eq!(
            (
                (held.stored, held.held),
                other.stored,
                device.stored,
                latest(&store.conn).expect("latest"),
            ),
            ((false, true), true, true, Some(snap(60 * 33, &added)))
        );
    }

    /// Decision 491: a fact that flipped for four hours and then stays is stored once it settles (at most 4 changes in
    /// the hour again), within the hour after its last change and before the 3 h pace would allow; while it flapped,
    /// one snapshot every 3 h. Every change was stored before.
    #[test]
    fn the_settled_value_is_stored_at_once() {
        let dir = TestDir::new("store-inventory-flapping-settled");
        let mut store = Offers::new(&dir);
        // Even: DisplayPort, which differs from the HDMI stored at minute 185 by the 3 h pace.
        let last_change = 242;
        for minute in 0..=last_change {
            store.offer(minute, &flipping(minute));
        }
        let while_flapping = store.stored();
        let settled_at = (last_change + 1..last_change + 180)
            .find(|minute| store.offer(*minute, &flipping(last_change)).stored);
        assert_eq!(
            (
                while_flapping <= 1 + FLAP_CHANGES as u64 + 2,
                settled_at.is_some_and(|m| m - last_change <= 60),
                latest(&store.conn)
                    .expect("latest")
                    .and_then(|s| s.get("display.0.connection").map(str::to_owned)),
            ),
            (true, true, Some("displayport".to_owned()))
        );
    }

    /// R476-B2: the identity of the stored snapshots changes when a snapshot is stored and only then (a snapshot
    /// with the facts of the latest is not stored); none without a snapshot.
    #[test]
    fn the_identity_changes_only_when_a_snapshot_is_stored() {
        let dir = TestDir::new("store-inventory-identity");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let empty = identity(&conn).expect("identity");
        record(&mut conn, &snap(10, &[("game_mode", "on")])).expect("first");
        let first = identity(&conn).expect("identity");
        record(&mut conn, &snap(20, &[("game_mode", "on")])).expect("same facts");
        let same = identity(&conn).expect("identity");
        record(&mut conn, &snap(30, &[("game_mode", "off")])).expect("changed");
        let changed = identity(&conn).expect("identity");
        assert_eq!(
            [empty, first, same, changed],
            [
                None,
                Some((1, Timestamp::from_secs(10))),
                Some((1, Timestamp::from_secs(10))),
                Some((2, Timestamp::from_secs(30)))
            ]
        );
    }

    /// R476-B2: the statements that choose the rows of a history read select no blob, so neither the scan of the table
    /// nor its sort reads a snapshot's overflow pages, and each chosen blob is read through the primary key.
    #[test]
    fn a_history_read_chooses_its_rows_without_their_blobs() {
        let dir = TestDir::new("store-inventory-plan");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let blob = crate::testutil::query_plan(&conn, BLOB_SQL).join("\n");
        let choosers = [BEFORE_SQL, WITHIN_OLDEST_SQL, WITHIN_NEWEST_SQL];
        assert_eq!(
            (
                choosers.iter().any(|sql| sql.contains("data")),
                blob.contains("USING INTEGER PRIMARY KEY (rowid=?)")
            ),
            (false, true),
            "{blob}"
        );
    }

    /// R476-B2 bench: the history reads, the latest snapshot (item 330: read row by row, where the 16 newest blobs were
    /// read first) and the identity on 2 000 snapshots of about 20 KB (a fact that changes every 10 minutes for two
    /// weeks), against the former statements, which carried every blob through the scan and its sort, and the row
    /// count the `Inventory` request read. Numbers only; an optimized build gives the meaningful ones
    /// (bench_tests.rs).
    #[test]
    fn slow_bench_inventory_history_on_two_weeks_of_flapping_facts() {
        let dir = TestDir::new("store-inventory-bench");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let items: Vec<(String, String)> = (0..400)
            .map(|i| (format!("bench.{i}.value"), format!("{i:040}")))
            .collect();
        let n = 2_000;
        let tx = conn.transaction().expect("tx");
        for k in 0..n {
            let mut these: Vec<(&str, &str)> = items
                .iter()
                .map(|(a, b)| (a.as_str(), b.as_str()))
                .collect();
            these.push(("game_mode", if k % 2 == 0 { "on" } else { "off" }));
            these.sort_unstable();
            let s = snap(600 * k, &these);
            tx.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
                (s.taken_at.micros(), encode(&s)),
            )
            .expect("row");
        }
        tx.commit().expect("commit");
        let (from, to) = (
            Timestamp::from_secs(600 * (n - 200)),
            Timestamp::from_secs(600 * (n - 100)),
        );
        let time = |f: &dyn Fn()| {
            let mut times: Vec<std::time::Duration> = (0..9)
                .map(|_| {
                    let t = std::time::Instant::now();
                    f();
                    t.elapsed()
                })
                .collect();
            times.sort_unstable();
            times[4].as_secs_f64() * 1e3
        };
        let former = |sql: &str, params: (i64, i64, i64)| {
            let mut st = conn.prepare(sql).expect("prepare");
            let rows: Vec<(i64, Vec<u8>)> = st
                .query_map(params, |r| Ok((r.get(0)?, r.get(1)?)))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            rows.len()
        };
        let before_ms = time(&|| {
            former(
                "SELECT ts, data FROM inventory_snapshot WHERE ts >= ?1 AND ts < ?2 \
                 ORDER BY ts DESC, id DESC LIMIT ?3",
                (i64::MIN, from.micros(), 16),
            );
            former(
                "SELECT ts, data FROM inventory_snapshot WHERE ts >= ?1 AND ts < ?2 ORDER BY ts, id LIMIT ?3",
                (from.micros(), to.micros(), 1001),
            );
        });
        let after_ms = time(&|| {
            history_with(&conn, from, to, |s| s.taken_at).expect("history");
        });
        let summary_ms = time(&|| {
            summary(&conn).expect("summary");
        });
        let identity_ms = time(&|| {
            identity(&conn).expect("identity");
        });
        let latest_ms = time(&|| {
            latest(&conn).expect("latest");
        });
        // Item 330: the reads before it, which read each blob whole into a vector: the 16 newest rows at once for the
        // latest snapshot, and each chosen row's blob for a history read.
        let former_latest_ms = time(&|| {
            let mut st = conn
                .prepare("SELECT ts, data FROM inventory_snapshot ORDER BY id DESC LIMIT 16")
                .expect("prepare");
            let rows: Vec<(i64, Vec<u8>)> = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows");
            rows.into_iter()
                .find_map(|(ts, data)| decode(Timestamp::from_micros(ts), &data).ok())
                .expect("a snapshot");
        });
        let former_history_ms = time(&|| {
            let mut blob = conn
                .prepare("SELECT data FROM inventory_snapshot WHERE id = ?1")
                .expect("prepare");
            let mut snapshot = |(id, ts): (i64, i64)| {
                let data: Vec<u8> = blob.query_row([id], |r| r.get(0)).expect("blob");
                decode(Timestamp::from_micros(ts), &data).expect("decode")
            };
            let before = chosen(&conn, BEFORE_SQL, [from.micros()]).expect("before");
            before.first().copied().map(&mut snapshot);
            let within = (from.micros(), to.micros(), 1001);
            for row in chosen(&conn, WITHIN_OLDEST_SQL, within).expect("within") {
                snapshot(row);
            }
        });
        // Item 519: the read of every row that `perfy-collector doctor` makes (and the check of new keys, once per
        // writer).
        let every_row_ms = time(&|| {
            assert_eq!(refused_rows(&conn).expect("every row").refused, 0);
        });
        let size: i64 = conn
            .query_row(
                "SELECT length(data) FROM inventory_snapshot LIMIT 1",
                [],
                |r| r.get(0),
            )
            .expect("size");
        eprintln!(
            "R476-B2 bench, {n} snapshots of {size} B: history (100 rows and the one before) {after_ms:.2} ms \
             (before item 330 {former_history_ms:.2} ms), former statements {before_ms:.2} ms; latest \
             {latest_ms:.3} ms (before item 330 {former_latest_ms:.3} ms); identity {identity_ms:.3} ms, row count \
             {summary_ms:.2} ms; every row (item 519) {every_row_ms:.1} ms"
        );
    }

    /// N3L-F05: a reading of the power family built on an older snapshot is stored onto the latest one: the memory
    /// speed that changed since stays, and the only event is the power plan's.
    #[test]
    fn a_reading_of_some_families_is_stored_onto_the_latest_snapshot_without_its_older_facts() {
        let dir = TestDir::new("store-inventory-families");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let base = [
            ("memory.0.configured_speed", "4800"),
            ("power.plan", "Balanced"),
        ];
        record(&mut conn, &snap(10, &base)).expect("first");
        let newer = [
            ("memory.0.configured_speed", "6000"),
            ("power.plan", "Balanced"),
        ];
        record(&mut conn, &snap(20, &newer)).expect("newer");
        let reading = FamiliesReading {
            families: vec!["power"],
            reading: snap(
                30,
                &[
                    ("memory.0.configured_speed", "4800"),
                    ("power.plan", "High performance"),
                ],
            ),
        };
        let recorded =
            record_families_with(&mut conn, &reading, &mut KeysSeen::new(), &mut Pace::new())
                .expect("reading");
        assert_eq!((recorded.stored, recorded.changes), (true, 1));
        let stored = latest(&conn).expect("latest").expect("a snapshot");
        assert_eq!(
            stored,
            snap(
                30,
                &[
                    ("memory.0.configured_speed", "6000"),
                    ("power.plan", "High performance")
                ]
            )
        );
        let events =
            crate::event::load_range(&conn, Timestamp::from_secs(25), Timestamp::from_secs(40))
                .expect("events");
        let keys: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                Event::InventoryChange { key, .. } => Some(key.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(keys, ["power.plan"]);
    }

    /// N3L-F05: a reading is not stored without a stored snapshot to put it on, nor when the latest stored
    /// snapshot is newer than the reading.
    #[test]
    fn a_reading_older_than_the_latest_snapshot_or_without_one_stores_nothing() {
        let dir = TestDir::new("store-inventory-families-none");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let reading = |secs| FamiliesReading {
            families: vec!["power"],
            reading: snap(secs, &[("power.plan", "High performance")]),
        };
        let (mut seen, mut pace) = (KeysSeen::new(), Pace::new());
        let empty = record_families_with(&mut conn, &reading(15), &mut seen, &mut pace)
            .expect("empty store");
        record(&mut conn, &snap(20, &[("power.plan", "Balanced")])).expect("snapshot");
        let older =
            record_families_with(&mut conn, &reading(15), &mut seen, &mut pace).expect("older");
        assert_eq!((empty.stored, older.stored), (false, false));
        assert_eq!(
            summary(&conn).expect("summary"),
            (1, Some(Timestamp::from_secs(20)))
        );
    }

    /// SG4-F14 (item 330: 10^5 cases, as the other store blobs): arbitrary bytes after the version byte never make
    /// the decoder panic. The count and the first lengths are kept small often enough to reach the items; the guard
    /// checks that the items' decoder refuses a share of the cases (a key or a value that does not read, or items
    /// that break the key rules), so that the campaign does not stop at the count.
    #[test]
    fn snapshot_decoding_never_panics_on_arbitrary_bytes() {
        let mut items_reached = 0u64;
        check("inventory-blob", 100_000, |rng, _| {
            let n = rng.below(300) as usize;
            let mut b = rng.bytes(n);
            if let Some(first) = b.first_mut() {
                *first = VERSION;
            }
            for x in b.iter_mut().skip(1).take(3) {
                if rng.chance(0.7) {
                    *x %= 8;
                }
            }
            match std::panic::catch_unwind(|| decode(Timestamp::from_secs(0), &b)) {
                Ok(Err(
                    DecodeError::Invalid("inventory key" | "inventory value" | "inventory item")
                    | DecodeError::TooLarge {
                        what: "inventory key" | "inventory value",
                        ..
                    },
                )) => items_reached += 1,
                Ok(_) => {}
                Err(_) => return Err("the decoder panicked".to_owned()),
            }
            Ok(())
        });
        // BC-3412: one replayed case reaches the items at most once.
        if perfy_testkit::prop::whole_campaigns() {
            assert!(items_reached > 30_000, "{items_reached} reached the items");
        }
    }

    /// R18-F01: the check of keys new to the inventory reads the stored snapshots once per writer, not once
    /// per snapshot that adds a key: after 200 stored snapshots, 20 snapshots that each add a new key decode
    /// the 200 rows at most once more (plus the latest snapshot of each record), and still write no event for
    /// the new keys.
    #[test]
    fn new_keys_are_checked_without_decoding_every_stored_snapshot_again() {
        let dir = TestDir::new("store-inventory-keys");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = crate::writer::Writer::resume(conn, crate::writer::StagePolicy::default())
            .expect("writer");
        crate::testutil::no_flush(&w);
        // 20 minutes apart: a key that changes more than 4 times an hour would flap (decision 491).
        for t in 0..200 {
            w.record_inventory(&snap(t * 1200, &[("wsl.config", &format!("v{t}"))]))
                .expect("record");
        }
        assert_eq!(summary(w.connection()).expect("summary").0, 200);
        DECODED.with(|d| d.set(0));
        let mut keys = vec![("wsl.config".to_owned(), "v199".to_owned())];
        let mut changes = 0;
        for (i, c) in ('a'..='t').enumerate() {
            keys.push((format!("new{c}.state"), "on".to_owned()));
            let items: Vec<(&str, &str)> =
                keys.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let r = w
                .record_inventory(&snap(240_000 + i as i64, &items))
                .expect("record");
            assert!(r.stored);
            changes += r.changes;
        }
        assert_eq!(changes, 0, "a key new to the inventory writes no event");
        let decoded = DECODED.with(std::cell::Cell::get);
        assert!(decoded <= 200 + 20 + 20, "{decoded} snapshots decoded");
    }

    /// R19-F01: a new writer (a service start) whose first changed snapshot adds no key without an index does not
    /// read the stored keys, so it decodes no more than the latest snapshots, however many are stored.
    #[test]
    fn a_change_of_known_keys_does_not_read_every_stored_snapshot() {
        let dir = TestDir::new("store-inventory-known");
        let path = dir.join("perfy.db");
        {
            let conn = open(&path, Access::ReadWrite).expect("open");
            let mut w = crate::writer::Writer::resume(conn, crate::writer::StagePolicy::default())
                .expect("writer");
            crate::testutil::no_flush(&w);
            // 20 minutes apart, so that the key does not flap (decision 491).
            for t in 0..200 {
                w.record_inventory(&snap(t * 1200, &[("wsl.config", &format!("v{t}"))]))
                    .expect("record");
            }
        }
        let conn = open(&path, Access::ReadWrite).expect("open");
        let mut w = crate::writer::Writer::resume(conn, crate::writer::StagePolicy::default())
            .expect("writer");
        crate::testutil::no_flush(&w);
        DECODED.with(|d| d.set(0));
        let r = w
            .record_inventory(&snap(240_000, &[("wsl.config", "changed")]))
            .expect("record");
        assert_eq!((r.stored, r.changes), (true, 1));
        let decoded = DECODED.with(std::cell::Cell::get);
        assert!(decoded <= 16, "{decoded} snapshots decoded");
    }

    /// The history of a range: the last snapshot before it and those within it, by time.
    #[test]
    fn the_history_of_a_range_starts_with_the_snapshot_in_effect() {
        let dir = TestDir::new("store-inventory-history");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        for (t, v) in [(10, "a"), (20, "b"), (30, "c"), (40, "d")] {
            record(&mut conn, &snap(t, &[("wsl.config", v)])).expect("record");
        }
        let taken = |from: i64, to: i64| {
            let read = history_with(
                &conn,
                Timestamp::from_secs(from),
                Timestamp::from_secs(to),
                |s| s.taken_at.micros() / 1_000_000,
            )
            .expect("history");
            (read.before, read.within)
        };
        assert_eq!(
            (taken(25, 40), taken(0, 15)),
            ((Some(20), vec![30]), (None, vec![10])),
            "the end is exclusive"
        );
    }

    /// Item 517: a history read gives each snapshot to its caller as soon as it is decoded, before it decodes the next
    /// one, so the caller holds one decoded snapshot at a time (a read that kept them held up to `MAX_HISTORY` + 1,
    /// about 4.8 MB each at the item limits): the snapshot before the range, then each one within it.
    #[test]
    fn a_history_read_maps_each_snapshot_before_it_decodes_the_next() {
        let dir = TestDir::new("store-inventory-history-one-at-a-time");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        for (t, v) in [(10, "a"), (20, "b"), (30, "c"), (40, "d"), (50, "e")] {
            record(&mut conn, &snap(t, &[("wsl.config", v)])).expect("record");
        }
        DECODED.with(|d| d.set(0));
        let read = history_with(
            &conn,
            Timestamp::from_secs(25),
            Timestamp::from_secs(60),
            |_| DECODED.with(std::cell::Cell::get),
        )
        .expect("history");
        assert_eq!((read.before, read.within), (Some(1), vec![2, 3, 4]));
    }

    /// Stores raw rows of the inventory table: `(seconds, value)`, a snapshot of `wsl.config` = `value`, or a row
    /// that does not decode for `None`.
    fn raw_rows(conn: &Connection, rows: impl IntoIterator<Item = (i64, Option<String>)>) {
        conn.execute_batch("BEGIN").expect("begin");
        for (t, v) in rows {
            let data = v.map_or_else(
                || vec![0xFF, 0x01],
                |v| encode(&snap(t, &[("wsl.config", &v)])),
            );
            conn.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
                (Timestamp::from_secs(t).micros(), data.as_slice()),
            )
            .expect("row");
        }
        conn.execute_batch("COMMIT").expect("commit");
    }

    /// Item 308: a read of more than `MAX_HISTORY` rows within the range says it was cut, counted on the raw rows:
    /// with a row that does not decode among them, `MAX_HISTORY - 1` snapshots are read and the read is still cut.
    /// Exactly `MAX_HISTORY` rows are not cut.
    #[test]
    fn a_history_read_counts_its_limit_on_the_raw_rows() {
        let dir = TestDir::new("store-inventory-history-limit");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let n = i64::try_from(MAX_HISTORY).expect("limit");
        raw_rows(
            &conn,
            (1..=n + 1).map(|t| (t, (t != 2).then(|| t.to_string()))),
        );
        let read = |to: i64| {
            let r = history_with(
                &conn,
                Timestamp::from_secs(1),
                Timestamp::from_secs(to),
                |s| s.taken_at,
            )
            .expect("history");
            (r.within.len(), r.truncated, r.skipped)
        };
        assert_eq!(
            (read(n + 2), read(n + 1)),
            ((MAX_HISTORY - 1, true, 1), (MAX_HISTORY - 1, false, 1))
        );
    }

    /// R483-F3 (item 483): a read of the newest rows keeps the newest `MAX_HISTORY` of the range, by time, and gives no
    /// snapshot before it when it is cut (the one in effect is among the rows left out); a read that is not cut is the
    /// same as `history_with`'s, the row before the range included, and a row that does not decode is left out and
    /// counted. The oldest-first read of the same range keeps the oldest rows.
    #[test]
    fn a_newest_history_read_keeps_the_newest_rows() {
        let dir = TestDir::new("store-inventory-history-newest");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let n = i64::try_from(MAX_HISTORY).expect("limit");
        raw_rows(
            &conn,
            (0..=n + 1).map(|t| (t, (t != 5).then(|| t.to_string()))),
        );
        let secs = |s: Snapshot| s.taken_at.micros() / 1_000_000;
        let range = |to: i64| (Timestamp::from_secs(1), Timestamp::from_secs(to));
        let (from, to) = range(n + 2);
        let cut = history_newest_with(&conn, from, to, secs).expect("history");
        assert_eq!(
            (
                cut.before,
                cut.within.first().copied(),
                cut.within.last().copied(),
                cut.within.len(),
                cut.truncated,
                cut.skipped
            ),
            (None, Some(2), Some(n + 1), MAX_HISTORY - 1, true, 1)
        );
        assert!(cut.within.windows(2).all(|w| w[0] < w[1]), "by time");
        let oldest = history_with(&conn, from, to, secs).expect("history");
        assert_eq!(
            (oldest.within.last().copied(), oldest.truncated),
            (Some(n), true)
        );
        let (from, to) = range(n + 1);
        assert_eq!(
            history_newest_with(&conn, from, to, secs).expect("history"),
            history_with(&conn, from, to, secs).expect("history"),
            "a read that is not cut"
        );
    }

    /// Item 308: before the range, the newest row that decodes is the one in effect, and the newer rows that do not
    /// decode are counted as skipped.
    #[test]
    fn a_history_read_skips_the_rows_before_the_range_that_do_not_decode() {
        let dir = TestDir::new("store-inventory-history-skipped");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        raw_rows(
            &conn,
            [
                (10, Some("a".to_owned())),
                (20, None),
                (30, Some("c".to_owned())),
            ],
        );
        let r = history_with(
            &conn,
            Timestamp::from_secs(25),
            Timestamp::from_secs(40),
            |s| s.taken_at.micros() / 1_000_000,
        )
        .expect("history");
        assert_eq!(
            r,
            HistoryRead {
                before: Some(10),
                within: vec![30],
                truncated: false,
                skipped: 1,
                reason: Some(DecodeError::Invalid("inventory snapshot version")),
            }
        );
    }

    /// The first snapshot is stored without events; an identical one is not stored again; a difference stores
    /// the snapshot with one change event per key, in the same transaction.
    #[test]
    fn only_differing_snapshots_are_stored_with_one_event_per_change() {
        let dir = TestDir::new("store-inventory");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let a = snap(
            10,
            &[
                ("gpu.0.bar_max", "256 MiB"),
                ("pagefile.mode", "system managed"),
                ("wsl.config", "present"),
            ],
        );
        assert_eq!(
            record(&mut conn, &a).expect("record"),
            Recorded {
                stored: true,
                changes: 0,
                held: false
            }
        );
        let same = snap(
            20,
            &[
                ("gpu.0.bar_max", "256 MiB"),
                ("pagefile.mode", "system managed"),
                ("wsl.config", "present"),
            ],
        );
        assert_eq!(
            record(&mut conn, &same).expect("record"),
            Recorded::default()
        );
        let b = snap(30, &[("gpu.0.bar_max", "16 GiB"), ("wsl.config", "absent")]);
        assert_eq!(
            record(&mut conn, &b).expect("record"),
            Recorded {
                stored: true,
                changes: 3,
                held: false
            }
        );
        assert_eq!(latest(&conn).expect("latest"), Some(b.clone()));
        assert_eq!(
            summary(&conn).expect("summary"),
            (2, Some(Timestamp::from_secs(30)))
        );
        let events = event::load_range(&conn, Timestamp::from_secs(0), Timestamp::from_secs(60))
            .expect("events");
        assert_eq!(
            events,
            [
                Event::InventoryChange {
                    ts: b.taken_at,
                    key: "gpu.0.bar_max".to_owned(),
                    old: Some("256 MiB".to_owned()),
                    new: Some("16 GiB".to_owned()),
                },
                Event::InventoryChange {
                    ts: b.taken_at,
                    key: "pagefile.mode".to_owned(),
                    old: Some("system managed".to_owned()),
                    new: None,
                },
                Event::InventoryChange {
                    ts: b.taken_at,
                    key: "wsl.config".to_owned(),
                    old: Some("present".to_owned()),
                    new: Some("absent".to_owned()),
                },
            ]
        );
    }

    /// CR-R10-F01 (BC-248): a release that adds per-device fields (`gpu.N.name`, `net.N.entity`, `net.N.alias`)
    /// wrote one `(absent) -> value` event per device at the first snapshot after the upgrade. Now none does, the
    /// new `net.count` included (DEC-171); a field the previous snapshot already had keeps its events (a second
    /// interface, a renamed one, a removed one), and so does a count recorded before.
    fn change_keys(conn: &Connection) -> Vec<String> {
        event::load_range(conn, Timestamp::from_secs(0), Timestamp::from_secs(1000))
            .expect("events")
            .into_iter()
            .filter_map(|e| match e {
                Event::InventoryChange { key, old, new, .. } => Some(format!(
                    "{key}: {} -> {}",
                    old.as_deref().unwrap_or("(absent)"),
                    new.as_deref().unwrap_or("(absent)")
                )),
                _ => None,
            })
            .collect()
    }

    /// R18-F04: the first query error of a family (`x3d.error`, `power.error`) is an event, although no stored
    /// snapshot had the key: an error is no field a release starts to collect.
    #[test]
    fn the_first_error_of_a_family_writes_its_event() {
        let dir = TestDir::new("store-inventory-first-error");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        record(&mut conn, &snap(10, &[("x3d.service", "running")])).expect("record");
        record(
            &mut conn,
            &snap(20, &[("x3d.error", "the service query failed")]),
        )
        .expect("record");
        assert_eq!(
            change_keys(&conn),
            [
                "x3d.error: (absent) -> the service query failed",
                "x3d.service: running -> (absent)"
            ]
        );
    }

    /// LUI-08 (BC-248): after an upgrade, keys without an index that no stored snapshot had (`system.manufacturer`)
    /// write no event, a device count included (DEC-171); the agent's first report replaces its `not_available.*`
    /// placeholder without an event; a key seen before still writes its events.
    #[test]
    fn keys_new_to_every_snapshot_and_placeholders_write_no_event() {
        let dir = TestDir::new("store-inventory-new-keys");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let placeholder = (
            "not_available.game_mode",
            "per-user setting, read by the agent",
        );
        record(
            &mut conn,
            &snap(10, &[placeholder, ("wsl.config", "absent")]),
        )
        .expect("record");
        record(
            &mut conn,
            &snap(
                20,
                &[
                    placeholder,
                    ("system.manufacturer", "Micro-Star International Co., Ltd."),
                    ("usb.count", "3"),
                    ("wsl.config", "absent"),
                ],
            ),
        )
        .expect("record");
        assert!(change_keys(&conn).is_empty(), "{:?}", change_keys(&conn));
        let reported = [
            ("game_mode", "on"),
            ("system.manufacturer", "Micro-Star International Co., Ltd."),
            ("usb.count", "3"),
            ("wsl.config", "absent"),
        ];
        record(&mut conn, &snap(30, &reported)).expect("record");
        assert!(change_keys(&conn).is_empty(), "{:?}", change_keys(&conn));
        let mut off = reported;
        off[0] = ("game_mode", "off");
        record(&mut conn, &snap(40, &off)).expect("record");
        let mut gone = off.to_vec();
        gone.remove(0);
        record(&mut conn, &snap(50, &gone)).expect("record");
        record(&mut conn, &snap(60, &off)).expect("record");
        assert_eq!(
            change_keys(&conn),
            [
                "game_mode: on -> off",
                "game_mode: off -> (absent)",
                "game_mode: (absent) -> off",
            ]
        );
    }

    #[test]
    fn fields_new_to_the_inventory_write_no_event() {
        let dir = TestDir::new("store-inventory-new-fields");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        record(
            &mut conn,
            &snap(10, &[("gpu.0.bar_max", "256 MiB"), ("gpu.count", "1")]),
        )
        .expect("record");
        let upgraded = [
            ("gpu.0.bar_max", "256 MiB"),
            ("gpu.0.name", "AMD Radeon RX 7900 XTX"),
            ("gpu.count", "1"),
            ("net.0.alias", "Marie Curie VPN"),
            ("net.0.entity", "net/{12345678-9abc-def0-1234-56789abcdef0}"),
            ("net.count", "1"),
        ];
        assert_eq!(
            record(&mut conn, &snap(20, &upgraded)).expect("record"),
            Recorded {
                stored: true,
                changes: 0,
                held: false
            }
        );
        let mut later = upgraded.to_vec();
        later[3] = ("net.0.alias", "Ethernet");
        later.extend([
            ("net.1.alias", "Wi-Fi"),
            ("net.1.entity", "net/{22345678-9abc-def0-1234-56789abcdef0}"),
        ]);
        later[5] = ("net.count", "2");
        assert_eq!(
            record(&mut conn, &snap(30, &later)).expect("record"),
            Recorded {
                stored: true,
                changes: 4,
                held: false
            }
        );
        let keys: Vec<String> =
            event::load_range(&conn, Timestamp::from_secs(0), Timestamp::from_secs(60))
                .expect("events")
                .into_iter()
                .filter_map(|e| match e {
                    Event::InventoryChange { key, .. } => Some(key),
                    _ => None,
                })
                .collect();
        assert_eq!(
            keys,
            ["net.0.alias", "net.1.alias", "net.1.entity", "net.count"]
        );
    }

    /// Item 447 (BC-3251): the only display, removed by a standby and back after it, writes its removal and its
    /// return: the field of the returning keys is not in the previous snapshot but was in an earlier one. Before,
    /// only the removals were stored (seven in one week, no return).
    #[test]
    fn the_only_device_of_a_kind_coming_back_writes_its_return() {
        let dir = TestDir::new("store-inventory-device-back");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let on = [
            ("display.0.monitor", "ABC 1234"),
            ("display.0.name", "Panel 27"),
            ("gpu.count", "1"),
        ];
        let off = [("gpu.count", "1")];
        record(&mut conn, &snap(10, &on)).expect("first");
        assert_eq!(record(&mut conn, &snap(20, &off)).expect("off").changes, 2);
        assert_eq!(
            record(&mut conn, &snap(30, &on)).expect("back").changes,
            2,
            "the return"
        );
        assert_eq!(
            change_keys(&conn),
            [
                "display.0.monitor: ABC 1234 -> (absent)",
                "display.0.name: Panel 27 -> (absent)",
                "display.0.monitor: (absent) -> ABC 1234",
                "display.0.name: (absent) -> Panel 27"
            ]
        );
    }

    /// R430-F04: a USB device that appears or leaves, a platform device that changes and a change of the virtual
    /// interface count are stored with the snapshot but write no event, whatever the key (count, id, name, error,
    /// more); a change of any other key in the same snapshot still does.
    #[test]
    fn the_untimed_families_write_no_change_event() {
        let dir = TestDir::new("store-inventory-untimed");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let before = [
            ("net.count", "1"),
            ("net.virtual_count", "13"),
            ("pagefile.mode", "automatic"),
            ("platform.0.id", "1022:14D8"),
            ("platform.count", "1"),
            ("usb.count", "0"),
        ];
        record(&mut conn, &snap(10, &before)).expect("record");
        let plugged = [
            ("net.count", "1"),
            ("net.virtual_count", "14"),
            ("pagefile.mode", "automatic"),
            ("platform.0.id", "1022:14D9"),
            ("platform.count", "1"),
            ("usb.0.id", "0B05:19AF"),
            ("usb.0.name", "Example Controller"),
            ("usb.count", "1"),
            ("usb.more", "3"),
        ];
        assert_eq!(
            record(&mut conn, &snap(20, &plugged)).expect("record"),
            Recorded {
                stored: true,
                changes: 0,
                held: false
            },
            "stored, without an event"
        );
        let unplugged = [
            ("net.count", "1"),
            ("net.virtual_count", "13"),
            ("pagefile.mode", "custom"),
            ("platform.0.id", "1022:14D8"),
            ("platform.count", "1"),
            ("usb.count", "0"),
            ("usb.error", "CM_Locate_DevNodeW failed"),
        ];
        assert_eq!(
            record(&mut conn, &snap(30, &unplugged)).expect("record"),
            Recorded {
                stored: true,
                changes: 1,
                held: false
            }
        );
        assert_eq!(change_keys(&conn), ["pagefile.mode: automatic -> custom"]);
    }

    /// LV-02 (DEC-171, BC-248): the 0.1.798 upgrade recorded batteries for the first time and wrote
    /// `battery.count: (absent) -> 0` as a hardware change. A count that no stored snapshot had sets its baseline
    /// without an event; a later change of its value is an event.
    #[test]
    fn a_count_recorded_for_the_first_time_sets_its_baseline() {
        let dir = TestDir::new("store-inventory-first-count");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        record(&mut conn, &snap(10, &[("cpu.name", "AMD Ryzen 9 9950X3D")])).expect("record");
        let upgraded = [("battery.count", "0"), ("cpu.name", "AMD Ryzen 9 9950X3D")];
        assert_eq!(
            record(&mut conn, &snap(20, &upgraded)).expect("record"),
            Recorded {
                stored: true,
                changes: 0,
                held: false
            }
        );
        let mut ups = upgraded;
        ups[0] = ("battery.count", "1");
        record(&mut conn, &snap(30, &ups)).expect("record");
        assert_eq!(change_keys(&conn), ["battery.count: 0 -> 1"]);
    }

    /// LV-02 (DEC-171): a count recorded before that disappears or comes back keeps its events.
    #[test]
    fn a_count_recorded_then_removed_keeps_its_events() {
        let dir = TestDir::new("store-inventory-count-gone");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let cpu = ("cpu.name", "AMD Ryzen 9 9950X3D");
        record(&mut conn, &snap(10, &[cpu])).expect("record");
        record(&mut conn, &snap(20, &[("battery.count", "0"), cpu])).expect("record");
        record(&mut conn, &snap(30, &[cpu, ("disk.count", "3")])).expect("record");
        record(
            &mut conn,
            &snap(40, &[("battery.count", "0"), cpu, ("disk.count", "3")]),
        )
        .expect("record");
        assert_eq!(
            change_keys(&conn),
            [
                "battery.count: 0 -> (absent)",
                "battery.count: (absent) -> 0"
            ]
        );
    }

    #[test]
    fn an_undecodable_row_is_skipped_by_latest() {
        let dir = TestDir::new("store-inventory-bad");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let a = snap(10, &[("a.b", "1")]);
        record(&mut conn, &a).expect("record");
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (20, x'09')",
            [],
        )
        .expect("bad row");
        assert_eq!(latest(&conn).expect("latest"), Some(a));
        assert_eq!(last_id(&conn).expect("id"), Some(2));
    }

    /// Runs one test of this test binary alone in a new process, as `perfy-win`'s `fresh` does (SG1S-F09): a test that
    /// sets a state of the whole process (SQLite's heap limit) runs where no other test does, so that the state
    /// reaches no other test and no other test's work counts against it. Nextest gives each test its own process,
    /// `cargo test` runs them all in one.
    pub(crate) mod fresh {
        const ENV: &str = "PERFY_STORE_FRESH_TEST";

        /// `true` in the process that [`run`] started for the test `name`.
        pub fn is_child(name: &str) -> bool {
            std::env::var(ENV).is_ok_and(|v| v == name)
        }

        /// Runs the test `name` (its full path in this binary) alone in a new process of this test binary and
        /// panics with its output unless exactly that one test ran and passed.
        pub fn run(name: &str) {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([name, "--exact", "--nocapture", "--test-threads", "1"])
                .env(ENV, name)
                .output()
                .expect("the child test process");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("test result: ok. 1 passed"),
                "{name} in its own process:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// The largest snapshot: `MAX_ITEMS` items whose keys and values have the most bytes allowed.
    fn largest_snapshot(secs: i64) -> Snapshot {
        let items = (0..inventory::MAX_ITEMS)
            .map(|i| {
                let key = format!("k{i:0>width$}", width = inventory::MAX_KEY - 1);
                Item::new(&key, &"v".repeat(inventory::MAX_VALUE)).expect("item")
            })
            .collect();
        Snapshot::new(Timestamp::from_secs(secs), items).expect("snapshot")
    }

    /// Item 330: the cap is the size of the largest snapshot, which decodes whole; the decoder refuses one byte more
    /// by its size, before decoding anything (it decoded every item first and then refused the trailing byte).
    #[test]
    fn the_cap_is_the_largest_snapshot_and_a_longer_blob_is_refused_by_its_size() {
        let largest = largest_snapshot(10);
        let mut blob = encode(&largest);
        let fits = (
            blob.len(),
            decode(largest.taken_at, &blob) == Ok(largest.clone()),
        );
        blob.push(0);
        assert_eq!(
            (fits, decode(largest.taken_at, &blob)),
            ((4_599_811, true), Err(TOO_LONG))
        );
        assert_eq!(MAX_BLOB, 4_599_811, "the size the documentation states");
    }

    /// Item 330 (BC-702): an item count that the rest of the blob cannot hold (3 bytes an item at least) is refused
    /// with its own reason before the list is allocated; without the check, 4096 items were reserved and the first
    /// key then read as truncated. A count the rest can hold reaches the items: here a key that is no UTF-8.
    #[test]
    fn an_item_count_beyond_the_blob_is_refused_before_the_list_is_allocated() {
        let at = Timestamp::from_secs(0);
        assert_eq!(
            (
                decode(at, &[VERSION, 0x80, 0x20]),
                decode(at, &[VERSION, 1, 1, 0xff]),
                decode(at, &[VERSION, 1, 1, 0xff, 0])
            ),
            (
                Err(COUNT_BEYOND_BLOB),
                Err(COUNT_BEYOND_BLOB),
                Err(DecodeError::Invalid("inventory key"))
            )
        );
    }

    /// Item 330: what every read selects of a row's value ([`stored_data!`]): a blob of `MAX_BLOB` bytes is read and
    /// decoded, a blob one byte longer is refused by its length with the cap as its reason, and a value that is no
    /// blob (a damaged file's, the table being STRICT: text, an integer, NULL) is refused as such, here in a table
    /// that accepts any value.
    #[test]
    fn the_reads_select_a_blob_up_to_the_cap_and_refuse_the_rest_with_a_reason() {
        let conn = Connection::open_in_memory().expect("memory");
        conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, data)")
            .expect("table");
        conn.execute(
            "INSERT INTO t (data) VALUES (?1)",
            [encode(&largest_snapshot(10))],
        )
        .expect("largest");
        conn.execute(
            "INSERT INTO t (data) VALUES (zeroblob(?1))",
            [max_blob() + 1],
        )
        .expect("one byte more");
        conn.execute_batch("INSERT INTO t (data) VALUES ('text'), (7), (NULL), (x'')")
            .expect("others");
        let mut st = conn
            .prepare(concat!("SELECT ", stored_data!(), " FROM t ORDER BY id"))
            .expect("select");
        let mut rows = st
            .query(named_params! { ":max_blob": max_blob() })
            .expect("rows");
        let mut got = Vec::new();
        while let Some(row) = rows.next().expect("row") {
            got.push(stored(10_000_000, row.get_ref(0).expect("value")).map(|s| s.items().len()));
        }
        let no_blob = Err(DecodeError::Invalid("inventory snapshot that is no blob"));
        assert_eq!(
            got,
            [
                Ok(inventory::MAX_ITEMS),
                Err(TOO_LONG),
                no_blob.clone(),
                no_blob.clone(),
                no_blob,
                Err(DecodeError::Truncated)
            ]
        );
    }

    /// Item 330: the latest read counts the rows it refused before the snapshot it returns, with the newest one's
    /// reason; when none decodes, every row read was refused.
    #[test]
    fn the_latest_read_counts_the_rows_it_refused_with_the_newest_reason() {
        let dir = TestDir::new("store-inventory-latest-refused");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let insert = |conn: &Connection, secs: i64, data: &[u8]| {
            conn.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
                (Timestamp::from_secs(secs).micros(), data),
            )
            .expect("row");
        };
        insert(&conn, 1, &[0]);
        let none = latest_read(&conn).expect("read");
        let valid = snap(10, &[("wsl.config", "absent")]);
        record(&mut conn, &valid).expect("valid");
        insert(&conn, 20, &[0]);
        insert(&conn, 30, &[VERSION, 5]);
        let version = DecodeError::Invalid("inventory snapshot version");
        assert_eq!(
            (none, latest_read(&conn).expect("read")),
            (
                LatestRead {
                    snapshot: None,
                    refused: 1,
                    reason: Some(version)
                },
                LatestRead {
                    snapshot: Some(valid),
                    refused: 2,
                    reason: Some(COUNT_BEYOND_BLOB)
                }
            )
        );
    }

    /// A row of [`refused_store`].
    enum Stored {
        /// A snapshot of `wsl.config` = the value.
        Valid(&'static str),
        /// A blob one byte longer than `MAX_BLOB`, refused unread by its length.
        OverCap,
        /// A blob of version 0, which does not decode.
        Undecodable,
    }

    /// Item 519: a store whose rows are, by time and in id order, a snapshot at 10 s, a blob over the cap at 15 s, a
    /// snapshot at 20 s, a blob that does not decode at 25 s and a snapshot at 30 s.
    fn refused_store(dir: &TestDir) -> Connection {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        for (secs, row) in [
            (10, Stored::Valid("a")),
            (15, Stored::OverCap),
            (20, Stored::Valid("b")),
            (25, Stored::Undecodable),
            (30, Stored::Valid("c")),
        ] {
            let ts = Timestamp::from_secs(secs).micros();
            match row {
                Stored::Valid(v) => conn.execute(
                    "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
                    (ts, encode(&snap(secs, &[("wsl.config", v)]))),
                ),
                Stored::OverCap => conn.execute(
                    "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, zeroblob(?2))",
                    (ts, max_blob() + 1),
                ),
                Stored::Undecodable => conn.execute(
                    "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, x'00')",
                    [ts],
                ),
            }
            .expect("row");
        }
        conn
    }

    /// Item 519 (BC-3329): a history read counts the rows it refused, a blob over the cap and one that does not decode,
    /// before its range and within it, and keeps the reason of the newest of them by time, whichever order it reads
    /// them in: the oldest-first read meets the row over the cap (15 s, before the range) first, the newest-first read
    /// meets it last; both give the reason of the row at 25 s. A range whose only refused row is the one over the cap
    /// gives the cap as the reason.
    #[test]
    fn a_history_read_counts_the_rows_it_refused_with_the_newest_reason() {
        let dir = TestDir::new("store-inventory-history-refused");
        let conn = refused_store(&dir);
        let secs = |s: Snapshot| s.taken_at.micros() / 1_000_000;
        let read = |from: i64, to: i64, newest: bool| {
            let (from, to) = (Timestamp::from_secs(from), Timestamp::from_secs(to));
            let r = if newest {
                history_newest_with(&conn, from, to, secs)
            } else {
                history_with(&conn, from, to, secs)
            }
            .expect("history");
            (r.before, r.within, r.skipped, r.reason)
        };
        let version = DecodeError::Invalid("inventory snapshot version");
        assert_eq!(
            [read(17, 40, false), read(17, 40, true), read(12, 22, false)],
            [
                (Some(10), vec![20, 30], 2, Some(version.clone())),
                (Some(10), vec![20, 30], 2, Some(version)),
                (Some(10), vec![20], 1, Some(TOO_LONG)),
            ]
        );
    }

    /// Item 517: the read with the rows it left out gives each row counted in `skipped` with its time and reason, by
    /// time whatever order it met them in (the row over the cap before the range, then the one within it that does
    /// not decode), and, for a read cut at `MAX_HISTORY` rows of its range, the time of the first row it did not read.
    #[test]
    fn a_history_read_gives_each_row_it_left_out_and_the_first_row_it_did_not_read() {
        let dir = TestDir::new("store-inventory-history-left-out");
        let conn = refused_store(&dir);
        let cut_dir = TestDir::new("store-inventory-history-left-out-cut");
        let many = open(&cut_dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let n = i64::try_from(MAX_HISTORY).expect("limit");
        raw_rows(
            &many,
            (1..=n + 1).map(|t| (t, (t != 2).then(|| t.to_string()))),
        );
        let s = Timestamp::from_secs;
        let left_out = |conn: &Connection, from: i64, to: i64| {
            let (read, left) =
                history_with_left_out(conn, s(from), s(to), |_| ()).expect("history");
            (read.skipped, left)
        };
        let version = DecodeError::Invalid("inventory snapshot version");
        assert_eq!(
            [left_out(&conn, 17, 40), left_out(&many, 1, n + 2)],
            [
                (
                    2,
                    LeftOutRows {
                        rows: vec![(s(15), Some(TOO_LONG)), (s(25), Some(version.clone()))],
                        unread_from: None
                    }
                ),
                (
                    1,
                    LeftOutRows {
                        rows: vec![(s(2), Some(version))],
                        unread_from: Some(s(n + 1))
                    }
                ),
            ]
        );
    }

    /// Item 519 (BC-3329): the read of every row, which the check of keys new to the inventory makes, counts every row
    /// that it refuses (the one over the cap and the one that does not decode) among the rows it read, with the reason
    /// of the newest (by id); a store without a refused row gives none.
    #[test]
    fn the_read_of_every_row_counts_the_rows_it_refused_with_the_newest_reason() {
        let dir = TestDir::new("store-inventory-every-row-refused");
        let conn = refused_store(&dir);
        let clean = TestDir::new("store-inventory-every-row-clean");
        let mut clean = open(&clean.join("perfy.db"), Access::ReadWrite).expect("open");
        record(&mut clean, &snap(10, &[("wsl.config", "absent")])).expect("record");
        assert_eq!(
            (
                refused_rows(&conn).expect("read"),
                refused_rows(&clean).expect("read")
            ),
            (
                RowsRefused {
                    read: 5,
                    refused: 2,
                    reason: Some(DecodeError::Invalid("inventory snapshot version")),
                },
                RowsRefused {
                    read: 1,
                    refused: 0,
                    reason: None,
                }
            )
        );
    }

    /// Item 330: a stored blob longer than `MAX_BLOB` is refused by its length, unread. Under a SQLite heap limit
    /// smaller than the blob, every read of the table (the latest snapshot, a history read, the last names, the keys
    /// a record checks) skips it and reads the snapshot stored before it, and the row's value gives the cap as its
    /// reason; before item 330 each of these reads failed for lack of memory, as they read the blob. In a process of
    /// its own: SQLite's heap limit is the whole process's.
    #[test]
    fn an_oversized_blob_is_refused_without_being_read() {
        const NAME: &str = "inventory::tests::an_oversized_blob_is_refused_without_being_read";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("store-inventory-oversized");
        let path = dir.join("perfy.db");
        let valid = snap(10, &[("gpu.0.name", "a"), ("wsl.config", "absent")]);
        {
            let mut conn = open(&path, Access::ReadWrite).expect("open");
            record(&mut conn, &valid).expect("valid");
            conn.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, zeroblob(?2))",
                (Timestamp::from_secs(20).micros(), max_blob() + 1),
            )
            .expect("oversized");
        }
        let mut conn = open(&path, Access::ReadWrite).expect("open");
        // Reading the blob needs one allocation of more than its size, which the limit always refuses.
        let limit: i64 = conn
            .query_row(
                &format!("PRAGMA hard_heap_limit = {}", max_blob() - 1),
                [],
                |r| r.get(0),
            )
            .expect("heap limit");
        let text = |e: rusqlite::Error| e.to_string();
        let reason = conn
            .query_row(
                concat!(
                    "SELECT ",
                    stored_data!(),
                    " FROM inventory_snapshot WHERE ts = :ts"
                ),
                named_params! { ":ts": Timestamp::from_secs(20).micros(), ":max_blob": max_blob() },
                |r| Ok(stored(0, r.get_ref(0)?).map(|_| ())),
            )
            .map_err(text);
        let reads = (
            latest_read(&conn)
                .map(|r| (r.snapshot.map(|s| s.taken_at), r.refused, r.reason))
                .map_err(text),
            history_with(
                &conn,
                Timestamp::from_secs(0),
                Timestamp::from_secs(30),
                |s| s.taken_at,
            )
            .map(|r| (r.within, r.skipped))
            .map_err(text),
            crate::last_names::last_names(
                &conn,
                &valid,
                std::time::Instant::now() + std::time::Duration::from_secs(60),
            )
            .map(|n| n.names.len())
            .map_err(text),
            // A key without an index that no stored snapshot had: the record reads the keys of every row.
            record(
                &mut conn,
                &snap(
                    30,
                    &[
                        ("gpu.0.name", "a"),
                        ("vbs.state", "on"),
                        ("wsl.config", "absent"),
                    ],
                ),
            )
            .map(|r| r.stored)
            .map_err(text),
        );
        assert_eq!(
            (limit, reason, reads),
            (
                max_blob() - 1,
                Ok(Err(TOO_LONG)),
                (
                    Ok((Some(Timestamp::from_secs(10)), 1, Some(TOO_LONG))),
                    Ok((vec![Timestamp::from_secs(10)], 1)),
                    Ok(0),
                    Ok(true)
                )
            )
        );
    }

    /// Item 330: the latest snapshot is read row by row, newest first, until one decodes, so the rows before it are
    /// not read: under a SQLite heap limit smaller than an older row's blob of `MAX_BLOB` bytes (within the cap, so a
    /// read of that row takes it whole), the newer snapshot is read; reading the 16 newest rows before decoding them
    /// fails for lack of memory. In a process of its own, as the test above.
    #[test]
    fn the_latest_snapshot_is_read_without_the_rows_before_it() {
        const NAME: &str =
            "inventory::tests::the_latest_snapshot_is_read_without_the_rows_before_it";
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("store-inventory-latest-first");
        let path = dir.join("perfy.db");
        let newer = snap(20, &[("gpu.0.name", "a"), ("wsl.config", "absent")]);
        {
            let mut conn = open(&path, Access::ReadWrite).expect("open");
            conn.execute(
                "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, zeroblob(?2))",
                (Timestamp::from_secs(10).micros(), max_blob()),
            )
            .expect("older");
            record(&mut conn, &newer).expect("newer");
        }
        let conn = open(&path, Access::ReadWrite).expect("open");
        let limit: i64 = conn
            .query_row(
                &format!("PRAGMA hard_heap_limit = {}", max_blob() - 1),
                [],
                |r| r.get(0),
            )
            .expect("heap limit");
        assert_eq!(
            (limit, latest(&conn).map_err(|e| e.to_string())),
            (max_blob() - 1, Ok(Some(newer)))
        );
    }

    /// Mutates valid snapshot blobs `cases` times ([`crate::procs::tests::mutate`]: bit flips, extreme varints,
    /// truncations) and, in half of them, inserts 1 to 3 arbitrary bytes after the version byte; decodes each and
    /// returns the counts decoded and refused. The pool holds a snapshot of 64 items, so that most mutations land
    /// past the version byte and the count.
    fn blob_campaign(name: &str, cases: u64) -> (u64, u64) {
        let disks: Vec<Item> = (0..64)
            .map(|i| {
                Item::new(&format!("disk.{i}.model"), &format!("Example disk {i}")).expect("item")
            })
            .collect();
        let pool: Vec<Vec<u8>> = [
            snap(1, &[]),
            snap(1, &[("a.b", "1")]),
            snap(
                1,
                &[
                    ("gpu.0.name", "Example GPU"),
                    ("pagefile.mode", "automatic"),
                    ("wsl.config", "absent"),
                ],
            ),
            Snapshot::new(Timestamp::from_secs(1), disks).expect("snapshot"),
        ]
        .iter()
        .map(encode)
        .collect();
        let (mut decoded, mut refused) = (0u64, 0u64);
        check(name, cases, |rng, _| {
            let payload = &pool[rng.below(pool.len() as u64) as usize];
            let mut blob = crate::procs::tests::mutate(rng, payload);
            if !blob.is_empty() && rng.chance(0.5) {
                // After the version byte, up to the end: garbage inside the items or after them.
                let at = 1 + rng.below(blob.len() as u64) as usize;
                let n = 1 + rng.below(3) as usize;
                blob.splice(at..at, rng.bytes(n));
            }
            match std::panic::catch_unwind(|| decode(Timestamp::from_secs(0), &blob)) {
                Ok(Ok(_)) => decoded += 1,
                Ok(Err(_)) => refused += 1,
                Err(_) => return Err("the decoder panicked".to_owned()),
            }
            Ok(())
        });
        (decoded, refused)
    }

    /// Item 330: mutated snapshot blobs (garbage after the version byte, extreme counts and lengths, truncations)
    /// never make the decoder panic; the guard keeps the campaign from holding vacuously.
    #[test]
    fn mutated_blobs_never_panic() {
        let (decoded, refused) = blob_campaign("inventory-blob-mutation", 100_000);
        // BC-3412: one replayed case is decoded or refused once.
        if perfy_testkit::prop::whole_campaigns() {
            assert!(decoded > 2_500 && refused > 25_000, "{decoded} {refused}");
        }
    }

    /// The parser campaign of conventions.md §2.4 for the snapshot blob.
    #[test]
    fn slow_mutated_blobs_never_panic_in_a_million_cases() {
        let (decoded, refused) = blob_campaign("inventory-blob-mutation-slow", 1_000_000);
        if perfy_testkit::prop::whole_campaigns() {
            assert!(decoded > 25_000 && refused > 250_000, "{decoded} {refused}");
        }
    }
}
