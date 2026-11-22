//! Label rollups: L1 and L2 agree, the blob round-trips and survives arbitrary bytes, the daily job stores
//! what the on-the-fly computation gives, and raw retention waits for the label rollups.

use super::*;
use crate::testutil::{BASE, DAY, SECOND, desc, fixture, frame, ts};
use crate::writer::{StagePolicy, Writer};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::SeriesId;
use perfy_testkit::{Rng, TestDir, check};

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
            *first = if rng.chance(0.5) { VERSION } else { VERSION_1 };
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
