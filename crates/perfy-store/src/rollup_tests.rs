//! Rollup tests: statistics against a naive oracle, blob round trips, goldens and malformed blobs,
//! histogram merges, and the `rollup` table.

use super::*;
use crate::db::{Access, open};
use crate::quarantine;
use perfy_testkit::{Rng, TestDir, check};
use std::path::{Path, PathBuf};

const DAY0: i64 = 20_000 * DAY_US;

fn ts(us: i64) -> Timestamp {
    Timestamp::from_micros(us)
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

/// Naive statistics of one bucket: full sort, linear scans, p95 as the smallest sorted index whose rank
/// covers 95 % of the values.
fn naive_row(
    values: &[i64],
    resolution: Resolution,
    params: &RollupParams,
    histogram: bool,
) -> RollupRow {
    let buckets = if histogram { params.edges.len() + 1 } else { 0 };
    let mut row = RollupRow {
        hist: vec![0; buckets],
        ..RollupRow::default()
    };
    if values.is_empty() {
        return row;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    let mut index = 0;
    while (index + 1) * 100 < 95 * n {
        index += 1;
    }
    row.count = n as u32;
    row.min = sorted[0];
    row.max = sorted[n - 1];
    row.sum = values.iter().map(|v| i128::from(*v)).sum();
    row.p95 = sorted[index];
    for v in values {
        let si = resolution.dequantize(*v);
        if let Some(h) = params.hot_threshold
            && si > h
        {
            row.n_hot += 1;
        }
        if histogram {
            let mut b = 0;
            for e in &params.edges {
                if si >= *e {
                    b += 1;
                }
            }
            row.hist[b] += 1;
        }
    }
    row
}

fn naive(
    level: Level,
    day: i64,
    samples: &[(Timestamp, i64)],
    resolution: Resolution,
    params: &RollupParams,
) -> Rollup {
    let histogram = level == Level::L2 && !params.edges.is_empty();
    let rows = (0..level.rows() as i64)
        .map(|r| {
            let lo = day + r * level.bucket_us();
            let hi = lo + level.bucket_us();
            let values: Vec<i64> = samples
                .iter()
                .filter(|(t, _)| t.micros() >= lo && t.micros() < hi)
                .map(|(_, v)| *v)
                .collect();
            naive_row(&values, resolution, params, histogram)
        })
        .collect();
    Rollup {
        level,
        params: RollupParams {
            hot_threshold: params.hot_threshold,
            edges: if histogram {
                params.edges.clone()
            } else {
                Vec::new()
            },
        },
        rows,
    }
}

fn random_params(rng: &mut Rng) -> RollupParams {
    let hot_threshold = rng.chance(0.6).then(|| rng.range_i64(-50, 50) as f64 / 2.0);
    let k = if rng.chance(0.3) {
        0
    } else {
        rng.below(MAX_EDGES as u64) as usize + 1
    };
    let mut edge = rng.range_i64(-100, 0) as f64;
    let edges = (0..k)
        .map(|_| {
            edge += rng.range_i64(1, 20) as f64 / 4.0;
            edge
        })
        .collect();
    RollupParams {
        hot_threshold,
        edges,
    }
}

/// Samples of one day (plus a few outside it): bursts at random periods, random-walk or edge values.
fn random_samples(rng: &mut Rng, day: i64) -> Vec<(Timestamp, i64)> {
    let mut out = Vec::new();
    let mut t = day - rng.range_i64(0, 3) * 1_000_000;
    let end = day + DAY_US + rng.range_i64(0, 3) * 1_000_000;
    let mut v = rng.range_i64(-100, 100);
    let edgy = rng.chance(0.1);
    while t < end && out.len() < 20_000 {
        if rng.chance(0.002) {
            t += rng.range_i64(1, 4 * 3600) * 1_000_000;
            continue;
        }
        v = if edgy {
            rng.edgy_i64()
        } else {
            v + rng.range_i64(-3, 3)
        };
        out.push((ts(t), v));
        t += [250_000, 1_000_000, 2_000_000, 7_000_000][rng.below(4) as usize];
    }
    out
}

/// Item 518: the largest rollup of each level fits under that level's bound: every row full of random 64-bit values
/// (FOR64's widest frames), a hot count, and on L2 the histogram of [`MAX_EDGES`] edges; the stored cap is L1's. The
/// most edges a metric holds take [`MAX_EDGES_BLOB`] bytes.
#[test]
fn the_largest_rollups_fit_under_the_cap() {
    let mut rng = Rng::new(518);
    let mut largest = |level: Level, edges: Vec<f64>| {
        let buckets = if edges.is_empty() { 0 } else { edges.len() + 1 };
        let rows = (0..level.rows())
            .map(|_| RollupRow {
                count: rng.next_u64() as u32 | 1,
                min: rng.next_u64() as i64,
                max: rng.next_u64() as i64,
                sum: i128::from(rng.next_u64() as i64) << 32,
                p95: rng.next_u64() as i64,
                n_hot: rng.next_u64() as u32,
                hist: (0..buckets).map(|_| rng.next_u64() as u32).collect(),
            })
            .collect();
        let rollup = Rollup {
            level,
            params: RollupParams {
                hot_threshold: Some(1.0),
                edges,
            },
            rows,
        };
        encode(&rollup).expect("encode").len()
    };
    let edges: Vec<f64> = (0..MAX_EDGES).map(|i| i as f64).collect();
    let sizes = (
        largest(Level::L1, Vec::new()),
        largest(Level::L2, edges.clone()),
    );
    assert!(
        sizes.0 <= max_blob(Level::L1)
            && sizes.1 <= max_blob(Level::L2)
            && MAX_BLOB == max_blob(Level::L1)
            && edges_to_blob(&edges).len() == MAX_EDGES_BLOB,
        "{sizes:?}"
    );
}

#[test]
fn rollups_equal_the_naive_oracle() {
    check("rollup-oracle", 60, |rng, case| {
        let samples = random_samples(rng, DAY0);
        let resolution = Resolution::new([1.0, 0.1, 0.001][rng.below(3) as usize]).expect("lsb");
        let params = random_params(rng);
        for level in Level::ALL {
            let actual = compute(level, ts(DAY0), &samples, resolution, &params);
            let expected = naive(level, DAY0, &samples, resolution, &params);
            if actual != expected {
                let row = actual
                    .rows
                    .iter()
                    .zip(&expected.rows)
                    .position(|(a, e)| a != e);
                return Err(format!(
                    "case {case}, {level:?}: row {row:?} differs from the oracle"
                ));
            }
        }
        Ok(())
    });
}

/// The envelope of a day holds the counts, minima, maxima and means of the day's computed rollup: a query of a
/// day without a stored rollup reads the envelope instead of the rollup.
#[test]
fn the_envelope_of_a_day_equals_its_computed_rollup() {
    check("rollup-envelope", 40, |rng, case| {
        let samples = random_samples(rng, DAY0);
        let resolution = Resolution::new(1.0).expect("lsb");
        for level in Level::ALL {
            let rollup = compute(
                level,
                ts(DAY0),
                &samples,
                resolution,
                &RollupParams::default(),
            );
            let expected: Vec<BucketEnvelope> =
                rollup.rows.iter().map(BucketEnvelope::from).collect();
            let actual = envelope(level, ts(DAY0), samples.iter().copied());
            if actual != expected {
                let bucket = actual.iter().zip(&expected).position(|(a, e)| a != e);
                return Err(format!(
                    "case {case}, {level:?}: bucket {bucket:?} differs from the rollup"
                ));
            }
        }
        Ok(())
    });
}

#[test]
fn p95_is_the_nearest_rank() {
    let p = |values: &[i64]| p95(&mut values.to_vec());
    assert_eq!(p(&[7]), 7);
    assert_eq!(p(&[1, 2]), 2);
    let twenty: Vec<i64> = (1..=20).rev().collect();
    assert_eq!(p(&twenty), 19, "19 of 20 values are at or below the 19th");
    let hundred: Vec<i64> = (1..=100).collect();
    assert_eq!(p(&hundred), 95);
    let ten: Vec<i64> = (1..=10).collect();
    assert_eq!(p(&ten), 10, "9 of 10 is below 95 %");
}

#[test]
fn rollup_blobs_round_trip() {
    check("rollup-round-trip", 300, |rng, case| {
        let samples = random_samples(rng, DAY0);
        let params = random_params(rng);
        let resolution = Resolution::new(0.5).expect("lsb");
        for level in Level::ALL {
            let rollup = compute(level, ts(DAY0), &samples, resolution, &params);
            let blob = encode(&rollup).map_err(|e| e.to_string())?;
            let back = decode(&blob).map_err(|e| format!("case {case}: {e}"))?;
            if back != rollup {
                return Err(format!(
                    "case {case}, {level:?}: differs after a round trip"
                ));
            }
        }
        Ok(())
    });
}

#[test]
fn extreme_sums_round_trip() {
    let samples: Vec<(Timestamp, i64)> = (0..3600)
        .map(|i| {
            (
                ts(DAY0 + i * 1_000_000),
                if i % 2 == 0 { i64::MAX } else { i64::MIN },
            )
        })
        .chain((3600..7200).map(|i| (ts(DAY0 + i * 1_000_000), i64::MAX)))
        .collect();
    let rollup = compute(
        Level::L2,
        ts(DAY0),
        &samples,
        Resolution::new(1.0).expect("lsb"),
        &RollupParams::default(),
    );
    assert_eq!(rollup.rows[1].sum, 3600 * i128::from(i64::MAX));
    assert_eq!(rollup.rows[0].sum, -1800, "MAX + MIN = -1 per pair");
    assert_eq!(
        decode(&encode(&rollup).expect("encode")).expect("decode"),
        rollup
    );
}

fn golden_rollup(level: Level) -> Rollup {
    // Three non-empty buckets: 0 (values 10, 20, 30), 2 (value -5) and the last one (values 100, 101).
    let b = level.bucket_us();
    let samples = [
        (ts(DAY0), 10),
        (ts(DAY0 + 1_000_000), 20),
        (ts(DAY0 + 2_000_000), 30),
        (ts(DAY0 + 2 * b), -5),
        (ts(DAY0 + DAY_US - 2_000_000), 100),
        (ts(DAY0 + DAY_US - 1_000_000), 101),
    ];
    let params = RollupParams {
        hot_threshold: Some(2.5),
        edges: vec![0.0, 2.0, 10.0],
    };
    compute(
        level,
        ts(DAY0),
        &samples,
        Resolution::new(0.1).expect("lsb"),
        &params,
    )
}

/// Goldens `tests/golden/rollup-l1-v0.hex` and `rollup-l2-v0.hex`. The L2 blob, decoded by hand:
/// envelope `50 46 04 00 00`; level 3600 (`90 1c`); flags 3; threshold 2.5 (`00 .. 04 40`); 3 edges 0.0,
/// 2.0 and 10.0; the count column (RLE: 3, 0, 1, then 20 zeros, then 2); then one value per non-empty row
/// in each column: min 10, -5, 100; max 30, -5, 101; sum low 60, -5, 201; sum high 0 (CONST); p95 30,
/// -5, 101; n_hot 1, 0, 2 (values above 2.5 SI = 25 LSB); histogram buckets below 0: 0, 1, 0; [0, 2):
/// 1, 0, 0; [2, 10): 2, 0, 0; at or above 10: 0, 0, 2.
#[test]
fn rollup_layout_is_stable() {
    for (level, name) in [
        (Level::L1, "rollup-l1-v0.hex"),
        (Level::L2, "rollup-l2-v0.hex"),
    ] {
        let blob = encode(&golden_rollup(level)).expect("encode");
        perfy_testkit::golden::assert_bytes(&golden(name), &blob);
        assert_eq!(decode(&blob).expect("decode"), golden_rollup(level));
    }
    let l2 = golden_rollup(Level::L2);
    assert_eq!(l2.rows[0].n_hot, 1);
    assert_eq!(l2.rows[0].hist, [0, 1, 2, 0]);
    assert_eq!(l2.rows[23].hist, [0, 0, 0, 2]);
    assert!(
        golden_rollup(Level::L1).params.edges.is_empty(),
        "no histogram on L1"
    );
}

#[test]
fn malformed_rollups_are_refused() {
    let mut rollup = golden_rollup(Level::L2);
    rollup.rows.pop();
    assert!(matches!(encode(&rollup), Err(RollupError::Inconsistent(_))));
    let mut rollup = golden_rollup(Level::L2);
    rollup.rows[0].hist.push(0);
    assert!(matches!(encode(&rollup), Err(RollupError::Inconsistent(_))));
    // Rows that contradict themselves encode, but never decode.
    let breakers: [fn(&mut RollupRow); 5] = [
        |r| r.min = r.max + 1,
        |r| r.p95 = r.max + 1,
        |r| r.sum = i128::from(r.max) * i128::from(r.count) + 1,
        |r| r.n_hot = r.count + 1,
        |r| r.hist[0] += 1,
    ];
    for broken in breakers {
        let mut rollup = golden_rollup(Level::L2);
        broken(&mut rollup.rows[0]);
        let blob = encode(&rollup).expect("encode");
        assert!(matches!(
            decode(&blob),
            Err(RollupError::Decode(DecodeError::Invalid(_)))
        ));
    }
    let blob = encode(&golden_rollup(Level::L1)).expect("encode");
    assert!(matches!(
        decode(&envelope::seal(BlobKind::Chunk, 0, 0, b"")),
        Err(RollupError::Envelope(_))
    ));
    let opened = envelope::open(&blob, BlobKind::Rollup, &[VERSION]).expect("open");
    let mut trailing = opened.payload.to_vec();
    trailing.push(0);
    assert_eq!(
        decode(&envelope::seal(BlobKind::Rollup, VERSION, 0, &trailing)),
        Err(RollupError::Decode(DecodeError::TrailingBytes))
    );
}

#[test]
fn arbitrary_payloads_never_panic() {
    let valid = encode(&golden_rollup(Level::L2)).expect("encode");
    let payload = envelope::open(&valid, BlobKind::Rollup, &[VERSION])
        .expect("open")
        .payload
        .to_vec();
    check("rollup-arbitrary-payload", 100_000, |rng, _| {
        let bytes = if rng.chance(0.5) {
            let len = rng.below(96) as usize;
            rng.bytes(len)
        } else {
            let mut b = payload.clone();
            for _ in 0..=rng.below(4) {
                let i = rng.below(b.len() as u64) as usize;
                b[i] = rng.below(256) as u8;
            }
            b.truncate(rng.below(b.len() as u64 + 1) as usize);
            b
        };
        let _ = decode(&envelope::seal(BlobKind::Rollup, VERSION, 0, &bytes));
        Ok(())
    });
}

#[test]
fn histograms_merge_like_the_union_of_samples() {
    check("rollup-histogram-merge", 40, |rng, case| {
        let resolution = Resolution::new(0.1).expect("lsb");
        let mut edges = random_params(rng).edges;
        edges.push(1e6);
        let params = RollupParams {
            hot_threshold: None,
            edges,
        };
        let mut merged = Histogram::new(&params.edges);
        let mut expected = vec![0u64; params.edges.len() + 1];
        for d in 0..1 + rng.below(4) as i64 {
            let day = DAY0 + d * DAY_US;
            let samples = random_samples(rng, day);
            let rollup = compute(Level::L2, ts(day), &samples, resolution, &params);
            if !merged.merge(&rollup) {
                return Err("same edges refused".to_owned());
            }
            for (t, v) in &samples {
                if t.micros() >= day && t.micros() < day + DAY_US {
                    let si = resolution.dequantize(*v);
                    expected[params.edges.iter().filter(|e| si >= **e).count()] += 1;
                }
            }
        }
        if merged.counts != expected {
            return Err(format!(
                "case {case}: merged histogram differs from the union"
            ));
        }
        let above = expected[params.edges.len()..].iter().sum::<u64>();
        if merged.at_or_above(params.edges.len() - 1) != above {
            return Err("samples at or above the last edge".to_owned());
        }
        Ok(())
    });
    let mut h = Histogram::new(&[1.0, 2.0]);
    assert!(
        !h.merge(&golden_rollup(Level::L2)),
        "other edges are refused"
    );
}

fn db(dir: &TestDir) -> Connection {
    let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
    conn.execute_batch(
        "INSERT INTO sample_group (id, name, period_us) VALUES (1, 'g', 1000000);
         INSERT INTO metric (id, name, unit, kind) VALUES (1, 'cpu.temp', 1, 1);
         INSERT INTO entity (id, stable_key, first_seen, last_seen) VALUES (1, 'cpu/pkg0', 0, 0);
         INSERT INTO series (id, metric, entity, source, sample_group, scale) VALUES (1, 1, 1, 'a', 1, 0.1);",
    )
    .expect("catalogue");
    conn
}

#[test]
fn metric_parameters_are_validated_and_read_back() {
    let dir = TestDir::new("rollup-params");
    let conn = db(&dir);
    assert_eq!(
        series_params(&conn, SeriesId(1)).expect("read"),
        Some((Resolution::new(0.1).expect("lsb"), RollupParams::default()))
    );
    let params = RollupParams {
        hot_threshold: Some(85.0),
        edges: vec![40.0, 60.0, 80.0, 95.0],
    };
    crate::catalogue::set_rollup_params(&conn, "cpu.temp", &params).expect("set");
    assert_eq!(
        series_params(&conn, SeriesId(1))
            .expect("read")
            .map(|p| p.1),
        Some(params)
    );
    for bad in [
        RollupParams {
            hot_threshold: Some(f64::NAN),
            edges: vec![],
        },
        RollupParams {
            hot_threshold: None,
            edges: vec![2.0, 1.0],
        },
        RollupParams {
            hot_threshold: None,
            edges: vec![0.0; MAX_EDGES + 1],
        },
    ] {
        assert!(crate::catalogue::set_rollup_params(&conn, "cpu.temp", &bad).is_err());
    }
    assert!(crate::catalogue::set_rollup_params(&conn, "other", &RollupParams::default()).is_err());
    assert_eq!(series_params(&conn, SeriesId(9)).expect("read"), None);
}

#[test]
fn stored_rollups_load_back_once_and_corrupt_rows_are_reported() {
    let dir = TestDir::new("rollup-table");
    let conn = db(&dir);
    for d in 0..3 {
        let day = ts(DAY0 + d * DAY_US);
        for level in Level::ALL {
            let mut rollup = golden_rollup(level);
            rollup.rows[0].min = -(d + 1);
            store(&conn, SeriesId(1), day, &rollup).expect("store");
            // A second store of another value changes nothing.
            store(&conn, SeriesId(1), day, &golden_rollup(level)).expect("store again");
        }
    }
    let l1 = load(
        &conn,
        SeriesId(1),
        Level::L1,
        ts(DAY0),
        ts(DAY0 + 3 * DAY_US),
    )
    .expect("load");
    assert!(l1.corrupt.is_empty());
    assert_eq!(
        l1.days
            .iter()
            .map(|(d, r)| (d.micros(), r.rows[0].min))
            .collect::<Vec<_>>(),
        [(DAY0, -1), (DAY0 + DAY_US, -2), (DAY0 + 2 * DAY_US, -3)]
    );
    conn.execute(
        "UPDATE rollup SET data = CAST(substr(data, 1, length(data) - 1) || x'00' AS BLOB) \
         WHERE level = 3600 AND day = ?1",
        [DAY0 + DAY_US],
    )
    .expect("corrupt");
    let l2 = load(
        &conn,
        SeriesId(1),
        Level::L2,
        ts(DAY0),
        ts(DAY0 + 3 * DAY_US),
    )
    .expect("load");
    assert_eq!(l2.days.len(), 2);
    assert_eq!(l2.corrupt.len(), 1);
    assert_eq!(l2.corrupt[0].origin, Origin::Rollup);
    assert!(
        quarantine::move_row(&conn, &l2.corrupt[0])
            .expect("move")
            .is_some()
    );
    let again = load(
        &conn,
        SeriesId(1),
        Level::L2,
        ts(DAY0),
        ts(DAY0 + 3 * DAY_US),
    )
    .expect("load");
    assert!(again.corrupt.is_empty());
    assert_eq!(again.days.len(), 2);
}

/// Item 643 (BC-3890): rows stored at a `day` that is not a UTC midnight (D + k µs, which no writer stores) are left
/// unread: a load of day D gives its midnight row alone, without a corrupt row, and a load of a range that holds only
/// such rows gives nothing. Before, the 1,000 rows of day D were all decoded and returned.
#[test]
fn rollup_rows_off_midnight_are_not_read() {
    let dir = TestDir::new("rollup-off-midnight");
    let conn = db(&dir);
    let rollup = golden_rollup(Level::L1);
    store(&conn, SeriesId(1), ts(DAY0), &rollup).expect("midnight row");
    conn.execute_batch("BEGIN").expect("begin");
    for k in 1..=1_000 {
        store(&conn, SeriesId(1), ts(DAY0 + k), &rollup).expect("row off midnight");
        store(&conn, SeriesId(1), ts(DAY0 + DAY_US + k), &rollup).expect("row off midnight");
    }
    conn.execute_batch("COMMIT").expect("commit");
    let read = |from: i64, to: i64| {
        let r = load(&conn, SeriesId(1), Level::L1, ts(from), ts(to)).expect("load");
        (
            r.days.iter().map(|(d, _)| d.micros()).collect::<Vec<_>>(),
            r.corrupt.len(),
        )
    };
    assert_eq!(
        (
            read(DAY0, DAY0 + DAY_US),
            read(DAY0 + DAY_US, DAY0 + 2 * DAY_US)
        ),
        ((vec![DAY0], 0), (vec![], 0))
    );
}

/// Item 643 (review 643-correctness-1, BC-3890): the read of one day by its key takes as many SQLite VM steps with
/// 2,000 rows of the series stored at `day` = D + k µs (which no writer stores) as without them, and gives the midnight
/// row alone; the range read of [`load`] over the same day steps through each of them. Before, the reader of one day
/// (the timeline's ticks of a label block) used the range read, whose time grew with such rows.
#[test]
fn a_day_read_by_its_key_takes_the_same_steps_whatever_rows_lie_off_its_midnight() {
    use rusqlite::StatementStatus;
    let dir = TestDir::new("rollup-day-key-steps");
    let conn = db(&dir);
    let rollup = golden_rollup(Level::L1);
    store(&conn, SeriesId(1), ts(DAY0), &rollup).expect("midnight row");
    let steps = |sql: &str, range: bool| {
        let mut st = conn.prepare(sql).expect("prepare");
        let rows = if range {
            st.query((Level::L1.seconds(), 1_i64, DAY0, DAY0 + DAY_US, DAY_US))
        } else {
            st.query((Level::L1.seconds(), 1_i64, DAY0))
        }
        .expect("query");
        let read = read_rows(rows, Level::L1).expect("read");
        let days: Vec<i64> = read.days.iter().map(|(d, _)| d.micros()).collect();
        (days, st.get_status(StatementStatus::VmStep))
    };
    let range_sql = concat!(
        "SELECT id, day, ",
        rollup_data!("data"),
        " FROM rollup WHERE level = ?1 AND series = ?2 AND day >= ?3 AND day < ?4 AND day % ?5 = 0 \
         ORDER BY day"
    );
    let (key_alone, range_alone) = (steps(DAY_SQL, false), steps(range_sql, true));
    conn.execute_batch("BEGIN").expect("begin");
    for k in 1..=2_000 {
        store(&conn, SeriesId(1), ts(DAY0 + k), &rollup).expect("row off midnight");
    }
    conn.execute_batch("COMMIT").expect("commit");
    let (key_crafted, range_crafted) = (steps(DAY_SQL, false), steps(range_sql, true));
    let loaded = load_day(&conn, SeriesId(1), Level::L1, ts(DAY0)).expect("load day");
    assert_eq!(
        (
            key_crafted == key_alone,
            key_alone.0 == vec![DAY0],
            range_crafted.1 > range_alone.1 + 2_000,
            loaded.days.len(),
        ),
        (true, true, true, 1),
        "key read {key_alone:?} then {key_crafted:?}; range read {range_alone:?} then {range_crafted:?}"
    );
}

/// Item 643: a day read by its key is that of a UTC midnight: a `day` off midnight reads nothing, also where a row is
/// stored at that very value.
#[test]
fn a_day_read_off_midnight_reads_nothing() {
    let dir = TestDir::new("rollup-day-key-off-midnight");
    let conn = db(&dir);
    let rollup = golden_rollup(Level::L1);
    store(&conn, SeriesId(1), ts(DAY0), &rollup).expect("midnight row");
    store(&conn, SeriesId(1), ts(DAY0 + 7), &rollup).expect("row off midnight");
    let read = |day: i64| {
        load_day(&conn, SeriesId(1), Level::L1, ts(day))
            .expect("load day")
            .days
            .len()
    };
    assert_eq!((read(DAY0), read(DAY0 + 7)), (1, 0));
}
