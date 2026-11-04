//! GAME across a change of the foreground (next step 29, GAME-FOCUS; analytics.md §4 rule 2): a game on one screen
//! keeps GAME while Perfy's own window is in front on another screen, as long as the game keeps presenting frames;
//! another foreground keeps it for a short grace only. Synthetic: no recorded trace of a two-screen session exists.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::traces::presenting_second;
use common::*;
use perfy_analyze::SecondInput;
use perfy_analyze::signals::ProcessGpu;
use perfy_analyze::workload::Workload;

const PERFY: u32 = 600;
const EDITOR: u32 = 601;

/// A second of an unmapped game presenting at 60 fps with dGPU 3D .6, Game Mode off (so only the presenting
/// fallback can confirm GAME), and Perfy's window and an editor running.
fn playing(t: i64) -> SecondInput {
    let mut i = presenting_second(t, 16.7, 12.0, 0.6);
    i.session.game_mode = Some(false);
    add(
        &mut i,
        [
            on_dgpu(
                process(PERFY, "perfy.exe", 0.05),
                ProcessGpu {
                    util_3d: 0.02,
                    ..ProcessGpu::default()
                },
            ),
            process(EDITOR, "notepad.exe", 0.01),
        ],
    );
    i
}

/// The same second with `fg` in front; the game still presents (its capture is held or in its tail).
fn behind(t: i64, fg: u32) -> SecondInput {
    let mut i = playing(t);
    i.session.foreground = Some(key(fg));
    i
}

fn workloads(inputs: &[SecondInput]) -> Vec<Option<Workload>> {
    run(inputs).0.iter().map(|l| l.workload).collect()
}

#[test]
fn a_game_keeps_game_for_two_minutes_while_perfy_is_in_front_and_presents() {
    let mut inputs: Vec<SecondInput> = (0..20).map(playing).collect();
    inputs.extend((20..140).map(|t| behind(t, PERFY)));
    let w = workloads(&inputs);
    assert_eq!(w[19], Some(Workload::Game), "confirmed in front");
    assert!(
        w[20..].iter().all(|x| *x == Some(Workload::Game)),
        "{:?}",
        &w[20..]
    );
}

#[test]
fn another_foreground_ends_game_after_the_five_second_grace() {
    let mut inputs: Vec<SecondInput> = (0..20).map(playing).collect();
    inputs.extend((20..40).map(|t| behind(t, EDITOR)));
    let w = workloads(&inputs);
    assert!(
        w[20..25].iter().all(|x| *x == Some(Workload::Game)),
        "{:?}",
        &w[20..26]
    );
    assert!(
        w[25..].iter().all(|x| *x != Some(Workload::Game)),
        "{:?}",
        &w[25..]
    );
}

#[test]
fn perfy_in_front_without_the_games_frames_ends_game() {
    let mut inputs: Vec<SecondInput> = (0..20).map(playing).collect();
    inputs.extend((20..30).map(|t| {
        let mut i = behind(t, PERFY);
        i.frames = None;
        i
    }));
    let w = workloads(&inputs);
    assert!(w[20..].iter().all(|x| *x != Some(Workload::Game)), "{w:?}");
}

#[test]
fn perfy_in_front_never_confirms_a_game_that_was_not_game() {
    let inputs: Vec<SecondInput> = (0..30).map(|t| behind(t, PERFY)).collect();
    let w = workloads(&inputs);
    assert!(w.iter().all(|x| *x != Some(Workload::Game)), "{w:?}");
}
