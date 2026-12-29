//! Item 616 (EVAL-SPANS-BOUND, BC-3770, BC-3771): the spans an Advice evaluation's readers hold across their reads
//! (`advice_reads::NotReadSeries`) are bounded whatever the store holds: at most `MAX_HELD_SPANS` extents per holder,
//! or one per series with more series, and past the bound a holder still counts the seconds of its spans. The bound is
//! checked by counts (extents held), never by timings.

use crate::advice_reads::{MAX_HELD_SPANS, NotReadSeries, UnreadSpan};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::EntityKey;
use perfy_model::metrics;
use perfy_model::time::Timestamp;
use perfy_store::db::{Access, open};
use perfy_store::view::StoreView;
use perfy_store::writer::{StagePolicy, Writer};
use perfy_testkit::TestDir;

const G: GroupId = GroupId(1);
/// 2026-10-03 00:00 UTC (s).
const T0: i64 = 1_790_985_600;
const DAY: i64 = 86_400;
const US: i64 = 1_000_000;

fn ts(s: i64) -> Timestamp {
    Timestamp::from_micros(s * US)
}

/// A span over `[from, to)` s with `cause`.
fn span(from: i64, to: i64, cause: &str) -> UnreadSpan {
    UnreadSpan {
        from: from * US,
        to: to * US,
        cause: cause.into(),
        quarantined: false,
        block: (from * US, to * US),
        past_bound: false,
    }
}

/// `n` spans of 5 s, 10 s apart from `start` s.
fn spans(start: i64, n: i64, cause: &str) -> Vec<UnreadSpan> {
    (0..n)
        .map(|k| span(start + 10 * k, start + 10 * k + 5, cause))
        .collect()
}

/// A crafted store whose SoC voltage series (`cpu.voltage.soc` of the `rmsdk` source, read one UTC day at a time over
/// 31 UTC days by `advice_cmd::soc_voltage`) has 200 moved ticks rows of its group in each of the 30 days after the
/// first, each over 5 s: each of those days' reads gives 200 spans, 6,000 in all, more than `MAX_HELD_SPANS`. Before
/// item 616 its holder kept all 6,000 (measured), each twice with its own cause; 1,024 such rows a day (each read's
/// bound) would give 30,720. The SoC voltage read of that store.
fn soc_read_of_6000_spans(dir: &TestDir) -> crate::advice_cmd::SocRead {
    let db = dir.join("perfy.db");
    let mut w = Writer::new(
        open(&db, Access::ReadWrite).expect("open"),
        StagePolicy::default(),
    );
    crate::analytics::tests::no_flush(&w);
    w.register_group(G, "1s", US).expect("group");
    let d = metrics::desc("cpu.voltage.soc", EntityKey::cpu_package(0), "rmsdk").expect("series");
    let id = w.register_series(&d, G, ts(T0)).expect("register");
    for t in [T0, T0 + 31 * DAY] {
        w.accept(&GroupFrame {
            group: G,
            tick: ts(t),
            samples: vec![(
                id,
                Sample {
                    value: Some(1.0),
                    flags: SampleFlags::NONE,
                },
            )],
        })
        .expect("accept");
    }
    w.stage().expect("stage");
    drop(w);
    let conn = open(&db, Access::ReadWrite).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for day in 1..31 {
        for k in 0..200 {
            let start = T0 + day * DAY + 400 * k;
            conn.execute(
                "INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
                 VALUES (?1, 'raw_ticks', 0, 'bad checksum', x'', ?2, NULL, ?3)",
                (start * US, i64::from(G.0), (start + 5) * US),
            )
            .expect("insert");
        }
    }
    conn.execute_batch("COMMIT").expect("commit");
    drop(conn);
    let view = StoreView::open(&db).expect("view");
    let entries = view.series().expect("catalogue");
    let now = ts(T0 + 30 * DAY + 23 * 3_600);
    crate::advice_cmd::soc_voltage(&view, &entries, now).expect("read")
}

/// The store above: its 6,000 spans are held within the bound.
#[test]
fn the_spans_an_evaluation_reader_holds_across_its_reads_stop_at_their_bound() {
    let dir = TestDir::new("eval-spans-616-soc");
    let read = soc_read_of_6000_spans(&dir);
    assert!(
        read.not_read.extents() <= MAX_HELD_SPANS,
        "{}",
        read.not_read.extents()
    );
}

