//! Reading process data (storage.md §11): the stored process rows over a range, merged from the sealed
//! `proc_block` rows and the open block (as for samples, a reader on another connection rebuilds the open
//! block from the stage rows with `reader::open_block_from_stage`), and the instances they name.

use crate::open_block::OpenBlock;
use crate::procs::{ProcTick, decode_proc_block};
use crate::quarantine::{CorruptRow, Origin};
use crate::seal::{BLOCK_4H_US, BLOCK_DAY_US, DAILY_ABOVE_PERIOD_US};
use perfy_model::frame::GroupId;
use perfy_model::time::Timestamp;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};

/// The process ticks of a range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcRead {
    /// Ticks in time order (then by group).
    pub ticks: Vec<(GroupId, ProcTick)>,
    /// Sealed process rows that failed to decode (their ticks are missing).
    pub corrupt: Vec<CorruptRow>,
}

/// The process ticks in `[from, to)`: sealed blocks first, then the open block.
pub fn read_procs(
    conn: &Connection,
    open: Option<&OpenBlock>,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<ProcRead> {
    let mut read = ProcRead::default();
    if from >= to {
        return Ok(read);
    }
    for_each_sealed(conn, from, to, &mut read.corrupt, |group, ticks| {
        read.ticks.extend(ticks.into_iter().map(|t| (group, t)));
    })?;
    if let Some(block) = open {
        for group in block.group_ids() {
            crate::interrupt::check()?;
            // Open-block ticks that do not decode fail the read (CR-R5-F01) instead of reading as none.
            let ticks = block.procs(group, from, to).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Blob,
                    Box::new(e),
                )
            })?;
            read.ticks.extend(ticks.into_iter().map(|t| (group, t)));
        }
    }
    read.ticks.sort_by_key(|(g, t)| (t.tick, *g));
    Ok(read)
}

/// Calls `f` with the ticks in `[from, to)` of each sealed process block, one block decoded at a time, in
/// block and group order; blocks that fail to decode are added to `corrupt`.
pub fn for_each_sealed(
    conn: &Connection,
    from: Timestamp,
    to: Timestamp,
    corrupt: &mut Vec<CorruptRow>,
    mut f: impl FnMut(GroupId, Vec<ProcTick>),
) -> rusqlite::Result<()> {
    if from >= to {
        return Ok(());
    }
    // R2-F03: checked before the first block and before each further decode.
    crate::interrupt::check()?;
    let in_range = |t: Timestamp| t >= from && t < to;
    // N3-BOUND (BC-975): only the blocks that overlap the range are decoded. A block holds the ticks of
    // `[block_start, block_start + span)`, where the span (4 h or one day) follows from the group's period,
    // which never changes (`seal::block_span_us`); a block ending at or before `from` is skipped instead of
    // decoded and filtered out, so a one-hour read decodes one or two 4 h blocks per group, not a day of them.
    // A group without a `sample_group` row is read with the widest span.
    let lower_4h = from.micros().saturating_sub(BLOCK_4H_US);
    let lower_day = from.micros().saturating_sub(BLOCK_DAY_US);
    let mut st = conn.prepare(
        "SELECT b.id, b.sample_group, b.block_start, b.data, b.tick_count, b.row_count FROM proc_block b \
         LEFT JOIN sample_group g ON g.id = b.sample_group \
         WHERE b.block_start > ?1 AND b.block_start < ?2 \
         AND b.block_start > (CASE WHEN g.period_us IS NOT NULL AND g.period_us <= ?3 THEN ?4 ELSE ?1 END) \
         ORDER BY b.block_start, b.sample_group",
    )?;
    let mut rows = st.query((lower_day, to.micros(), DAILY_ABOVE_PERIOD_US, lower_4h))?;
    while let Some(r) = rows.next()? {
        crate::interrupt::check()?;
        let id: i64 = r.get(0)?;
        let int = |i| crate::typed::integer_at(r, i);
        // Item 635 (BC-3804, BC-3426): a group that is not a u16 integer, a start that is not an integer, or data
        // that is no blob, makes the block corrupt (left out, moved to quarantine by the daily job), where `get`
        // failed the whole read, and the day's process aggregates with it on every daily run. A block whose group was
        // no u16 was skipped unreported, so it was neither aggregated nor moved, and the raw retention deleted it with
        // its day. A count that is not an integer checks nothing, and the block is read.
        let group = int(1)?.and_then(|g| u16::try_from(g).ok()).map(GroupId);
        let (Some(group), Some(start)) = (group, int(2)?) else {
            corrupt.push(crate::typed::not_integer(
                Origin::ProcBlock,
                id,
                crate::typed::integer_at(r, 2)?,
                from,
            ));
            continue;
        };
        let counts = int(4)?.zip(int(5)?);
        let corrupt_row = |reason: String| CorruptRow {
            origin: Origin::ProcBlock,
            id,
            ts: Timestamp::from_micros(start),
            reason,
        };
        let blob = match r.get_ref(3)? {
            rusqlite::types::ValueRef::Blob(b) => b,
            _ => {
                corrupt.push(corrupt_row("data that is no blob".to_owned()));
                continue;
            }
        };
        match (decode_proc_block(blob), counts) {
            // T4-F06: a block that decodes but disagrees with its row's counts is corrupt too.
            (Ok(ticks), Some((tick_count, row_count)))
                if !counts_match(&ticks, tick_count, row_count) =>
            {
                let rows: usize = ticks.iter().map(|t| t.rows.len()).sum();
                corrupt.push(corrupt_row(format!(
                    "{} ticks and {rows} rows for a row of {tick_count} ticks and {row_count} rows",
                    ticks.len()
                )));
            }
            (Ok(ticks), _) => f(
                group,
                ticks.into_iter().filter(|t| in_range(t.tick)).collect(),
            ),
            (Err(e), _) => corrupt.push(corrupt_row(e.to_string())),
        }
    }
    Ok(())
}

