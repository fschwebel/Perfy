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
    let line =
        stored_record_line(&view, &explanation, at(700), &BTreeMap::new()).expect("stored line");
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
    let older = difference_cause(Some(current - 1), &[]);
    assert!(
        older.contains(&format!(
            "labelled by an older version of Perfy's classifier (version {})",
            current - 1
        )) && older.contains(&format!("the current rules (version {current})"))
            && !older.contains("history"),
        "{older}"
    );
    let newer = difference_cause(Some(current + 1), &[]);
    assert!(newer.contains("a newer version"), "{newer}");
    for same in [Some(current), None] {
        assert!(
            difference_cause(same, &[]).contains("the stored record had more history"),
            "{same:?}"
        );
    }
    assert!(!older.contains("  "), "one sentence: {older}");
    let missing = difference_cause(Some(current), &[Tag::Power, Tag::VramBw]);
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
    use crate::relabel::tests::{corrupt_proc_block, f10d, live};
    let h = live(
        "timeline-explain-undecodable",
        &f10d(4 * 3600 - 1500),
        false,
    );
    let db = h.dir.join("perfy.db");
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
    use crate::relabel::tests::{corrupt_proc_block, f10d, live, writer};
    let h = live(
        "timeline-explain-quarantined",
        &f10d(4 * 3600 - 1500),
        false,
    );
    let db = h.dir.join("perfy.db");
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
    use crate::relabel::tests::{corrupt_proc_block, f10d_with_gap, live};
    let (inputs, resumed) = f10d_with_gap();
    let h = live("timeline-explain-gap-unread", &inputs, false);
    let db = h.dir.join("perfy.db");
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
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("missing source"))
        .collect();
    assert_eq!(
        lines,
        [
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
    use crate::relabel::tests::{corrupt_proc_block, writer};
    let end = 4 * 3600;
    let mut h = Harness::on(
        "timeline-explain-source-unread",
        true,
        synth::Machine::i9_13900k(),
    );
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
    corrupt_proc_block(&db, crate::analytics::ANALYSED_GROUP, at(0));
    let view = StoreView::open(&db).expect("view");
    let text = render_explain(
        &view,
        at(end + 50),
        &perfy_analyze::ClassifierConfig::default(),
    )
    .expect("explain");
    assert!(
        text.contains("\nnot read: 250 s from ") && text.contains("missing sources: none"),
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
        healthy.contains("missing sources: none") && recent.contains("missing sources: none"),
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
        [
            "missing source: AMD GPU (ADLX) (no reading of it is stored for this range; About, Sources says its \
             current state)"
        ]
    );
}

/// Item 546 (BC-3459, BC-3460, 546-tests-3): without an agent in the session shown on the computer's own screen, AMD's
/// GPU library is named for the agent, which was not running there at that second, and the agent by what its samples
/// carried, both by their About, Sources rows. They read "ADLX (the Perfy agent is not running in this session)" and
/// "agent (...)".
#[test]
fn explain_names_amd_gpu_library_for_the_agent_that_was_not_running() {
    assert_eq!(
        explain_without_adlx_series("timeline-explain-adlx-no-agent", false),
        [
            "missing source: AMD GPU (ADLX) (no Perfy agent was running in the session shown on the computer's own \
             screen; About, Sources says its current state)",
            "missing source: Perfy agent (no usable reading in the last 300 s: it was not available or reported \
             errors; About, Sources says its current state)",
        ]
    );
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
        [["missing sources: none"]]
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
                "missing source: Frame timing (PresentMon) (no usable reading in the last 300 s: it was not \
                 available or reported errors; About, Sources says its current state)"
            ],
            vec!["missing sources: none"],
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
            "missing source: Frame timing (PresentMon) (no reading of it is stored for this range; About, Sources \
             says its current state)"
        ]
    );
}
