//! GAME at a low frame rate (next step 30, GAME-LOWFPS, DEC-140; analytics.md §4 rule 2): an unmapped foreground
//! that presents at least 10 fps for 10 s with dGPU 3D at least 30 % is GAME when it presents in flip or full-screen
//! mode, or when the dGPU is near full load (a GPU-bound game at 15 fps). Synthetic: no recorded trace of a low
//! frame-rate game exists.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::traces::{GAME, presenting_second};
use common::*;
use perfy_analyze::SecondInput;
use perfy_analyze::workload::Workload;

/// PresentMon present-mode codes (metrics.md `frame.present_mode`).
const HARDWARE_INDEPENDENT_FLIP: u8 = 3;
const COMPOSED_COPY_GPU_GDI: u8 = 6;

/// An unmapped foreground game, Game Mode off, at `fps` with process 3D `util_3d`, the adapter at `adapter_3d`
/// and present mode `mode`.
fn second(t: i64, fps: f64, util_3d: f64, adapter_3d: f64, mode: Option<u8>) -> SecondInput {
    let mut i = presenting_second(t, 1000.0 / fps, 1000.0 / fps * 0.95, util_3d);
    i.session.game_mode = Some(false);
    if let Some(f) = i.frames.as_mut() {
        f.present_mode = mode;
    }
    if let Some(g) = i.gpus.first_mut() {
        g.util_3d = Some(adapter_3d);
    }
    i
}

/// The same second with the foreground process renamed `image` (a video player, a browser).
fn as_image(mut i: SecondInput, image: &str) -> SecondInput {
    if let Some(p) = i
        .processes
        .as_mut()
        .and_then(|ps| ps.iter_mut().find(|p| p.key == key(GAME)))
    {
        p.image = image.into();
    }
    i
}

fn workloads(inputs: &[SecondInput]) -> Vec<Option<Workload>> {
    run(inputs).0.iter().map(|l| l.workload).collect()
}

fn game_after_ten_seconds(inputs: &[SecondInput]) -> bool {
    let w = workloads(inputs);
    w[8] != Some(Workload::Game) && w[9..].iter().all(|x| *x == Some(Workload::Game))
}

fn never_game(inputs: &[SecondInput]) -> bool {
    workloads(inputs).iter().all(|x| *x != Some(Workload::Game))
}

#[test]
fn a_gpu_bound_game_at_15_fps_with_the_gpu_at_100_percent_is_game() {
    let inputs = trace(30, |t| second(t, 15.0, 0.97, 1.0, None));
    assert!(game_after_ten_seconds(&inputs), "{:?}", workloads(&inputs));
}

#[test]
fn a_game_at_15_fps_in_flip_mode_is_game() {
    let inputs = trace(30, |t| {
        second(t, 15.0, 0.5, 0.55, Some(HARDWARE_INDEPENDENT_FLIP))
    });
    assert!(game_after_ten_seconds(&inputs), "{:?}", workloads(&inputs));
}

#[test]
fn a_windowed_video_player_at_24_fps_is_not_game() {
    let inputs = trace(30, |t| {
        as_image(
            second(t, 24.0, 0.35, 0.4, Some(COMPOSED_COPY_GPU_GDI)),
            "someplayer.exe",
        )
    });
    assert!(never_game(&inputs), "{:?}", workloads(&inputs));
}

#[test]
fn a_browser_is_never_game_at_a_low_frame_rate() {
    let inputs = trace(30, |t| {
        as_image(
            second(t, 15.0, 0.97, 1.0, Some(HARDWARE_INDEPENDENT_FLIP)),
            "chrome.exe",
        )
    });
    assert!(never_game(&inputs), "{:?}", workloads(&inputs));
}

#[test]
fn below_10_fps_is_not_game_even_in_flip_mode_at_full_load() {
    let inputs = trace(30, |t| {
        second(t, 8.0, 0.97, 1.0, Some(HARDWARE_INDEPENDENT_FLIP))
    });
    assert!(never_game(&inputs), "{:?}", workloads(&inputs));
}

#[test]
fn a_low_frame_rate_needs_the_games_own_3d_use() {
    let inputs = trace(30, |t| {
        second(t, 15.0, 0.1, 1.0, Some(HARDWARE_INDEPENDENT_FLIP))
    });
    assert!(never_game(&inputs), "{:?}", workloads(&inputs));
}