/// What tells a stored process block from another without reading its blob: its row id, start, counts and blob
/// length (SQLite reads the length from the record header, not from the blob's pages).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcBlockId {
    pub id: i64,
    pub block_start: i64,
    pub tick_count: i64,
    pub row_count: i64,
    pub bytes: i64,
}

/// The sealed process blocks of `group` that [`for_each_sealed`] decodes for `[from, to)` (the same rows: test
/// `sealed_blocks_names_the_blocks_a_read_decodes`), by their identity, in block order, without decoding any.
///
/// Item 503: a reader that keeps what it computed from a sealed block uses it again only while the block's identity
/// is unchanged (storage.md §11). A sealed block is written once (`seal::insert_procs` leaves an existing row as it
/// is) and deleted by retention or the quarantine; the format rewrite of an upgrade (`migrate::reencode`) writes the
/// same values again, usually at another length. A pass that rewrites a process block with other values must give it
/// a new row id.
pub fn sealed_blocks(
    conn: &Connection,
    group: GroupId,
    from: Timestamp,
    to: Timestamp,
) -> rusqlite::Result<Vec<ProcBlockId>> {
    if from >= to {
        return Ok(Vec::new());
    }
    crate::interrupt::check()?;
    let lower_4h = from.micros().saturating_sub(BLOCK_4H_US);
    let lower_day = from.micros().saturating_sub(BLOCK_DAY_US);
    let mut st = conn.prepare(
        "SELECT b.id, b.block_start, b.tick_count, b.row_count, octet_length(b.data) FROM proc_block b \
         LEFT JOIN sample_group g ON g.id = b.sample_group \
         WHERE b.sample_group = ?5 AND b.block_start > ?1 AND b.block_start < ?2 \
         AND b.block_start > (CASE WHEN g.period_us IS NOT NULL AND g.period_us <= ?3 THEN ?4 ELSE ?1 END) \
         ORDER BY b.block_start",
    )?;
    let rows = st.query_map(
        (
            lower_day,
            to.micros(),
            DAILY_ABOVE_PERIOD_US,
            lower_4h,
            i64::from(group.0),
        ),
        |r| {
            Ok(ProcBlockId {
                id: r.get(0)?,
                block_start: r.get(1)?,
                // -1, which no row stores, for a count that is not an integer (item 635).
                tick_count: crate::typed::integer_at(r, 2)?.unwrap_or(-1),
                row_count: crate::typed::integer_at(r, 3)?.unwrap_or(-1),
                bytes: r.get(4)?,
            })
        },
    )?;
    rows.collect()
}

/// Whether decoded `ticks` hold exactly `tick_count` ticks and `row_count` rows.
fn counts_match(ticks: &[ProcTick], tick_count: i64, row_count: i64) -> bool {
    let rows = ticks
        .iter()
        .try_fold(0usize, |n, t| n.checked_add(t.rows.len()));
    i64::try_from(ticks.len()).ok() == Some(tick_count)
        && rows.and_then(|n| i64::try_from(n).ok()) == Some(row_count)
}

