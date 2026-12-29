//! Label rollups: L1 and L2 agree, the blob round-trips and survives arbitrary bytes, the daily job stores
//! what the on-the-fly computation gives, and raw retention waits for the label rollups. Item 507: the rollups
//! equal those of the implementation before it (`label_rollup_reference.rs`) on random records and random stores,
//! and the kept sealed part of a day answers as a fresh read through the changes of a store.

use super::*;
use crate::label_rollup_reference as reference;
use crate::shared_open::SharedOpenBlock;
use crate::testutil::{
    BASE, DAY, HOUR, LABEL_GROUP, LabelDef, LabelGen, SECOND, classifier_labels, desc, fixture,
    frame, insert_label_block, label_entity, label_gen_frame, no_flush, register_labels,
    seal_labels, ts,
};
use crate::view::StoreView;
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId, SourceName};
use perfy_testkit::{Rng, TestDir, check};
use std::collections::{BTreeMap, BTreeSet};

const LABELS: GroupId = GroupId(10);

fn random_second(rng: &mut Rng, resources: usize) -> LabelSecond {
    let mut roles = Vec::new();
    let dominant = rng
        .chance(0.5)
        .then(|| rng.below(resources as u64) as usize);
    for i in 0..resources {
        let role = if Some(i) == dominant {
            3
        } else {
            rng.below(3) as u8
        };
        roles.push((i, role));
    }
    LabelSecond {
        state: rng.chance(0.95).then(|| 1 + rng.below(4) as u8),
        workload: rng.chance(0.7).then(|| 1 + rng.below(7) as u8),
        confidence: rng.chance(0.9).then(|| rng.below(1001)),
        // Bits 0 to 38: the overlaps' tags (30 and 38) among them.
        tags: rng.next_u64() & 0x7f_ffff_ffff,
        version: Some(1),
        roles,
    }
}

fn random_day(rng: &mut Rng, resources: usize) -> Vec<(Timestamp, LabelSecond)> {
    let mut t = BASE;
    let mut out = Vec::new();
    while t < BASE + DAY {
        out.push((ts(t), random_second(rng, resources)));
        t += if rng.chance(0.01) {
            rng.range_i64(2, 7200) * SECOND
        } else {
            SECOND
        };
    }
    out
}

/// `n` resources, of the overlaps' kinds and others in turn.
fn resources(n: usize) -> Vec<(String, String)> {
    const KINDS: [&str; 4] = ["disk", "net", "cpu_1t", "cpu_all"];
    (0..n)
        .map(|i| (KINDS[i % KINDS.len()].to_owned(), format!("e/{i}")))
        .collect()
}

/// The longest rollup of `level` that [`decode`] accepts: [`MAX_RESOURCES`] resources of [`MAX_TEXT`] bytes, every
/// bucket of the level, each with every count at its cap and every value at its widest varint (item 518).
fn widest(level: Level) -> LabelRollup {
    let text = |c: char| c.to_string().repeat(MAX_TEXT);
    let last = MAX_RESOURCES - 1;
    let bucket = |index: usize| LabelBucket {
        index,
        seconds: u32::MAX,
        confidence_n: u32::MAX,
        confidence_sum: u64::MAX,
        versions: vec![u32::MAX; MAX_VERSIONS],
        combos: vec![
            (
                Combo {
                    state: u8::MAX,
                    dominant: Some(last),
                    workload: Some(u8::MAX),
                },
                u32::MAX
            );
            MAX_COMBOS
        ],
        on: vec![(last, u32::MAX); MAX_RESOURCES],
        tags: (0..MAX_TAGS as u8).map(|bit| (bit, u32::MAX)).collect(),
        overlaps: OVERLAPS.iter().map(|o| (o.code, u32::MAX)).collect(),
    };
    LabelRollup {
        level,
        day: ts(BASE),
        resources: vec![(text('k'), text('e')); MAX_RESOURCES],
        buckets: (0..level.rows()).map(bucket).collect(),
        overlaps_counted: true,
    }
}

/// Item 518: the longest L2 rollup the decoder accepts takes exactly [`max_blob`] bytes, and decodes to itself.
#[test]
fn the_longest_l2_rollup_takes_its_cap_and_decodes() {
    let widest = widest(Level::L2);
    let blob = encode(&widest);
    assert_eq!(
        (blob.len(), decode(widest.day, &blob)),
        (max_blob(Level::L2), Ok(widest))
    );
}

/// Item 518: the longest L1 rollup fits under [`max_blob`]: the cap counts each bucket's index gap at two bytes, as
/// the 1 440 buckets allow, where every bucket present takes one (65 MB of rollup, hence the slow tier).
#[test]
fn slow_the_longest_l1_rollup_fits_under_its_cap() {
    let len = encode(&widest(Level::L1)).len();
    assert_eq!(len, max_blob(Level::L1) - Level::L1.rows());
}

#[test]
fn hourly_buckets_are_the_sums_of_their_minutes() {
    check("label-rollup-l1-l2", 20, |rng, _| {
        let res = resources(1 + rng.below(4) as usize);
        let seconds = random_day(rng, res.len());
        let l1 = compute(Level::L1, ts(BASE), &seconds, &res);
        let l2 = compute(Level::L2, ts(BASE), &seconds, &res);
        for b in &l2.buckets {
            let minutes: Vec<&LabelBucket> = l1
                .buckets
                .iter()
                .filter(|m| m.index / 60 == b.index)
                .collect();
            let seconds: u32 = minutes.iter().map(|m| m.seconds).sum();
            let conf: u64 = minutes.iter().map(|m| m.confidence_sum).sum();
            let mut combos: BTreeMap<Combo, u32> = BTreeMap::new();
            let mut overlaps: BTreeMap<u8, u32> = BTreeMap::new();
            for m in &minutes {
                for (c, n) in &m.combos {
                    *combos.entry(*c).or_default() += n;
                }
                for (o, n) in &m.overlaps {
                    *overlaps.entry(*o).or_default() += n;
                }
            }
            if seconds != b.seconds
                || conf != b.confidence_sum
                || combos.into_iter().collect::<Vec<_>>() != b.combos
                || overlaps.into_iter().collect::<Vec<_>>() != b.overlaps
            {
                return Err(format!("hour {} differs from its minutes", b.index));
            }
            let tag = |bit: u8| {
                b.tags
                    .iter()
                    .find(|(t, _)| *t == bit)
                    .map_or(0, |(_, n)| *n)
            };
            if b.combos.iter().map(|(_, n)| n).sum::<u32>() != b.seconds
                || b.on.iter().any(|(_, n)| *n > b.seconds)
                || b.overlaps
                    .iter()
                    .any(|(o, n)| *n > tag(OVERLAPS[usize::from(*o)].tag))
            {
                return Err(format!("hour {}: inconsistent counts", b.index));
            }
        }
        Ok(())
    });
}

#[test]
fn the_blob_round_trips() {
    check("label-rollup-blob", 50, |rng, _| {
        let res = resources(1 + rng.below(5) as usize);
        let seconds = random_day(rng, res.len());
        for level in Level::ALL {
            let r = compute(level, ts(BASE), &seconds, &res);
            let back = decode(ts(BASE), &encode(&r)).map_err(|e| e.to_string())?;
            if back != r {
                return Err(format!("{level:?} does not round-trip"));
            }
        }
        Ok(())
    });
}

/// AI-D4: tag codes above 30 (the AI tags 31-37) are counted and round-trip through the blob of version 1.
#[test]
fn tag_codes_above_thirty_round_trip() {
    let res = resources(1);
    let second = |tags: u64| LabelSecond {
        state: Some(2),
        workload: Some(5),
        confidence: Some(900),
        tags,
        version: Some(1),
        roles: vec![(0, 3)],
    };
    let seconds = vec![
        (ts(BASE), second((1 << 31) | (1 << 37))),
        (ts(BASE + SECOND), second(1 << 37)),
    ];
    let r = compute(Level::L1, ts(BASE), &seconds, &res);
    assert_eq!(r.buckets.len(), 1);
    assert_eq!(r.buckets[0].tags, [(31, 1), (37, 2)]);
    assert_eq!(decode(ts(BASE), &encode(&r)).expect("decodes"), r);
}

fn golden(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
        .join(name)
}

/// The resources and the per-second records of a day.
type Records = (Vec<(String, String)>, Vec<(Timestamp, LabelSecond)>);

/// The rollup of the blob goldens: a network interface ON with `air_link` and the main thread dominant with
/// `ecore_misplaced`, in two minutes.
fn golden_seconds() -> Records {
    let res = vec![
        ("cpu_1t".to_owned(), "cpu/pkg0".to_owned()),
        ("net".to_owned(), "net/if/1".to_owned()),
    ];
    let second = |workload: u8, tags: u64, roles: Vec<(usize, u8)>| LabelSecond {
        state: Some(2),
        workload: Some(workload),
        confidence: Some(875),
        tags,
        version: Some(16),
        roles,
    };
    let seconds = vec![
        (ts(BASE), second(4, 1 << 30, vec![(0, 0), (1, 1)])),
        (ts(BASE + SECOND), second(4, 1 << 30, vec![(0, 0), (1, 0)])),
        (
            ts(BASE + 60 * SECOND),
            second(1, 1 << 38, vec![(0, 3), (1, 0)]),
        ),
        (
            ts(BASE + 61 * SECOND),
            second(1, 1 << 38, vec![(0, 1), (1, 0)]),
        ),
    ];
    (res, seconds)
}

