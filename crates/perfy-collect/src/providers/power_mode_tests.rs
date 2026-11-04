#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use super::*;
use perfy_model::time::{QpcInstant, Timestamp};
use perfy_win::Error;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// A scripted power manager, shared with the test so that it can change between ticks.
#[derive(Debug)]
struct Fake {
    /// Results of the next registration attempts, in order; once empty, attempts succeed.
    starts: VecDeque<Result<(), Error>>,
    attempts: u32,
    mode: Option<i32>,
    saver: Result<u8, Error>,
}

type Shared = Arc<Mutex<Fake>>;

struct FakeOs(Shared);

impl ModeOs for FakeOs {
    fn start(&mut self) -> Result<(), Error> {
        let mut f = self.0.lock().unwrap();
        f.attempts += 1;
        f.starts.pop_front().unwrap_or(Ok(()))
    }

    fn latest(&self) -> Option<i32> {
        self.0.lock().unwrap().mode
    }

    fn saver(&mut self) -> Result<u8, Error> {
        self.0.lock().unwrap().saver.clone()
    }
}

/// `E_ACCESSDENIED` from the registration, a failed `GetSystemPowerStatus`.
fn refused() -> Error {
    Error::hr(
        "PowerRegisterForEffectivePowerModeNotifications",
        -2147024891,
    )
}

fn status_failed() -> Error {
    Error::win32("GetSystemPowerStatus", 31)
}

fn shared(mode: Option<i32>, saver: Result<u8, Error>) -> Shared {
    Arc::new(Mutex::new(Fake {
        starts: VecDeque::new(),
        attempts: 0,
        mode,
        saver,
    }))
}

fn provider(f: &Shared) -> PowerMode {
    PowerMode::with_os(Box::new(FakeOs(Arc::clone(f)))).unwrap()
}

fn ctx() -> TickCtx {
    TickCtx {
        tick: Timestamp::from_secs(1),
        qpc: QpcInstant(0),
        qpc_frequency: 10_000_000,
    }
}

/// One tick's entries, or its error.
fn tick(p: &mut PowerMode) -> Result<Vec<(usize, Option<f64>, SampleFlags)>, ProviderError> {
    let mut out = FrameWriter::new();
    p.sample(&ctx(), &mut out)?;
    Ok(out.entries().to_vec())
}

/// The two series are the catalogue's on the system entity, sampled every second on a slow lane of their own.
#[test]
fn the_two_series_are_the_catalogues_on_the_system_entity() {
    let p = provider(&shared(Some(2), Ok(0)));
    let d = p.describe();
    assert_eq!(
        d.iter().map(|d| d.key.metric.as_str()).collect::<Vec<_>>(),
        SERIES
    );
    for desc in &d {
        assert_eq!(desc.key.entity, EntityKey::system());
        assert_eq!(desc.key.source.as_str(), SOURCE);
        perfy_model::metrics::check(desc).unwrap();
    }
    assert_eq!(
        p.cadence(),
        Cadence {
            period_us: 1_000_000,
            lane: Lane::Slow
        }
    );
    assert_eq!(perfy_model::metrics::slow_period_us(SOURCE), None);
}

/// The mode follows Windows' callbacks (2, then 5, then 2) and the saver is written as read; one registration only.
#[test]
fn the_mode_follows_windows_and_the_saver_is_written_as_read() {
    let f = shared(Some(2), Ok(0));
    let mut p = provider(&f);
    let mut seen = Vec::new();
    for (mode, saver) in [(2, 0), (5, 1), (2, 0)] {
        {
            let mut g = f.lock().unwrap();
            g.mode = Some(mode);
            g.saver = Ok(saver);
        }
        seen.push(tick(&mut p).unwrap());
    }
    let v = |m: f64, s: f64| {
        vec![
            (0, Some(m), SampleFlags::NONE),
            (1, Some(s), SampleFlags::NONE),
        ]
    };
    assert_eq!(seen, [v(2.0, 0.0), v(5.0, 1.0), v(2.0, 0.0)]);
    assert_eq!(
        f.lock().unwrap().attempts,
        1,
        "one registration for the life"
    );
}