/// A stored process instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceInfo {
    pub id: i64,
    pub pid: i64,
    pub create_time: i64,
    /// Image name only (DEC-80).
    pub image: String,
    pub parent_pid: i64,
    /// The parent instance's id, when it is known.
    pub parent: Option<i64>,
    pub first_ts: Timestamp,
    pub last_ts: Timestamp,
}

/// The stored instances among `ids` (unknown ids are left out). Item 635 (BC-3747, BC-3804): the image name is decoded
/// lossily (for display; the daily aggregates key an image by its id, [`instance_images`]), a pid, creation time,
/// parent pid or time stored as a real is taken at its floor, and an instance whose pid, creation time, parent pid or
/// times hold no number (a text, a blob, NULL, an infinite real) is left out as unknown (a parent that is not an
/// integer is unknown), where `get` failed the whole read.
pub fn instances(
    conn: &Connection,
    ids: impl IntoIterator<Item = i64>,
) -> rusqlite::Result<BTreeMap<i64, InstanceInfo>> {
    let ids: BTreeSet<i64> = ids.into_iter().collect();
    let mut st = conn.prepare(
        "SELECT i.id, i.pid, i.create_time, g.name, i.parent_pid, i.parent, i.first_ts, i.last_ts \
         FROM proc_instance i JOIN proc_image g ON g.id = i.image WHERE i.id = ?1",
    )?;
    let mut out = BTreeMap::new();
    for id in ids {
        let mut rows = st.query([id])?;
        if let Some(r) = rows.next()? {
            let time = |i| crate::typed::integer_at(r, i);
            let (Some(pid), Some(create_time), Some(parent_pid), Some(first_ts), Some(last_ts)) =
                (time(1)?, time(2)?, time(4)?, time(6)?, time(7)?)
            else {
                continue;
            };
            out.insert(
                id,
                InstanceInfo {
                    id,
                    pid,
                    create_time,
                    image: crate::typed::text_at(r, 3)?,
                    parent_pid,
                    parent: crate::typed::integer_at(r, 5)?,
                    first_ts: Timestamp::from_micros(first_ts),
                    last_ts: Timestamp::from_micros(last_ts),
                },
            );
        }
    }
    Ok(out)
}

/// The image id (`proc_image.id`) of each stored instance among `ids` (unknown ids are left out, and so is an
/// instance whose stored image names no image): what the daily process aggregates key an image by. Item 635
/// (BC-3747, BC-3804): keyed by the name that [`instances`] decodes lossily, the aggregates of an image whose name was
/// not UTF-8 matched no `proc_image` row and were never written, and an instance with a damaged pid, creation time or
/// time was left out with its rows; the `proc_day` mark moved past the day all the same, and the raw retention then
/// deleted the day's process blocks. The image id is a row id, always an integer, and no other column is read.
pub fn instance_images(
    conn: &Connection,
    ids: impl IntoIterator<Item = i64>,
) -> rusqlite::Result<BTreeMap<i64, i64>> {
    let ids: BTreeSet<i64> = ids.into_iter().collect();
    let mut st = conn.prepare(
        "SELECT g.id FROM proc_instance i JOIN proc_image g ON g.id = i.image WHERE i.id = ?1",
    )?;
    let mut out = BTreeMap::new();
    for id in ids {
        let mut rows = st.query([id])?;
        if let Some(r) = rows.next()? {
            out.insert(id, r.get(0)?);
        }
    }
    Ok(out)
}

/// Instances [`instances_at`] returns at most (a PID reused within one second is already rare).
pub const MAX_INSTANCES_AT: usize = 8;