/// Review 616-correctness-1: past the bound, the SoC voltage's 6,000 spans of 5 s of the store above still count
/// their own 30,000 s, not the about 2,585,000 s from the first span's start to the last span's end that the series
/// left out whole counted (D2's note then said that the readings of about 30 days could not be read, and those
/// seconds are read and folded into the peak), and keep the cause of the first span.
#[test]
fn past_the_bound_an_evaluation_reader_counts_the_seconds_of_its_spans() {
    let dir = TestDir::new("eval-spans-616-soc-seconds");
    let read = soc_read_of_6000_spans(&dir);
    let entry = read.not_read.entries();
    assert_eq!(
        entry
            .iter()
            .map(|n| (
                n.seconds,
                n.cause.contains("cpu.voltage.soc") && !n.cause.contains("more than")
            ))
            .collect::<Vec<_>>(),
        vec![(30_000, true)],
        "{entry:?}"
    );
}

/// Review 616-correctness-2: a holder full of one series' extents makes room in that series, not in the next one: a
/// series with two spans keeps their 10 s and its own cause, and the series that filled the holder keeps its seconds
/// and its cause, within the bound.
#[test]
fn a_full_holder_makes_room_in_the_series_that_filled_it() {
    let mut held = NotReadSeries::default();
    let first = spans(
        0,
        i64::try_from(MAX_HELD_SPANS).expect("bound"),
        "mem.commit: the block",
    );
    held.add("mem.commit", "mem", &first);
    held.add("mem.commit", "mem", &first[..1]);
    held.add(
        "mem.available",
        "mem",
        &[span(1_000_000, 1_000_005, "mem.available: the block")],
    );
    held.add(
        "mem.available",
        "mem",
        &[span(2_000_000, 2_000_005, "mem.available: another block")],
    );
    let entries = held.entries();
    assert_eq!(
        (
            held.extents() <= MAX_HELD_SPANS,
            entries
                .iter()
                .map(|n| (n.seconds, n.cause.as_str()))
                .collect::<Vec<_>>()
        ),
        (
            true,
            vec![
                (5 * 4_096, "mem.commit: the block"),
                (10, "mem.available: the block")
            ]
        )
    );
}

/// Review 616-tests-2: past the bound the Inputs line's seconds of a holder are those of its spans (every series'
/// union), and a window that meets a span still meets the holder: halving never loses a span.
#[test]
fn past_the_bound_a_holder_keeps_the_seconds_and_the_windows_of_its_spans() {
    let mut held = NotReadSeries::default();
    let added = spans(0, 3 * 4_096, "mem.commit: the block");
    held.add("mem.commit", "mem", &added);
    held.add(
        "mem.available",
        "mem",
        &[span(1_000_000, 1_000_005, "mem.available: the block")],
    );
    assert_eq!(
        (
            held.seconds().seconds,
            added
                .iter()
                .all(|s| held.meets(s.from, s.from.saturating_add(1)))
        ),
        (5 * 3 * 4_096 + 5, true)
    );
}

/// A holder of more series than the bound keeps one extent per series at most, plus the one being added.
#[test]
fn a_holder_of_more_series_than_its_bound_keeps_about_one_extent_each() {
    let mut held = NotReadSeries::default();
    let series = MAX_HELD_SPANS + 4;
    for k in 0..series {
        let start = i64::try_from(k).expect("k") * 100;
        held.add(&format!("m{k}"), "", &spans(start, 2, "the block"));
    }
    assert!(held.extents() <= series + 1, "{}", held.extents());
}

/// Absorbing holders keeps the bound and the seconds: the series of many holders, each under the bound, are held
/// within it, with the seconds of their spans.
#[test]
fn absorbed_holders_stay_within_the_bound() {
    let mut all = NotReadSeries::default();
    for drive in 0..8 {
        let mut own = NotReadSeries::default();
        own.add(
            "disk.write.bytes",
            "SSD",
            &spans(drive * 100_000, 1_000, "disk.write.bytes: the block"),
        );
        all.absorb(&own);
    }
    assert_eq!(
        (all.extents() <= MAX_HELD_SPANS, all.seconds().seconds),
        (true, 8 * 1_000 * 5)
    );
}

