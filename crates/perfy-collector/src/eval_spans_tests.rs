//! Item 616 (EVAL-SPANS-BOUND, BC-3770, BC-3771): the spans an Advice evaluation's readers hold across their reads
//! (`advice_reads::NotReadSeries`) are bounded whatever the store holds: at most `MAX_HELD_SPANS` extents per holder,
//! plus one per series left out whole. The bound is checked by counts (extents held), never by timings.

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
/// bound) would give 30,720.
#[test]
fn the_spans_an_evaluation_reader_holds_across_its_reads_stop_at_their_bound() {
    let dir = TestDir::new("eval-spans-616-soc");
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
    let read = crate::advice_cmd::soc_voltage(&view, &entries, now).expect("read");
    let entry = read.not_read.entries();
    assert_eq!(
        (
            read.not_read.extents(),
            entry.len(),
            entry.first().is_some_and(|n| n.cause.starts_with(&format!(
                "cpu.voltage.soc: more than {MAX_HELD_SPANS} stretches"
            )) && n.seconds >= 6_000 * 5),
        ),
        (1, 1, true),
        "{entry:?}"
    );
}

/// A holder full of one series' extents leaves the next series out whole: one extent from the start of its first span
/// to the end of its last, named by the bound, while the first series keeps its extents and an extent it already holds
/// adds nothing.
#[test]
fn a_series_past_the_bound_is_held_as_one_extent_over_its_spans() {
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
    let available = entries.get(1).map(|n| (n.seconds, n.cause.clone()));
    assert_eq!(
        (held.extents(), available),
        (
            MAX_HELD_SPANS + 1,
            Some((
                1_000_005,
                format!(
                    "mem.available: more than {MAX_HELD_SPANS} stretches of the stored data read do not decode or \
                     were moved to quarantine"
                )
            ))
        )
    );
}

/// Absorbing holders keeps the bound: the series of many holders, each under the bound, are held within it, and a
/// series over it is held whole.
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
    assert_eq!(all.extents(), 1);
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
