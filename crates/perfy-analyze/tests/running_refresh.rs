//! RD-08 (item 408, classifier version 18): the CAPPED tests read the refresh rate Windows ran the display of the
//! foreground window at in each second (`session.display.refresh`, `SessionSignals::refresh_hz`), and the monitor's
//! EDID preferred timing (`Inventory::displays`) only without it (analytics.md §7.2). The preferred timing can differ
//! from the running rate in both directions (BC-3160): a monitor that prefers 60 Hz run at 144 Hz, or one that
//! prefers 144 Hz run at 60 Hz. Item 482 (classifier version 20): the preferred timing is that of the display that
//! showed the foreground window in the second (`session.display.index`), the primary display's without an index.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::traces::{presenting_second, spin_second};
use common::*;
use perfy_analyze::SecondInput;
use perfy_analyze::inventory::{ClassifierConfig, DisplayInfo, Inventory};
use perfy_analyze::label::{LabelReason, State, Tag};
use perfy_analyze::pipeline::{TickLabel, classify};
use perfy_analyze::workload::Workload;

/// The labels of `inputs` on the reference machine whose monitor prefers `preferred_hz` (no VRR).
fn run_preferring(inputs: &[SecondInput], preferred_hz: f64) -> Vec<TickLabel> {
    let mut inv = Inventory::reference_machine();
    inv.displays = vec![Some(DisplayInfo {
        refresh_hz: preferred_hz,
        vrr: false,
    })];
    classify(inputs, &inv, &ClassifierConfig::default()).0
}

/// `inputs` with the running refresh rate `hz` in every second.
fn running(mut inputs: Vec<SecondInput>, hz: Option<f64>) -> Vec<SecondInput> {
    for i in &mut inputs {
        i.session.refresh_hz = hz;
    }
    inputs
}

fn game(labels: &[TickLabel]) -> Vec<&TickLabel> {
    labels
        .iter()
        .filter(|l| l.workload == Some(Workload::Game))
        .collect()
}

/// A game held at 144 fps by vsync: frame time 6.94 ms, CPU busy 2 ms and GPU busy 3 ms of each frame.
fn vsync_144() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = presenting_second(t, 1000.0 / 144.0, 3.0, 0.4);
        if let Some(f) = i.frames.as_mut() {
            f.cpu_busy_ms = Some(2.0);
        }
        i
    })
}

/// On a monitor that prefers 60 Hz and that Windows runs at 144 Hz, a game held at 144 fps by vsync is CAPPED (vsync):
/// its frame time is one period of the running rate. Against the preferred 60 Hz it was not (6.94 ms is no multiple of
/// 16.67 ms).
#[test]
fn vsync_at_the_running_rate_is_capped_whatever_the_preferred_mode() {
    let labels = run_preferring(&running(vsync_144(), Some(144.0)), 60.0);
    let g = game(&labels);
    assert!(g.len() > 60, "GAME seconds {}", g.len());
    for l in &g {
        assert_eq!(
            (l.state, l.reason),
            (State::Capped, Some(LabelReason::CappedVsync)),
            "{l:?}"
        );
    }
    // Without the running rate (seconds stored before item 406, no agent): the preferred mode decides, as before.
    let before = run_preferring(&running(vsync_144(), None), 60.0);
    assert!(
        game(&before)
            .iter()
            .all(|l| l.reason != Some(LabelReason::CappedVsync)),
        "the preferred 60 Hz cannot hold 144 fps"
    );
}

/// A GPU-bound game at 72 fps without vsync (13.9 ms, GPU busy 13 ms).
fn gpu_bound_72() -> Vec<SecondInput> {
    trace(120, |t| {
        let mut i = presenting_second(t, 1000.0 / 72.0, 5.0, 0.97);
        if let Some(f) = i.frames.as_mut() {
            f.gpu_busy_ms = Some(13.0);
        }
        i
    })
}

/// On a monitor that prefers 144 Hz and that Windows runs at 60 Hz, a 72 fps frame time is no multiple of the 16.67 ms
/// period: no `vsync_quantised`. Against the preferred 144 Hz it was two periods of 6.94 ms, a GPU "quantised but
/// limited" that never was.
#[test]
fn a_frame_time_is_quantised_against_the_running_rate() {
    let quantised = |labels: &[TickLabel]| {
        game(labels)
            .iter()
            .filter(|l| l.tags.contains(Tag::VsyncQuantised))
            .count()
    };
    let now = run_preferring(&running(gpu_bound_72(), Some(60.0)), 144.0);
    assert!(game(&now).len() > 60, "GAME seconds {}", game(&now).len());
    assert_eq!(quantised(&now), 0);
    let before = run_preferring(&running(gpu_bound_72(), None), 144.0);
    assert!(
        quantised(&before) > 60,
        "the preferred 144 Hz quantises 72 fps"
    );
}