/// D-17: version 1 rollups (written by the encoder before the overlaps) still decode, with the same buckets and the
/// overlaps not counted: not measured, not zero.
#[test]
fn version_1_rollups_decode_without_overlaps() {
    let (res, seconds) = golden_seconds();
    let text = std::fs::read_to_string(golden("label-rollup-v1.hex")).expect("fixture");
    let back = decode(ts(BASE), &perfy_testkit::golden::from_hex_dump(&text)).expect("decodes");
    let mut expected = compute(Level::L1, ts(BASE), &seconds, &res);
    for b in &mut expected.buckets {
        b.overlaps.clear();
    }
    expected.overlaps_counted = false;
    assert_eq!(back, expected);
}

/// The version 2 layout must never change.
#[test]
fn version_2_layout_is_stable() {
    let (res, seconds) = golden_seconds();
    let r = compute(Level::L1, ts(BASE), &seconds, &res);
    let blob = encode(&r);
    assert_eq!(blob.first(), Some(&VERSION));
    perfy_testkit::golden::assert_bytes(&golden("label-rollup-v2.hex"), &blob);
    assert_eq!(decode(ts(BASE), &blob).expect("decodes"), r);
}

/// D-17: an overlap counts the seconds in which its tag and its resource's role held together, not the seconds of
/// either alone: `air_link` with the network interface ON (not merely present), `ecore_misplaced` with the main
/// thread dominant (not merely ON).
#[test]
fn an_overlap_counts_the_seconds_with_both_conditions() {
    let (res, seconds) = golden_seconds();
    let r = compute(Level::L1, ts(BASE), &seconds, &res);
    assert!(r.overlaps_counted);
    let [first, second] = r.buckets.as_slice() else {
        panic!("two minutes: {:?}", r.buckets);
    };
    assert_eq!(first.tags, [(30, 2)], "air_link in both seconds");
    assert_eq!(first.on, [(1, 1)], "the interface ON in one");
    assert_eq!(first.overlaps, [(AIR_LINK_NET_ON.code, 1)]);
    assert_eq!(second.tags, [(38, 2)]);
    assert_eq!(second.on, [(0, 2)], "the main thread ON in both seconds");
    assert_eq!(
        second.overlaps,
        [(ECORE_CPU_DOMINANT.code, 1)],
        "dominant in one"
    );
}

/// D-17: the overlaps of random days equal a per-second oracle.
#[test]
fn overlaps_match_a_per_second_count() {
    check("label-rollup-overlaps", 20, |rng, _| {
        let res = resources(1 + rng.below(6) as usize);
        let seconds = random_day(rng, res.len());
        let r = compute(Level::L2, ts(BASE), &seconds, &res);
        let mut expected: BTreeMap<(usize, u8), u32> = BTreeMap::new();
        for (t, s) in &seconds {
            if s.state.is_none() || t.micros() >= BASE + DAY {
                continue;
            }
            let hour = ((t.micros() - BASE) / (3600 * SECOND)) as usize;
            let role_of = |kinds: &[&str], dominant: bool| {
                s.roles.iter().any(|(i, role)| {
                    kinds.contains(&res[*i].0.as_str())
                        && if dominant { *role == 3 } else { *role >= 1 }
                })
            };
            if s.tags & (1 << 30) != 0 && role_of(&["net"], false) {
                *expected.entry((hour, 0)).or_default() += 1;
            }
            if s.tags & (1 << 38) != 0 && role_of(&["cpu_1t", "cpu_all"], true) {
                *expected.entry((hour, 1)).or_default() += 1;
            }
        }
        let got: BTreeMap<(usize, u8), u32> = r
            .buckets
            .iter()
            .flat_map(|b| b.overlaps.iter().map(|(o, n)| ((b.index, *o), *n)))
            .collect();
        if got != expected {
            return Err(format!("{got:?} != {expected:?}"));
        }
        Ok(())
    });
}

/// D-17: the overlaps' tag bits and kind suffixes are the classifier's (`perfy_analyze`'s tag codes and record
/// suffixes), which never change their meaning.
#[test]
fn the_overlaps_name_the_classifiers_codes() {
    use perfy_analyze::label::Tag;
    use perfy_analyze::record::suffix;
    use perfy_analyze::score::ResourceKind;
    let of = |o: Overlap| (o.tag, o.kinds.to_vec(), o.dominant);
    assert_eq!(
        of(AIR_LINK_NET_ON),
        (Tag::AirLink as u8, vec![suffix(ResourceKind::Net)], false)
    );
    assert_eq!(
        of(ECORE_CPU_DOMINANT),
        (
            Tag::EcoreMisplaced as u8,
            vec![suffix(ResourceKind::Cpu1T), suffix(ResourceKind::CpuAll)],
            true
        )
    );
    for (i, o) in OVERLAPS.iter().enumerate() {
        assert_eq!(usize::from(o.code), i, "codes are the overlaps' order");
    }
}

/// D-17: unknown, repeated or unordered overlap codes are refused, and so is the overlap list in a version 1 blob;
/// overlaps the encoder cannot write are left out, so its blob always decodes.
#[test]
fn malformed_overlaps_are_refused() {
    let (res, seconds) = golden_seconds();
    let r = compute(Level::L1, ts(BASE), &seconds, &res);
    let good = encode(&r);
    // The second minute ends the blob: its overlap count, code 1 and 1 second.
    assert_eq!(good[good.len() - 3..], [1, 1, 1]);
    let with = |tail: &[u8]| {
        let mut b = good[..good.len() - 3].to_vec();
        b.extend_from_slice(tail);
        b
    };
    assert!(decode(ts(BASE), &with(&[1, 1, 1])).is_ok());
    assert!(
        decode(ts(BASE), &with(&[1, 2, 1])).is_err(),
        "an unknown code"
    );
    assert!(
        decode(ts(BASE), &with(&[2, 1, 1, 1, 1])).is_err(),
        "a repeated code"
    );
    assert!(
        decode(ts(BASE), &with(&[2, 1, 1, 0, 1])).is_err(),
        "codes out of order"
    );
    assert!(
        decode(ts(BASE), &with(&[3, 0, 1, 1, 1, 1, 1])).is_err(),
        "more codes than exist"
    );
    let mut as_v1 = good.clone();
    as_v1[0] = VERSION_1;
    assert!(decode(ts(BASE), &as_v1).is_err(), "overlaps in version 1");
    let mut odd = r.clone();
    odd.buckets[1].overlaps = vec![(1, 1), (0, 4), (9, 2)];
    let back = decode(ts(BASE), &encode(&odd)).expect("decodes");
    assert_eq!(back.buckets[1].overlaps, [(1, 1)]);
}

#[test]
fn arbitrary_bytes_never_panic_the_decoder() {
    check("label-rollup-decode", 100_000, |rng, _| {
        let len = rng.below(128) as usize;
        let mut data = rng.bytes(len);
        if let Some(first) = data.first_mut() {
            // Any version the decoder accepts, from its range, so that a version added later is drawn too (BC-3428).
            let versions: Vec<u8> = (VERSION_1..=VERSION).collect();
            *first = versions[rng.below(versions.len() as u64) as usize];
        }
        if let Some(level) = data.get_mut(1) {
            *level = if rng.chance(0.5) { 60 } else { 0x90 };
        }
        let _ = decode(ts(BASE), &data);
        Ok(())
    });
}

/// Registers label series in the labels group: state, workload, confidence, tags, version, and the role of
/// two resources.
fn label_series(w: &mut Writer) -> Vec<(String, SeriesId)> {
    w.register_group(LABELS, "labels", SECOND).expect("group");
    let mut out = Vec::new();
    for m in [
        "label.state",
        "label.workload",
        "label.confidence",
        "label.tags",
        "label.version",
        "label.role.cpu_all",
        "label.role.mem",
    ] {
        let lsb = if m == "label.confidence" { 0.001 } else { 1.0 };
        let id = w
            .register_series(&desc(m, lsb), LABELS, ts(BASE))
            .expect("series");
        out.push((m.to_owned(), id));
    }
    out
}

fn label_frame(series: &[(String, SeriesId)], t: i64) -> perfy_model::frame::GroupFrame {
    let s = (t - BASE) / SECOND;
    let busy = (s / 600) % 2 == 1;
    let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = series
        .iter()
        .map(|(m, id)| {
            let v = match m.as_str() {
                "label.state" => Some(if busy { 2.0 } else { 1.0 }),
                "label.workload" => busy.then_some(3.0),
                "label.confidence" => Some(if busy { 0.875 } else { 0.5 }),
                "label.tags" => Some(if busy { 128.0 } else { 0.0 }),
                "label.version" => Some(1.0),
                "label.role.cpu_all" => Some(if busy { 3.0 } else { 0.0 }),
                _ => Some(0.0),
            };
            (*id, v, SampleFlags::NONE)
        })
        .collect();
    frame(LABELS, t, &samples)
}

