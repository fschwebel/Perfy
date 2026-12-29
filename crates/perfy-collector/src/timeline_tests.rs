//! `query timeline` and `query explain` on a database written by the online path: an idle minute, two minutes
//! of an all-core compile, an idle minute (goldens in `tests/golden/`).

use super::*;
use crate::analytics::tests::{Harness, T0, at_power_limit, second};
use perfy_analyze::signals::MsrSignals;
use perfy_analyze::synth;
use perfy_model::frame::SampleFlags;
use std::path::Path;

const SECONDS: i64 = 240;

/// The scenario: idle 0-59 s, compile 60-179 s, idle 180-239 s.
fn scenario(name: &str) -> Harness {
    let mut h = Harness::new(name, true);
    for t in 0..SECONDS {
        let busy_from = if t < 180 { 60 } else { i64::MAX };
        h.feed(&second(t, busy_from));
    }
    h.stop();
    h
}

fn golden(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

fn at(s: i64) -> Timestamp {
    Timestamp::from_secs(T0 + s)
}

// The missing-source lines of the sources whose series the harness stores without any sample, valid or flagged (the
// synthetic seconds give them no value, and `Harness::feed` writes such a sample without a flag), so that they have no
// series at the explained second (item 567, BC-3470: a source has series there only with a sample over the 300 s up to
// it). The providers write a value or a flag every second instead, which these lines do not stand for: the agent's
// session series SOURCE_ERROR without an agent in the session (`agent_source`), the Ryzen Master SDK's SOURCE_ERROR
// while the broker runs without it, and AMD's GPU library a value while ADLX reads (the agent declares none of its
// series otherwise, `Harness::without`); tests that need those mute the source (`Harness::mute`).

/// The agent, whose session series hold no sample.
const NO_AGENT: &str = "missing source: Perfy agent (no Perfy agent was running in the session shown on the \
                        computer's own screen; About, Sources says its current state)";
/// The Ryzen Master SDK, with no sample of any of the broker's sources (the SDK's and PawnIO's series) either.
const NO_SDK: &str = "missing source: Ryzen Master SDK (Perfy's hardware sensors service was not installed, or Perfy \
                      was not connected to it; Components says its current state)";
/// AMD's GPU library, whose series hold no sample, named for the agent of [`NO_AGENT`].
const NO_ADLX: &str = "missing source: AMD GPU (ADLX) (no Perfy agent was running in the session shown on the \
                       computer's own screen; About, Sources says its current state)";
/// AMD's GPU library without a sample over the 300 s up to the second while the agent reads (567-tests-1: the line
/// names those 300 s, not the recomputed range, which reaches 80 s past the second).
const ADLX_NOT_STORED: &str = "missing source: AMD GPU (ADLX) (no reading of it is stored for the last 300 s; About, \
                               Sources says its current state)";

/// The missing-source lines of an Explain trace.
fn missing_in(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| l.starts_with("missing source"))
        .collect()
}

/// Item 597: a fresh store holding `n` episodes and `n` BUILD sessions of 30 s, one of each every 60 s from `T0`,
/// written in one transaction.
pub(crate) fn many_label_rows(name: &str, n: usize) -> perfy_testkit::TestDir {
    use perfy_store::labels::{EpisodeRow, SessionRow, insert_episode, insert_session};
    let dir = perfy_testkit::TestDir::new(name);
    let conn = perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
        .expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    for k in 0..n {
        let start = at(i64::try_from(k).expect("fits") * 60);
        let end = Timestamp::from_micros(start.micros() + 30_000_000);
        let build = Workload::Build.code();
        insert_episode(
            &conn,
            &EpisodeRow {
                resource: 0x10,
                entity: "cpu/pkg0".to_owned(),
                start,
                end,
                sustained: false,
                tags: 0,
                confidence: 0.75,
                workload: Some(build),
                version: 1,
                top: vec![("cl.exe".to_owned(), 0.5)],
            },
        )
        .expect("episode");
        insert_session(
            &conn,
            &SessionRow {
                workload: build,
                start,
                end,
                seconds: 30,
                version: 1,
                states: vec![(2, 30)],
                limiters: vec![(0x10, "cpu/pkg0".to_owned(), 30)],
                peaks: Vec::new(),
                means: Vec::new(),
                top: vec![("cl.exe".to_owned(), 0.5)],
                fps_p50: None,
                fps_p1: None,
                game: None,
                fps_capped: None,
            },
        )
        .expect("session");
    }
    conn.execute_batch("COMMIT").expect("commit");
    dir
}

/// Item 597 (BC-911): over `labels::MAX_ROWS` episodes and sessions in the range, `query timeline` says how many
/// older ones the store did not read.
#[test]
fn the_timeline_text_names_the_rows_past_the_stores_read_cap() {
    let n = perfy_store::labels::MAX_ROWS + 1;
    let dir = many_label_rows("timeline-text-row-cap", n);
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let minutes = u64::try_from(n).expect("fits") + 1;
    let end = at(i64::try_from(minutes).expect("fits") * 60);
    let text = render_timeline(&view, minutes, end, None).expect("timeline");
    let notes: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("older one(s) were not"))
        .collect();
    assert_eq!(
        notes,
        [
            "note: the range holds more than 10000 episodes: the newest were read, 1 older one(s) were not",
            "note: the range holds more than 10000 sessions: the newest were read, 1 older one(s) were not",
        ]
    );
}

/// Item 623 (A-08): the limiters of a session follow the window's rounding rule: 62.5 and 37.25 % of its seconds and
/// 2 s of 800 read 63, 37 and "under 1 %", and one without a second is not named; so do its top images, those the
/// window receives: the fourth and fifth are part of the rest and take no point from them (review).
#[test]
fn the_timeline_text_gives_a_sessions_limiters_by_the_one_rounding_rule() {
    use perfy_store::labels::{SessionRow, insert_session};
    let dir = perfy_testkit::TestDir::new("timeline-text-shares");
    let conn = perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
        .expect("open");
    let limiter = |kind: ResourceKind, entity: &str, s: u32| (kind as u8, entity.to_owned(), s);
    let row = SessionRow {
        workload: Workload::Build.code(),
        start: at(0),
        end: at(800),
        seconds: 800,
        version: 1,
        states: vec![(2, 800)],
        limiters: vec![
            limiter(ResourceKind::Commit, "mem", 0),
            limiter(ResourceKind::Mem, "mem", 2),
            limiter(ResourceKind::Cpu1T, "cpu/pkg0", 298),
            limiter(ResourceKind::CpuAll, "cpu/pkg0", 500),
        ],
        peaks: Vec::new(),
        means: Vec::new(),
        top: [
            ("cl.exe", 0.404),
            ("link.exe", 0.203),
            ("rustc.exe", 0.002),
            ("a.exe", 0.0045),
            ("b.exe", 0.0045),
        ]
        .map(|(image, share)| (image.to_owned(), share))
        .to_vec(),
        fps_p50: None,
        fps_p1: None,
        game: None,
        fps_capped: None,
    };
    insert_session(&conn, &row).expect("session");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let text = render_timeline(&view, 20, at(1200), None).expect("timeline");
    assert!(
        text.contains(
            " 800  CPU_ALL 63 %, CPU_1T 37 %, MEM under 1 %  cl.exe 41 %, link.exe 20 %, rustc.exe under 1 % "
        ),
        "{text}"
    );
}

/// Item 597: a store of [`many_label_rows`] whose newest session's summary is not a summary (only a damaged or
/// crafted file holds one).
pub(crate) fn one_session_not_decoding(name: &str) -> perfy_testkit::TestDir {
    let dir = many_label_rows(name, 2);
    let conn = perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
        .expect("open");
    conn.execute(
        "UPDATE workload_session SET summary = x'ff' WHERE id = (SELECT max(id) FROM workload_session)",
        [],
    )
    .expect("damage");
    dir
}

/// Review 597-tests-4: a store of [`one_session_not_decoding`] whose newest episode's top images are not a list
/// either.
pub(crate) fn one_session_and_episode_not_decoding(name: &str) -> perfy_testkit::TestDir {
    let dir = one_session_not_decoding(name);
    let conn = perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
        .expect("open");
    conn.execute(
        "UPDATE episode SET top = x'ff' WHERE id = (SELECT max(id) FROM episode)",
        [],
    )
    .expect("damage");
    dir
}

/// Item 597 (BC-911): a session row that does not decode is named, as an episode row is.
#[test]
fn the_timeline_text_names_a_session_row_that_does_not_decode() {
    let dir = one_session_not_decoding("timeline-text-session-corrupt");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let text = render_timeline(&view, 3, at(180), None).expect("timeline");
    assert!(
        text.lines()
            .any(|l| l == "note: 1 session row(s) could not be read"),
        "{text}"
    );
}

#[test]
fn the_timeline_prints_runs_of_seconds_episodes_and_sessions() {
    let h = scenario("timeline-seconds");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_timeline(&view, 4, at(SECONDS), None).expect("timeline");
    perfy_testkit::golden::assert_text(&golden("timeline-seconds.txt"), &text);
    assert!(text.contains("LIMITED") && text.contains("BUILD"), "{text}");
}

#[test]
fn the_timeline_per_minute_reads_the_label_rollups() {
    let h = scenario("timeline-minutes");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_timeline(&view, 4, at(SECONDS), Some(Per::Minute)).expect("timeline");
    perfy_testkit::golden::assert_text(&golden("timeline-minutes.txt"), &text);
}

#[test]
fn explain_recomputes_the_stored_label_of_a_second() {
    let h = scenario("timeline-explain");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    perfy_testkit::golden::assert_text(&golden("explain-compile.txt"), &text);
    assert!(
        text.contains("stored record: Limited, dominant CPU (all cores), workload Compiling"),
        "{text}"
    );
    // Worded for a user (glossary names, no classifier codes or Debug forms).
    for code in [
        "LIMITED",
        "CPU_ALL",
        "CPU_1T",
        "DOMINANT_MAX",
        "BUILD:",
        "DISK[",
        "NET[",
        "GPU[",
        "Some(",
    ] {
        assert!(!text.contains(code), "{code} in {text}");
    }
    assert!(
        !text.contains("differs"),
        "the recompute covers the whole run: {text}"
    );
}

/// A 900 s all-core run whose clock falls from 5400 to 4800 MHz after its first 15 s (the review's D1 case).
fn long_run(name: &str) -> Harness {
    let mut h = Harness::new(name, true);
    for t in 0..900 {
        let mut s = second(t, 0);
        s.cpu.freq_mhz = Some(if t < 15 { 5400.0 } else { 4800.0 });
        h.feed(&s);
    }
    h.stop();
    h
}