/// The stored instances of `pid` that have a stored row at or around `at` (`first_ts <= at <= last_ts`), at most
/// [`MAX_INSTANCES_AT`], newest first. One indexed lookup, without decoding any process block (BOUND, BC-975: the
/// image of a PID at a second, which a whole block decode answered before).
pub fn instances_at(
    conn: &Connection,
    pid: i64,
    at: Timestamp,
) -> rusqlite::Result<Vec<InstanceInfo>> {
    let mut st = conn.prepare(
        "SELECT i.id, i.pid, i.create_time, g.name, i.parent_pid, i.parent, i.first_ts, i.last_ts \
         FROM proc_instance i JOIN proc_image g ON g.id = i.image \
         WHERE i.pid = ?1 AND i.first_ts <= ?2 AND i.last_ts >= ?2 ORDER BY i.create_time DESC LIMIT ?3",
    )?;
    let rows = st.query_map((pid, at.micros(), MAX_INSTANCES_AT as i64), |r| {
        Ok(InstanceInfo {
            id: r.get(0)?,
            pid: r.get(1)?,
            create_time: r.get(2)?,
            image: r.get(3)?,
            parent_pid: r.get(4)?,
            parent: r.get(5)?,
            first_ts: Timestamp::from_micros(r.get(6)?),
            last_ts: Timestamp::from_micros(r.get(7)?),
        })
    })?;
    rows.collect()
}

/// The resource that orders [`top`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopBy {
    /// CPU time over the range.
    Cpu,
    /// Largest private bytes over the range.
    Memory,
    /// I/O bytes read and written over the range.
    Io,
}

/// One image in [`top`]: the stored rows of its instances summed over the range.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TopEntry {
    /// Image name only (DEC-80).
    pub image: String,
    pub instances: u64,
    /// Stored rows (one instance at one tick).
    pub rows: u64,
    /// CPU time, 100 ns units.
    pub cpu_time: i64,
    /// Largest private bytes of one instance at one tick.
    pub private_max: i64,
    /// I/O bytes read and written.
    pub io_bytes: i64,
}

/// The top processes of a range ([`top`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TopProcesses {
    /// Ticks with process data in the range.
    pub ticks: u64,
    /// CPU time of every process (stored rows and "other" buckets), 100 ns units: the base of CPU shares.
    pub total_cpu_time: i64,
    /// I/O bytes of every process.
    pub total_io_bytes: i64,
    /// The first `limit` images by the chosen resource (ties by name).
    pub entries: Vec<TopEntry>,
    /// Images beyond the limit.
    pub more_images: u64,
    /// Sealed process rows that failed to decode (their ticks are missing).
    pub corrupt: Vec<CorruptRow>,
}

/// Most images [`top`] lists.
pub const MAX_TOP: usize = 100;

/// The images with the most CPU time, private bytes or I/O over `[from, to)`, at most `limit` (capped at
/// [`MAX_TOP`]). Values are the stored ones: CPU time exact, memory to 1 MiB, I/O to 1 KiB.
pub fn top(
    conn: &Connection,
    open: Option<&OpenBlock>,
    from: Timestamp,
    to: Timestamp,
    by: TopBy,
    limit: usize,
) -> rusqlite::Result<TopProcesses> {
    use crate::procs::{IO_LSB_B, MEMORY_LSB_B};
    let read = read_procs(conn, open, from, to)?;
    let ids = read
        .ticks
        .iter()
        .flat_map(|(_, t)| t.rows.iter().map(|r| r.instance));
    let known = instances(conn, ids)?;
    let scale = |v: i64, lsb: u64| v.saturating_mul(i64::try_from(lsb).unwrap_or(i64::MAX));
    let mut out = TopProcesses {
        ticks: read.ticks.len() as u64,
        corrupt: read.corrupt,
        ..TopProcesses::default()
    };
    let mut images: BTreeMap<String, (BTreeSet<i64>, TopEntry)> = BTreeMap::new();
    for (_, t) in &read.ticks {
        out.total_cpu_time = out.total_cpu_time.saturating_add(t.other.cpu_time);
        out.total_io_bytes = out
            .total_io_bytes
            .saturating_add(scale(t.other.io_bytes, IO_LSB_B));
        for r in &t.rows {
            let image = known
                .get(&r.instance)
                .map_or_else(|| "?".to_owned(), |i| i.image.clone());
            let (seen, e) = images.entry(image).or_default();
            seen.insert(r.instance);
            e.rows += 1;
            let cpu = r.cpu_time.unwrap_or(0);
            let io = scale(
                r.io_read
                    .unwrap_or(0)
                    .saturating_add(r.io_write.unwrap_or(0)),
                IO_LSB_B,
            );
            e.cpu_time = e.cpu_time.saturating_add(cpu);
            e.private_max = e.private_max.max(scale(r.private_bytes, MEMORY_LSB_B));
            e.io_bytes = e.io_bytes.saturating_add(io);
            out.total_cpu_time = out.total_cpu_time.saturating_add(cpu);
            out.total_io_bytes = out.total_io_bytes.saturating_add(io);
        }
    }
    let mut entries: Vec<TopEntry> = images
        .into_iter()
        .map(|(image, (seen, mut e))| {
            e.image = image;
            e.instances = seen.len() as u64;
            e
        })
        .collect();
    sort_top(&mut entries, by);
    let limit = limit.min(MAX_TOP);
    out.more_images = entries.len().saturating_sub(limit) as u64;
    entries.truncate(limit);
    out.entries = entries;
    Ok(out)
}

