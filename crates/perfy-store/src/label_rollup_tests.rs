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
        tags: rng.next_u64() & 0x7fff_ffff,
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

fn resources(n: usize) -> Vec<(String, String)> {
    (0..n)
        .map(|i| ("disk".to_owned(), format!("disk/m/{i}")))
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
            for m in &minutes {
                for (c, n) in &m.combos {
                    *combos.entry(*c).or_default() += n;
                }
            }
            if seconds != b.seconds
                || conf != b.confidence_sum
                || combos.into_iter().collect::<Vec<_>>() != b.combos
            {
                return Err(format!("hour {} differs from its minutes", b.index));
            }
            if b.combos.iter().map(|(_, n)| n).sum::<u32>() != b.seconds
                || b.on.iter().any(|(_, n)| *n > b.seconds)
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

#[test]
fn arbitrary_bytes_never_panic_the_decoder() {
    check("label-rollup-decode", 100_000, |rng, _| {
        let len = rng.below(128) as usize;
        let mut data = rng.bytes(len);
        if let Some(first) = data.first_mut() {
            *first = VERSION;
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