/// N3C-F01 (BC-1500, the review's D1 case): 700 s into the run, the online classifier set `clock_deficit` against
/// the run's first 10 s, which lie before the 300 s Explain recomputes. The reference stored with the labels gives
/// the explanation the same tag, its line says where the reference came from, and no difference is noted.
#[test]
fn explain_takes_the_stored_reference_of_a_run_that_began_before_its_range() {
    let h = long_run("timeline-explain-reference");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let stored = stored(&view, at(700), at(701)).expect("stored").labels;
    assert!(
        stored
            .first()
            .is_some_and(|l| l.tags.contains(perfy_analyze::label::Tag::ClockDeficit)
                && l.reference_mhz == Some(5400.0)),
        "{stored:?}"
    );
    let text = render_explain(&view, at(700), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    assert!(
        text.contains(
            "clock_deficit: 4800 MHz < 0.9 x 5400 MHz, the median of this all-core run's first 10 s, stored with \
             the labels (the run was under way when the recomputed range began) [P]"
        ),
        "{text}"
    );
    assert!(!text.contains("differs"), "{text}");
}

/// N3K-F01 (BC-1500): the recompute tells a label stored without a reference (`Some(None)`, from the first tick of
/// the series on) from a second the series says nothing about (`None`, before it), and gives the stored value else.
#[test]
fn the_recompute_reads_a_missing_reference_apart_from_a_missing_series() {
    // 40 s of an all-core run at 5400 MHz, then 20 s idle.
    let mut h = Harness::new("timeline-reference-states", true);
    for t in 0..60 {
        let mut s = second(t, if t < 40 { 0 } else { i64::MAX });
        s.cpu.freq_mhz = Some(5400.0);
        h.feed(&s);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let data = recompute::read(&view, at(0), at(60)).expect("read");
    let stored: Vec<Option<Option<f64>>> = data
        .inputs
        .iter()
        .map(|i| i.cpu.stored_reference_mhz)
        .collect();
    let first = stored
        .iter()
        .position(|s| s.is_some())
        .expect("the series exists");
    assert!(
        stored.iter().take(first).all(|s| s.is_none()),
        "before the series: no statement"
    );
    assert!(
        stored.iter().skip(first).all(|s| s.is_some()),
        "from the series on: a value or an explicit none"
    );
    assert!(
        stored.iter().any(|s| matches!(s, Some(Some(_)))),
        "the compile has a stored reference: {stored:?}"
    );
    assert!(
        stored.iter().skip(first).any(|s| *s == Some(None)),
        "idle seconds have an explicit none: {stored:?}"
    );
}

/// N3C-F01: the "differs" note compares the tags too and prints the stored ones: the same explanation without the
/// stored reference (labels written before the series existed) misses `clock_deficit`.
#[test]
fn a_tag_difference_is_noted_with_the_stored_tags() {
    let h = long_run("timeline-explain-tags");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let mut data = recompute::read(&view, at(400), at(701)).expect("read");
    for i in &mut data.inputs {
        i.cpu.stored_reference_mhz = None;
    }
    let explanation = data.explain(at(700)).expect("explanation");
    assert!(
        !explanation
            .label
            .tags
            .contains(perfy_analyze::label::Tag::ClockDeficit),
        "the reference is the recomputed range's first 10 s"
    );
    let line = stored_record_line(&view, &explanation, at(700), &BTreeMap::new(), false)
        .expect("stored line");
    assert!(
        line.contains(", tags ")
            && line.contains("clock_deficit")
            && line.contains("(differs: the stored record had more history"),
        "{line}"
    );
}

/// H4-04 (BC-1053): a stored label of an older classifier version that differs from the explanation is put down
/// to the rule change, not to the warm-up history; the history cause stays for a label of this version or of no
/// stated version.
#[test]
fn a_difference_names_an_older_classifier_version_instead_of_history() {
    let current = perfy_analyze::record::CLASSIFIER_VERSION;
    let older = difference_cause(Some(current - 1), &[], false);
    assert!(
        older.contains(&format!(
            "labelled by an older version of Perfy's classifier (version {})",
            current - 1
        )) && older.contains(&format!("the current rules (version {current})"))
            && !older.contains("history"),
        "{older}"
    );
    let newer = difference_cause(Some(current + 1), &[], false);
    assert!(newer.contains("a newer version"), "{newer}");
    for same in [Some(current), None] {
        assert!(
            difference_cause(same, &[], false).contains("the stored record had more history"),
            "{same:?}"
        );
    }
    assert!(!older.contains("  "), "one sentence: {older}");
    let missing = difference_cause(Some(current), &[Tag::Power, Tag::VramBw], false);
    assert!(
        missing.contains("lacks power, vram_bw, from the GPU readings of Perfy's agent")
            && !missing.contains("history"),
        "{missing}"
    );
    assert_eq!(
        missing_agent_tags(
            Tags::from_bits(1 << (Tag::Stutter as u8)),
            Tags::from_bits((1 << (Tag::Power as u8)) | (1 << (Tag::Stutter as u8)))
        ),
        [Tag::Power]
    );
}

/// Regression (LE-02, BC-2681): a game stored while the agent's GPU series were not bound (the store kept their
/// values, the online classifier could not read them, as on 0.1.448): the explanation finds the GPU `power` tag
/// that the stored record lacks, and the note names the missing readings instead of more history.
#[test]
fn a_missing_agent_tag_is_put_down_to_the_missing_readings() {
    let mut h = Harness::late("timeline-explain-agent", &["adlx", "adl"]);
    h.store_late_unbound();
    for t in 0..120 {
        h.feed(&at_power_limit(t));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_explain(&view, at(100), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    assert!(
        text.contains(
            "(differs: the stored record lacks power, from the GPU readings of Perfy's agent"
        ) && !text.contains("more history"),
        "{text}"
    );
}

/// L3 (BC-977, item 513): F10d across 04:00 with the analysed group's stored process block of 00:00 undecodable. A
/// second of that block was not read: Explain says so and names the block, instead of explaining a second without
/// process rows (before the fix) or saying that no data is stored. The explanation of a second after the block names
/// the seconds of its warm-up that were not read and is recomputed from the others.
#[test]
fn explain_names_the_seconds_of_an_undecodable_process_block_as_not_read() {
    use crate::relabel::tests::{corrupt_proc_block, f10d_live};
    let dir = perfy_testkit::TestDir::new("timeline-explain-undecodable");
    let db = f10d_live(&dir, false);
    corrupt_proc_block(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let view = StoreView::open(&db).expect("view");
    let cfg = perfy_analyze::ClassifierConfig::default();
    let inside = render_explain(&view, at(4 * 3600 - 100), &cfg).map_err(|e| {
        e.starts_with(
            "process rows not read at 2026-10-04T03:58:20Z: the process block of 2026-10-04T00:00:00Z does not \
             decode (",
        )
    });
    let after = render_explain(&view, at(4 * 3600 + 10), &cfg).expect("explained");
    let head: Vec<&str> = after.lines().take(2).collect();
    assert_eq!(
        (
            inside.map(|_| "an explanation"),
            head.first().copied(),
            head.get(1).map(|l| l.starts_with(
                "not read: 290 s from 2026-10-04T03:55:10Z to 2026-10-04T03:59:59Z, which the recompute skips as a \
                 gap: the process block of 2026-10-04T00:00:00Z does not decode ("
            )),
        ),
        (
            Err(true),
            Some(
                "explain 2026-10-04T04:00:10Z (recomputed from the stored data since 2026-10-04T03:55:10Z; 10 s of \
                 warm-up)"
            ),
            Some(true),
        ),
        "{after}"
    );
}

/// Item 513 (513-robustness-1, BC-3401): the next daily job moves the undecodable 00:00 process block to quarantine
/// (its process step reads the completed day). Its seconds are still not read: Explain names the block as moved to
/// quarantine, instead of explaining a second without process rows (before the fix).
#[test]
fn explain_names_the_seconds_of_a_quarantined_process_block_as_not_read() {
    use crate::relabel::tests::{corrupt_proc_block, f10d_live, writer};
    let dir = perfy_testkit::TestDir::new("timeline-explain-quarantined");
    let db = f10d_live(&dir, false);
    corrupt_proc_block(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let report = writer(&db)
        .run_daily(at(86_400 + 3600), &perfy_store::jobs::JobPolicy::default())
        .expect("daily");
    assert_eq!(report.corrupt.len(), 1, "{:?}", report.corrupt);
    let view = StoreView::open(&db).expect("view");
    let e = render_explain(
        &view,
        at(4 * 3600 - 100),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .map(|_| "an explanation");
    assert!(
        e.as_ref().is_err_and(|e| e.starts_with(
            "process rows not read at 2026-10-04T03:58:20Z: the process block of 2026-10-04T00:00:00Z does not \
             decode and was moved to quarantine ("
        )),
        "{e:?}"
    );
}

/// 513-correctness-2: a second between two seconds of a block that was not read, which the store does not hold (a
/// service restart), has no stored data, as in a readable block; a stored second of the block was not read.
#[test]
fn a_gap_inside_a_block_that_was_not_read_has_no_stored_data() {
    use crate::relabel::tests::{corrupt_proc_block, f10d_gap_live, f10d_with_gap};
    let (_, resumed) = f10d_with_gap();
    let dir = perfy_testkit::TestDir::new("timeline-explain-gap-unread");
    let db = f10d_gap_live(&dir);
    corrupt_proc_block(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let view = StoreView::open(&db).expect("view");
    let cfg = perfy_analyze::ClassifierConfig::default();
    let answer = |t: Timestamp| match render_explain(&view, t, &cfg) {
        Ok(_) => "an explanation".to_owned(),
        Err(e) => e.split(" at ").next().unwrap_or_default().to_owned(),
    };
    let in_gap = Timestamp::from_micros(resumed.micros() - 10 * 1_000_000);
    let stored = Timestamp::from_micros(resumed.micros() - 30 * 1_000_000);
    assert_eq!(
        (answer(in_gap), answer(stored)),
        (
            "no stored data".to_owned(),
            "process rows not read".to_owned()
        )
    );
}

/// The store of 900 s of an all-core run whose clock drops from 5400 to 4800 MHz at 450 s, every block sealed, with
/// the 00:00 block's `label.clock.reference` chunk spoiled, and then moved to quarantine when `moved`; Explain of 700 s.
fn explain_reference_unread(name: &str, moved: bool) -> String {
    use crate::relabel::tests::{move_spoiled, spoil_chunks, writer};
    let mut h = Harness::new(name, true);
    for t in 0..900 {
        let mut s = second(t, 0);
        s.cpu.freq_mhz = Some(if t < 450 { 5400.0 } else { 4800.0 });
        h.feed(&s);
    }
    h.stop();
    let db = h.dir.join("perfy.db");
    writer(&db)
        .seal_due(Timestamp::from_secs(T0 + 86_400 + 3600))
        .expect("seal");
    assert_eq!(spoil_chunks(&db, "label.clock.reference", at(0)), 1);
    if moved {
        assert_eq!(move_spoiled(&db, at(0)), 1);
    }
    let view = StoreView::open(&db).expect("view");
    render_explain(&view, at(700), &perfy_analyze::ClassifierConfig::default()).expect("explain")
}

/// Item 528 (528-tests-1, BC-977): a `label.clock.reference` chunk moved to quarantine reads as the same chunk that does
/// not decode in place: Explain rebuilds the reference from the run it reads and names the block, the same answer for
/// both. Without the quarantine read of the stored references, the moved chunk read as labels written without a
/// reference, and the explanation differed from the stored label.
#[test]
fn explain_rebuilds_a_reference_whose_stored_block_was_moved_to_quarantine() {
    let in_place = explain_reference_unread("timeline-explain-reference-in-place", false);
    let moved = explain_reference_unread("timeline-explain-reference-moved", true);
    assert_eq!(&moved, &in_place);
}

/// Item 528 (BC-977, N3K-F01): a 900 s all-core run at 5400 MHz for 450 s, then 4800 MHz; online its reference is
/// 5400 MHz and 700 s in it is `clock_deficit`. With the stored `label.clock.reference` chunk undecodable, Explain of
/// 700 s takes the labels of that block as labels that say nothing about the reference (as an older build's) and
/// rebuilds it from the run it reads, which gives the stored tag, and names the block. Before the fix they read as
/// labels written without a reference: no reference, no `clock_deficit`, and a difference from the stored record.
#[test]
fn explain_rebuilds_a_reference_whose_stored_block_does_not_decode() {
    let text = explain_reference_unread("timeline-explain-reference-unread", false);
    assert!(
        text.contains("clock_deficit: 4800 MHz < 0.9 x 5400 MHz")
            && !text.contains("differs")
            && text.contains(
                "\nlabels not read: label.clock.reference: the block of 2026-10-04T00:00:00Z does not decode ("
            ),
        "{text}"
    );
}

/// The start of the line of Explain's answer for a second of F10d's 00:00 block recomputed without its undecodable
/// `frame.time.p50` chunk ([`EXPLAINED_WITHOUT`], item 571).
const WITHOUT_P50: &str = "explained without frame.time.p50: the samples of frame.time.p50 in the block of \
                           2026-10-04T00:00:00Z do not decode (";

/// Item 571 (BC-3454): F10d across 04:00 with the stored `frame.time.p50` chunk of the 00:00 block undecodable. A
/// second of that block is explained from the series that decode, with a line naming the series it was explained
/// without and saying that the explanation can differ from the stored label (item 528 answered "measurements not read"
/// there). A
/// second after the block names the seconds of its warm-up read without the series, and has no such line: the note
/// is for a second of the chunk's span only.
#[test]
fn explain_reads_a_second_of_an_undecodable_sample_chunk_from_the_series_that_decode() {
    use crate::relabel::tests::{f10d_live, spoil_chunks};
    let dir = perfy_testkit::TestDir::new("timeline-explain-chunk-undecodable");
    let db = f10d_live(&dir, false);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", at(0)), 1);
    let view = StoreView::open(&db).expect("view");
    let cfg = perfy_analyze::ClassifierConfig::default();
    let inside = render_explain(&view, at(4 * 3600 - 100), &cfg).expect("explained");
    let after = render_explain(&view, at(4 * 3600 + 10), &cfg).expect("explained");
    let noted = |text: &str| text.lines().any(|l| l.starts_with(WITHOUT_P50));
    // 571-tests-1: the stored label may also come from the relabel, so the line names no writer of it.
    let claim = inside.lines().find(|l| l.starts_with(WITHOUT_P50)).map(|l| {
        l.ends_with("so the explanation can differ from the label stored for it, which Perfy computed with them")
    });
    let warm_up = after.lines().nth(1).map(|l| {
        l.starts_with(
            "read without: 290 s from 2026-10-04T03:55:10Z to 2026-10-04T03:59:59Z, which the recompute reads from the \
             series that decode: the samples of frame.time.p50 in the block of 2026-10-04T00:00:00Z do not decode (",
        )
    });
    assert_eq!(
        (
            noted(&inside),
            inside.contains("\nstate "),
            claim,
            noted(&after),
            warm_up
        ),
        (true, true, Some(true), false, Some(true)),
        "{inside}\n{after}"
    );
}

/// Item 571 (BC-3454, 528-robustness-1): the seconds a sample chunk that does not decode leaves out of the relabel are
/// those of its stored block, the whole UTC day once the daily job has compacted the day. F10d across 04:00 after the
/// next day's daily job, which makes one 00:00 block of each group's day, with that block's `frame.time.p50` chunk
/// undecodable: Explain of 03:50 and of 04:10 each give the trace of the second and the line that names the series it
/// was explained without; item 528 answered "measurements not read" for every second of the day (86 400 s for a full
/// day).
#[test]
fn a_second_of_a_compacted_day_with_an_undecodable_chunk_is_explained_from_the_series_that_decode()
{
    use crate::relabel::tests::{f10d_live, spoil_chunks};
    let dir = perfy_testkit::TestDir::new("timeline-explain-chunk-undecodable-day");
    let db = f10d_live(&dir, true);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", at(0)), 1);
    let view = StoreView::open(&db).expect("view");
    let cfg = perfy_analyze::ClassifierConfig::default();
    let explained = |s: i64| {
        render_explain(&view, at(s), &cfg).map(|text| {
            (
                text.lines().any(|l| l.starts_with(WITHOUT_P50)),
                text.contains("\nstate ") && text.contains("\nstored record: "),
            )
        })
    };
    assert_eq!(
        (explained(4 * 3600 - 600), explained(4 * 3600 + 600)),
        (Ok((true, true)), Ok((true, true)))
    );
}

/// Item 571 (BC-3454, BC-977): Explain of a second that would use the samples of a slower group's block that does not
/// decode, stored or moved to quarantine, explains it from the series that decode and names the series it was explained
/// without; its source is not named missing, as its stored samples there could not be read. The compile scenario
/// without the broker's 1 s series, with a 10 s `cpu.ppt.limit` series of the Ryzen Master SDK whose day block does not
/// decode, explained at 150 s. Before the fix the series read as missing: no such line, and the SDK named missing in the
/// broker's words.
#[test]
fn explain_reads_a_second_of_an_undecodable_slow_block_from_the_series_that_decode() {
    use crate::relabel::tests::{move_spoiled, slow_live, spoil_chunks};
    let explained = |name: &str, moved: bool| {
        let h = slow_live(
            name,
            &["rmsdk", "pawnio"],
            ("cpu.ppt.limit", "rmsdk", EntityKey::cpu_package(0)),
            142.0,
        );
        let db = h.dir.join("perfy.db");
        assert_eq!(spoil_chunks(&db, "cpu.ppt.limit", at(0)), 1);
        if moved {
            assert_eq!(move_spoiled(&db, at(0)), 1);
        }
        let view = StoreView::open(&db).expect("view");
        let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
            .expect("explained");
        (
            text.lines().any(|l| {
                l.starts_with(
                    "explained without cpu.ppt.limit: the samples of cpu.ppt.limit in the block of \
                     2026-10-04T00:00:00Z do not decode (",
                )
            }),
            text.contains("\nstate "),
            missing_in(&text).contains(&NO_SDK),
        )
    };
    assert_eq!(
        (
            explained("timeline-explain-slow-unread", false),
            explained("timeline-explain-slow-moved", true)
        ),
        ((true, true, false), (true, true, false))
    );
}

/// Item 571 (BC-3404): a second that would use the samples of a slower group's block that does not decode, of a series
/// no label depends on (`session.interactive`), is explained without it and names it as for the analysed group, with no
/// "explained without" line. The compile scenario without the agent's 1 s series, with a 10 s `session.interactive`
/// series whose day block does not decode, explained at 150 s.
#[test]
fn explain_names_an_undecodable_slow_block_of_a_series_no_label_depends_on() {
    use crate::relabel::tests::{slow_live, spoil_chunks};
    let h = slow_live(
        "timeline-explain-slow-interactive",
        &["agent"],
        ("session.interactive", "agent", EntityKey::system()),
        1.0,
    );
    let db = h.dir.join("perfy.db");
    assert_eq!(spoil_chunks(&db, "session.interactive", at(0)), 1);
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
        .expect("explained");
    assert_eq!(
        (
            text.lines().any(|l| l.starts_with(
                "measurements not read: session.interactive: the block of 2026-10-04T00:00:00Z does not decode ("
            )),
            text.lines().any(|l| l.starts_with(EXPLAINED_WITHOUT)),
        ),
        (true, false),
        "{text}"
    );
}

/// Explain of second `s` of the live F10d store across 04:00 ([`crate::relabel::tests::f10d_live`]) after `damage`,
/// which spoils rows of the 00:00 block, and with those rows then moved to quarantine when `moved`
/// ([`crate::relabel::tests::move_spoiled`]).
fn explain_f10d_damaged(
    name: &str,
    s: i64,
    damage: impl Fn(&std::path::Path),
    moved: bool,
) -> Result<String, String> {
    use crate::relabel::tests::{f10d_live, move_spoiled};
    let dir = perfy_testkit::TestDir::new(name);
    let db = f10d_live(&dir, false);
    damage(&db);
    if moved {
        assert!(move_spoiled(&db, at(0)) > 0, "rows moved");
    }
    let view = StoreView::open(&db).expect("view");
    render_explain(&view, at(s), &perfy_analyze::ClassifierConfig::default())
}

/// Item 528 (BC-977): a sample chunk moved to quarantine reads as the same chunk that does not decode in place. F10d
/// across 04:00 with the 00:00 block's `frame.time.p50` chunk spoiled, and then moved: Explain of 03:58:20 gives the
/// same answer for both (the trace, the line naming the series it was explained without, the missing sources). Before
/// the fix the moved chunk read as samples without a value: the second was explained without a line.
#[test]
fn explain_reads_a_second_of_a_quarantined_sample_chunk_as_one_that_does_not_decode() {
    use crate::relabel::tests::spoil_chunks;
    let spoil = |db: &std::path::Path| assert_eq!(spoil_chunks(db, "frame.time.p50", at(0)), 1);
    let s = 4 * 3600 - 100;
    let in_place = explain_f10d_damaged("timeline-explain-chunk-in-place", s, spoil, false);
    let moved = explain_f10d_damaged("timeline-explain-chunk-moved", s, spoil, true);
    let noted = in_place
        .as_ref()
        .is_ok_and(|t| t.lines().any(|l| l.starts_with(WITHOUT_P50)));
    assert_eq!((noted, &moved), (true, &in_place), "{moved:?}");
}

/// Item 528 (BC-3490): a chunk moved to quarantine is unknown over the block it had at the move, never over the block a
/// later compaction made around it. F10d across 04:00 with the 00:00 block's `frame.time.p50` chunk spoiled, then the
/// next day's daily job, which moves the chunk (its block then ended at 04:00) and leaves the analysed group's day
/// uncompacted, and a compaction of that day from its start (`compact::compact_days` with the job's mark cleared), which
/// makes it one block: Explain of 03:58:20 names the series it was explained without, and that of 04:01:40 only the
/// seconds of its warm-up read without it. Read over the compacted day's block, the chunk would have left 04:01:40
/// without it too.
#[test]
fn explain_reads_a_chunk_moved_before_its_day_was_compacted_over_its_own_block() {
    use crate::relabel::tests::{f10d_live, spoil_chunks, writer};
    let dir = perfy_testkit::TestDir::new("timeline-explain-chunk-moved-compacted");
    let db = f10d_live(&dir, false);
    assert_eq!(spoil_chunks(&db, "frame.time.p50", at(0)), 1);
    let moved: std::collections::BTreeSet<Timestamp> = writer(&db)
        .run_daily(at(86_400 + 3600), &perfy_store::jobs::JobPolicy::default())
        .expect("daily")
        .corrupt
        .iter()
        .map(|c| c.ts)
        .collect();
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
    conn.execute(
        "DELETE FROM job_state WHERE name = ?1",
        [perfy_store::compact::COMPACT_KEY],
    )
    .expect("mark");
    let compacted = perfy_store::compact::compact_days(&conn, at(86_400), at(0))
        .expect("compaction")
        .corrupt;
    let blocks: i64 = conn
        .query_row(
            "SELECT count(*) FROM raw_ticks WHERE sample_group = ?1 AND block_start >= ?2 AND block_start < ?3",
            (
                i64::from(crate::analytics::ANALYSED_GROUP.0),
                at(0).micros(),
                at(86_400).micros(),
            ),
            |r| r.get(0),
        )
        .expect("blocks");
    drop(conn);
    assert_eq!(
        (moved, compacted, blocks),
        ([at(0)].into(), Vec::new(), 1),
        "the chunk moved, then the day compacted"
    );
    let view = StoreView::open(&db).expect("view");
    let cfg = perfy_analyze::ClassifierConfig::default();
    let lines = |s: i64| {
        render_explain(&view, at(s), &cfg).map(|text| {
            (
                text.lines().any(|l| l.starts_with(WITHOUT_P50)),
                text.lines().any(|l| l.starts_with("read without: ")),
            )
        })
    };
    assert_eq!(
        (lines(4 * 3600 - 100), lines(4 * 3600 + 100)),
        (Ok((true, true)), Ok((false, true)))
    );
}

/// Item 528 (BC-977): a label chunk moved to quarantine reads as the same chunk that does not decode in place. F10d
/// across 04:00 with the 00:00 block's `label.version` chunk spoiled, and then moved: Explain of 04:00:10, whose warm-up
/// lies in that block, gives the same answer for both, with the line naming the block whose labels it could not read.
/// Before the fix the moved chunk read as labels without a value, and the line was missing.
#[test]
fn explain_reads_a_quarantined_label_chunk_as_one_that_does_not_decode() {
    use crate::relabel::tests::spoil_chunks;
    let spoil = |db: &std::path::Path| assert_eq!(spoil_chunks(db, "label.version", at(0)), 1);
    let s = 4 * 3600 + 10;
    let in_place = explain_f10d_damaged("timeline-explain-version-in-place", s, spoil, false);
    let moved = explain_f10d_damaged("timeline-explain-version-moved", s, spoil, true);
    let noted = in_place.as_ref().is_ok_and(|t| {
        t.lines().any(|l| {
            l.starts_with("labels not read: label.version: the block of 2026-10-04T00:00:00Z")
        })
    });
    assert_eq!((noted, &moved), (true, &in_place), "{moved:?}");
}

/// Item 528 (BC-3453): a ticks row of the analysed group moved to quarantine reads as the same row that does not decode
/// in place: none of its block's samples can be placed. F10d across 04:00 with the analysed group's 00:00 ticks row
/// spoiled, and then moved: Explain of 03:58:20 answers "measurements not read" for both, naming the block, and that of
/// 04:00:10 names the block its warm-up could not read. Before the fix the moved row's block read as no stored data.
#[test]
fn explain_names_the_seconds_of_a_quarantined_ticks_row_as_not_read() {
    use crate::relabel::tests::spoil_ticks;
    let spoil = |db: &std::path::Path| spoil_ticks(db, crate::analytics::ANALYSED_GROUP, at(0));
    let explain = |name: &str, s: i64, moved: bool| explain_f10d_damaged(name, s, spoil, moved);
    let inside = explain("timeline-explain-ticks-moved-inside", 4 * 3600 - 100, true);
    let after = explain("timeline-explain-ticks-moved-after", 4 * 3600 + 10, true);
    let after_in_place = explain(
        "timeline-explain-ticks-in-place-after",
        4 * 3600 + 10,
        false,
    );
    let not_read = inside.as_ref().map_err(|e| {
        e.starts_with(
            "measurements not read at 2026-10-04T03:58:20Z: the ticks of the block of 2026-10-04T00:00:00Z do not \
             decode (",
        )
    });
    assert_eq!(
        (not_read.map(|_| "an explanation"), after.is_ok(), &after),
        (Err(true), true, &after_in_place),
        "{inside:?}"
    );
}

/// Item 528 (TM-91): a chunk moved to quarantine before schema v3 keeps no group, series or block end, so the recompute
/// cannot tell whose it was: its block reads as samples without a value, as before item 528. F10d across 04:00 with the
/// 00:00 block's `frame.time.p50` chunk moved and its quarantine row's place cleared: Explain of 03:58:20 gives a trace
/// without a line naming a series it was explained without.
#[test]
fn explain_reads_a_chunk_moved_before_v3_as_samples_without_a_value() {
    use crate::relabel::tests::spoil_chunks;
    let damage = |db: &std::path::Path| {
        assert_eq!(spoil_chunks(db, "frame.time.p50", at(0)), 1);
        assert_eq!(crate::relabel::tests::move_spoiled(db, at(0)), 1);
        let conn = perfy_store::db::open(db, perfy_store::db::Access::ReadWrite).expect("open");
        conn.execute(
            "UPDATE quarantine SET sample_group = NULL, series = NULL, block_end = NULL",
            [],
        )
        .expect("v2 row");
    };
    let text = explain_f10d_damaged(
        "timeline-explain-chunk-moved-v2",
        4 * 3600 - 100,
        damage,
        false,
    )
    .expect("explained");
    assert_eq!(
        (
            text.contains("\nstate "),
            text.lines()
                .any(|l| l.starts_with(EXPLAINED_WITHOUT) || l.starts_with("read without: "))
        ),
        (true, false),
        "{text}"
    );
}

/// Item 528 (BC-977): more raw rows moved to quarantine than one read of the recompute takes
/// ([`recompute::MAX_QUARANTINED_READ`]) over the explained range: Explain says it cannot tell which seconds it reads,
/// rather than read the seconds of the rows left unread as seconds without their series. One row fewer is read.
#[test]
fn explain_refuses_a_range_with_more_quarantined_rows_than_its_bound() {
    let h = scenario("timeline-explain-quarantine-bound");
    let db = h.dir.join("perfy.db");
    let insert = |count: usize| {
        let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
        conn.execute("DELETE FROM quarantine", []).expect("empty");
        // Chunks of a series no store holds, over the whole scenario.
        conn.execute(
            "WITH RECURSIVE n(k) AS (SELECT 1 UNION ALL SELECT k + 1 FROM n WHERE k < ?1) \
             INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             SELECT ?2, 'raw_chunk', k, 'spoiled', x'', ?3, 1000000 + k, ?4 FROM n",
            (
                i64::try_from(count).expect("count"),
                at(0).micros(),
                i64::from(crate::analytics::ANALYSED_GROUP.0),
                at(SECONDS).micros(),
            ),
        )
        .expect("insert");
    };
    let explain = || {
        let view = StoreView::open(&db).expect("view");
        render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
    };
    insert(recompute::MAX_QUARANTINED_READ + 1);
    let over = explain();
    insert(recompute::MAX_QUARANTINED_READ);
    let at_bound = explain();
    assert_eq!(
        (
            over.as_ref()
                .map_err(|e| e.contains("more than 8192 rows moved to quarantine meet")),
            at_bound.as_ref().map(|t| t.contains("\nstate "))
        ),
        (Err(true), Ok(true)),
        "{over:?}"
    );
}

/// Item 571 (571-tests-1, BC-3454): the slower groups' rows moved to quarantine are read under the same bound, in a
/// read of their own. The store of [`explain_reads_a_second_of_an_undecodable_slow_block_from_the_series_that_decode`]
/// with rows of its 10 s group's day block, of series no store holds: Explain of 150 s fails with 8193 of them, and
/// explains with 8192. The analysed and label groups' read does not meet these rows.
#[test]
fn explain_refuses_a_range_with_more_quarantined_slow_rows_than_its_bound() {
    use crate::relabel::tests::{SLOW_GROUP, slow_live};
    let h = slow_live(
        "timeline-explain-slow-quarantine-bound",
        &["rmsdk", "pawnio"],
        ("cpu.ppt.limit", "rmsdk", EntityKey::cpu_package(0)),
        142.0,
    );
    let db = h.dir.join("perfy.db");
    let insert = |count: usize| {
        let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
        conn.execute("DELETE FROM quarantine", []).expect("empty");
        conn.execute(
            "WITH RECURSIVE n(k) AS (SELECT 1 UNION ALL SELECT k + 1 FROM n WHERE k < ?1) \
             INSERT INTO quarantine (ts, origin, origin_id, reason, data, sample_group, series, block_end) \
             SELECT ?2, 'raw_chunk', k, 'spoiled', x'', ?3, 1000000 + k, ?4 FROM n",
            (
                i64::try_from(count).expect("count"),
                at(0).micros(),
                i64::from(SLOW_GROUP.0),
                at(86_400).micros(),
            ),
        )
        .expect("insert");
    };
    let explain = || {
        let view = StoreView::open(&db).expect("view");
        render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
    };
    insert(recompute::MAX_QUARANTINED_READ + 1);
    let over = explain();
    insert(recompute::MAX_QUARANTINED_READ);
    let at_bound = explain();
    assert_eq!(
        (
            over.as_ref()
                .map_err(|e| e.contains("more than 8192 rows moved to quarantine meet")),
            at_bound.as_ref().map(|t| t.contains("\nstate "))
        ),
        (Err(true), Ok(true)),
        "{over:?}"
    );
}

/// Item 528 (BC-977, BC-3421): the seconds whose samples of a series do not decode keep their other readings. As in
/// [`explain_counts_the_readings_of_the_seconds_it_did_not_read`], the IntelMSR reads gave values up to 200 s before
/// the 00:00 block's end and errors after, here with the block's `cpu.busy` chunks undecodable: Explain counts the
/// values of the seconds it read without them (item 571; item 528 left them out and counted them as well), so the
/// source is not named.
#[test]
fn explain_counts_the_readings_of_the_seconds_whose_samples_it_did_not_read() {
    use crate::relabel::tests::spoil_chunks;
    let end = 4 * 3600;
    let dir = perfy_testkit::TestDir::new("timeline-explain-source-chunk-unread");
    let db = intel_source_04(&dir);
    assert!(spoil_chunks(&db, "cpu.busy", at(0)) > 0);
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(
        &view,
        at(end + 50),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect("explain");
    assert!(
        text.contains("\nread without: 250 s from ") && missing_in(&text) == [NO_AGENT, NO_ADLX],
        "{text}"
    );
}

/// Item 528 (BC-977): Explain's recompute steps the stored seconds by the relabel's rule from their stored labels. F10d
/// across 04:00 with the 00:00 block's `label.version` chunk undecodable: the explanation of 04:00:10, whose warm-up
/// lies in that block, steps those seconds as labelled ones, as the online classifier stepped them, and so equals that
/// of the intact store, with a line naming the block. Before the fix they read as seconds the online queue dropped,
/// and the second was explained from the 10 s after 04:00 alone.
#[test]
fn explain_steps_the_seconds_whose_label_version_does_not_decode() {
    use crate::relabel::tests::{f10d_live, spoil_chunks};
    let cfg = perfy_analyze::ClassifierConfig::default();
    let explain = |spoiled: bool| {
        let dir = perfy_testkit::TestDir::new("timeline-explain-version-unread");
        let db = f10d_live(&dir, false);
        if spoiled {
            assert_eq!(spoil_chunks(&db, "label.version", at(0)), 1);
        }
        let view = StoreView::open(&db).expect("view");
        render_explain(&view, at(4 * 3600 + 10), &cfg).expect("explained")
    };
    let intact = explain(false);
    let spoiled = explain(true);
    let (notes, rest): (Vec<&str>, Vec<&str>) = spoiled
        .lines()
        .partition(|l| l.starts_with("labels not read: "));
    let named = notes.iter().all(|l| {
        l.starts_with(
            "labels not read: label.version: the block of 2026-10-04T00:00:00Z does not decode (",
        )
    });
    assert_eq!(
        (notes.len(), named, rest),
        (1, true, intact.lines().collect::<Vec<_>>()),
        "{spoiled}"
    );
}

/// Item 528 (BC-977): a second off the IDLE grid of an idle desktop (`relabel::tests::idle_without_busy_time`) has no
/// stored process rows, and its stored label tells whether the store thinned them. With the block's `label.state`
/// chunk undecodable, or its `label.confidence` chunk while the state reads IDLE, that is unknown: Explain says the
/// second's labels were not read and names the label block, instead of explaining a second without processes (before
/// the fix). 528-correctness-3 (BC-132): the answer started with the words of a process block that does not decode,
/// and the window said the second's stored processes could not be read; none are stored.
#[test]
fn explain_names_a_second_whose_thinning_label_does_not_decode_as_not_read() {
    use crate::relabel::tests::{idle_live, spoil_chunks};
    let answer = |metric: &str| {
        let dir = perfy_testkit::TestDir::new(&format!(
            "timeline-explain-thinning-{}",
            metric.replace('.', "-")
        ));
        let db = idle_live(&dir);
        assert_eq!(spoil_chunks(&db, metric, at(0)), 1);
        let view = StoreView::open(&db).expect("view");
        render_explain(&view, at(1205), &perfy_analyze::ClassifierConfig::default())
            .map(|_| "an explanation")
    };
    let names = |r: &Result<&str, String>, metric: &str| {
        r.as_ref().is_err_and(|e| {
            e.starts_with(&format!(
                "labels not read at 2026-10-04T00:20:05Z: the stored labels of the block of 2026-10-04T00:00:00Z, \
                 which tell whether the store thinned the process rows of its seconds, do not decode ({metric}: "
            ))
        })
    };
    let (state, confidence) = (answer("label.state"), answer("label.confidence"));
    assert!(
        names(&state, "label.state") && names(&confidence, "label.confidence"),
        "{state:?}\n{confidence:?}"
    );
}

/// Item 528 (528-tests-1, BC-977): a `label.state` chunk, and a `label.confidence` chunk while the state reads IDLE,
/// moved to quarantine read as the same chunks that do not decode in place: Explain of an off-grid second of an idle
/// desktop gives the same answer for both, which says the second's labels were not read. Without the quarantine read
/// of the stored labels that tell whether the store thinned a second's process rows, the moved chunk read as labels
/// without a value, and the second was explained as one without processes.
#[test]
fn explain_reads_a_quarantined_thinning_label_as_one_that_does_not_decode() {
    use crate::relabel::tests::{idle_live, move_spoiled, spoil_chunks};
    let answer = |metric: &str, moved: bool| {
        let dir = perfy_testkit::TestDir::new(&format!(
            "timeline-explain-thinning-{}-{}",
            metric.replace('.', "-"),
            if moved { "moved" } else { "in-place" }
        ));
        let db = idle_live(&dir);
        assert_eq!(spoil_chunks(&db, metric, at(0)), 1);
        if moved {
            assert_eq!(move_spoiled(&db, at(0)), 1);
        }
        let view = StoreView::open(&db).expect("view");
        render_explain(&view, at(1205), &perfy_analyze::ClassifierConfig::default())
    };
    let pair = |metric: &str| (answer(metric, true), answer(metric, false));
    let (state, confidence) = (pair("label.state"), pair("label.confidence"));
    assert_eq!(
        (
            &state.0,
            &confidence.0,
            state.1.is_err() && confidence.1.is_err()
        ),
        (&state.1, &confidence.1, true)
    );
}

/// Item 528 (528-tests-2, BC-3404): an undecodable `label.state` block leaves out only the seconds whose thinning it
/// leaves unknown, those without stored process rows. F10d across 04:00 with the 00:00 block's `label.state` chunk
/// undecodable: 03:58:21, a game second off the IDLE grid whose process rows are stored, is explained, its warm-up
/// read whole (no "not read" line). Leaving out every off-grid second of the block would refuse it.
#[test]
fn explain_reads_the_seconds_with_stored_processes_of_an_undecodable_state_block() {
    use crate::relabel::tests::{f10d_live, spoil_chunks};
    let dir = perfy_testkit::TestDir::new("timeline-explain-state-unread-game");
    let db = f10d_live(&dir, false);
    assert_eq!(spoil_chunks(&db, "label.state", at(0)), 1);
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(
        &view,
        at(4 * 3600 - 99),
        &perfy_analyze::ClassifierConfig::default(),
    );
    assert!(
        text.as_ref()
            .is_ok_and(|t| !t.lines().any(|l| l.starts_with("not read: "))),
        "{text:?}"
    );
}

/// Item 528 (528-tests-3, BC-3453): F10d across 04:00 with the analysed group's 00:00 ticks row undecodable, so that
/// none of the block's samples can be placed. A second of the block is not read: Explain says so and names the block,
/// where it answered "no stored data", which the window shows as expired raw data. The explanation of a second after
/// the block names the block its warm-up could not read, where it was recomputed from 10 s without a word, and its
/// stored record, which differs, puts the difference down to those seconds too (BC-3421: to the online classifier's
/// earlier start alone).
#[test]
fn explain_names_the_seconds_of_a_block_whose_ticks_do_not_decode_as_not_read() {
    use crate::relabel::tests::{f10d_live, spoil_ticks};
    let dir = perfy_testkit::TestDir::new("timeline-explain-ticks-unread");
    let db = f10d_live(&dir, false);
    spoil_ticks(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let view = StoreView::open(&db).expect("view");
    let cfg = perfy_analyze::ClassifierConfig::default();
    let inside = render_explain(&view, at(4 * 3600 - 100), &cfg).map_err(|e| {
        e.starts_with(
            "measurements not read at 2026-10-04T03:58:20Z: the ticks of the block of 2026-10-04T00:00:00Z do not \
             decode (",
        )
    });
    let after = render_explain(&view, at(4 * 3600 + 10), &cfg).expect("explained");
    let note = after.lines().nth(1).map(|l| {
        l.starts_with(
            "not read: 2026-10-04T00:00:00Z to 2026-10-04T04:00:00Z, which the recompute skips as a gap: the ticks of \
             the block of 2026-10-04T00:00:00Z do not decode (",
        )
    });
    let differs = after
        .lines()
        .find(|l| l.starts_with("stored record: "))
        .map(|l| {
            l.ends_with(
                " (differs: the stored record had more history; the online classifier started earlier, and it read \
                 the stored data that the recompute could not read, named above)",
            )
        });
    assert_eq!(
        (inside.map(|_| "an explanation"), note, differs),
        (Err(true), Some(true), Some(true)),
        "{after}"
    );
}

/// The timeline scenario with `% DPC Time` at 20 % ([`crate::relabel::tests::compile_with_dpc`]), every block sealed
/// (its template, `relabel::tests::dpc_live`), the 00:00 block's `cpu.dpc` chunk undecodable when `spoiled`; Explain of
/// second 150.
fn explain_with_dpc(name: &str, spoiled: bool) -> String {
    explain_with_dpc_moved(name, spoiled, false)
}

/// [`explain_with_dpc`], the spoiled chunk then moved to quarantine when `moved`.
fn explain_with_dpc_moved(name: &str, spoiled: bool, moved: bool) -> String {
    use crate::relabel::tests::{dpc_live, move_spoiled, spoil_chunks};
    let dir = perfy_testkit::TestDir::new(name);
    let db = dpc_live(&dir);
    if spoiled {
        assert_eq!(spoil_chunks(&db, "cpu.dpc", at(0)), 1);
    }
    if moved {
        assert_eq!(move_spoiled(&db, at(0)), 1);
    }
    let view = StoreView::open(&db).expect("view");
    render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default()).expect("explain")
}

/// Item 528 (528-tests-1, BC-977, BC-3404): a chunk moved to quarantine of an analysed series no label depends on
/// (`cpu.dpc`) reads as the same chunk that does not decode in place: the second is explained from the other series and
/// a line names the series and the block. Without the quarantine read, the moved chunk read as samples without a value
/// and the second was explained without that line.
#[test]
fn explain_reads_a_quarantined_chunk_no_label_depends_on_as_one_that_does_not_decode() {
    let in_place = explain_with_dpc_moved("timeline-explain-dpc-in-place", true, false);
    let moved = explain_with_dpc_moved("timeline-explain-dpc-moved", true, true);
    let noted = in_place.lines().any(|l| {
        l.starts_with(
            "measurements not read: cpu.dpc: the block of 2026-10-04T00:00:00Z does not decode (",
        )
    });
    assert_eq!((noted, &moved), (true, &in_place));
}

/// Item 528 (528-correctness-1, BC-3404): a stored `cpu.dpc` chunk that does not decode leaves the second explained
/// from the other series, as no label depends on it: the explanation is the intact store's without its `% DPC Time`
/// error line, which it cannot check, and a line names the series and the block. Taking it as a series the labels read
/// refused every second of the block ("measurements not read").
#[test]
fn explain_reads_the_seconds_of_an_undecodable_chunk_no_label_depends_on() {
    let intact = explain_with_dpc("timeline-explain-dpc-intact", false);
    let spoiled = explain_with_dpc("timeline-explain-dpc-unread", true);
    let (notes, rest): (Vec<&str>, Vec<&str>) = spoiled
        .lines()
        .partition(|l| l.starts_with("measurements not read: "));
    let named = notes.iter().all(|l| {
        l.starts_with(
            "measurements not read: cpu.dpc: the block of 2026-10-04T00:00:00Z does not decode (",
        )
    });
    let without_dpc: Vec<&str> = intact
        .lines()
        .filter(|l| !l.starts_with("error: % DPC Time"))
        .collect();
    assert_eq!(
        (
            notes.len(),
            named,
            rest,
            without_dpc.len() < intact.lines().count()
        ),
        (1, true, without_dpc, true),
        "{intact}\n{spoiled}"
    );
}

/// Item 528 (528-robustness-4, BC-3421): the stored readings of a source whose chunks do not decode are unknown, not
/// absent. The IntelMSR reads gave values up to 200 s before the 00:00 block's end and errors after, and every chunk of
/// theirs in that block is undecodable: Explain of 50 s after the block does not name the source with "no usable
/// reading in the last 300 s", since 250 s of that window hold readings of it the store could not read. Before the fix
/// it named it.
#[test]
fn explain_names_no_source_whose_readings_it_could_not_read() {
    use crate::relabel::tests::spoil_chunks;
    let end = 4 * 3600;
    let dir = perfy_testkit::TestDir::new("timeline-explain-source-msr-unread");
    let db = intel_source_04(&dir);
    let spoiled: usize = perfy_analyze::mapper::INTEL_READS
        .iter()
        .map(|metric| spoil_chunks(&db, metric, at(0)))
        .sum();
    assert_eq!(spoiled, perfy_analyze::mapper::INTEL_READS.len());
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(
        &view,
        at(end + 50),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect("explain");
    assert!(
        text.contains("\nread without: 250 s from ") && missing_in(&text) == [NO_AGENT, NO_ADLX],
        "{text}"
    );
}

/// Item 528 (567-correctness-1, BC-3421): a source whose every chunk over the 300 s up to the second was moved to
/// quarantine is not named as without series. The IntelMSR reads gave values up to 200 s before the 00:00 block's end
/// and errors after; every chunk of theirs in that block is spoiled, and then moved: Explain of 100 s before the block's
/// end names the same missing sources for both, not IntelMSR. Before the fix the moved chunks read as samples without a
/// value, so the source had no sample over the window and was named without series, in the broker's words.
#[test]
fn explain_names_no_source_whose_chunks_were_moved_to_quarantine() {
    use crate::relabel::tests::{move_spoiled, spoil_chunks};
    let missing = |name: &str, moved: bool| {
        let dir = perfy_testkit::TestDir::new(name);
        let db = intel_source_04(&dir);
        for metric in perfy_analyze::mapper::INTEL_READS {
            assert_eq!(spoil_chunks(&db, metric, at(0)), 1, "{metric}");
        }
        if moved {
            assert_eq!(
                move_spoiled(&db, at(0)),
                perfy_analyze::mapper::INTEL_READS.len()
            );
        }
        let view = StoreView::open(&db).expect("view");
        missing_lines(&view, 4 * 3600 - 100)
    };
    let in_place = missing("timeline-explain-source-msr-in-place", false);
    let moved = missing("timeline-explain-source-msr-moved", true);
    assert_eq!(
        (&moved, &in_place),
        (&in_place, &vec![NO_AGENT.to_owned(), NO_ADLX.to_owned()])
    );
}

/// Item 514 (BC-977): Explain's stored record of a second whose stored `label.tags` block does not decode is "not read",
/// naming the block, where it read as a record without tags (or "none" for a `label.state` block); the explanation of
/// the second, recomputed from the other stored data, still reads.
#[test]
fn explain_names_a_stored_record_whose_label_block_does_not_decode_as_not_read() {
    use crate::relabel::tests::{f10d, live};
    let h = live("timeline-explain-label-unread", &f10d(0), false);
    let db = h.dir.join("perfy.db");
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
    // The last byte of the 00:00 block's chunk, in its checksum, flipped (BC-3303).
    let (id, mut data): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT c.id, c.data FROM raw_chunk c JOIN series s ON s.id = c.series JOIN metric m ON m.id = s.metric \
             WHERE c.block_start = ?1 AND m.name = 'label.tags'",
            [at(0).micros()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("chunk");
    if let Some(last) = data.last_mut() {
        *last ^= 0xFF;
    }
    conn.execute("UPDATE raw_chunk SET data = ?1 WHERE id = ?2", (data, id))
        .expect("spoil");
    drop(conn);
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(&view, at(400), &perfy_analyze::ClassifierConfig::default());
    assert!(
        text.as_ref().is_ok_and(|t| t.contains(
            "stored record: not read (label.tags: the block of 2026-10-04T00:00:00Z does not decode ("
        )),
        "{text:?}"
    );
}

/// Item 517 (BC-3329): two inventory rows of the recomputed range do not decode (a version byte the build does not
/// know, then an item count beyond the blob): a note under the header names them with the newer one's reason, where
/// the recompute left them out without a word. The snapshot stored at T0 - 1 s, inside the range and before the
/// refused rows, applies from T0 as it did online, so the explanation and the stored record still agree.
#[test]
fn explain_names_the_inventory_snapshots_it_could_not_read() {
    let h = scenario("timeline-explain-inventory-refused");
    let db = h.dir.join("perfy.db");
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
    for (s, data) in [(100, vec![0x09]), (120, vec![0x01, 0x05])] {
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
            (at(s).micros(), data),
        )
        .expect("row");
    }
    drop(conn);
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    let notes: Vec<&str> = text.lines().filter(|l| l.starts_with("note: ")).collect();
    assert_eq!(
        (notes, text.contains("differs")),
        (
            vec![
                "note: 2 stored inventory snapshot(s) could not be read (the newest: invalid data: inventory item \
                 count beyond the blob): their machine facts were not applied"
            ],
            false
        ),
        "{text}"
    );
}

/// The notes of Explain at 150 s of the scenario (its trace settled by the push of 152 s) with an inventory row that
/// does not decode (a version byte the build does not know) stored at each of `rows` (seconds after T0).
fn notes_with_refused_inventory_rows(name: &str, rows: &[i64]) -> Vec<String> {
    refused_rows_notes(&scenario(name), 150, rows)
}

/// The notes of Explain at `explained` of the store of `h` with an inventory row that does not decode (a version byte
/// the build does not know) stored at each of `rows` (seconds after T0).
fn refused_rows_notes(h: &Harness, explained: i64, rows: &[i64]) -> Vec<String> {
    let db = h.dir.join("perfy.db");
    let conn = perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
    for s in rows {
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
            (at(*s).micros(), vec![0x09_u8]),
        )
        .expect("row");
    }
    drop(conn);
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(
        &view,
        at(explained),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect("explain");
    text.lines()
        .filter(|l| l.starts_with("note: "))
        .map(str::to_owned)
        .collect()
}

/// The note of one refused inventory row, as Explain words it.
const ONE_ROW_REFUSED: &str = "note: 1 stored inventory snapshot(s) could not be read (the newest: invalid data: \
                               inventory snapshot version): their machine facts were not applied";

/// Item 564 (BC-3457, fails before the fix): refused inventory rows taken at the second whose push settled the
/// explained second's trace (152 s) and after it, within the recomputed range (which ends at 230 s), changed nothing in
/// the trace: Explain names none of them, where it named every refused row of the range.
#[test]
fn explain_names_no_inventory_snapshot_taken_after_its_trace_settled() {
    let notes =
        notes_with_refused_inventory_rows("timeline-explain-inventory-after-settled", &[152, 200]);
    assert_eq!(notes, Vec::<String>::new());
}

/// Item 564: a refused inventory row taken before the explained second is still named.
#[test]
fn explain_names_an_inventory_snapshot_taken_before_the_second() {
    let notes = notes_with_refused_inventory_rows("timeline-explain-inventory-before", &[140]);
    assert_eq!(notes, vec![ONE_ROW_REFUSED.to_owned()]);
}

/// Item 564: a refused inventory row taken after the explained second and before the second whose push settled its
/// trace is named: its facts would have applied at that push and could have changed the trace.
#[test]
fn explain_names_an_inventory_snapshot_taken_before_its_trace_settled() {
    let notes =
        notes_with_refused_inventory_rows("timeline-explain-inventory-before-settled", &[151]);
    assert_eq!(notes, vec![ONE_ROW_REFUSED.to_owned()]);
}

/// The note of two refused inventory rows of the same reason.
const TWO_ROWS_REFUSED: &str = "note: 2 stored inventory snapshot(s) could not be read (the newest: invalid data: \
                                inventory snapshot version): their machine facts were not applied";

/// 564-tests-1: the last stored second (239 s) is settled by the engine's flush after its own push, so the note is
/// bounded by that second: the refused rows taken before it are named, those taken at it and after the stored data,
/// within the recomputed range, are not.
#[test]
fn explain_of_the_last_stored_second_names_only_the_inventory_snapshots_taken_before_it() {
    let h = scenario("timeline-explain-inventory-at-the-end");
    let notes = refused_rows_notes(
        &h,
        SECONDS - 1,
        &[230, SECONDS - 2, SECONDS - 1, SECONDS + 10],
    );
    assert_eq!(notes, vec![TWO_ROWS_REFUSED.to_owned()]);
}

/// The scenario's seconds with none stored from 160 s to 199 s (the collector stopped), so that the seconds after 159 s
/// are not consecutive.
fn scenario_with_a_gap(name: &str) -> Harness {
    let mut h = Harness::new(name, true);
    for t in (0..160).chain(200..SECONDS) {
        let busy_from = if t < 180 { 60 } else { i64::MAX };
        h.feed(&second(t, busy_from));
    }
    h.stop();
    h
}

/// 564-tests-1: 159 s, followed by a gap of 40 s, is settled at the first second stepped after the gap (200 s), not
/// 2 s after it: the refused rows taken before that push are named (150 s, and 199 s in the gap, which the rule names
/// as every row taken before the settling push although the old classifier settles 159 s before facts taken in the
/// gap would apply), those taken at it and after it, within the recomputed range (which ends at 239 s), are not.
#[test]
fn explain_of_a_second_before_a_gap_names_only_the_inventory_snapshots_taken_before_its_trace_settled()
 {
    let h = scenario_with_a_gap("timeline-explain-inventory-gap");
    let notes = refused_rows_notes(&h, 159, &[150, 199, 200, 220]);
    assert_eq!(notes, vec![TWO_ROWS_REFUSED.to_owned()]);
}

#[test]
fn explain_outside_the_stored_data_is_an_error() {
    let h = scenario("timeline-explain-none");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let e = render_explain(
        &view,
        at(SECONDS + 10),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect_err("no data");
    assert!(e.contains("no stored data"), "{e}");
}

#[test]
fn an_empty_range_says_so() {
    let h = scenario("timeline-empty");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_timeline(&view, 1, at(-3600), None).expect("timeline");
    assert!(text.contains("no label in the range"), "{text}");
    assert!(
        text.contains("episodes (0)") && text.contains("sessions (0)"),
        "{text}"
    );
}

/// LE-11 (BC-375): a GPU the latest snapshot no longer lists is named by the last name an older snapshot gave it;
/// it read "GPU 1 = 1002:7551".
#[test]
fn explain_names_a_gone_gpu_by_its_last_known_name() {
    let h = scenario("timeline-explain-gone-gpu");
    {
        let mut conn =
            perfy_store::db::open(&h.dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
                .expect("open");
        let dgpu = [
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ];
        let mut both = dgpu.to_vec();
        both.extend([
            ("gpu.1.device", "1002:7551"),
            ("gpu.1.name", "AMD Radeon 780M Graphics"),
        ]);
        for (secs, items) in [(-100, both), (0, dgpu.to_vec())] {
            let items = items
                .iter()
                .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"))
                .collect();
            let snapshot =
                perfy_model::inventory::Snapshot::new(at(secs), items).expect("snapshot");
            perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
        }
    }
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    let header = text
        .lines()
        .find(|l| l.starts_with("resources: GPU 0"))
        .expect("the resource header");
    assert!(
        header.contains("GPU 0 = AMD Radeon RX 9070, GPU 1 = AMD Radeon 780M Graphics"),
        "{header}"
    );
}

/// The trace header names a GPU by the name the inventory gives its PCI ids, not by the ids (`1002:7550`); a
/// GPU the inventory does not name keeps its ids.
#[test]
fn explain_names_the_gpus_of_the_inventory() {
    let h = scenario("timeline-explain-gpu-names");
    {
        let mut conn =
            perfy_store::db::open(&h.dir.join("perfy.db"), perfy_store::db::Access::ReadWrite)
                .expect("open");
        let items = [
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("gpu.count", "1"),
        ]
        .map(|(k, v)| perfy_model::inventory::Item::new(k, v).expect("item"));
        let snapshot =
            perfy_model::inventory::Snapshot::new(at(0), items.to_vec()).expect("snapshot");
        perfy_store::inventory::record(&mut conn, &snapshot).expect("record");
    }
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    let header = text
        .lines()
        .find(|l| l.starts_with("resources: GPU 0"))
        .expect("the resource header");
    assert!(
        header.contains("GPU 0 = AMD Radeon RX 9070, GPU 1 = 1002:7551"),
        "{header}"
    );
}

/// 322 (review I7, L4): a second at the ends of the time scale is asked without an overflow: no stored data there.
#[test]
fn explain_of_a_second_at_the_ends_of_the_time_scale_is_an_error() {
    let h = scenario("timeline-explain-extreme");
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    for t in [i64::MIN, i64::MAX] {
        let got = render_explain(
            &view,
            Timestamp::from_micros(t),
            &perfy_analyze::ClassifierConfig::default(),
        );
        assert!(got.is_err(), "{t}");
        // The same rounding to whole seconds in the timeline.
        let text = render_timeline(&view, 4, Timestamp::from_micros(t), None).expect("timeline");
        assert!(!text.is_empty());
    }
}

/// Item 116: Explain names a source from its samples over the 300 s up to the second (`mapper::SOURCE_WINDOW_US`),
/// which its line states ("no usable reading in the last 300 s"); the recompute reads that span before the second, so
/// the window holds only stored seconds the explanation read.
#[test]
fn the_missing_source_window_is_the_warm_up_of_the_recompute() {
    assert_eq!(
        recompute::WARM_UP_SECONDS.saturating_mul(1_000_000),
        perfy_analyze::mapper::SOURCE_WINDOW_US
    );
}

/// Second `t` of an Intel PC's scenario (all cores busy from second 60), its broker IntelMSR reads (source `pawnio`)
/// with a value.
fn intel_second(t: i64) -> perfy_analyze::SecondInput {
    let mut s = second(t, 60);
    s.cpu.msr = Some(MsrSignals {
        package_temp_c: Some(62.0),
        temp_limit_c: Some(100.0),
        throttle: Some(0),
        pl1_w: Some(125.0),
        pl2_w: Some(253.0),
        pl1_time_s: Some(56.0),
    });
    s
}

/// The store of an Intel PC's scenario ([`intel_second`]) over the 400 s before the 04:00 block and the 60 s after it,
/// whose IntelMSR reads give values up to 200 s before the block's end and errors after, every block sealed, copied
/// into `dir` from its template (group `intel-source-04`; item 528, BC-3333: three tests built it); returns its
/// database path.
fn intel_source_04(dir: &perfy_testkit::TestDir) -> std::path::PathBuf {
    use crate::relabel::tests::{copy_folded, writer};
    perfy_testkit::template::copy_into(
        "intel-source-04",
        &["intel-source-04"],
        dir.path(),
        |into| {
            let end = 4 * 3600;
            let mut h = Harness::on("intel-source-04", true, synth::Machine::i9_13900k());
            for t in end - 400..end + 60 {
                if t == end - 200 {
                    h.mute(&["pawnio"]);
                }
                h.feed(&intel_second(t));
            }
            h.stop();
            let db = h.dir.join("perfy.db");
            writer(&db)
                .seal_due(Timestamp::from_secs(T0 + 86_400 + 3600))
                .expect("seal");
            copy_folded(&db, &into.join("perfy.db"));
        },
    );
    dir.join("perfy.db")
}

/// The trace of second 150 of an Intel PC's scenario ([`intel_second`]), whose IntelMSR reads give a value every
/// second, or from second `muted.0` on only samples flagged `muted.1`.
fn explain_intel(name: &str, muted: Option<(i64, SampleFlags)>) -> String {
    let mut h = Harness::on(name, true, synth::Machine::i9_13900k());
    for t in 0..SECONDS {
        if let Some((from, flags)) = muted
            && t == from
        {
            h.mute_as(&["pawnio"], flags);
        }
        h.feed(&intel_second(t));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default()).expect("explain")
}

/// Item 116 (BC-3419): PawnIO switched off writes SOURCE_ERROR for each of its series every second. Its series exist,
/// so Explain counted it present and said "missing sources: none"; it names it with its samples' state.
#[test]
fn explain_names_a_source_that_sends_only_errors_as_missing() {
    let text = explain_intel(
        "timeline-explain-source-errors",
        Some((0, SampleFlags::SOURCE_ERROR)),
    );
    assert!(
        text.contains(
            "missing source: Board sensors (PawnIO), Intel CPU temperatures, throttle reasons and power limits (no \
             usable reading in the last 300 s: it was not available or reported errors; About, Sources says its \
             current state)"
        ),
        "{text}"
    );
}

/// Item 116: a helper that stopped sending leaves its series STALE; the source is named for it.
#[test]
fn explain_names_a_stale_source_as_missing() {
    let text = explain_intel(
        "timeline-explain-source-stale",
        Some((0, SampleFlags::STALE)),
    );
    assert!(
        text.contains(
            "missing source: Board sensors (PawnIO), Intel CPU temperatures, throttle reasons and power limits (no \
             usable reading in the last 300 s: it sent no new reading; About, Sources says its current state)"
        ),
        "{text}"
    );
}

/// Item 116 (116-tests-3, BC-2750): an AMD PC whose broker runs without the Ryzen Master SDK installed. The SDK's
/// provider reports the source absent, which the store keeps as SOURCE_ERROR samples as it keeps a failed read; the
/// line names the absence before an error and where the window says the source's state, never "source errors".
#[test]
fn explain_words_an_absent_source_as_not_available() {
    let mut h = Harness::new("timeline-explain-source-absent", true);
    h.mute(&["rmsdk"]);
    for t in 0..SECONDS {
        h.feed(&second(t, 60));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    let text = render_explain(&view, at(150), &perfy_analyze::ClassifierConfig::default())
        .expect("explain");
    assert_eq!(
        missing_in(&text),
        [
            NO_AGENT,
            NO_ADLX,
            "missing source: Ryzen Master SDK (no usable reading in the last 300 s: it was not available or reported \
             errors; About, Sources says its current state)"
        ],
        "{text}"
    );
}

/// Item 116 (116-correctness-3): the seconds of an undecodable process block are not mapped, yet their readings are
/// stored. The IntelMSR reads gave values up to 200 s before the 00:00 block's end (04:00), errors after; the second
/// 50 s after the block reads 250 s of the block, the last value among them 251 s before it. Explain counts it, so the
/// source is not named: "no usable reading in the last 300 s" would contradict the stored data.
#[test]
fn explain_counts_the_readings_of_the_seconds_it_did_not_read() {
    use crate::relabel::tests::corrupt_proc_block;
    let end = 4 * 3600;
    let dir = perfy_testkit::TestDir::new("timeline-explain-source-unread");
    let db = intel_source_04(&dir);
    corrupt_proc_block(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(
        &view,
        at(end + 50),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect("explain");
    assert!(
        text.contains("\nnot read: 250 s from ") && missing_in(&text) == [NO_AGENT, NO_ADLX],
        "{text}"
    );
}

/// Item 116: a source that gives values is not named, also when it failed for a while within the 300 s (here from
/// second 140, the last value 11 s before the explained second).
#[test]
fn explain_names_no_source_that_gave_a_reading() {
    let healthy = explain_intel("timeline-explain-source-healthy", None);
    let recent = explain_intel(
        "timeline-explain-source-recent",
        Some((140, SampleFlags::SOURCE_ERROR)),
    );
    assert!(
        missing_in(&healthy) == [NO_AGENT, NO_ADLX] && missing_in(&recent) == [NO_AGENT, NO_ADLX],
        "{healthy}\n{recent}"
    );
}

/// The missing-source lines of the Explain trace of second `s` of the store `view`.
fn missing_lines(view: &StoreView, s: i64) -> Vec<String> {
    render_explain(view, at(s), &perfy_analyze::ClassifierConfig::default())
        .expect("explain")
        .lines()
        .filter(|l| l.starts_with("missing source"))
        .map(str::to_owned)
        .collect()
}

/// The missing-source lines of second 150 of the compile scenario on the reference machine (two AMD GPUs) whose agent
/// declared no series of AMD's GPU library (ADLX refused, turned off or failing to open), with the agent's session
/// values usable, or, without `agent`, its series written SOURCE_ERROR (no agent in the session).
fn explain_without_adlx_series(name: &str, agent: bool) -> Vec<String> {
    let mut h = Harness::without(name, &["adlx", "adl"]);
    if !agent {
        h.mute(&["agent"]);
    }
    for t in 0..SECONDS {
        let mut s = second(t, 60);
        s.session.interactive = Some(true);
        h.feed(&s);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    missing_lines(&view, 150)
}

/// Item 546 (116adlx-1, BC-3419, BC-3459): through the store and the recompute, AMD's GPU library without series while
/// the agent runs is named by its About, Sources row, with no reason the stored data cannot tell: the agent declares no
/// series for ADLX refused, turned off or failing to open alike. It read "ADLX (the device or data source is not
/// present)".
#[test]
fn explain_guesses_no_reason_for_amd_gpu_library_without_series_while_the_agent_runs() {
    assert_eq!(
        explain_without_adlx_series("timeline-explain-adlx-agent", true),
        [NO_SDK, ADLX_NOT_STORED]
    );
}

/// Item 546 (BC-3459, BC-3460, 546-tests-3): without an agent in the session shown on the computer's own screen, AMD's
/// GPU library is named for the agent, which was not running there at that second, and the agent by what its samples
/// carried, both by their About, Sources rows. They read "ADLX (the Perfy agent is not running in this session)" and
/// "agent (...)". Item 569 (BC-3482): the agent's line read "no usable reading in the last 300 s: it was not available
/// or reported errors" beside the library's, for one cause; both name it the same way.
#[test]
fn explain_names_amd_gpu_library_for_the_agent_that_was_not_running() {
    assert_eq!(
        explain_without_adlx_series("timeline-explain-adlx-no-agent", false),
        [NO_SDK, NO_ADLX, NO_AGENT]
    );
}

/// Item 569 (BC-3482): an agent that ran and whose reports went stale keeps the flags' words in the same trace; the
/// library keeps its own rule (no usable value from the agent over the 300 s names the agent as not running).
#[test]
fn explain_keeps_the_flags_words_for_an_agent_that_ran_and_sent_nothing() {
    let mut h = Harness::without("timeline-explain-agent-stale", &["adlx", "adl"]);
    h.mute_as(&["agent"], SampleFlags::STALE);
    for t in 0..SECONDS {
        let mut s = second(t, 60);
        s.session.interactive = Some(true);
        h.feed(&s);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    assert_eq!(
        missing_lines(&view, 150),
        [
            NO_SDK,
            NO_ADLX,
            "missing source: Perfy agent (no usable reading in the last 300 s: it sent no new reading; About, Sources \
             says its current state)",
        ]
    );
}

/// The missing-source lines of second 500 of an idle run on the reference machine whose agent reads (a usable session
/// value every second) and whose ADLX gives GPU 0's overall load at the seconds outside `refused` and no sample inside
/// it, as when ADLX is refused or turned off (the agent then declares none of its series), stored up to second `to`.
fn explain_adlx_gap(name: &str, refused: std::ops::Range<i64>, to: i64) -> Vec<String> {
    let mut h = Harness::new(name, true);
    for t in 0..to {
        let mut s = second(t, i64::MAX);
        s.session.interactive = Some(true);
        if !refused.contains(&t) {
            s.gpus = vec![perfy_analyze::signals::GpuSignals {
                adapter: 0,
                util_vendor: Some(0.1),
                ..Default::default()
            }];
        }
        h.feed(&s);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    missing_lines(&view, 500)
}

/// Item 567 (BC-3470): ADLX refused from second 100 to 699, then allowed again. Second 500, 400 s into the gap, names
/// AMD's GPU library when Explain is asked after its return as when it is asked during the gap. After the return the
/// recompute bound its series (their stored span meets the range), which counted the library present for every second
/// of the range: the line was missing, and the answer depended on when Explain was asked.
#[test]
fn explain_names_amd_gpu_library_for_a_second_of_a_gap_after_its_return() {
    let after = explain_adlx_gap("timeline-explain-adlx-back", 100..700, 800);
    let during = explain_adlx_gap("timeline-explain-adlx-gap", 100..700, 600);
    let named = [NO_SDK, ADLX_NOT_STORED];
    assert_eq!([after, during], [named, named]);
}

/// 567-tests-1 (BC-3471): ADLX refused from second 100 to 539, then allowed again. Second 500 is recomputed up to second
/// 580, so ADLX's samples from second 540 on are read with it, but none is in the 300 s up to second 500: the line names
/// those 300 s. It read "no reading of it is stored for this range", which the samples read after the second belied.
#[test]
fn explain_words_amd_gpu_library_by_the_300_s_up_to_the_second_when_it_returns_after_it() {
    let lines = explain_adlx_gap("timeline-explain-adlx-soon", 100..540, 800);
    assert_eq!(lines, [NO_SDK, ADLX_NOT_STORED]);
}

/// What PresentMon's provider writes for a second of a captured game: every frame series the classifier reads.
fn captured_frames() -> perfy_analyze::signals::FrameSignals {
    perfy_analyze::signals::FrameSignals {
        process: perfy_analyze::signals::ProcessKey {
            pid: 4242,
            create_time: 133_000_000_000_000_000 + 4242,
        },
        fps: Some(60.0),
        frame_ms: Some(16.7),
        frame_p99_ms: Some(18.0),
        cpu_busy_ms: Some(6.0),
        gpu_busy_ms: Some(10.0),
        cpu_wait_ms: Some(0.5),
        sync_interval: Some(0),
        present_mode: Some(1),
        dropped: Some(0.0),
    }
}

/// The missing-source lines of the seconds `ats` of an idle run on the reference machine whose PresentMon series carry
/// a captured game's values at the seconds of `game` and SOURCE_ERROR at those of `errors` (a target the capture could
/// not start for), and no sample at the others, as the provider writes nothing without a frame target.
fn frame_timing_lines(
    name: &str,
    game: std::ops::Range<i64>,
    errors: std::ops::Range<i64>,
    ats: &[i64],
) -> Vec<Vec<String>> {
    let mut h = Harness::new(name, true);
    let last = ats.iter().copied().max().unwrap_or(0);
    for t in 0..=last {
        h.mute(if errors.contains(&t) {
            &["presentmon"]
        } else {
            &[]
        });
        let mut s = second(t, i64::MAX);
        if game.contains(&t) {
            s.frames = Some(captured_frames());
        }
        h.feed(&s);
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    ats.iter().map(|s| missing_lines(&view, *s)).collect()
}

/// Item 546 (546-correctness-1, 546-tests-1, BC-3419): a game captured at seconds 0 to 59, then no frame target. At
/// second 400 the frame series were last written 341 s before, outside the 300 s the recompute reads, which bound
/// only the series with a sample in its range: Explain named PresentMon "no reading of it is stored for this range"
/// on every second from 360 on while the capture ran without a target, against the rule that PresentMon without a
/// target is not named.
#[test]
fn explain_names_no_frame_timing_once_the_last_game_left_the_recomputed_range() {
    assert_eq!(
        frame_timing_lines("timeline-explain-pm-game", 0..60, 0..0, &[400]),
        [[NO_AGENT, NO_SDK, NO_ADLX]]
    );
}

/// Item 546 (BC-3461, 546-tests-1): through the store and the recompute, PresentMon's errors at seconds 0 and 1 (a
/// target whose capture could not start), then no sample, name it up to second 301 and no longer at 302, when the last
/// error leaves the 300 s; it was then named "no reading of it is stored for this range" instead.
#[test]
fn explain_names_frame_timing_errors_only_within_the_window() {
    assert_eq!(
        frame_timing_lines("timeline-explain-pm-errors", 0..0, 0..2, &[301, 302]),
        [
            vec![
                NO_AGENT,
                NO_SDK,
                NO_ADLX,
                "missing source: Frame timing (PresentMon) (no usable reading in the last 300 s: it was not \
                 available or reported errors; About, Sources says its current state)"
            ],
            vec![NO_AGENT, NO_SDK, NO_ADLX],
        ]
    );
}

/// Item 546 (BC-3419, BC-3459): a store without any series of PresentMon (the FrameTiming feature not installed, so its
/// provider never started) names it by its About, Sources row, with no reason the stored data cannot tell.
#[test]
fn explain_names_frame_timing_without_any_series_in_the_store() {
    let mut h = Harness::without("timeline-explain-pm-never", &["presentmon"]);
    for t in 0..SECONDS {
        h.feed(&second(t, 60));
    }
    h.stop();
    let view = StoreView::open(&h.dir.join("perfy.db")).expect("view");
    assert_eq!(
        missing_lines(&view, 150),
        [
            NO_AGENT,
            NO_SDK,
            NO_ADLX,
            "missing source: Frame timing (PresentMon) (no reading of it is stored for the last 300 s; About, Sources \
             says its current state)"
        ]
    );
}

/// Item 625: `stretches_from` gives the same seconds as `stretches` of all the ticks cut to `[start, end)`, while it
/// visits only the ticks from `start` on: a tick before `start` that joins the first stretch, or whose second ends after
/// `start`, gives the stretch from `start` (ticks up to 3 s apart, so that both cases and neither come up).
#[test]
fn the_stretches_from_a_start_are_the_stretches_cut_there() {
    perfy_testkit::check("timeline-stretches-from", 2000, |rng, _| {
        let mut ticks = Vec::new();
        let mut t = rng.range_i64(0, 3_000_000);
        for _ in 0..rng.below(12) {
            ticks.push(t);
            t = t.saturating_add(rng.range_i64(1, 3_000_000));
        }
        let end = rng.range_i64(1, 40_000_000);
        ticks.retain(|t| *t < end);
        let start = rng.range_i64(0, end - 1);
        let cut: Vec<(i64, i64)> = stretches(&ticks, end)
            .into_iter()
            .map(|(a, b)| (a.max(start), b))
            .filter(|(a, b)| a < b)
            .collect();
        let got = stretches_from(&ticks, start, end);
        if got == cut {
            Ok(())
        } else {
            Err(format!(
                "ticks {ticks:?}, start {start}, end {end}: {got:?}, want {cut:?}"
            ))
        }
    });
}

/// Item 592 (BC-3766): the minutes of rollup buckets cut to a block: an hour bucket gives its minutes within the block
/// (a block that starts at 00:30 keeps 00:30-00:59), a minute bucket its minute, a bucket outside the block none, and
/// buckets at the ends of the time scale give their minutes without an overflow (the minute grid saturates at the
/// oldest time, so the first bucket gives one minute; the last meets two minutes of the grid).
#[test]
fn the_minutes_of_rollup_buckets_are_cut_to_the_block() {
    let h = 60 * MINUTE_US;
    let hour = bucket_minutes(
        &[(0, h), (2 * h, 2 * h + MINUTE_US), (5 * h, 6 * h)],
        h / 2,
        3 * h,
    );
    let first = bucket_minutes(&[(i64::MIN, i64::MIN + MINUTE_US)], i64::MIN, i64::MIN + h);
    let last = bucket_minutes(&[(i64::MAX - MINUTE_US, i64::MAX)], i64::MIN, i64::MAX);
    let want: Vec<i64> = (30..60).map(|m| m * MINUTE_US).chain([2 * h]).collect();
    assert_eq!(
        (
            hour.into_iter().collect::<Vec<_>>(),
            first.len(),
            last.len()
        ),
        (want, 1, 2)
    );
}
