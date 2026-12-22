//! Tests of the read turns between the Advice evaluation and the relabel: each waits for the other, the Advice
//! wait is bounded, a stop ends a waiting relabel, and under contention the two never hold their turns together.

use super::*;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

/// An evaluation that asks while a relabel step reads waits until the step ends; a relabel step does not start
/// while an evaluation holds its turn.
#[test]
fn each_waits_for_the_other_to_end() {
    let turns = Arc::new(ReadTurns::default());
    let stop = AtomicBool::new(false);
    assert!(turns.take_relabel(&stop));
    let advice = {
        let turns = Arc::clone(&turns);
        std::thread::spawn(move || {
            let turn = turns.advice(ADVICE_WAIT);
            let waited = (turn.waited, turn.late);
            std::thread::sleep(Duration::from_millis(200));
            waited
        })
    };
    while !turns.advice_waits() {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(200));
    turns.release_relabel();
    let t = Instant::now();
    assert!(turns.take_relabel(&stop));
    let relabel_waited = t.elapsed();
    let (advice_waited, late) = advice.join().expect("advice thread");
    turns.release_relabel();
    assert!(
        advice_waited >= Duration::from_millis(150)
            && !late
            && relabel_waited >= Duration::from_millis(100),
        "advice waited {advice_waited:?} (late {late}), the relabel {relabel_waited:?}"
    );
}

/// The evaluation waits at most its bound for a relabel step that does not end, then reads anyway.
#[test]
fn an_evaluation_waits_at_most_its_bound() {
    let turns = ReadTurns::default();
    assert!(turns.take_relabel(&AtomicBool::new(false)));
    let turn = turns.advice(Duration::from_millis(100));
    assert!(
        turn.late
            && turn.waited >= Duration::from_millis(100)
            && turn.waited < Duration::from_secs(5),
        "{turn:?}"
    );
}

/// A stop ends a relabel that waits for an evaluation, without the turn.
#[test]
fn a_stop_ends_a_relabel_waiting_for_its_turn() {
    let turns = Arc::new(ReadTurns::default());
    let stop = Arc::new(AtomicBool::new(false));
    let _turn = turns.advice(ADVICE_WAIT);
    let setter = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
        })
    };
    let t = Instant::now();
    let took = turns.take_relabel(&stop);
    setter.join().expect("setter");
    assert!(
        !took && t.elapsed() < Duration::from_secs(2),
        "{took} after {:?}",
        t.elapsed()
    );
}

/// Under contention (two threads taking turns 400 times each), an evaluation and a relabel step never hold their
/// turns at the same time.
#[test]
fn an_evaluation_and_a_relabel_step_never_read_together() {
    let turns = Arc::new(ReadTurns::default());
    let reading = Arc::new([AtomicU32::new(0), AtomicU32::new(0)]);
    let overlaps = Arc::new(AtomicU32::new(0));
    let work = |me: usize, reading: &[AtomicU32; 2], overlaps: &AtomicU32| {
        reading[me].store(1, Ordering::SeqCst);
        let t = Instant::now();
        while t.elapsed() < Duration::from_micros(200) {
            if reading[1 - me].load(Ordering::SeqCst) != 0 {
                overlaps.fetch_add(1, Ordering::Relaxed);
            }
        }
        reading[me].store(0, Ordering::SeqCst);
    };
    let advice = {
        let (turns, reading, overlaps) = (
            Arc::clone(&turns),
            Arc::clone(&reading),
            Arc::clone(&overlaps),
        );
        std::thread::spawn(move || {
            let mut late = 0;
            for _ in 0..400 {
                let turn = turns.advice(ADVICE_WAIT);
                late += u32::from(turn.late);
                work(0, &reading, &overlaps);
                drop(turn);
                std::thread::yield_now();
            }
            late
        })
    };
    let stop = AtomicBool::new(false);
    for _ in 0..400 {
        assert!(turns.take_relabel(&stop));
        work(1, &reading, &overlaps);
        turns.release_relabel();
        std::thread::yield_now();
    }
    let late = advice.join().expect("advice thread");
    assert_eq!((overlaps.load(Ordering::Relaxed), late), (0, 0));
}

/// Item 563: the kept blocks the relabel leaves with the turns while it rests are freed by an evaluation that takes
/// its turn meanwhile, before it reads; without an evaluation the relabel takes them back.
#[test]
fn an_evaluation_frees_the_parked_blocks_and_the_relabel_takes_them_back_without_one() {
    let stop = AtomicBool::new(false);
    let back = |evaluate: bool| {
        let turns = ReadTurns::default();
        assert!(turns.take_relabel(&stop));
        turns.park(Some(DecodedBlocks::new(1 << 20)));
        turns.release_relabel();
        if evaluate {
            drop(turns.advice(ADVICE_WAIT));
        }
        assert!(turns.take_relabel(&stop));
        turns.unpark().is_some()
    };
    assert_eq!((back(false), back(true)), (true, false));
}

/// Item 563: blocks parked while an evaluation already runs or waits are freed at once, not kept for later.
#[test]
fn blocks_parked_while_an_evaluation_runs_are_freed_at_once() {
    let turns = ReadTurns::default();
    let turn = turns.advice(ADVICE_WAIT);
    turns.park(Some(DecodedBlocks::new(1 << 20)));
    drop(turn);
    assert!(turns.unpark().is_none());
}