/// A spin-waiting limiter that holds the frame rate at the running rate (100 Hz, not one of the common caps) is
/// CAPPED_SPIN: its target is the running rate, not the preferred mode.
#[test]
fn a_spin_waiting_limiter_at_the_running_rate_is_capped() {
    let spin = || trace(120, |t| spin_second(t, 10.0));
    let spun = |labels: &[TickLabel]| {
        game(labels)
            .iter()
            .filter(|l| l.state == State::Capped && l.reason == Some(LabelReason::CappedSpin))
            .count()
    };
    let now = run_preferring(&running(spin(), Some(100.0)), 60.0);
    assert!(spun(&now) > 60, "CAPPED_SPIN {}", spun(&now));
    let before = run_preferring(&running(spin(), None), 60.0);
    assert_eq!(
        spun(&before),
        0,
        "100 fps is neither 60 Hz nor a common cap"
    );
}

/// AGENTS.md §15: a running rate that is absent in some seconds or absurd (zero, NaN, infinite, huge) never panics; the
/// seconds without a plausible rate are judged against the preferred mode, the others against the running rate.
#[test]
fn absent_or_absurd_running_rates_fall_back_per_second() {
    let mut inputs = vsync_144();
    let garbage = [
        None,
        Some(0.0),
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(-144.0),
        Some(1e12),
        Some(144.0),
    ];
    for (n, i) in inputs.iter_mut().enumerate() {
        i.session.refresh_hz = garbage[n % garbage.len()];
    }
    let labels = run_preferring(&inputs, 144.0);
    // The preferred mode is 144 Hz here, so every second is judged at 144 Hz whatever its own reading.
    assert!(
        game(&labels)
            .iter()
            .all(|l| l.reason == Some(LabelReason::CappedVsync)),
        "{:?}",
        game(&labels)
            .iter()
            .find(|l| l.reason != Some(LabelReason::CappedVsync))
    );
    let labels = run_preferring(&inputs, 60.0);
    assert_eq!(labels.len(), inputs.len());
}

/// Item 482 (BC-2640): without the running rate, a game held at 144 fps by vsync on the second display, whose monitor
/// prefers 144 Hz, is CAPPED (vsync) against that display's preferred mode; the primary display prefers 60 Hz, against
/// which it was not (before item 482 the classifier read `display.0` whatever the display). Without an index the
/// primary display's mode decides, as before; with one the inventory does not list, no display's mode (R483-F1).
#[test]
fn the_preferred_mode_is_that_of_the_display_that_showed_the_game() {
    let mut inv = Inventory::reference_machine();
    inv.displays = vec![
        Some(DisplayInfo {
            refresh_hz: 60.0,
            vrr: false,
        }),
        Some(DisplayInfo {
            refresh_hz: 144.0,
            vrr: true,
        }),
    ];
    let on = |display: Option<u8>| {
        let mut inputs = running(vsync_144(), None);
        for i in &mut inputs {
            i.session.display = display;
        }
        classify(&inputs, &inv, &ClassifierConfig::default()).0
    };
    let second = on(Some(1));
    let g = game(&second);
    assert!(g.len() > 60, "GAME seconds {}", g.len());
    assert!(
        g.iter()
            .all(|l| (l.state, l.reason) == (State::Capped, Some(LabelReason::CappedVsync))),
        "{:?}",
        g.iter()
            .find(|l| l.reason != Some(LabelReason::CappedVsync))
    );
    for other in [None, Some(0), Some(2), Some(u8::MAX)] {
        assert!(
            game(&on(other))
                .iter()
                .all(|l| l.reason != Some(LabelReason::CappedVsync)),
            "{other:?}: neither the primary display's 60 Hz nor no display holds 144 fps"
        );
    }
}

/// R483-F1 (BC-2640): the snapshot in effect lists one display, whose monitor prefers 144 Hz, while the game runs on
/// a display connected since (index 1; the agent's facts reach the inventory up to 10 minutes later). Without the
/// running rate, its vsync at 144 fps is judged against no display's mode, so it is not CAPPED (vsync); before, the
/// primary display's 144 Hz made it so. With the index of the primary display, its mode decides.
#[test]
fn a_display_the_snapshot_does_not_list_is_judged_against_no_mode() {
    let labels = |display: Option<u8>| {
        let mut inputs = running(vsync_144(), None);
        for i in &mut inputs {
            i.session.display = display;
        }
        run_preferring(&inputs, 144.0)
    };
    let capped = |labels: &[TickLabel]| {
        game(labels)
            .iter()
            .filter(|l| l.reason == Some(LabelReason::CappedVsync))
            .count()
    };
    let unlisted = labels(Some(1));
    assert!(
        game(&unlisted).len() > 60,
        "GAME seconds {}",
        game(&unlisted).len()
    );
    assert_eq!(capped(&unlisted), 0);
    assert!(capped(&labels(Some(0))) > 60, "the listed primary display");
    assert!(capped(&labels(None)) > 60, "no index: the primary display");
}
