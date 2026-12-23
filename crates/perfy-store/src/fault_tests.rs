//! The store's part of the fault battery (docs/dev/testing.md, "Fault battery"; AGENTS.md §15): values no
//! sensor reports and catalogue codes no build knows are stored, clamped, refused or reported, never a panic,
//! through staging, sealing, the daily job (rollups, compaction, retention) and the reads.

use crate::jobs::JobPolicy;
use crate::testutil::{BASE, DAY, HOUR, SECOND, fixture, frame, no_flush, ts};
use crate::view::StoreView;
use crate::writer::StagePolicy;
use perfy_model::frame::{GroupId, SampleFlags};
use perfy_model::units::MAX_QUANTUM;
use perfy_testkit::TestDir;

/// What a broken source could hand over (the runtime turns non-finite values into invalid samples; the store
/// must not rely on it).
const ABSURD: [f64; 10] = [
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::MAX,
    f64::MIN,
    1e300,
    -1e300,
    f64::MIN_POSITIVE,
    -0.0,
    5e-324,
];

#[test]
fn absurd_values_are_stored_clamped_or_invalid_through_the_daily_job_and_the_reads() {
    let dir = TestDir::new("store-absurd-values");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let g1 = GroupId(1);
    let ids = series.get(&g1).cloned().unwrap_or_default();
    let days = 3;
    let mut accepted = 0usize;
    for minute in 0..days * 24 * 60 {
        let tick = BASE + minute * 60 * SECOND;
        let k = usize::try_from(minute).unwrap_or(0);
        let samples: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, Some(ABSURD[(k + i) % ABSURD.len()]), SampleFlags::NONE))
            .collect();
        if w.accept(&frame(g1, tick, &samples)).unwrap_or(false) {
            accepted += 1;
        }
    }
    w.stage().expect("stage");
    let report = w
        .run_daily(ts(BASE + days * DAY + HOUR), &JobPolicy::default())
        .expect("daily job");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let limit = MAX_QUANTUM as f64;
    let mut bad: Vec<crate::reader::RawPoint> = Vec::new();
    for id in &ids {
        let read = view
            .read_series(*id, ts(BASE), ts(BASE + days * DAY))
            .expect("read");
        bad.extend(read.points.iter().cloned().filter(|p| match p.value {
            None => false,
            Some(v) => !v.is_finite() || v.abs() > limit,
        }));
        assert!(read.corrupt.is_empty(), "{:?}", read.corrupt);
    }
    assert_eq!(
        (accepted, report.days_rolled_up.len(), bad.len()),
        (usize::try_from(days * 24 * 60).unwrap_or(0), 3, 0),
        "every frame accepted, every day rolled up, every read value finite and within the quantum range"
    );
}

#[test]
fn unknown_catalogue_codes_are_reported_by_the_reads_not_a_panic() {
    let dir = TestDir::new("store-unknown-codes");
    let (mut w, series) = fixture(dir.path(), StagePolicy::default());
    no_flush(&w);
    let g1 = GroupId(1);
    let ids = series.get(&g1).cloned().unwrap_or_default();
    for s in 0..10 {
        let samples: Vec<_> = ids
            .iter()
            .map(|id| (*id, Some(1.0), SampleFlags::NONE))
            .collect();
        w.accept(&frame(g1, BASE + s * SECOND, &samples))
            .expect("accept");
    }
    w.stage().expect("stage");
    let first = ids.first().copied().expect("a series");
    // A unit, a kind and a scale no build writes (the checks are bypassed as a damaged file would).
    let id = first.0;
    w.connection()
        .execute_batch(&format!(
            "PRAGMA ignore_check_constraints = ON;
             INSERT INTO unit (id, symbol) VALUES (250, 'zz');
             UPDATE metric SET unit = 250, kind = 9 WHERE id = (SELECT metric FROM series WHERE id = {id});
             UPDATE series SET scale = -1.0 WHERE id = {id};
             PRAGMA ignore_check_constraints = OFF;"
        ))
        .expect("corrupt the catalogue row");
    let view = StoreView::open(&dir.join("perfy.db")).expect("view");
    let listed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| view.series().is_ok()));
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        view.read_series(first, ts(BASE), ts(BASE + 10 * SECOND))
            .is_ok()
    }));
    assert_eq!(
        (listed.is_ok(), read.ok()),
        (true, Some(false)),
        "the listing does not panic; the read of the corrupt row is an error (a bad scale)"
    );
}
