//! Tests of the read turns between the Advice evaluation, the Explains and the relabel: each waits for the others, the
//! Advice wait is bounded, an Explain does not read past its deadline, a stop ends a waiting relabel, and under
//! contention no two of them hold their turns together.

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
    while !turns.evaluation_waits() {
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

/// Item 572: an Explain that asks while an Advice evaluation reads waits until the evaluation ends, and an evaluation
/// that asks while an Explain reads waits until the Explain ends; neither reads late.
#[test]
fn an_explain_and_an_evaluation_wait_for_each_other() {
    let turns = Arc::new(ReadTurns::default());
    let evaluation = turns.advice(ADVICE_WAIT);
    let explain = {
        let turns = Arc::clone(&turns);
        std::thread::spawn(move || {
            let asked = Instant::now();
            let turn = turns.explain(asked + Duration::from_secs(30));
            (turn.is_some(), asked.elapsed())
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    drop(evaluation);
    let (explained, explain_waited) = explain.join().expect("explain thread");
    let held = turns.explain(Instant::now() + Duration::from_secs(30));
    let advice = {
        let turns = Arc::clone(&turns);
        std::thread::spawn(move || {
            let turn = turns.advice(ADVICE_WAIT);
            (turn.waited, turn.after_explain, turn.late_explain)
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    drop(held);
    let (advice_waited, after_explain, late_explain) = advice.join().expect("advice thread");
    assert!(
        explained
            && explain_waited >= Duration::from_millis(150)
            && advice_waited >= Duration::from_millis(150)
            && after_explain
            && !late_explain,
        "explain {explained} after {explain_waited:?}; advice after {advice_waited:?} ({after_explain}, \
         late {late_explain})"
    );
}

/// Item 572: an Explain still waiting at its deadline does not read, and once it gives up the relabel takes its turn.
#[test]
fn an_explain_waiting_at_its_deadline_does_not_read_and_leaves_the_relabel_its_turn() {
    let turns = ReadTurns::default();
    let stop = AtomicBool::new(false);
    assert!(turns.take_relabel(&stop));
    let asked = Instant::now();
    let turn = turns.explain(asked + Duration::from_millis(100));
    let waited = asked.elapsed();
    let refused = turn.is_none();
    drop(turn);
    turns.release_relabel();
    assert_eq!(
        (
            refused,
            waited >= Duration::from_millis(100),
            turns.evaluation_waits(),
            turns.take_relabel(&stop)
        ),
        (true, true, false, true),
        "after {waited:?}"
    );
}

/// Item 572: the Advice evaluation waits at most its bound for an Explain that does not end, then reads anyway.
#[test]
fn an_evaluation_waits_at_most_its_bound_for_an_explain() {
    let turns = ReadTurns::default();
    let _explain = turns.explain(Instant::now() + Duration::from_secs(5));
    let turn = turns.advice(Duration::from_millis(100));
    assert!(
        turn.late_explain && !turn.late && turn.waited >= Duration::from_millis(100),
        "{turn:?}"
    );
}

/// Item 572: no relabel step starts while an Explain holds its turn.
#[test]
fn a_relabel_waits_while_an_explain_reads() {
    let turns = Arc::new(ReadTurns::default());
    let stop = Arc::new(AtomicBool::new(false));
    let _explain = turns.explain(Instant::now() + Duration::from_secs(5));
    let setter = {
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
        })
    };
    let took = turns.take_relabel(&stop);
    setter.join().expect("setter");
    assert!(!took);
}

/// Item 572: under contention (four callers' Explains, the Advice evaluation and the relabel, 40 turns each), no two
/// of them read at the same time, so the machine facts of one Explain's range are never held twice; every Explain
/// gets its turn within its deadline and no evaluation reads late.
#[test]
fn explains_of_several_callers_never_read_together() {
    let turns = Arc::new(ReadTurns::default());
    let readers = Arc::new(AtomicU32::new(0));
    let overlaps = Arc::new(AtomicU32::new(0));
    let work = |readers: &AtomicU32, overlaps: &AtomicU32| {
        if readers.fetch_add(1, Ordering::SeqCst) != 0 {
            overlaps.fetch_add(1, Ordering::Relaxed);
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_micros(200) {
            std::hint::spin_loop();
        }
        readers.fetch_sub(1, Ordering::SeqCst);
    };
    let callers: Vec<_> = (0..4)
        .map(|_| {
            let (turns, readers, overlaps) = (
                Arc::clone(&turns),
                Arc::clone(&readers),
                Arc::clone(&overlaps),
            );
            std::thread::spawn(move || {
                let mut refused = 0u32;
                for _ in 0..40 {
                    match turns.explain(Instant::now() + Duration::from_secs(30)) {
                        Some(turn) => {
                            work(&readers, &overlaps);
                            drop(turn);
                        }
                        None => refused += 1,
                    }
                    std::thread::yield_now();
                }
                refused
            })
        })
        .collect();
    let advice = {
        let (turns, readers, overlaps) = (
            Arc::clone(&turns),
            Arc::clone(&readers),
            Arc::clone(&overlaps),
        );
        std::thread::spawn(move || {
            let mut late = 0u32;
            for _ in 0..40 {
                let turn = turns.advice(Duration::from_secs(30));
                late += u32::from(turn.late || turn.late_explain);
                work(&readers, &overlaps);
                drop(turn);
                std::thread::yield_now();
            }
            late
        })
    };
    let stop = AtomicBool::new(false);
    for _ in 0..40 {
        assert!(turns.take_relabel(&stop));
        work(&readers, &overlaps);
        turns.release_relabel();
        std::thread::yield_now();
    }
    let refused: u32 = callers
        .into_iter()
        .map(|c| c.join().expect("caller thread"))
        .sum();
    let late = advice.join().expect("advice thread");
    assert_eq!((overlaps.load(Ordering::Relaxed), refused, late), (0, 0, 0));
}

/// Item 572 (review): an Explain asked once its deadline has passed does not read, even with the turns free (its
/// caller has had the request's timeout), and leaves no evaluation counted.
#[test]
fn an_explain_asked_past_its_deadline_does_not_read_with_the_turns_free() {
    let turns = ReadTurns::default();
    let turn = turns.explain(Instant::now());
    assert_eq!((turn.is_none(), turns.evaluation_waits()), (true, false));
}

/// Two callers that each ask again as soon as their turn ends (an Explain when `explain`, else an Advice evaluation
/// on the query pool), each turn reading 20 ms: whether the relabel, asking once both run, took its turn, and how long
/// it waited. Without its turn after 3 s it gives up.
fn relabel_beside_two_callers_that_ask_again_at_once(explain: bool) -> (bool, Duration) {
    let turns = Arc::new(ReadTurns::default());
    let done = Arc::new(AtomicBool::new(false));
    let turns_ended = Arc::new(AtomicU32::new(0));
    let callers: Vec<_> = (0..2)
        .map(|_| {
            let (turns, done, ended) = (
                Arc::clone(&turns),
                Arc::clone(&done),
                Arc::clone(&turns_ended),
            );
            std::thread::spawn(move || {
                let read = || {
                    std::thread::sleep(Duration::from_millis(20));
                    ended.fetch_add(1, Ordering::SeqCst);
                };
                while !done.load(Ordering::SeqCst) {
                    if explain {
                        if let Some(turn) = turns.explain(Instant::now() + Duration::from_secs(30))
                        {
                            read();
                            drop(turn);
                        }
                    } else if let Some(turn) =
                        turns.advice_by(ADVICE_WAIT, Instant::now() + Duration::from_secs(30))
                    {
                        // The pool Advice's turn (item 602), with a deadline the test never reaches.
                        read();
                        drop(turn);
                    }
                }
            })
        })
        .collect();
    while turns_ended.load(Ordering::SeqCst) < 4 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let setter = {
        let (stop, done) = (Arc::clone(&stop), Arc::clone(&done));
        std::thread::spawn(move || {
            let t = Instant::now();
            while !done.load(Ordering::SeqCst) && t.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(10));
            }
            stop.store(true, Ordering::Relaxed);
        })
    };
    let asked = Instant::now();
    let took = turns.take_relabel(&stop);
    let waited = asked.elapsed();
    turns.release_relabel();
    done.store(true, Ordering::SeqCst);
    for caller in callers {
        caller.join().expect("caller thread");
    }
    setter.join().expect("setter");
    (took, waited)
}

/// Item 572 (review, BC-3626): two callers that each ask an Explain again as soon as theirs ends keep an Explain
/// running or waiting at every moment; the relabel still takes its turn after the Explain that reads when it asks,
/// not after the stream of Explains.
#[test]
fn a_relabel_takes_its_turn_between_the_explains_of_two_callers_that_ask_again_at_once() {
    let (took, waited) = relabel_beside_two_callers_that_ask_again_at_once(true);
    assert!(
        took && waited < Duration::from_secs(1),
        "took {took} after {waited:?}"
    );
}

/// Item 572 (review, BC-3626): the same with two callers' Advice evaluated on the query pool (the background worker
/// did not start), which no schedule spaces either.
#[test]
fn a_relabel_takes_its_turn_between_the_pool_evaluations_of_two_callers_that_ask_again_at_once() {
    let (took, waited) = relabel_beside_two_callers_that_ask_again_at_once(false);
    assert!(
        took && waited < Duration::from_secs(1),
        "took {took} after {waited:?}"
    );
}

/// Item 602 (BC-3625): an Advice turn with a deadline that a relabel step holds past the deadline is not taken: the
/// wait ends at the deadline, not after `ADVICE_WAIT`, and the relabel may take its next turn at once. The blocks
/// parked under the relabel's turn only stand in for "the turn was not taken" (taking it frees them): the relabel
/// worker parks only as it gives its turn back, so in production nothing is parked while a step holds it.
#[test]
fn an_advice_turn_held_past_its_deadline_is_not_taken_and_leaves_the_parked_blocks() {
    let turns = ReadTurns::default();
    let stop = AtomicBool::new(false);
    assert!(turns.take_relabel(&stop));
    turns.park(Some(DecodedBlocks::new(1 << 20)));
    let asked = Instant::now();
    let turn = turns.advice_by(ADVICE_WAIT, asked + Duration::from_millis(100));
    let waited = asked.elapsed();
    let outcome = (
        turn.is_none(),
        turns.evaluation_waits(),
        turns.unpark().is_some(),
    );
    assert_eq!(
        (outcome, waited < Duration::from_secs(2)),
        ((true, false, true), true),
        "waited {waited:?}"
    );
}

/// Item 602: an Advice turn with a deadline is taken when it is free before the deadline, and never once the
/// deadline has passed, even when it is free.
#[test]
fn an_advice_turn_with_a_deadline_is_taken_only_before_it() {
    let turns = ReadTurns::default();
    let before = turns
        .advice_by(ADVICE_WAIT, Instant::now() + ADVICE_WAIT)
        .is_some();
    let after = turns.advice_by(ADVICE_WAIT, Instant::now()).is_some();
    assert_eq!(
        (before, after, turns.evaluation_waits()),
        (true, false, false)
    );
}

/// Two callers that each ask an Explain again as soon as theirs ends (each turn spinning 2 ms, so that the caller
/// that ends a turn is still running when it asks again and finds the mutex first, as a query thread above normal
/// priority does beside a below-normal evaluation), then an Advice evaluation (on the query pool when `pool`) asked
/// with a 3 s bound once both loop: the Explains asked after the evaluation (by their tickets) that took their turn
/// before it, and whether it read beside an Explain. Review 612-tests-1: the turns are compared by the tickets of the
/// requests, recorded as each turn is taken (one turn at a time, so the record's order is the turns' order), not by a
/// count read before the evaluation asks, which also counted the turns taken while the test's thread was descheduled
/// before its request.
fn evaluation_beside_two_callers_that_explain_again_at_once(pool: bool) -> (usize, bool) {
    let turns = Arc::new(ReadTurns::default());
    let done = Arc::new(AtomicBool::new(false));
    let taken: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let callers: Vec<_> = (0..2)
        .map(|_| {
            let (turns, done, taken) = (Arc::clone(&turns), Arc::clone(&done), Arc::clone(&taken));
            std::thread::spawn(move || {
                while !done.load(Ordering::SeqCst) {
                    if let Some(turn) = turns.explain(Instant::now() + Duration::from_secs(30)) {
                        record(&taken, turn.ticket);
                        let t = Instant::now();
                        while t.elapsed() < Duration::from_millis(2) {
                            std::hint::spin_loop();
                        }
                        drop(turn);
                    }
                }
            })
        })
        .collect();
    while recorded(&taken).len() < 4 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let wait = Duration::from_secs(3);
    let turn = if pool {
        turns.advice_by(wait, Instant::now() + Duration::from_secs(30))
    } else {
        Some(turns.advice(wait))
    };
    let (ahead, late_explain) = match &turn {
        Some(t) => {
            let explains = recorded(&taken);
            (
                explains.iter().filter(|&&e| e > t.ticket).count(),
                t.late_explain,
            )
        }
        None => (0, true),
    };
    drop(turn);
    done.store(true, Ordering::SeqCst);
    for caller in callers {
        caller.join().expect("caller thread");
    }
    (ahead, late_explain)
}

/// Records the ticket of a turn taken, while the turn is held.
fn record(taken: &Mutex<Vec<u64>>, ticket: u64) {
    taken
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(ticket);
}

/// The tickets of the turns taken so far, in the order taken.
fn recorded(taken: &Mutex<Vec<u64>>) -> Vec<u64> {
    taken.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Item 603 (BC-3683): an Advice evaluation of the worker that asks while two callers' Explains follow each other
/// takes its turn after the Explains asked before it (item 612), before any Explain asked after it. Before item 603
/// the callers took the turn ahead of the waiting evaluation again and again (20 to 191 Explain turns in measured
/// runs, a delay of tens to hundreds of milliseconds, within its 3 s bound), after which it read alone: it reads beside
/// an Explain only when such a stream outlasts its bound, the case
/// `a_waiting_evaluation_never_reads_beside_an_explain_asked_again_as_the_turn_is_handed_over` shows.
#[test]
fn a_waiting_evaluation_takes_the_next_turn_before_the_explains_of_two_callers_that_ask_again_at_once()
 {
    let (ahead, late_explain) = evaluation_beside_two_callers_that_explain_again_at_once(false);
    assert_eq!(
        (ahead, late_explain),
        (0, false),
        "Explains asked after the evaluation that took their turn before it, and whether it read beside one"
    );
}

/// Item 603 (BC-3683): the same for the Advice evaluated on the query pool (item 602).
#[test]
fn a_waiting_pool_evaluation_takes_the_next_turn_before_the_explains_of_two_callers_that_ask_again_at_once()
 {
    let (ahead, late_explain) = evaluation_beside_two_callers_that_explain_again_at_once(true);
    assert_eq!(
        (ahead, late_explain),
        (0, false),
        "Explains asked after the evaluation that took their turn before it, and whether it read beside one"
    );
}

/// Rounds, of 3, in which an Advice evaluation (on the query pool when `pool`) asked with a 200 ms bound while an
/// Explain reads read beside an Explain (`late_explain`): in each round the caller whose Explain reads ends it and at
/// once asks another, which it holds 400 ms, longer than the evaluation's bound. Without the evaluation's precedence
/// the caller, still running, takes the turn before the evaluation it woke, which then reads beside it when its bound
/// ends.
fn late_reads_beside_an_explain_asked_again_at_once(pool: bool) -> u32 {
    let turns = Arc::new(ReadTurns::default());
    let mut late = 0;
    for _ in 0..3 {
        let first = turns.explain(Instant::now() + Duration::from_secs(30));
        let evaluation = {
            let turns = Arc::clone(&turns);
            std::thread::spawn(move || {
                let wait = Duration::from_millis(200);
                let turn = if pool {
                    turns.advice_by(wait, Instant::now() + Duration::from_secs(30))
                } else {
                    Some(turns.advice(wait))
                };
                turn.is_none_or(|t| t.late_explain)
            })
        };
        until_state(&turns, |s| s.evaluations == 2);
        drop(first);
        if let Some(again) = turns.explain(Instant::now() + Duration::from_secs(30)) {
            std::thread::sleep(Duration::from_millis(400));
            drop(again);
        }
        late += u32::from(evaluation.join().expect("evaluation thread"));
    }
    late
}

/// Item 603 (BC-3683): an Advice evaluation, the worker's or the query pool's, that waits while an Explain reads never
/// reads beside the Explain its caller asks again as the turn is handed over: it takes the turn first and the Explain
/// waits for it. Before the item the caller took the turn again at once and the evaluation read beside its Explain
/// once its bound ended, the path to the summed peaks of analytics.md §12.
#[test]
fn a_waiting_evaluation_never_reads_beside_an_explain_asked_again_as_the_turn_is_handed_over() {
    assert_eq!(
        (
            late_reads_beside_an_explain_asked_again_at_once(false),
            late_reads_beside_an_explain_asked_again_at_once(true)
        ),
        (0, 0)
    );
}

/// Polls `ready` on the turns' state every millisecond, for at most 10 s.
fn until_state(turns: &ReadTurns, ready: impl Fn(&State) -> bool) {
    let t = Instant::now();
    while !ready(&turns.lock()) && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The order in which the relabel, an Advice evaluation and two Explains take the turns handed over when an Explain
/// ends while the relabel, the evaluation and one Explain wait (asked in that order); the other Explain is asked the
/// moment the relabel's step ends, by a thread that runs then (the relabel's own here, as a query thread would).
fn turns_handed_over_after_an_explain_and_a_relabel_step() -> Vec<&'static str> {
    let turns = Arc::new(ReadTurns::default());
    let order = Arc::new(Mutex::new(Vec::new()));
    let took = |name: &'static str, order: &Mutex<Vec<&'static str>>| {
        order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name);
        std::thread::sleep(Duration::from_millis(20));
    };
    let first = turns.explain(Instant::now() + Duration::from_secs(30));
    let relabel = {
        let (turns, order) = (Arc::clone(&turns), Arc::clone(&order));
        std::thread::spawn(move || {
            if turns.take_relabel(&AtomicBool::new(false)) {
                took("relabel", &order);
                turns.release_relabel();
                // Asked at once, while the evaluation the release woke is not running yet.
                if let Some(turn) = turns.explain(Instant::now() + Duration::from_secs(30)) {
                    took("explain", &order);
                    drop(turn);
                }
            }
        })
    };
    until_state(&turns, |s| s.relabel_waits);
    let advice = {
        let (turns, order) = (Arc::clone(&turns), Arc::clone(&order));
        std::thread::spawn(move || {
            let turn = turns.advice(ADVICE_WAIT);
            took("advice", &order);
            drop(turn);
        })
    };
    until_state(&turns, |s| s.evaluations == 2);
    let explain = {
        let (turns, order) = (Arc::clone(&turns), Arc::clone(&order));
        std::thread::spawn(move || {
            if let Some(turn) = turns.explain(Instant::now() + Duration::from_secs(30)) {
                took("explain", &order);
                drop(turn);
            }
        })
    };
    until_state(&turns, |s| s.evaluations == 3);
    drop(first);
    for thread in [relabel, advice, explain] {
        thread.join().expect("thread");
    }
    let order = order.lock().unwrap_or_else(PoisonError::into_inner);
    order.clone()
}

/// Item 603 (BC-3683): when an Explain ends while the relabel, an Advice evaluation and another Explain all wait, the
/// relabel takes its next turn first (it was given it, BC-3626), then the evaluation, then the Explains, the one asked
/// as the relabel's step ends included: before the item that one took the turn ahead of the evaluation the end of the
/// step woke (in about 9 rounds of 10), so the evaluation's place after the relabel's step depended on which thread
/// the scheduler ran first. Three rounds, so that a lost precedence fails the test even when one round's race goes
/// the other way.
#[test]
fn the_relabel_then_a_waiting_evaluation_then_an_explain_take_the_turns_handed_over() {
    let rounds: Vec<_> = (0..3)
        .map(|_| turns_handed_over_after_an_explain_and_a_relabel_step())
        .collect();
    assert_eq!(rounds, [["relabel", "advice", "explain", "explain"]; 3]);
}

/// Item 603: an Advice evaluation that stops waiting without its turn (the pool's, past its deadline) or that reads
/// anyway beside an Explain after its bound no longer holds the Explains back: an Explain asked once the turns are
/// free takes its turn at once.
#[test]
fn an_evaluation_that_stopped_waiting_holds_no_explain_back() {
    let explain_after = |pool: bool| {
        let turns = ReadTurns::default();
        let held = turns.explain(Instant::now() + Duration::from_secs(30));
        if pool {
            let gave_up = turns
                .advice_by(ADVICE_WAIT, Instant::now() + Duration::from_millis(50))
                .is_none();
            assert!(gave_up, "the pool evaluation took a held turn");
        } else {
            drop(turns.advice(Duration::from_millis(50)));
        }
        drop(held);
        turns
            .explain(Instant::now() + Duration::from_millis(500))
            .is_some()
    };
    assert_eq!((explain_after(true), explain_after(false)), (true, true));
}

/// An Advice evaluator (the worker's when `!pool`, else the query pool's) that asks again as soon as its evaluation
/// ends, each reading 50 ms, as the worker does with a reader keeping its four timed slots busy; then three Explains
/// of another reader, one after the other, each with a 2 s deadline: for each, whether it took its turn and how many
/// evaluations asked after it (by their tickets, review 612-tests-1) took their turn before it.
fn explains_beside_back_to_back_evaluations(pool: bool) -> Vec<(bool, usize)> {
    let turns = Arc::new(ReadTurns::default());
    let done = Arc::new(AtomicBool::new(false));
    let taken: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let evaluator = {
        let (turns, done, taken) = (Arc::clone(&turns), Arc::clone(&done), Arc::clone(&taken));
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                let turn = if pool {
                    turns.advice_by(ADVICE_WAIT, Instant::now() + Duration::from_secs(30))
                } else {
                    Some(turns.advice(ADVICE_WAIT))
                };
                if let Some(t) = &turn {
                    record(&taken, t.ticket);
                    std::thread::sleep(Duration::from_millis(50));
                }
                drop(turn);
            }
        })
    };
    while recorded(&taken).len() < 2 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let rounds = (0..3)
        .map(
            |_| match turns.explain(Instant::now() + Duration::from_secs(2)) {
                Some(t) => (
                    true,
                    recorded(&taken).iter().filter(|&&e| e > t.ticket).count(),
                ),
                None => (false, 0),
            },
        )
        .collect();
    done.store(true, Ordering::SeqCst);
    evaluator.join().expect("evaluator thread");
    rounds
}

/// Item 612 (BC-3683): an evaluator that asks again as soon as its evaluation ends (the worker evaluating the timed
/// requests of a reader that keeps its four slots busy, or callers asking the query pool's Advice again) does not
/// keep another reader's Explain waiting beyond one evaluation: no evaluation asked after the Explain takes its turn
/// before it, so with one evaluator the Explain waits at most for the evaluation that reads or waits as it asks. With
/// item 603's precedence every waiting evaluation went first, so the evaluator, asking again before the woken Explain
/// ran, kept it waiting until its deadline (`Timeout`).
#[test]
fn an_evaluator_asking_again_at_once_keeps_an_explain_waiting_for_one_evaluation_at_most() {
    let worker = explains_beside_back_to_back_evaluations(false);
    let pool = explains_beside_back_to_back_evaluations(true);
    let bounded = |rounds: &[(bool, usize)]| rounds.iter().all(|&(took, ahead)| took && ahead == 0);
    assert_eq!(
        (bounded(&worker), bounded(&pool)),
        (true, true),
        "worker {worker:?}, pool {pool:?} (took the turn, evaluations asked after it that went first)"
    );
}

/// Item 612: the evaluations and Explains that wait take the turn in the order they asked: while a relabel step
/// holds the turn, an Explain asks, then an Advice evaluation; when the step ends the Explain reads first.
#[test]
fn an_explain_asked_before_an_evaluation_takes_the_turn_first() {
    let turns = Arc::new(ReadTurns::default());
    let order = Arc::new(Mutex::new(Vec::new()));
    let stop = AtomicBool::new(false);
    assert!(turns.take_relabel(&stop));
    let took = |name: &'static str, order: &Mutex<Vec<&'static str>>| {
        order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name);
        std::thread::sleep(Duration::from_millis(20));
    };
    let explain = {
        let (turns, order) = (Arc::clone(&turns), Arc::clone(&order));
        std::thread::spawn(move || {
            if let Some(turn) = turns.explain(Instant::now() + Duration::from_secs(30)) {
                took("explain", &order);
                drop(turn);
            }
        })
    };
    until_state(&turns, |s| s.evaluations == 1);
    let advice = {
        let (turns, order) = (Arc::clone(&turns), Arc::clone(&order));
        std::thread::spawn(move || {
            let turn = turns.advice(ADVICE_WAIT);
            took("advice", &order);
            drop(turn);
        })
    };
    until_state(&turns, |s| s.evaluations == 2);
    turns.release_relabel();
    for thread in [explain, advice] {
        thread.join().expect("thread");
    }
    let order = order.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*order, ["explain", "advice"]);
}

/// Item 612: an Explain that stops waiting at its deadline, and an evaluation that reads anyway after its bound, leave
/// the order of arrival: a later Explain asked once the turns are free takes its turn at once instead of waiting
/// behind them.
#[test]
fn a_reader_that_stopped_waiting_holds_no_later_explain_back() {
    let turns = ReadTurns::default();
    let held = turns.explain(Instant::now() + Duration::from_secs(30));
    let gave_up = turns
        .explain(Instant::now() + Duration::from_millis(50))
        .is_none();
    drop(turns.advice(Duration::from_millis(50)));
    drop(held);
    let later = turns
        .explain(Instant::now() + Duration::from_millis(500))
        .is_some();
    assert_eq!(
        (gave_up, later, turns.evaluation_waits()),
        (true, true, false)
    );
}