/// Orders entries by the resource, largest first, ties by image name.
fn sort_top(entries: &mut [TopEntry], by: TopBy) {
    let key = |e: &TopEntry| match by {
        TopBy::Cpu => e.cpu_time,
        TopBy::Memory => e.private_max,
        TopBy::Io => e.io_bytes,
    };
    entries.sort_by(|a, b| key(b).cmp(&key(a)).then_with(|| a.image.cmp(&b.image)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{
        BASE, DAY, HOUR, SECOND, TestRow, fixture, frame, no_flush, proc_section, ts,
    };
    use crate::writer::StagePolicy;
    use perfy_model::frame::SampleFlags;
    use perfy_testkit::{Rng, TestDir, check};

    const G1: GroupId = GroupId(1);
    const IMAGES: [&str; 4] = ["cargo.exe", "rustc.exe", "link.exe", "svchost.exe"];

    /// Random rows of up to six instances of four images.
    fn random_rows(rng: &mut Rng) -> Vec<TestRow> {
        let mut rows = Vec::new();
        for k in 0..6u64 {
            if rng.chance(0.6) {
                rows.push((
                    100 + k,
                    k as i64,
                    4,
                    IMAGES[(k % 4) as usize],
                    rng.range_i64(0, 1_000) * 156_250,
                    (rng.range_i64(1, 500) as u64) << 20,
                    (rng.range_i64(0, 64) as u64) << 10,
                ));
            }
        }
        rows
    }

    /// T4-F06 (BC-793): a sealed process block whose decoded ticks or rows differ from its row's `tick_count` or
    /// `row_count` is reported corrupt, and none of its ticks is read.
    #[test]
    fn a_block_that_disagrees_with_its_counts_is_reported_corrupt() {
        for column in ["tick_count", "row_count"] {
            let dir = TestDir::new("proc-counts");
            let (mut w, series) = fixture(dir.path(), StagePolicy::default());
            no_flush(&w);
            let s = series[&G1][0];
            let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
            // Ten ticks before the 4 h boundary (sealed when the next block starts), one after it.
            let ticks: Vec<i64> = (0..10)
                .map(|i| BASE + 4 * HOUR - (10 - i) * SECOND)
                .chain([BASE + 4 * HOUR])
                .collect();
            for tick in &ticks {
                let f = frame(G1, *tick, &[(s, Some(1.0), SampleFlags::NONE)]);
                w.accept_with_processes(&f, Some(&proc_section(G1, *tick, &rows)))
                    .expect("accept");
            }
            w.connection()
                .execute(
                    &format!("UPDATE proc_block SET {column} = {column} + 1"),
                    [],
                )
                .expect("update");
            let read =
                read_procs(w.connection(), None, ts(BASE), ts(BASE + 5 * HOUR)).expect("read");
            assert_eq!(
                (read.ticks.len(), read.corrupt.len()),
                (0, 1),
                "{column}: {:?}",
                read.corrupt
            );
        }
    }

    /// BOUND (BC-975): `instances_at` finds the instance of a PID from its stored span, newest first when the PID
    /// was reused, and nothing outside the spans.
    #[test]
    fn the_instance_of_a_pid_at_a_second_comes_from_its_stored_span() {
        let dir = TestDir::new("proc-instances-at");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let s = series[&G1][0];
        for i in 0..20 {
            let tick = BASE + i * SECOND;
            // PID 100 is cargo.exe for ten seconds, then a new rustc.exe (another start time).
            let rows: Vec<TestRow> = if i < 10 {
                vec![(100, 1, 4, "cargo.exe", 0, 1 << 20, 0)]
            } else {
                vec![(100, 2, 4, "rustc.exe", 0, 1 << 20, 0)]
            };
            let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
            w.accept_with_processes(&f, Some(&proc_section(G1, tick, &rows)))
                .expect("accept");
        }
        w.stage().expect("stage");
        let images = |t: i64| -> Vec<String> {
            instances_at(w.connection(), 100, ts(t))
                .expect("read")
                .into_iter()
                .map(|i| i.image)
                .collect()
        };
        assert_eq!(images(BASE + 3 * SECOND), ["cargo.exe"]);
        assert_eq!(images(BASE + 15 * SECOND), ["rustc.exe"]);
        assert!(images(BASE + 30 * SECOND).is_empty(), "after the spans");
        assert!(
            instances_at(w.connection(), 7, ts(BASE))
                .expect("read")
                .is_empty(),
            "another PID"
        );
    }

    /// N3-BOUND (BC-975): a read decodes only the sealed blocks that overlap its range. Every sealed block is
    /// made corrupt; a one-hour read of the second day reports only the 4 h block of the 1 Hz group and the
    /// daily block of the 0.5 Hz group it overlaps, so the blocks of the day before were not decoded.
    #[test]
    fn a_read_decodes_only_the_blocks_that_overlap_it() {
        const G2: GroupId = GroupId(2);
        let dir = TestDir::new("proc-overlap");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
        // One tick per hour over two days and an hour: twelve sealed 4 h blocks of group 1, two daily blocks
        // of group 2.
        for h in 0..49 {
            let tick = BASE + h * HOUR;
            for group in [G1, G2] {
                let s = series[&group][0];
                let f = frame(group, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
                w.accept_with_processes(&f, Some(&proc_section(group, tick, &rows)))
                    .expect("accept");
            }
        }
        w.connection()
            .execute("UPDATE proc_block SET tick_count = tick_count + 1", [])
            .expect("update");
        let blocks: i64 = w
            .connection()
            .query_row("SELECT count(*) FROM proc_block", [], |r| r.get(0))
            .expect("count");
        assert_eq!(blocks, 12 + 2, "sealed blocks");
        // 08:30-09:30 of the second day: the 4 h block 08:00 of group 1, the daily block of day 2 of group 2.
        let from = BASE + DAY + 8 * HOUR + 30 * 60 * SECOND;
        let read = read_procs(w.connection(), None, ts(from), ts(from + HOUR)).expect("read");
        let mut got: Vec<i64> = read.corrupt.iter().map(|c| c.ts.micros() - BASE).collect();
        got.sort_unstable();
        assert_eq!(got, vec![DAY, DAY + 8 * HOUR], "{:?}", read.corrupt);
    }

    /// Item 503: `sealed_blocks` names exactly the blocks of its group that a read of the same range decodes, with
    /// their stored counts and blob lengths, for a 4 h group, a daily group and a group without its `sample_group`
    /// row (read with the widest span). Every block is made corrupt, so a read reports each block it decoded.
    #[test]
    fn sealed_blocks_names_the_blocks_a_read_decodes() {
        const G2: GroupId = GroupId(2);
        let dir = TestDir::new("proc-sealed-blocks");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
        // One tick per hour over three days and an hour: 4 h blocks of group 1, daily blocks of group 2.
        for h in 0..73 {
            let tick = BASE + h * HOUR;
            for group in [G1, G2] {
                let s = series[&group][0];
                let f = frame(group, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
                w.accept_with_processes(&f, Some(&proc_section(group, tick, &rows)))
                    .expect("accept");
            }
        }
        w.connection()
            .execute("UPDATE proc_block SET tick_count = tick_count + 1", [])
            .expect("update");
        let compare = |w: &crate::writer::Writer, rng: &mut perfy_testkit::Rng| {
            let conn = w.connection();
            let from = BASE + rng.range_i64(-DAY / SECOND, 3 * DAY / SECOND) * SECOND;
            let to = from + rng.range_i64(0, 2 * DAY / SECOND) * SECOND;
            let read = read_procs(conn, None, ts(from), ts(to)).map_err(|e| e.to_string())?;
            let decoded: BTreeSet<i64> = read.corrupt.iter().map(|c| c.id).collect();
            for group in [G1, G2] {
                let named =
                    sealed_blocks(conn, group, ts(from), ts(to)).map_err(|e| e.to_string())?;
                let stored: Vec<ProcBlockId> = named
                    .iter()
                    .map(|b| {
                        conn.query_row(
                            "SELECT id, block_start, tick_count, row_count, length(data) FROM proc_block \
                             WHERE id = ?1 AND sample_group = ?2",
                            (b.id, i64::from(group.0)),
                            |r| {
                                Ok(ProcBlockId {
                                    id: r.get(0)?,
                                    block_start: r.get(1)?,
                                    tick_count: r.get(2)?,
                                    row_count: r.get(3)?,
                                    bytes: r.get(4)?,
                                })
                            },
                        )
                    })
                    .collect::<Result<_, _>>()
                    .map_err(|e| e.to_string())?;
                let of_group: BTreeSet<i64> = {
                    let mut st = conn
                        .prepare("SELECT id FROM proc_block WHERE sample_group = ?1")
                        .map_err(|e| e.to_string())?;
                    st.query_map([i64::from(group.0)], |r| r.get(0))
                        .map_err(|e| e.to_string())?
                        .collect::<Result<_, _>>()
                        .map_err(|e| e.to_string())?
                };
                let want: BTreeSet<i64> = decoded.intersection(&of_group).copied().collect();
                let got: BTreeSet<i64> = named.iter().map(|b| b.id).collect();
                if got != want || stored != named {
                    return Err(format!(
                        "{group:?} [{from}, {to}): named {named:?}, decoded {want:?}, stored {stored:?}"
                    ));
                }
            }
            Ok(())
        };
        check("proc-sealed-blocks", 64, |rng, _| compare(&w, rng));
        w.connection()
            .execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM sample_group WHERE id = 1;")
            .expect("delete the group row");
        check("proc-sealed-blocks-no-group", 32, |rng, _| compare(&w, rng));
    }

    /// BOUND-FOLLOW (BC-975): a group without a `sample_group` row is read with the widest span (one day), so
    /// no tick is lost: its rows in the range are read, and the blocks that start less than a day before the
    /// range are decoded rather than skipped as 4 h blocks would be. A read starting on the end of a 4 h block
    /// of a known group does not decode that block.
    #[test]
    fn a_group_without_its_row_is_read_with_the_widest_span() {
        let dir = TestDir::new("proc-no-group");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let rows: Vec<TestRow> = vec![(100, 1, 4, "cargo.exe", 156_250, 1 << 20, 0)];
        // One tick per hour from day 0 00:00 to day 1 12:00: sealed 4 h blocks of group 1 up to day 1 08:00.
        for h in 0..37 {
            let tick = BASE + h * HOUR;
            let s = series[&G1][0];
            let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
            w.accept_with_processes(&f, Some(&proc_section(G1, tick, &rows)))
                .expect("accept");
        }
        let hours = |w: &crate::writer::Writer, from: i64, to: i64| -> Vec<i64> {
            read_procs(
                w.connection(),
                None,
                ts(BASE + from * HOUR),
                ts(BASE + to * HOUR),
            )
            .expect("read")
            .ticks
            .iter()
            .map(|(_, t)| (t.tick.micros() - BASE) / HOUR)
            .collect()
        };
        assert_eq!(hours(&w, 28, 30), [28, 29], "on the end of a 4 h block");
        let corrupt = |w: &crate::writer::Writer, from: i64, to: i64| -> Vec<i64> {
            let read = read_procs(
                w.connection(),
                None,
                ts(BASE + from * HOUR),
                ts(BASE + to * HOUR),
            )
            .expect("read");
            let mut got: Vec<i64> = read
                .corrupt
                .iter()
                .map(|c| (c.ts.micros() - BASE) / HOUR)
                .collect();
            got.sort_unstable();
            got
        };
        w.connection()
            .execute("UPDATE proc_block SET tick_count = tick_count + 1", [])
            .expect("update");
        assert_eq!(
            corrupt(&w, 28, 29),
            [28],
            "the block of day 1 00:00 ends where the read starts"
        );
        w.connection()
            .execute("UPDATE proc_block SET tick_count = tick_count - 1", [])
            .expect("restore");
        w.connection()
            .execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM sample_group WHERE id = 1;")
            .expect("delete the group row");
        assert_eq!(hours(&w, 33, 34), [33], "the rows in the range are read");
        w.connection()
            .execute("UPDATE proc_block SET tick_count = tick_count + 1", [])
            .expect("update");
        assert_eq!(
            corrupt(&w, 33, 34),
            [12, 16, 20, 24, 28, 32],
            "every block starting less than a day before the range"
        );
    }

    /// `top` equals a naive aggregation of the rows written, across a seal and the open block, for every
    /// resource.
    #[test]
    fn top_equals_a_naive_aggregation_of_the_rows() {
        check("proc-top-oracle", 8, |rng, _| {
            let dir = TestDir::new("proc-top");
            let (mut w, series) = fixture(dir.path(), StagePolicy::default());
            no_flush(&w);
            let s = series[&G1][0];
            let start = BASE + 4 * HOUR - 50 * SECOND;
            let mut all: Vec<(i64, Vec<TestRow>)> = Vec::new();
            for i in 0..100 {
                let tick = start + i * SECOND;
                let rows = random_rows(rng);
                let f = frame(G1, tick, &[(s, Some(1.0), SampleFlags::NONE)]);
                let section = proc_section(G1, tick, &rows);
                w.accept_with_processes(&f, Some(&section))
                    .map_err(|e| e.to_string())?;
                all.push((tick, rows));
            }
            let (from, to) = (start + 20 * SECOND, start + 90 * SECOND);
            let in_range: Vec<&(i64, Vec<TestRow>)> =
                all.iter().filter(|(t, _)| *t >= from && *t < to).collect();
            for by in [TopBy::Cpu, TopBy::Memory, TopBy::Io] {
                let got = top(w.connection(), Some(w.block()), ts(from), ts(to), by, 3)
                    .map_err(|e| e.to_string())?;
                let mut naive: BTreeMap<&str, (BTreeSet<u64>, TopEntry)> = BTreeMap::new();
                for (_, rows) in &in_range {
                    for (pid, _, _, image, cpu, private, read) in rows {
                        let (seen, e) = naive.entry(image).or_default();
                        seen.insert(*pid);
                        e.rows += 1;
                        e.cpu_time += cpu;
                        e.private_max = e.private_max.max(*private as i64);
                        e.io_bytes += *read as i64;
                    }
                }
                let mut naive: Vec<TopEntry> = naive
                    .into_iter()
                    .map(|(image, (seen, mut e))| {
                        e.image = image.to_owned();
                        e.instances = seen.len() as u64;
                        e
                    })
                    .collect();
                sort_top(&mut naive, by);
                let total_cpu: i64 = naive.iter().map(|e| e.cpu_time).sum();
                let more = naive.len().saturating_sub(3) as u64;
                naive.truncate(3);
                if got.entries != naive
                    || got.ticks != in_range.len() as u64
                    || got.more_images != more
                {
                    return Err(format!("{by:?}: {:?} against {naive:?}", got.entries));
                }
                if got.total_cpu_time != total_cpu {
                    return Err(format!(
                        "{by:?}: total CPU {} against {total_cpu}",
                        got.total_cpu_time
                    ));
                }
            }
            Ok(())
        });
    }

    /// Item 634 (BC-3745): a TEXT value in the `data` column of a process block (STRICT checks a type only on write)
    /// is named by its byte length, `octet_length()` from the record header, without being read: under a SQLite
    /// heap limit of 2 MiB, a TEXT of 3 MiB gives its identity where `length()` read it whole and failed for lack of
    /// memory. In a process of its own, as the heap limit is the process's.
    #[test]
    fn a_text_value_in_a_process_block_is_named_without_being_read() {
        use crate::inventory::tests::fresh;
        const NAME: &str =
            "proc_query::tests::a_text_value_in_a_process_block_is_named_without_being_read";
        const TEXT: i64 = 3 * 1024 * 1024;
        if !fresh::is_child(NAME) {
            return fresh::run(NAME);
        }
        let dir = TestDir::new("proc-text-block");
        let (w, _) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        w.connection()
            .execute(
                "INSERT INTO proc_block (sample_group, block_start, tick_count, row_count, data) \
                 VALUES (1, ?1, 1, 1, zeroblob(3))",
                [BASE],
            )
            .expect("block");
        drop(w);
        let path = dir.join("perfy.db");
        // Only STRICT goes: the column keeps the TEXT as it is.
        let changed = crate::testutil::loosened(
            &path,
            "proc_block",
            ("BLOB", "BLOB"),
            &format!("UPDATE proc_block SET data = printf('%.*c', {TEXT}, 'x')"),
        );
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        let limit = crate::testutil::heap_limit(&conn, 2 * 1024 * 1024);
        let named = sealed_blocks(&conn, G1, ts(BASE), ts(BASE + DAY))
            .map(|blocks| blocks.iter().map(|b| b.bytes).collect::<Vec<_>>())
            .map_err(|e| e.to_string());
        assert_eq!(
            (changed, limit, named),
            (1, 2 * 1024 * 1024, Ok(vec![TEXT])),
            "the TEXT set; the heap limit set; the block named by its length"
        );
    }
}