/// Item 644 (BC-3770, finding spans-2): two identical holders past the bound absorbed into one (two drives of one
/// model in `advice_drive`) give their series the seconds of its spans, in its entry and on the Inputs line; before,
/// the second holder's merged gaps were subtracted again: 16,760 s for 27,000 s of spans (measured), and 0 s, a read
/// error, from the fourth such holder on (the next test).
#[test]
fn absorbing_two_identical_holders_past_the_bound_keeps_the_seconds_of_their_spans() {
    let mut own = NotReadSeries::default();
    own.add(
        "disk.write.bytes",
        "SSD",
        &spans(0, 5_400, "disk.write.bytes: the block"),
    );
    let mut all = NotReadSeries::default();
    all.absorb(&own);
    all.absorb(&own);
    assert_eq!(
        (
            all.entries().iter().map(|n| n.seconds).collect::<Vec<_>>(),
            all.seconds().seconds,
        ),
        (vec![5_400 * 5], 5_400 * 5)
    );
}

/// Review 644-tests-1: four identical holders past the bound absorbed into one keep the 27,000 s of their spans and read
/// as no read error; before, each absorb after the first subtracted the holder's 10,240 merged seconds again (measured:
/// 16,760 s, then 6,520 s, then 0 s, which `is_read_error` takes as a failed read, so D11 and D17 worded an unknown as
/// one).
#[test]
fn absorbing_four_identical_holders_past_the_bound_reads_as_no_read_error() {
    let mut own = NotReadSeries::default();
    own.add(
        "disk.write.bytes",
        "SSD",
        &spans(0, 5_400, "disk.write.bytes: the block"),
    );
    let mut all = NotReadSeries::default();
    for _ in 0..4 {
        all.absorb(&own);
    }
    assert_eq!(
        all.entries()
            .iter()
            .map(|n| (n.seconds, n.is_read_error()))
            .collect::<Vec<_>>(),
        vec![(5_400 * 5, false)]
    );
}

/// Item 644: a holder absorbed whose spans lie in the gaps another holder merged keeps at least its own seconds.
#[test]
fn a_holder_absorbed_into_the_merged_gaps_of_another_keeps_its_seconds() {
    // Spans of 5 s, 10 s apart: past the bound, the halving merges the 5 s gaps between them.
    let mut first = NotReadSeries::default();
    first.add(
        "disk.write.bytes",
        "SSD",
        &spans(0, 5_400, "disk.write.bytes: the block"),
    );
    // Spans of 1 s inside those gaps, as many.
    let mut second = NotReadSeries::default();
    let inside: Vec<UnreadSpan> = (0..5_400)
        .map(|k| span(10 * k + 6, 10 * k + 7, "disk.write.bytes: another block"))
        .collect();
    second.add("disk.write.bytes", "SSD", &inside);
    let mut all = NotReadSeries::default();
    all.absorb(&first);
    all.absorb(&second);
    let seconds = all.entries().first().map_or(0, |n| n.seconds);
    assert!(seconds >= 5_400 * 5, "{seconds}");
}

/// Item 644: a series that holds only an empty extent counts 1 s, never the 0 s of a read error.
#[test]
fn a_series_that_holds_an_empty_extent_counts_one_second() {
    let mut held = NotReadSeries::default();
    held.add(
        "mem.commit",
        "mem",
        &[span(100, 100, "mem.commit: the block")],
    );
    assert_eq!(
        (
            held.entries()
                .iter()
                .map(|n| (n.seconds, n.is_read_error()))
                .collect::<Vec<_>>(),
            held.seconds().seconds,
        ),
        (vec![(1, false)], 1)
    );
}

/// Under the bound a holder keeps each extent once and the cause of each series' first span, as before item 616.
#[test]
fn under_the_bound_a_holder_keeps_each_extent_once_and_the_first_cause() {
    let mut held = NotReadSeries::default();
    held.add(
        "mem.commit",
        "mem",
        &spans(0, 3, "mem.commit: the first block"),
    );
    held.add(
        "mem.commit",
        "mem",
        &spans(0, 3, "mem.commit: the same blocks read again"),
    );
    held.add(
        "mem.commit",
        "mem",
        &spans(100, 1, "mem.commit: a later block"),
    );
    let entries = held.entries();
    assert_eq!(
        (
            held.extents(),
            entries
                .iter()
                .map(|n| (n.seconds, n.cause.as_str()))
                .collect::<Vec<_>>(),
            held.meets(4 * US, 6 * US),
            held.meets(6 * US, 10 * US),
        ),
        (4, vec![(20, "mem.commit: the first block")], true, false)
    );
}