/// Before Windows' first callback the mode has no value and no flag; the saver is written.
#[test]
fn before_the_first_callback_the_mode_is_invalid_without_a_flag() {
    let f = shared(None, Ok(0));
    let mut p = provider(&f);
    assert_eq!(
        tick(&mut p).unwrap(),
        [
            (0, None, SampleFlags::NONE),
            (1, Some(0.0), SampleFlags::NONE)
        ]
    );
}

/// A registration that fails is a source error of the mode only, tried again 60 ticks later (not at every tick),
/// and the mode is written once it succeeds. Every tick returns `Ok` meanwhile, so the source status stays Ok while
/// the saver reads: the per-sample report, not a Degraded status (N4-W2C-03).
#[test]
fn a_failed_registration_is_a_source_error_tried_again_after_a_minute() {
    let f = shared(Some(3), Ok(0));
    f.lock().unwrap().starts.push_back(Err(refused()));
    let mut p = provider(&f);
    for _ in 0..RETRY_TICKS {
        assert_eq!(
            tick(&mut p).unwrap(),
            [
                (0, None, SampleFlags::SOURCE_ERROR),
                (1, Some(0.0), SampleFlags::NONE)
            ]
        );
    }
    assert_eq!(f.lock().unwrap().attempts, 1, "no retry within the minute");
    assert_eq!(
        tick(&mut p).unwrap()[0],
        (0, Some(3.0), SampleFlags::NONE),
        "registered at the retry"
    );
    assert_eq!(f.lock().unwrap().attempts, 2);
}

/// A saver that cannot be read is a source error of the saver only; the mode is written.
#[test]
fn a_saver_error_leaves_the_mode_written() {
    let f = shared(Some(2), Err(status_failed()));
    let mut p = provider(&f);
    assert_eq!(
        tick(&mut p).unwrap(),
        [
            (0, Some(2.0), SampleFlags::NONE),
            (1, None, SampleFlags::SOURCE_ERROR)
        ]
    );
}

/// Both reads failing make the tick transient (the runtime reports the source Degraded{Transient}), naming both.
#[test]
fn both_reads_failing_make_the_tick_transient() {
    let f = shared(None, Err(status_failed()));
    f.lock().unwrap().starts.push_back(Err(refused()));
    let mut p = provider(&f);
    match tick(&mut p) {
        Err(ProviderError::Transient(detail)) => {
            assert!(
                detail.contains("effective power mode") && detail.contains("Energy saver"),
                "{detail}"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// Codes are written as read (DEC-125): an unknown mode, a negative one and the two `i32` extremes that
/// `ModeOs::latest` gives are values, and a saver flag other than 0 or 1 too (the catalogue's 0-1 range flags it,
/// the mode codes have no range). Through `perfy_win::power::ModeWatch`, `i32::MIN` never reaches the provider: it
/// is the marker before Windows' first callback, which `latest` gives as `None` (N4-W2C-08).
#[test]
fn garbage_codes_are_written_as_read() {
    for (mode, saver) in [(-1, 2), (99, 255), (i32::MIN, 0), (i32::MAX, 1)] {
        let f = shared(Some(mode), Ok(saver));
        let mut p = provider(&f);
        assert_eq!(
            tick(&mut p).unwrap(),
            [
                (0, Some(f64::from(mode)), SampleFlags::NONE),
                (1, Some(f64::from(saver)), SampleFlags::NONE)
            ]
        );
    }
    let saver = perfy_model::metrics::plausible_range("power.saver").unwrap();
    assert!(saver.contains(1.0) && !saver.contains(2.0));
    assert_eq!(
        perfy_model::metrics::plausible_range("power.effective_mode"),
        None
    );
}

/// Valid on any Windows 11 PC: the factory never fails, and Windows' current mode (0 to 6) is written within 5 s;
/// the saver reads 0 or 1.
#[test]
fn os_the_mode_is_written_within_5_s() {
    let mut p = factory().unwrap();
    assert_eq!(p.describe().len(), 2);
    let start = std::time::Instant::now();
    loop {
        let mut out = FrameWriter::new();
        p.sample(&ctx(), &mut out).unwrap();
        let e = out.entries().to_vec();
        if let (0, Some(mode), _) = e[0] {
            assert!((0.0..=6.0).contains(&mode), "{mode}");
            assert!(
                matches!(e[1], (1, Some(s), _) if s == 0.0 || s == 1.0),
                "{e:?}"
            );
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{e:?}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
