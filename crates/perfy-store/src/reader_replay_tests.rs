//! A reader's rebuild of the open block from the stage rows, and the latest sample of a series.

use super::*;
use crate::db::{Access, open};
use crate::testutil::{
    BASE, HOUR, Oracle, SECOND, Stored, fixture, frame, no_flush, random_frame, stored, ts,
};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::SampleFlags;
use perfy_testkit::{TestDir, check};
use std::collections::BTreeMap;

const G1: GroupId = GroupId(1);

/// The open block's samples that are valid or flagged, per group and tick.
fn normalized(block: &OpenBlock) -> Stored {
    let mut out = Stored::new();
    for group in block.group_ids() {
        let Some((ticks, columns)) = block.group(group) else {
            continue;
        };
        let columns: Vec<(SeriesId, Vec<ChunkSample>)> =
            columns.iter().map(|(id, c)| (*id, c.to_vec())).collect();
        for (i, tick) in ticks.iter().enumerate() {
            let samples = columns
                .iter()
                .map(|(id, c)| (*id, c[i]))
                .filter(|(_, s)| !is_unset(s))
                .collect();
            out.entry(group).or_default().push((*tick, samples));
        }
    }
    out
}

fn reader(dir: &TestDir) -> Connection {
    open(&dir.join("perfy.db"), Access::ReadOnly).expect("reader")
}

/// After any sequence of frames, seals and restarts, a reader on its own connection rebuilds the same open
/// block as the writer holds once everything is staged.
#[test]
fn a_reader_rebuilds_the_writers_open_block() {
    check("reader-stage-replay", 16, |rng, case| {
        let dir = TestDir::new("reader-replay");
        let (mut w, series) = fixture(dir.path(), StagePolicy::default());
        no_flush(&w);
        let mut oracle = Oracle::default();
        let mut clock: BTreeMap<GroupId, i64> = BTreeMap::new();
        let start = BASE + 4 * HOUR - rng.range_i64(0, 300) * SECOND;
        for _ in 0..200 {
            let (g, period) = crate::testutil::GROUPS[rng.below(3) as usize];
            let group = GroupId(g);
            let last = clock.entry(group).or_insert(start);
            *last += if rng.chance(0.02) {
                rng.range_i64(1, 6) * HOUR
            } else {
                period
            };
            let f = random_frame(rng, group, *last, &series[&group]);
            oracle.accept(&f);
            w.accept(&f).map_err(|e| e.to_string())?;
            if rng.chance(0.02) {
                w.stage().map_err(|e| e.to_string())?;
                drop(w);
                w = fixture(dir.path(), StagePolicy::default()).0;
                no_flush(&w);
            }
        }
        w.stage().map_err(|e| e.to_string())?;
        let replay = open_block_from_stage(&reader(&dir)).map_err(|e| e.to_string())?;
        if replay.skipped != 0 {
            return Err(format!("case {case}: {} rows skipped", replay.skipped));
        }
        if normalized(&replay.block) != normalized(w.block()) {
            return Err(format!("case {case}: the rebuilt open block differs"));
        }
        if stored(&w) != oracle.data {
            return Err(format!("case {case}: store differs from the oracle"));
        }
        Ok(())
    });
}

/// A stage row that cannot be replayed is skipped and counted; the others are replayed, and nothing is
/// written (the writer quarantines the row at its next start).
#[test]
fn rows_that_cannot_be_replayed_are_skipped_and_counted() {
    let dir = TestDir::new("reader-replay-skip");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let s = series[&G1][0];
    for i in 0..3 {
        w.accept(&frame(
            G1,
            BASE + i * SECOND,
            &[(s, Some(1.0), SampleFlags::NONE)],
        ))
        .expect("accept");
        w.stage().expect("flush");
    }
    w.connection()
        .execute(
            "INSERT INTO stage (t0, t1, data) VALUES (?1, ?1, ?2)",
            (BASE + HOUR, vec![0xffu8; 12]),
        )
        .expect("insert a broken row");
    let conn = reader(&dir);
    let replay = open_block_from_stage(&conn).expect("replay");
    assert_eq!(replay.skipped, 1);
    assert_eq!(
        replay.block.tick_range(G1),
        Some((ts(BASE), ts(BASE + 2 * SECOND)))
    );
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM stage", [], |r| r.get(0))
        .expect("count");
    assert_eq!(rows, 4, "a reader moves nothing");
}

fn latest_of(
    w: &Writer,
    open: Option<&OpenBlock>,
    s: SeriesId,
) -> Option<(i64, Option<f64>, SampleFlags)> {
    let read = latest(w.connection(), open, s).expect("latest");
    assert!(read.corrupt.is_empty());
    assert!(read.points.len() <= 1);
    read.points
        .first()
        .map(|p| (p.ts.micros(), p.value, p.flags))
}

/// The latest sample comes from the open block when it holds one, else from the committed last tick;
/// ticks without a sample of the series are passed over.
#[test]
fn latest_finds_the_last_valid_or_flagged_sample() {
    let dir = TestDir::new("reader-latest");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let [a, b, c] = [series[&G1][0], series[&G1][1], series[&G1][2]];
    let boundary = BASE + 4 * HOUR;
    for i in (1..=3).rev() {
        let f = frame(
            G1,
            boundary - i * SECOND,
            &[(a, Some(i as f64), SampleFlags::NONE)],
        );
        w.accept(&f).expect("accept");
    }
    // The new block seals a's samples; its tick holds b only.
    w.accept(&frame(G1, boundary, &[(b, None, SampleFlags::STALE)]))
        .expect("accept");
    let block = Some(w.block());
    assert_eq!(
        latest_of(&w, block, a),
        Some((boundary - SECOND, Some(1.0), SampleFlags::NONE)),
        "from the sealed block, at last_ts"
    );
    assert_eq!(
        latest_of(&w, block, b),
        Some((boundary, None, SampleFlags::STALE)),
        "from the open block"
    );
    assert_eq!(latest_of(&w, block, c), None, "never sampled");
    assert_eq!(
        latest_of(&w, None, b),
        None,
        "without the open block, b's sample is not committed yet"
    );
    w.stage().expect("flush");
    let conn = reader(&dir);
    let replay = open_block_from_stage(&conn).expect("replay");
    for s in [a, b, c] {
        let from_reader = latest(&conn, Some(&replay.block), s).expect("latest");
        assert_eq!(
            from_reader.points,
            latest(w.connection(), Some(w.block()), s)
                .expect("latest")
                .points
        );
    }
    assert!(matches!(
        latest(&conn, None, SeriesId(999)),
        Err(ReadError::UnknownSeries(SeriesId(999)))
    ));
}