#[test]
fn the_daily_job_stores_what_the_live_computation_gives() {
    let dir = TestDir::new("label-rollup-job");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = label_series(&mut w);
    let end = BASE + DAY + 2 * 3600 * SECOND;
    let mut t = BASE;
    // One record every 10 s keeps the test short; a minute then holds 6 seconds.
    while t < end {
        assert!(w.accept(&label_frame(&series, t)).expect("frame"));
        t += 10 * SECOND;
    }
    w.stage().expect("stage");
    let before = load(
        w.connection(),
        Some(w.block()),
        Level::L1,
        ts(BASE),
        ts(BASE + DAY),
    )
    .expect("live");
    assert_eq!(before.days.len(), 1);
    let first = &before.days[0];
    assert_eq!(first.buckets.len(), 1440);
    let busy_minute = &first.buckets[10];
    let cpu = first
        .resources
        .iter()
        .position(|r| r.0 == "cpu_all")
        .expect("cpu_all");
    assert_eq!(
        busy_minute.combos,
        [(
            Combo {
                state: 2,
                dominant: Some(cpu),
                workload: Some(3)
            },
            6
        )]
    );
    assert_eq!(busy_minute.tags, [(7, 6)]);
    assert_eq!(busy_minute.mean_confidence(), Some(0.875));
    assert_eq!(busy_minute.on, [(cpu, 6)]);

    let report = w
        .run_daily(
            ts(BASE + DAY + 3600 * SECOND),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("daily");
    assert_eq!(report.labels.days, [ts(BASE)]);
    let after = load(
        w.connection(),
        Some(w.block()),
        Level::L1,
        ts(BASE),
        ts(BASE + DAY),
    )
    .expect("stored");
    assert_eq!(after, before, "the stored rollup is the live one");
    let again = w
        .run_daily(
            ts(BASE + DAY + 3600 * SECOND),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("daily");
    assert!(again.labels.days.is_empty(), "a second run changes nothing");
    let l2 = load(
        w.connection(),
        Some(w.block()),
        Level::L2,
        ts(BASE),
        ts(BASE + DAY + 3600 * SECOND),
    )
    .expect("L2");
    assert_eq!(l2.days.len(), 2, "the stored day and today, computed live");
    assert_eq!(l2.days[1].buckets[0].seconds, 360);
}

#[test]
fn raw_retention_waits_for_the_label_rollups() {
    let dir = TestDir::new("label-rollup-retention");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = label_series(&mut w);
    let mut t = BASE;
    while t < BASE + 2 * 3600 * SECOND {
        w.accept(&label_frame(&series, t)).expect("frame");
        t += 10 * SECOND;
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    let today = ts(BASE + 40 * DAY);
    assert_eq!(
        labelled_until(w.connection(), today).expect("until"),
        i64::MIN,
        "an old day without label rollups holds raw retention back"
    );
    let report = w
        .run_daily(
            ts(BASE + 40 * DAY + 600 * SECOND),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("daily");
    assert_eq!(report.labels.days, [ts(BASE)]);
    assert_eq!(report.raw_days_deleted, 1, "deleted once rolled up");
    let kept = load(w.connection(), None, Level::L2, ts(BASE), ts(BASE + DAY)).expect("load");
    assert_eq!(
        kept.days[0].buckets.iter().map(|b| b.seconds).sum::<u32>(),
        720
    );
}

/// Two hours of label records on `BASE`'s day, sealed, with a quarantine row of the label group's ticks inserted by
/// `values` (the row's `ts, reason, block_end` as SQL) while the table is not STRICT, as a damaged file holds it; then
/// the daily job 40 days later under the default policy (raw data kept 30 days). Returns the days whose label rollups
/// the job wrote and the raw days it deleted.
fn daily_job_after_a_damaged_quarantine_row(
    name: &str,
    values: &str,
) -> Result<(Vec<Timestamp>, u64), String> {
    let dir = TestDir::new(name);
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = label_series(&mut w);
    let mut t = BASE;
    while t < BASE + 2 * HOUR {
        w.accept(&label_frame(&series, t)).expect("frame");
        t += 10 * SECOND;
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    drop(w);
    let path = dir.join("perfy.db");
    let inserted = crate::testutil::loosened(
        &path,
        "quarantine",
        // Only STRICT goes: the INTEGER and TEXT columns keep a value of another type as it is.
        ("reason TEXT NOT NULL", "reason TEXT NOT NULL"),
        &format!(
            "INSERT INTO quarantine (ts, reason, block_end, origin, origin_id, data, sample_group) \
             VALUES ({values}, 'raw_ticks', 1, x'', {})",
            LABELS.0
        ),
    );
    assert_eq!(inserted, 1, "{values}");
    let mut w = Writer::resume(
        crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    w.run_daily(
        ts(BASE + 40 * DAY + 600 * SECOND),
        &crate::jobs::JobPolicy::default(),
    )
    .map(|r| (r.labels.days, r.raw_days_deleted))
    .map_err(|e| e.to_string())
}

/// Security review quarantine-readers-1 (BC-3980): a store in which no row was ever moved, whose `quarantine` table has
/// a damaged page (its root, of a page type SQLite does not know: every read of the table fails with SQLITE_CORRUPT).
/// The daily job writes the day's label rollups, whole, and the raw retention then deletes the day; it reports the
/// table once. The read of the table failed the day's label rollups at every pass, their mark stayed, and the raw
/// retention, which waits for it, kept every raw day from then on.
#[test]
fn a_quarantine_page_that_does_not_read_leaves_the_label_rollup_and_the_raw_retention_going() {
    let dir = TestDir::new("label-rollup-quarantine-page");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = label_series(&mut w);
    let mut t = BASE;
    while t < BASE + 2 * HOUR {
        w.accept(&label_frame(&series, t)).expect("frame");
        t += 10 * SECOND;
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    drop(w);
    let path = dir.join("perfy.db");
    crate::testutil::break_last_leaf(&path, "quarantine");
    let mut w = Writer::resume(
        crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    )
    .expect("writer");
    no_flush(&w);
    let report = w
        .run_daily(
            ts(BASE + 40 * DAY + 600 * SECOND),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("the daily job ends");
    let seconds: u32 = load(w.connection(), None, Level::L2, ts(BASE), ts(BASE + DAY))
        .expect("load")
        .days
        .iter()
        .flat_map(|d| d.buckets.iter().map(|b| b.seconds))
        .sum();
    assert_eq!(
        (
            report.labels.days,
            report.raw_days_deleted,
            seconds,
            report.labels.quarantine_unread.is_some()
        ),
        (vec![ts(BASE)], 1, 720, true)
    );
}

/// Security review quarantine-events-1 (BC-3980): a sound store in which a stage row was refused on the day, and one
/// I/O error on the daily job's read of the `quarantine` table. The job fails its label step and writes nothing; the
/// next pass reads the table and writes the whole day. The job took the error as a table that does not read and wrote
/// the day at once and for good, without the 4 h around the refused row.
#[test]
fn an_io_error_on_the_quarantine_leaves_the_label_rollup_to_the_next_pass() {
    let dir = TestDir::new("label-rollup-quarantine-io");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = label_series(&mut w);
    // Two 4 h blocks, which the job's compaction merges before the label step.
    for start in [BASE, BASE + 5 * HOUR] {
        for i in 0..360 {
            w.accept(&label_frame(&series, start + i * 10 * SECOND))
                .expect("frame");
        }
    }
    w.seal_due(ts(BASE + DAY)).expect("seal");
    crate::event::insert(
        w.connection(),
        &crate::event::Event::Quarantine {
            ts: ts(BASE + HOUR + 5 * SECOND),
            quarantine_id: 1,
        },
    )
    .expect("event");
    let mut pass = || {
        let report = w.run_daily(
            ts(BASE + DAY + 600 * SECOND),
            &crate::jobs::JobPolicy::default(),
        );
        let seconds: u32 = load(w.connection(), None, Level::L2, ts(BASE), ts(BASE + DAY))
            .expect("load")
            .days
            .iter()
            .flat_map(|d| d.buckets.iter().map(|b| b.seconds))
            .sum();
        let stored: i64 = w
            .connection()
            .query_row("SELECT count(*) FROM label_rollup", [], |r| r.get(0))
            .expect("count");
        (report.is_ok(), stored, seconds)
    };
    crate::quarantine::FAIL_ONCE.set(Some(rusqlite::ffi::SQLITE_IOERR));
    // The first pass stores nothing, and a reader computes the day from its rows.
    assert_eq!([pass(), pass()], [(false, 0, 720), (true, 2, 720)]);
}

/// Item 635 (BC-3747): a quarantine row of the day whose reason is not UTF-8 (SQLite does not check TEXT, and one
/// flipped bit of a damaged file makes such a reason) leaves the daily job going: it writes the day's label rollups,
/// and the raw retention then deletes the day. The reason read as a Rust `String` failed the day's label rollups on
/// every daily run (`quarantine::raw_rows_in`, replaced by `raw_rows_of_groups` in item 633), their mark stayed, and
/// the raw retention, which waits for it, kept every raw day from then on.
#[test]
fn a_quarantine_reason_that_is_not_utf8_leaves_the_label_rollup_and_the_raw_retention_going() {
    let values = format!("{}, CAST(x'ff' AS TEXT), {}", BASE + HOUR, BASE + 2 * HOUR);
    assert_eq!(
        daily_job_after_a_damaged_quarantine_row("label-rollup-635-reason", &values),
        Ok((vec![ts(BASE)], 1))
    );
}

/// Item 635 (BC-3804): a quarantine row of the day whose start is a real (one flipped bit of the serial type of an
/// integer, which SQLite does not check on read) leaves the daily job going, as
/// [`a_quarantine_reason_that_is_not_utf8_leaves_the_label_rollup_and_the_raw_retention_going`]: the row has no
/// place on the timeline and is left out.
#[test]
fn a_quarantine_start_that_is_no_integer_leaves_the_label_rollup_and_the_raw_retention_going() {
    let values = format!("{}.5, 'real start', {}", BASE + HOUR, BASE + 2 * HOUR);
    assert_eq!(
        daily_job_after_a_damaged_quarantine_row("label-rollup-635-start", &values),
        Ok((vec![ts(BASE)], 1))
    );
}

/// Item 633 (BC-3745): the label rollups read at most `MAX_QUARANTINED_ROWS` raw rows moved to quarantine for a day;
/// past them, the seconds from the start of the last row read to the end of the day are one unknown span, which the
/// rollups leave out (the rows not read start there or later). `MAX_QUARANTINED_ROWS + 1` ticks rows of the label
/// group, one a second, each a block of 30 s. The read of every group's rows (`raw_rows_in`) had no bound.
#[test]
fn moved_rows_past_the_bound_leave_the_rest_of_the_day_unknown() {
    let dir = TestDir::new("label-rollup-633-bound");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    label_series(&mut w);
    let conn = w.connection();
    let rows = i64::try_from(MAX_QUARANTINED_ROWS).expect("bound") + 1;
    conn.execute_batch("BEGIN").expect("begin");
    for k in 0..rows {
        conn.execute(
            "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             VALUES (?1, 'raw_ticks', ?2, 'moved', x'', ?3, NULL, ?4)",
            (
                BASE + k * SECOND,
                k,
                i64::from(LABELS.0),
                BASE + k * SECOND + 30 * SECOND,
            ),
        )
        .expect("insert");
    }
    conn.execute_batch("COMMIT").expect("commit");
    let inputs = read_inputs(conn).expect("inputs");
    let (spans, _) = quarantined_spans(conn, &inputs, (ts(BASE), ts(BASE + DAY))).expect("spans");
    let last_read = BASE + (rows - 2) * SECOND;
    assert_eq!(
        (spans.len(), spans.last().copied()),
        (MAX_QUARANTINED_ROWS + 1, Some((last_read, BASE + DAY))),
        "every row read gives its span, then one span to the end of the day"
    );
}

/// Item 635 (BC-3747, finding normal-2): one flipped bit makes the name of the memory role's metric no UTF-8 in its record
/// or in its index entry, or makes the entry name another metric's row: the inputs are read whole from the other copy.
/// With both copies damaged, the read fails, so that no day is written without the series.
#[test]
fn a_label_name_damaged_in_one_copy_is_read_from_the_other() {
    use crate::testutil::{KeyPart, flip_key_bit};
    let dir = TestDir::new("label-rollup-635-names");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    label_series(&mut w);
    let metric: i64 = w
        .connection()
        .query_row(
            "SELECT id FROM metric WHERE name = 'label.role.mem'",
            [],
            |r| r.get(0),
        )
        .expect("metric");
    drop(w);
    let copies = [
        ("metric", 1, 7),
        ("sqlite_autoindex_metric_1", 0, 7),
        ("sqlite_autoindex_metric_1", 1, 0),
    ];
    let resources = |damaged: &[(&str, usize, u32)]| {
        let copy = TestDir::new("label-rollup-635-names-copy");
        let path = copy.join("perfy.db");
        std::fs::copy(dir.join("perfy.db"), &path).expect("copy");
        for (btree, column, bit) in damaged {
            assert!(flip_key_bit(
                &path,
                btree,
                metric,
                *column,
                KeyPart::Value,
                *bit
            ));
        }
        let conn = crate::db::open(&path, crate::db::Access::ReadWrite).expect("open");
        read_inputs(&conn).map(|i| i.resources).ok()
    };
    let whole = resources(&[]);
    let read = copies.each_ref().map(|copy| resources(&[*copy]));
    assert_eq!(
        (whole.is_some(), read, resources(&copies[..2])),
        (true, [whole.clone(), whole.clone(), whole], None)
    );
}

/// The corrupt rows of a read as a set: the earlier implementation reported a ticks row once per series that read
/// it, and the rows of the label series a rollup does not read.
fn row_set(rows: &[CorruptRow]) -> BTreeSet<(&'static str, i64)> {
    rows.iter().map(|r| (r.origin.table(), r.id)).collect()
}

/// A writer's policy that commits stage rows only when the test asks (`Writer::stage`): a commit every 5 s of ticks
/// made these tests wait on thousands of disk flushes.
fn staged_on_demand() -> StagePolicy {
    StagePolicy {
        interval_us: i64::MAX,
        max_pending_samples: usize::MAX,
        ..StagePolicy::default()
    }
}

/// Item 507: `compute` gives the earlier implementation's rollups for any per-second records: random days with roles
/// in any order, a resource named twice in one second, role codes above 3, resource indexes past the list, seconds
/// outside the day and out of time order.
#[test]
fn compute_equals_the_earlier_implementation() {
    check("label-rollup-compute-reference", 40, |rng, _| {
        let res = resources(1 + rng.below(6) as usize);
        let mut seconds = random_day(rng, res.len());
        for (t, s) in &mut seconds {
            if rng.chance(0.05) {
                let n = s.roles.len().max(1);
                s.roles.rotate_left(rng.below(n as u64) as usize);
            }
            if rng.chance(0.03) {
                let i = rng.below(res.len() as u64 + 2) as usize;
                s.roles.push((i, rng.below(8) as u8));
            }
            if rng.chance(0.01) {
                *t = ts(t.micros() + rng.range_i64(-2 * DAY, 2 * DAY));
            }
        }
        if rng.chance(0.3) {
            seconds.reverse();
        }
        for level in Level::ALL {
            let new = compute(level, ts(BASE), &seconds, &res);
            let old = reference::compute(level, ts(BASE), &seconds, &res);
            if new != old {
                return Err(format!("{level:?}: {new:?} != {old:?}"));
            }
        }
        Ok(())
    });
}

/// A value the classifier never writes, at times in place of the one generated: none, not finite (stored invalid
/// and IMPLAUSIBLE), above a code's range, not whole, negative, or huge (stored clamped). Confidences stay small
/// enough for the earlier implementation, whose sum overflowed
/// (`confidences_at_the_largest_stored_value_saturate_the_sum`).
fn spoil(rng: &mut Rng, metric: &str, v: Option<f64>) -> Option<f64> {
    if !rng.chance(0.02) {
        return v;
    }
    let confidence = metric == "label.confidence";
    match rng.below(6) {
        0 => None,
        1 => Some(f64::NAN),
        2 => Some(if confidence { 7.5 } else { 300.0 }),
        3 => Some(2.5),
        4 => Some(-1.0),
        _ => Some(if confidence { 0.25 } else { 1e30 }),
    }
}

/// The label series a store of [`random_store`] may hold in group 1 besides the labels group: a second
/// `label.state`, the GPU's role from another source (the classifier's GPU resource again), the role of a second disk,
/// and a score.
fn extra_labels() -> Vec<SeriesDesc> {
    let other_source = |mut d: SeriesDesc| {
        d.key.source = SourceName::new("other").expect("source");
        d
    };
    vec![
        LabelDef::new("label.state", EntityKey::cpu_package(0), 1.0).desc(),
        other_source(LabelDef::new("label.role.gpu", label_entity("gpu"), 1.0).desc()),
        LabelDef::new(
            "label.role.disk",
            EntityKey::disk("Second SSD", "SERIAL0043").expect("disk"),
            1.0,
        )
        .desc(),
        LabelDef::new("label.score.gpu", EntityKey::cpu_package(1), 1e-3).desc(),
    ]
}

/// The query of the rows a store of [`random_store`] may spoil: none, the chunks of the label series the rollups
/// read, or the ticks rows of the labels group.
fn rows_to_spoil(rng: &mut Rng) -> Option<&'static str> {
    match rng.below(10) {
        0..=1 => Some(
            "SELECT c.id FROM raw_chunk c JOIN series s ON s.id = c.series JOIN metric m ON m.id = s.metric \
             WHERE s.sample_group = 10 AND (m.name IN ('label.state', 'label.workload', 'label.confidence', \
             'label.tags', 'label.version') OR m.name LIKE 'label.role.%') ORDER BY c.id",
        ),
        2 => Some("SELECT id FROM raw_ticks WHERE sample_group = 10 ORDER BY id"),
        _ => None,
    }
}

/// A random store written by the writer around the UTC midnight of `BASE + DAY`: the classifier's 26 label series
/// from 19:00 UTC the day before to a random time between 00:30 and 06:00, so that the writer seals the blocks of
/// 16:00 and 20:00 (and of 00:00 past 04:00) and holds the rest open, staged. Ticks 1 to 15 s apart with gaps of
/// minutes to hours, on whole seconds or, in some stores, anywhere in the second; values from [`LabelGen`], a few
/// spoiled ([`spoil`]). Some stores also hold [`extra_labels`] in group 1 (ticks 1 to 5 s apart on whole seconds, so
/// that some are ticks of the labels group too), a sealed row the rollups read that does not decode
/// ([`rows_to_spoil`]), the daily job's run after the midnight, or a sealed block written beside the writer over
/// ticks the store already holds (ticks read twice, as only a store the writer did not write holds them).
fn random_store(rng: &mut Rng, name: &str) -> (TestDir, Writer) {
    let dir = TestDir::new(name);
    let (mut w, groups) = fixture(dir.path(), staged_on_demand());
    no_flush(&w);
    let defs = classifier_labels();
    let ids = register_labels(&mut w, LABEL_GROUP, &defs);
    let extra: Vec<SeriesId> = if rng.chance(0.4) {
        extra_labels()
            .iter()
            .map(|d| w.register_series(d, GroupId(1), ts(BASE)).expect("series"))
            .chain(groups[&GroupId(1)].iter().copied())
            .collect()
    } else {
        Vec::new()
    };
    let mut labels = LabelGen::new(rng.next_u64());
    let jitter = rng.chance(0.25);
    let start = BASE + DAY - 5 * HOUR;
    let end = BASE + DAY + rng.range_i64(30 * 60, 6 * 3600) * SECOND;
    let (mut t, mut next_extra) = (start, start);
    while t < end {
        let tick = if jitter {
            t + rng.range_i64(0, SECOND - 1)
        } else {
            t
        };
        let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = ids
            .iter()
            .zip(&defs)
            .zip(labels.next_second())
            .map(|((id, d), v)| (*id, spoil(rng, &d.metric, v), SampleFlags::NONE))
            .collect();
        assert!(
            w.accept(&frame(LABEL_GROUP, tick, &samples))
                .expect("frame")
        );
        while !extra.is_empty() && next_extra <= t {
            let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = extra
                .iter()
                .map(|id| {
                    let v = Some(rng.below(5) as f64);
                    (*id, spoil(rng, "", v), SampleFlags::NONE)
                })
                .collect();
            assert!(
                w.accept(&frame(GroupId(1), next_extra, &samples))
                    .expect("frame")
            );
            next_extra += rng.range_i64(1, 5) * SECOND;
        }
        t += if rng.chance(0.002) {
            rng.range_i64(60, 2 * 3600) * SECOND
        } else {
            rng.range_i64(1, 15) * SECOND
        };
    }
    w.stage().expect("stage");
    if let Some(sql) = rows_to_spoil(rng) {
        let rows: Vec<i64> = {
            let mut st = w.connection().prepare(sql).expect("rows");
            st.query_map([], |r| r.get(0))
                .expect("query")
                .collect::<Result<_, _>>()
                .expect("rows")
        };
        if !rows.is_empty() {
            let id = rows[rng.below(rows.len() as u64) as usize];
            let table = if sql.contains("raw_ticks") {
                "raw_ticks"
            } else {
                "raw_chunk"
            };
            w.connection()
                .execute(
                    &format!("UPDATE {table} SET data = x'5046020001' WHERE id = ?1"),
                    [id],
                )
                .expect("a row that does not decode");
        }
    }
    if rng.chance(0.3) {
        w.run_daily(
            ts(BASE + DAY + rng.range_i64(5, 30) * 60 * SECOND),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("daily");
    }
    if rng.chance(0.25) {
        // A sealed block written beside the writer, without moving the group's sealed-until mark, over ticks the
        // store holds (sealed or open), as only a store the writer did not write holds them: some ticks read twice.
        let span = (end - start) / SECOND;
        let mut from = start + rng.range_i64(0, span) * SECOND;
        if from % (4 * HOUR) == 0 {
            from += SECOND;
        }
        let step = rng.range_i64(1, 3) * SECOND;
        let ticks: Vec<i64> = (0..rng.range_i64(60, 1800))
            .map(|k| from + k * step)
            .collect();
        insert_label_block(
            w.connection(),
            LABEL_GROUP,
            (&ids, &defs),
            &mut LabelGen::new(rng.next_u64()),
            from,
            &ticks,
        );
    }
    (dir, w)
}

/// The differential test of item 507: on random stores ([`random_store`]: gaps, a UTC midnight, sealed blocks and
/// the open block, ticks inside the second, spoiled values, label series in two groups, rows that do not decode, a
/// daily job, ticks read twice), `load` gives the earlier implementation's rollups at both levels, over both days and
/// over a part of them; so do two reads through views on one shared state (the first computes and keeps the sealed
/// part of each day it computes, the second takes it).
#[test]
fn load_equals_the_earlier_implementation_on_random_stores() {
    check("label-rollup-load-reference", 24, |rng, case| {
        let (dir, w) = random_store(rng, &format!("label-rollup-reference-{case}"));
        let db = dir.join("perfy.db");
        let shared = std::sync::Arc::new(SharedOpenBlock::new());
        let part = (
            ts(BASE + rng.range_i64(0, DAY)),
            ts(BASE + DAY + rng.range_i64(1, DAY)),
        );
        for level in Level::ALL {
            for (from, to) in [(ts(BASE), ts(BASE + 2 * DAY)), part] {
                let old = reference::load(w.connection(), Some(w.block()), level, from, to)
                    .map_err(|e| e.to_string())?;
                let same = |r: &LabelRead| {
                    r.days == old.days
                        && r.corrupt_days == old.corrupt_days
                        && row_set(&r.corrupt) == row_set(&old.corrupt)
                };
                let new = load(w.connection(), Some(w.block()), level, from, to)
                    .map_err(|e| e.to_string())?;
                if !same(&new) {
                    return Err(format!("{level:?} {from:?}..{to:?}: {new:?}\n!=\n{old:?}"));
                }
                for read in ["first", "second"] {
                    let view = StoreView::open_shared(&db, &shared).map_err(|e| e.to_string())?;
                    let got = view
                        .label_rollups(level, from, to)
                        .map_err(|e| e.to_string())?;
                    if !same(&got) {
                        return Err(format!(
                            "{level:?} {from:?}..{to:?}, {read} read through a view"
                        ));
                    }
                }
            }
        }
        Ok(())
    });
}

/// BC-66: stored confidences at the largest quantized value saturate the bucket's sum (overflow checks are on in
/// release builds: the earlier implementation panicked, and with it every read of the day).
#[test]
fn confidences_at_the_largest_stored_value_saturate_the_sum() {
    let dir = TestDir::new("label-rollup-confidence-max");
    let (mut w, _) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let series = label_series(&mut w);
    for s in 0..60 {
        let samples: Vec<(SeriesId, Option<f64>, SampleFlags)> = series
            .iter()
            .map(|(m, id)| {
                let v = match m.as_str() {
                    "label.state" => Some(2.0),
                    "label.confidence" => Some(1e300),
                    _ => None,
                };
                (*id, v, SampleFlags::NONE)
            })
            .collect();
        w.accept(&frame(LABELS, BASE + s * SECOND, &samples))
            .expect("frame");
    }
    w.stage().expect("stage");
    let (from, to) = (ts(BASE), ts(BASE + DAY));
    let read = load(w.connection(), Some(w.block()), Level::L1, from, to).expect("load");
    assert_eq!(
        read.days[0].buckets[0].confidence_sum,
        u64::MAX,
        "{:?}",
        read.days[0].buckets[0]
    );
    let earlier = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reference::load(w.connection(), Some(w.block()), Level::L1, from, to)
    }));
    assert!(earlier.is_err(), "the earlier implementation overflowed");
}

/// The id and bytes of the chunk of `series` in the block at `start`.
fn chunk_row(w: &Writer, series: SeriesId, start: i64) -> (i64, Vec<u8>) {
    w.connection()
        .query_row(
            "SELECT id, data FROM raw_chunk WHERE series = ?1 AND block_start = ?2",
            (i64::from(series.0), start),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("chunk")
}

/// Writes the chunk of `series` in the block at `start` again under its row id, with one sample moved by one or two
/// LSBs and the same length, as the relabel can (BC-2986: the row's id and the count and newest id of the day's rows
/// stay the same).
fn rewrite_with_the_same_length(w: &Writer, series: SeriesId, start: i64) {
    let (id, blob) = chunk_row(w, series, start);
    let samples = crate::chunk::decode_chunk(&blob).expect("chunk");
    for (k, s) in samples.iter().enumerate() {
        let Some(q) = s.value else { continue };
        for v in [q + 1, q - 1, q + 2, q - 2] {
            let mut changed = samples.clone();
            changed[k].value = Some(v);
            let new = crate::chunk::encode_chunk(&changed).expect("encode");
            if new.len() == blob.len() {
                w.connection()
                    .execute("UPDATE raw_chunk SET data = ?1 WHERE id = ?2", (&new, id))
                    .expect("rewrite");
                return;
            }
        }
    }
    panic!("no change of one sample keeps the chunk's length");
}

/// The series of `metric` among the classifier's labels registered as `ids`.
fn label_id(ids: &[SeriesId], metric: &str) -> SeriesId {
    let k = classifier_labels()
        .iter()
        .position(|d| d.metric == metric)
        .expect("metric");
    ids[k]
}

/// Item 507: reads through views on one shared state answer as reads without it (`load` on the writer's connection
/// and open block) at each change of the store, and the kept sealed part of a day is used exactly when the series and
/// sealed rows it was computed from are unchanged. More ticks keep it; a seal, a chunk written again under its row id
/// with the same length (the relabel's rewrite, BC-2986), a chunk that no longer decodes, another tick count in a
/// ticks row whose bytes stay the same, a deleted chunk, a new label series and the deletion of a block's rows (as
/// retention deletes them) do not; a chunk of a series the rollups do not read does not matter; a read that met a
/// corrupt row keeps nothing and lists the row once; the daily job's rollup of a day drops that day's entry.
#[test]
fn kept_days_answer_as_fresh_reads_through_the_changes_of_the_store() {
    let dir = TestDir::new("label-rollup-kept");
    let db = dir.join("perfy.db");
    let (mut w, _) = fixture(dir.path(), staged_on_demand());
    no_flush(&w);
    let ids = register_labels(&mut w, LABEL_GROUP, &classifier_labels());
    let mut labels = LabelGen::new(507);
    let today = BASE + DAY;
    let mut t = today - 6 * HOUR;
    let mut feed = |w: &mut Writer, until: i64| {
        while t < until {
            w.accept(&label_gen_frame(LABEL_GROUP, t, &ids, &mut labels))
                .expect("frame");
            t += 2 * SECOND;
        }
        w.stage().expect("stage");
    };
    feed(&mut w, today + 5 * HOUR);
    let shared = std::sync::Arc::new(SharedOpenBlock::new());
    let (from, to) = (ts(BASE), ts(today + DAY));
    // Reads through a view on the shared state and checks it against a read without it; returns the days whose sealed
    // part it took from the shared state and those it computed.
    let read = |w: &Writer, what: &str| -> (u64, u64) {
        let before = shared.sealed_label_day_stats();
        let view = StoreView::open_shared(&db, &shared).expect("view");
        let got = view.label_rollups(Level::L1, from, to).expect("kept");
        let fresh = load(w.connection(), Some(w.block()), Level::L1, from, to).expect("fresh");
        assert_eq!(got, fresh, "{what}");
        let after = shared.sealed_label_day_stats();
        (after.hits - before.hits, after.misses - before.misses)
    };
    assert_eq!(read(&w, "first"), (0, 2), "both days computed");
    assert_eq!(read(&w, "again"), (2, 0), "both days kept");
    feed(&mut w, today + 5 * HOUR + 30 * 60 * SECOND);
    assert_eq!(read(&w, "more ticks"), (2, 0));
    feed(&mut w, today + 8 * HOUR + 10 * 60 * SECOND);
    assert_eq!(read(&w, "a seal"), (1, 1), "today's sealed rows changed");
    assert_eq!(read(&w, "after the seal"), (2, 0));

    rewrite_with_the_same_length(&w, label_id(&ids, "label.state"), today);
    assert_eq!(read(&w, "a chunk rewritten in place"), (1, 1));
    assert_eq!(read(&w, "after the rewrite"), (2, 0));
    rewrite_with_the_same_length(&w, label_id(&ids, "label.score.gpu"), today);
    assert_eq!(
        read(&w, "a chunk the rollups do not read"),
        (2, 0),
        "not an input"
    );

    let (tags_row, good) = chunk_row(&w, label_id(&ids, "label.tags"), today);
    w.connection()
        .execute(
            "UPDATE raw_chunk SET data = x'5046020001' WHERE id = ?1",
            [tags_row],
        )
        .expect("a chunk that does not decode");
    assert_eq!(read(&w, "a corrupt chunk"), (1, 1));
    assert_eq!(read(&w, "still corrupt"), (1, 1), "not kept");
    // The failing rows a read lists: each once.
    let corrupt_rows = || -> Vec<(&'static str, i64)> {
        StoreView::open_shared(&db, &shared)
            .expect("view")
            .label_rollups(Level::L1, from, to)
            .expect("read")
            .corrupt
            .iter()
            .map(|r| (r.origin.table(), r.id))
            .collect()
    };
    assert_eq!(corrupt_rows(), [("raw_chunk", tags_row)]);
    w.connection()
        .execute(
            "UPDATE raw_chunk SET data = ?1 WHERE id = ?2",
            (&good, tags_row),
        )
        .expect("restored");
    assert_eq!(
        read(&w, "restored"),
        (2, 0),
        "the entry of the rows before the damage"
    );

    // Another tick count in the ticks row of today's first block, its bytes the same: the block no longer decodes
    // (T4-F06), so the entry of that day is not used, and the row is listed once.
    let ticks_row: i64 = w
        .connection()
        .query_row(
            "SELECT id FROM raw_ticks WHERE sample_group = ?1 AND block_start = ?2",
            (i64::from(LABEL_GROUP.0), today),
            |r| r.get(0),
        )
        .expect("ticks row");
    let count = |delta: i64| {
        w.connection()
            .execute(
                "UPDATE raw_ticks SET tick_count = tick_count + ?1 WHERE id = ?2",
                (delta, ticks_row),
            )
            .expect("tick count");
    };
    count(1);
    assert_eq!(read(&w, "another tick count"), (1, 1));
    assert_eq!(corrupt_rows(), [("raw_ticks", ticks_row)]);
    count(-1);
    assert_eq!(read(&w, "the tick count back"), (2, 0));

    // Today's `label.tags` chunk deleted, as the writer moves a corrupt row aside: the block has no tags any more.
    w.connection()
        .execute("DELETE FROM raw_chunk WHERE id = ?1", [tags_row])
        .expect("chunk deleted");
    assert_eq!(read(&w, "a chunk deleted"), (1, 1));
    assert_eq!(read(&w, "after the deletion"), (2, 0));

    w.register_series(
        &LabelDef::new(
            "label.role.disk",
            EntityKey::disk("Second SSD", "SERIAL0043").expect("disk"),
            1.0,
        )
        .desc(),
        LABEL_GROUP,
        ts(today),
    )
    .expect("series");
    assert_eq!(read(&w, "a new label series"), (0, 2));
    assert_eq!(read(&w, "after the new series"), (2, 0));

    w.connection()
        .execute(
            "DELETE FROM raw_chunk WHERE block_start = ?1 \
             AND series IN (SELECT id FROM series WHERE sample_group = ?2)",
            (today, i64::from(LABEL_GROUP.0)),
        )
        .expect("chunks deleted");
    w.connection()
        .execute(
            "DELETE FROM raw_ticks WHERE block_start = ?1 AND sample_group = ?2",
            (today, i64::from(LABEL_GROUP.0)),
        )
        .expect("ticks deleted");
    assert_eq!(read(&w, "a block's rows deleted"), (1, 1));

    let report = w
        .run_daily(
            ts(today + 8 * HOUR + 20 * 60 * SECOND),
            &crate::jobs::JobPolicy::default(),
        )
        .expect("daily");
    assert_eq!(report.labels.days, [ts(BASE)]);
    assert_eq!(
        read(&w, "the day before rolled up"),
        (1, 0),
        "the day before is read from its stored rollup"
    );
    assert_eq!(
        shared.sealed_label_day_stats().entries,
        1,
        "the day before's entry dropped"
    );
    StoreView::open_shared(&db, &shared)
        .expect("view")
        .label_rollups(Level::L1, ts(BASE - DAY), to)
        .expect("read");
    assert_eq!(
        shared.sealed_label_day_stats().entries,
        1,
        "a day before the mark without a stored rollup is computed, not kept"
    );
}

/// How [`foreign_store`] lays the ticks of the labels group: what only a store the writer did not write holds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Foreign {
    /// A sealed block of 00:00 to 00:30 over the open block's 00:20 to 00:50: ticks read twice.
    OverTheOpenBlock,
    /// The same, with a second read label series (`label.workload`) in group 1, so that the ticks of two groups merge.
    OverTheOpenBlockTwoGroups,
    /// Two sealed blocks, of 00:00 to 00:30 and of 00:20 to 00:50, and no open block: ticks read twice.
    SealedOverSealed,
    /// A sealed block of 00:00 to 00:20:30 and the open block from 00:20:30 to 00:50: no tick twice, but minute 20 in
    /// both parts.
    SplitMinute,
}

/// A store whose labels group holds the ticks `foreign` names (one each second from `LabelGen`), with sealed blocks
/// written beside the writer and the group's sealed-until mark deleted; the open block's ticks are staged.
fn foreign_store(dir: &TestDir, foreign: Foreign) -> Writer {
    let db = dir.join("perfy.db");
    let (mut w, _) = fixture(dir.path(), staged_on_demand());
    no_flush(&w);
    let defs = classifier_labels();
    let ids = register_labels(&mut w, LABEL_GROUP, &defs);
    if foreign == Foreign::OverTheOpenBlockTwoGroups {
        w.register_series(
            &LabelDef::new("label.workload", EntityKey::cpu_package(0), 1.0).desc(),
            GroupId(1),
            ts(BASE),
        )
        .expect("series");
    }
    let mut labels = LabelGen::new(7);
    let (sealed_to, open_from) = match foreign {
        Foreign::SplitMinute => (1230, 1230),
        _ => (1800, 1200),
    };
    if foreign != Foreign::SealedOverSealed {
        for s in open_from..3000 {
            w.accept(&label_gen_frame(
                LABEL_GROUP,
                BASE + s * SECOND,
                &ids,
                &mut labels,
            ))
            .expect("frame");
        }
        w.stage().expect("stage");
    }
    let conn = crate::db::open(&db, crate::db::Access::ReadWrite).expect("second connection");
    seal_labels(
        &conn,
        LABEL_GROUP,
        (&ids, &defs),
        &mut labels,
        (BASE, BASE + 4 * HOUR),
        |t| t < BASE + sealed_to * SECOND,
    );
    if foreign == Foreign::SealedOverSealed {
        let start = BASE + 1200 * SECOND;
        seal_labels(
            &conn,
            LABEL_GROUP,
            (&ids, &defs),
            &mut labels,
            (start, start + 4 * HOUR),
            |t| t < BASE + 3000 * SECOND,
        );
    }
    conn.execute(
        "DELETE FROM job_state WHERE name = ?1",
        [crate::seal::sealed_until_key(LABEL_GROUP)],
    )
    .expect("no mark");
    w
}

/// Item 507 review: in a store the writer did not write, ticks of the labels group read twice ([`Foreign`]: sealed
/// rows over the open block, with one group or two, and sealed blocks over one another). `load`, and reads through
/// views without and with the shared state (computed, then kept), give the earlier implementation's rollups at both
/// levels: a tick is one second, each field takes the last value read and each role series gives every valid role it
/// holds there. Before the fix, one group's tick read twice counted as two seconds (120 s in a minute), and with two
/// groups a role series kept its last role only.
#[test]
fn a_tick_read_twice_is_one_second_as_before() {
    for foreign in [
        Foreign::OverTheOpenBlock,
        Foreign::OverTheOpenBlockTwoGroups,
        Foreign::SealedOverSealed,
    ] {
        let dir = TestDir::new("label-rollup-twice");
        let db = dir.join("perfy.db");
        let w = foreign_store(&dir, foreign);
        let shared = std::sync::Arc::new(SharedOpenBlock::new());
        let (from, to) = (ts(BASE), ts(BASE + DAY));
        for level in Level::ALL {
            let old =
                reference::load(w.connection(), Some(w.block()), level, from, to).expect("earlier");
            let new = load(w.connection(), Some(w.block()), level, from, to).expect("load");
            assert_eq!(new.days, old.days, "{foreign:?} {level:?}: load");
            let view = StoreView::open(&db).expect("view");
            let fresh = view.label_rollups(level, from, to).expect("read");
            assert_eq!(fresh.days, old.days, "{foreign:?} {level:?}: a view");
            for read in ["first", "second"] {
                let got = StoreView::open_shared(&db, &shared)
                    .expect("view")
                    .label_rollups(level, from, to)
                    .expect("read");
                assert_eq!(
                    got.days, old.days,
                    "{foreign:?} {level:?}: {read} shared read"
                );
            }
            if level == Level::L1 {
                let minute = new.days[0].buckets.iter().find(|b| b.index == 25);
                assert_eq!(minute.map(|b| b.seconds), Some(60), "{foreign:?}");
            }
        }
    }
}

/// Item 507 review: the rollups the daily job stores for a day whose sealed blocks lie over one another count each
/// tick once, as the earlier implementation did (before the fix, the stored rollups of that day counted the ticks of
/// both blocks).
#[test]
fn the_daily_job_counts_a_tick_of_two_sealed_blocks_once() {
    let dir = TestDir::new("label-rollup-twice-stored");
    let w = foreign_store(&dir, Foreign::SealedOverSealed);
    let (day, end) = (ts(BASE), ts(BASE + DAY));
    let seconds = reference::read_seconds(w.connection(), None, day, end).expect("read");
    let mut report = LabelJobReport::default();
    roll_up_days(w.connection(), end, &mut report, &mut Vec::new()).expect("rollups");
    assert_eq!(report.days, [day]);
    for level in Level::ALL {
        let stored = load(w.connection(), None, level, day, end).expect("stored");
        let earlier = reference::compute(level, day, &seconds.seconds, &seconds.resources);
        assert_eq!(stored.days, [earlier], "{level:?}");
    }
}

/// Item 507 review: a minute split between the sealed rows and the open block ([`Foreign::SplitMinute`]): a view on
/// the shared state adds the two parts' buckets of that minute (`merge_buckets`), and its reads, computed then kept,
/// equal the earlier implementation's at both levels.
#[test]
fn a_minute_split_between_sealed_rows_and_the_open_block_is_added_up() {
    let dir = TestDir::new("label-rollup-split-minute");
    let db = dir.join("perfy.db");
    let w = foreign_store(&dir, Foreign::SplitMinute);
    let shared = std::sync::Arc::new(SharedOpenBlock::new());
    let (from, to) = (ts(BASE), ts(BASE + DAY));
    for level in Level::ALL {
        let old =
            reference::load(w.connection(), Some(w.block()), level, from, to).expect("earlier");
        for read in ["computed", "kept"] {
            let got = StoreView::open_shared(&db, &shared)
                .expect("view")
                .label_rollups(level, from, to)
                .expect("read");
            assert_eq!(got.days, old.days, "{level:?}: {read}");
        }
    }
    let stats = shared.sealed_label_day_stats();
    assert_eq!((stats.hits, stats.misses), (2, 2), "{stats:?}");
}

/// Item 507 review: `merge_buckets` adds the buckets of two parts of a day's seconds as one pass over both counts
/// them: random days split at a random second (the parts then share the bucket of the cut) or second by second at
/// random (the parts interleave), at both levels.
#[test]
fn merged_buckets_of_two_parts_equal_those_of_the_whole() {
    check("label-rollup-merge", 60, |rng, _| {
        let res = resources(1 + rng.below(5) as usize);
        let seconds = random_day(rng, res.len());
        let by_coin = rng.chance(0.5);
        let cut = rng.below(seconds.len() as u64 + 1) as usize;
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for (i, s) in seconds.iter().enumerate() {
            let first = if by_coin { rng.chance(0.5) } else { i < cut };
            if first {
                a.push(s.clone());
            } else {
                b.push(s.clone());
            }
        }
        for level in Level::ALL {
            let whole = compute(level, ts(BASE), &seconds, &res).buckets;
            let parts = (
                compute(level, ts(BASE), &a, &res).buckets,
                compute(level, ts(BASE), &b, &res).buckets,
            );
            let merged = merge_buckets(&parts.0, parts.1);
            if merged != whole {
                return Err(format!("{level:?}, by coin {by_coin}, cut {cut}"));
            }
        }
        Ok(())
    });
}

/// Item 507 review: reads through views on one shared state from four threads (two over both days, one over the day
/// before, one over today) while the writer adds ticks, seals a block, and chunks of both days are written again under
/// their row ids with the same length: each read equals a read through a view without the shared state opened at the
/// same snapshot (no store change between the two opens, told by a generation counter that is odd while the store
/// changes), and the kept bytes stay within the bound.
#[test]
fn shared_reads_from_several_threads_answer_as_fresh_reads() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let dir = TestDir::new("label-rollup-threads");
    let db = dir.join("perfy.db");
    let (mut w, _) = fixture(dir.path(), staged_on_demand());
    no_flush(&w);
    let ids = register_labels(&mut w, LABEL_GROUP, &classifier_labels());
    let state = label_id(&ids, "label.state");
    let mut labels = LabelGen::new(4242);
    let today = BASE + DAY;
    let mut t = today - 6 * HOUR;
    let mut feed = |w: &mut Writer, until: i64| {
        while t < until {
            w.accept(&label_gen_frame(LABEL_GROUP, t, &ids, &mut labels))
                .expect("frame");
            t += 2 * SECOND;
        }
        w.stage().expect("stage");
    };
    feed(&mut w, today + 5 * HOUR);
    let shared = Arc::new(SharedOpenBlock::new());
    let generation = Arc::new(AtomicU64::new(0));
    let compared = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let ranges = [
        (ts(BASE), ts(today + DAY)),
        (ts(BASE), ts(today + DAY)),
        (ts(BASE), ts(today)),
        (ts(today), ts(today + DAY)),
    ];
    let readers: Vec<_> = ranges
        .into_iter()
        .map(|(from, to)| {
            let (db, shared) = (db.clone(), Arc::clone(&shared));
            let (generation, compared, stop) = (
                Arc::clone(&generation),
                Arc::clone(&compared),
                Arc::clone(&stop),
            );
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let before = generation.load(Ordering::SeqCst);
                    let kept = StoreView::open_shared(&db, &shared).expect("shared view");
                    let fresh = StoreView::open(&db).expect("view");
                    if generation.load(Ordering::SeqCst) != before || before % 2 == 1 {
                        continue;
                    }
                    let got = kept
                        .label_rollups(Level::L1, from, to)
                        .expect("shared read");
                    let want = fresh
                        .label_rollups(Level::L1, from, to)
                        .expect("fresh read");
                    assert_eq!(got, want, "generation {before}");
                    compared.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    // Each change of the store, between two raises of the generation; after it, the readers compare twice as many
    // reads as there are readers before the next change.
    let mut change = |w: &mut Writer, step: usize| {
        let wanted = compared.load(Ordering::SeqCst) + 2 * ranges.len() as u64;
        generation.fetch_add(1, Ordering::SeqCst);
        match step {
            0 => feed(w, today + 5 * HOUR + 10 * 60 * SECOND),
            1 => rewrite_with_the_same_length(w, state, today),
            2 => feed(w, today + 8 * HOUR + 10 * 60 * SECOND),
            3 => rewrite_with_the_same_length(w, state, today - 4 * HOUR),
            _ => feed(w, today + 8 * HOUR + 20 * 60 * SECOND),
        }
        generation.fetch_add(1, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while compared.load(Ordering::SeqCst) < wanted && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(
            compared.load(Ordering::SeqCst) >= wanted,
            "step {step}: reads compared"
        );
    };
    for step in 0..5 {
        change(&mut w, step);
    }
    stop.store(true, Ordering::SeqCst);
    for reader in readers {
        reader.join().expect("a reader's reads equal fresh reads");
    }
    assert!(
        shared.sealed_label_day_stats().bytes <= crate::sealed_label_days::MAX_BYTES,
        "{:?}",
        shared.sealed_label_day_stats()
    );
}

/// A store of [`label_series`] with a record every 10 s over the first 8 hours of `BASE`'s day, sealed, and the chunk
/// of `metric` in the day's 00:00 block moved to quarantine when `metric` is given (as an upgrade's blob rewrite, or a
/// daily job whose label step failed after another step met the chunk, moves it before the day's label rollups are
/// written). Returns the day's L1 rollup computed before the daily job, and the one the job stored.
fn day_with_a_moved_chunk(name: &str, metric: Option<&str>) -> (LabelRollup, LabelRollup) {
    day_with_a_moved_chunk_and(name, metric, false)
}

/// [`day_with_a_moved_chunk`]; `damaged`: the page of the quarantine that holds the moved row then does not read.
fn day_with_a_moved_chunk_and(
    name: &str,
    metric: Option<&str>,
    damaged: bool,
) -> (LabelRollup, LabelRollup) {
    let dir = TestDir::new(name);
    let (mut w, _) = fixture(dir.path(), staged_on_demand());
    no_flush(&w);
    let series = label_series(&mut w);
    let mut t = BASE;
    while t < BASE + 8 * HOUR {
        assert!(w.accept(&label_frame(&series, t)).expect("frame"));
        t += 10 * SECOND;
    }
    w.stage().expect("stage");
    w.seal_due(ts(BASE + DAY)).expect("seal");
    if let Some(metric) = metric {
        let id = series
            .iter()
            .find(|(m, _)| m == metric)
            .map(|(_, id)| *id)
            .expect("series");
        let (row, _) = chunk_row(&w, id, BASE);
        let moved = w
            .quarantine(&[CorruptRow {
                origin: crate::quarantine::Origin::RawChunk,
                id: row,
                ts: ts(BASE),
                reason: "test".to_owned(),
            }])
            .expect("quarantine");
        assert_eq!(moved, 1, "{metric} moved");
    }
    if damaged {
        let path = dir.join("perfy.db");
        drop(w);
        crate::testutil::break_last_leaf(&path, "quarantine");
        w = Writer::resume(
            crate::db::open(&path, crate::db::Access::ReadWrite).expect("open"),
            staged_on_demand(),
        )
        .expect("writer");
        no_flush(&w);
    }
    let day = |w: &Writer| {
        let read = load(
            w.connection(),
            Some(w.block()),
            Level::L1,
            ts(BASE),
            ts(BASE + DAY),
        )
        .expect("rollups");
        assert!(read.corrupt.is_empty(), "{:?}", read.corrupt);
        read.days.into_iter().next().expect("the day")
    };
    let live = day(&w);
    let report = w
        .run_daily(ts(BASE + DAY + HOUR), &crate::jobs::JobPolicy::default())
        .expect("daily");
    assert_eq!(report.labels.days, [ts(BASE)]);
    (live, day(&w))
}

/// The buckets of `r` that start at or after `from` (µs), and the others.
fn buckets_from(r: &LabelRollup, from: i64) -> (Vec<LabelBucket>, Vec<LabelBucket>) {
    r.buckets
        .iter()
        .cloned()
        .partition(|b| r.bucket_start(b).micros() >= from)
}

/// Item 529 (review 529-tests-1, BC-3491): a `label.tags` chunk moved to quarantine before the daily job writes its
/// day's label rollups leaves the seconds of its block (00:00-04:00) out of them, the stored rollup and the one computed
/// before the job alike, and the rest of the day is that of the store intact. Without the quarantined rows among the
/// blocks left out, the job wrote them as seconds without a tag: it finds only the rows that do not decode in place.
#[test]
fn a_tags_chunk_already_in_quarantine_leaves_its_block_out_of_the_days_rollups() {
    let (intact, _) = day_with_a_moved_chunk("label-rollup-529-intact", None);
    let (live, stored) = day_with_a_moved_chunk("label-rollup-529-tags", Some("label.tags"));
    let block_end = BASE + 4 * HOUR;
    let (rest, block) = buckets_from(&stored, block_end);
    assert_eq!(
        (
            block.len(),
            rest == buckets_from(&intact, block_end).0,
            live == stored,
            buckets_from(&intact, block_end).1.len()
        ),
        (0, true, true, 240)
    );
}

/// Security review quarantine-readers-1 (BC-3980): the same with the quarantine's page damaged after the move. The
/// table cannot say which row was moved, but the move's event tells its time, and the tags' chunk is no longer stored
/// there: its block stays out of the rollups, read before the job and stored by it, as with a table that reads.
#[test]
fn a_moved_tags_chunk_leaves_its_block_out_also_when_the_quarantine_does_not_read() {
    let whole = day_with_a_moved_chunk("label-rollup-page-tags", Some("label.tags"));
    let damaged = day_with_a_moved_chunk_and("label-rollup-page-tags-2", Some("label.tags"), true);
    let seconds = |r: &LabelRollup| -> Vec<(usize, u32)> {
        r.buckets.iter().map(|b| (b.index, b.seconds)).collect()
    };
    assert_eq!(
        (seconds(&damaged.0), seconds(&damaged.1)),
        (seconds(&whole.0), seconds(&whole.1))
    );
    assert_eq!(damaged, whole);
}

/// Item 529 (review 529-correctness-1): a `label.confidence` or `label.version` chunk moved to quarantine leaves only its
/// value out of its block's seconds, which keep their state, combination, tags and roles, so that the cross scan, which
/// picks its hours from these rollups, still finds them. Before, any input's block left its seconds out (the day held
/// 240 of its 480 minutes).
#[test]
fn a_confidence_or_version_chunk_in_quarantine_leaves_only_its_value_out() {
    let (intact, _) = day_with_a_moved_chunk("label-rollup-529-intact-2", None);
    let without = |r: &LabelRollup, confidence: bool| -> Vec<LabelBucket> {
        r.buckets
            .iter()
            .cloned()
            .map(|mut b| {
                if r.bucket_start(&b).micros() < BASE + 4 * HOUR {
                    if confidence {
                        (b.confidence_n, b.confidence_sum) = (0, 0);
                    } else {
                        b.versions.clear();
                    }
                }
                b
            })
            .collect()
    };
    let mut got = Vec::new();
    for (metric, confidence) in [("label.confidence", true), ("label.version", false)] {
        let (live, stored) =
            day_with_a_moved_chunk(&format!("label-rollup-529-{metric}"), Some(metric));
        got.push((
            metric,
            stored.buckets.len(),
            stored.buckets == without(&intact, confidence),
            live == stored,
        ));
    }
    assert_eq!(
        got,
        [
            ("label.confidence", 480, true, true),
            ("label.version", 480, true, true)
        ]
    );
}

/// The inputs of a group of the classifier's labels on a PC with one GPU, one disk and one network interface.
const COPY_INPUTS: usize = 14;

/// Copies `blocks` ticks rows of `bytes` zero bytes each, and a chunk of `bytes` bytes for each of their inputs when
/// `chunks`.
fn copy_of(blocks: usize, bytes: usize, chunks: bool) -> RowsCopy {
    let blob = vec![0u8; bytes];
    let mut copy = RowsCopy::new(COPY_INPUTS);
    for b in 0..blocks {
        let start = i64::try_from(b).expect("block") * crate::seal::BLOCK_4H_US;
        copy.ticks(start, 1, &Ok(blob.as_slice()));
        if chunks {
            for input in 0..COPY_INPUTS {
                copy.chunk(b, input, &Ok(blob.as_slice()));
            }
        }
    }
    copy
}

/// Item 543 (BC-3496): the copy of the rows a read computes from is dropped once it would exceed the kept days' bound,
/// here at the ninth ticks row of 1 MiB.
#[test]
fn a_rows_copy_above_the_kept_bound_is_dropped() {
    let copy = copy_of(9, 1 << 20, false);
    assert!(copy.into_rows().is_none());
}

/// BC-3497: the copy counts the chunk slots of each block with its blobs, as the kept days do. 200 000 blocks of a
/// 40-byte ticks row hold 8 000 000 bytes of blobs, under the bound, and with their 14 slots each several times the
/// bound: the copy is dropped.
#[test]
fn a_rows_copy_of_many_small_blocks_counts_their_slots() {
    let copy = copy_of(200_000, 40, false);
    assert!(copy.into_rows().is_none());
}

/// BC-3497: what the copy counts is what the kept days count for the same rows (`sealed_label_days::Entry`).
#[test]
fn a_rows_copy_counts_its_rows_as_the_kept_days_do() {
    let copy = copy_of(7, 1000, true);
    let counted = copy.bytes;
    let rows = copy.into_rows().expect("under the bound");
    let kept = rows.capacity() * std::mem::size_of::<BlockRows>()
        + rows.iter().map(BlockRows::heap_bytes).sum::<usize>();
    assert_eq!(counted, kept);
}

/// Security review queries-3: requests over months to come, which any reader can send, leave no entry in the shared
/// state, and today's entry stays. Each day without a sealed row was kept, about 1.6 kB; they are newer than today,
/// so once they filled the bound today's entry left and none was kept again.
#[test]
fn days_without_a_sealed_row_are_not_kept() {
    use std::sync::Arc;
    let dir = TestDir::new("label-rollup-empty-days");
    let db = dir.join("perfy.db");
    let (mut w, _) = fixture(dir.path(), staged_on_demand());
    no_flush(&w);
    let series = label_series(&mut w);
    let mut t = BASE;
    while t < BASE + 5 * HOUR {
        w.accept(&label_frame(&series, t)).expect("frame");
        t += 10 * SECOND;
    }
    w.stage().expect("stage");
    // The open block holds a label tick, which keeps the state out of the read of a day after it: sealed away.
    w.seal_due(ts(BASE + DAY)).expect("seal");
    let shared = Arc::new(SharedOpenBlock::new());
    let read = |from: i64, to: i64| {
        StoreView::open_shared(&db, &shared)
            .expect("view")
            .label_rollups(Level::L1, ts(from), ts(to))
            .expect("rollups");
        shared.sealed_label_day_stats().entries
    };
    assert_eq!(
        (
            read(BASE, BASE + DAY),
            read(BASE + 100 * DAY, BASE + 131 * DAY),
            read(BASE, BASE + DAY)
        ),
        (1, 1, 1)
    );
}
