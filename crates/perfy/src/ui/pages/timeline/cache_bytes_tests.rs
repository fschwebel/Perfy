//! Tests of the bytes the Timeline cache holds (item 310): what an answer counts ([`answer_bytes`]), the bound of the
//! answers kept ([`MAX_BYTES`]), and answers of 31 days per minute.

use super::*;
use crate::ui::source::ErrorKind;
use perfy_wire::advice::{EventKind, MAX_EVENTS, MAX_LINE};
use perfy_wire::timeline::{
    LabelState, MAX_ALSO_ON, MAX_EPISODES, MAX_NAME, MAX_RUNS, MAX_SESSION_LIMITERS, MAX_TAGS,
    MAX_TIMELINE_NOTES, MAX_TOP,
};

/// 2026-10-04T00:00:00Z plus `s` seconds.
fn t(s: i64) -> Timestamp {
    Timestamp::from_secs(1_791_072_000 + s)
}

/// The key of the `i`th range of 31 days per minute.
fn key(i: usize) -> Key {
    let s = i64::try_from(i).unwrap_or(0) * 31 * 86_400;
    Key::of((t(s), t(s + 31 * 86_400)), TimelinePer::Minute, None)
}

fn name(text: &str) -> Name {
    Name::cut(text).expect("a name")
}

fn share(image: &str) -> Share {
    Share {
        name: Line::cut(image),
        share: 0.3,
    }
}

fn empty() -> TimelineReply {
    TimelineReply {
        from: t(0),
        to: t(31 * 86_400),
        per: TimelinePer::Minute,
        workload: None,
        runs: Vec::new(),
        runs_left_out: 0,
        episodes: Vec::new(),
        episodes_left_out: 0,
        sessions: Vec::new(),
        sessions_left_out: 0,
        events: Vec::new(),
        notes: Vec::new(),
    }
}

/// `key` sent as `request` and answered with `reply`, on one connection.
fn answered(c: &mut TimelineCache, key: Key, request: u64, reply: TimelineReply) {
    let on = Some(t(-5));
    let due = c.due(key, on, &LiveLabels::NONE).is_some();
    assert!(due, "{key:?} is to be asked");
    c.sent(key, request, on, false);
    assert!(c.accept(request, Ok(reply), on, &LiveLabels::NONE));
}

/// Item 310: an answer counts the reply with the two counters of its `Arc`, the capacity of each list and the bytes
/// of each name and text it holds; an error, its text.
#[test]
fn an_answer_counts_its_lists_and_texts() {
    let base = size_of::<Answered>() + 2 * size_of::<usize>();
    assert_eq!(answer_bytes(&Ok(Arc::new(empty().into()))), base);
    let mut runs = Vec::with_capacity(2);
    runs.push(TimelineRun {
        from: t(0),
        to: t(60),
        seconds: 60,
        state: LabelState::Limited,
        limiter: Some(name("GPU")),
        also_on: vec![name("CPU_ALL")],
        workload: Some(2),
        confidence: Some(0.8),
        reason: Some(name("DOMINANT_MAX")),
        tags: vec![name("game")],
    });
    let reply = TimelineReply {
        runs,
        episodes: vec![EpisodeLine {
            start: t(0),
            end: t(60),
            resource: name("GPU"),
            sustained: true,
            confidence: 0.8,
            workload: Some(2),
            tags: vec![name("x")],
            top: vec![share("a.exe")],
        }],
        sessions: vec![SessionLine {
            start: t(0),
            end: t(60),
            workload: 2,
            seconds: 60,
            limiters: vec![NameSeconds {
                name: name("GPU"),
                seconds: 50,
            }],
            top: vec![share("b.exe")],
            fps_p50: None,
            fps_p1: None,
        }],
        events: vec![EventLine {
            at: t(30),
            kind: EventKind::Change,
            text: Line::cut("ab"),
        }],
        notes: vec![Line::cut("note")],
        ..empty()
    };
    let names = size_of::<Name>();
    let run = 2 * size_of::<TimelineRun>() + 3 + (names + 7) + 12 + (names + 4);
    let episode = size_of::<EpisodeLine>() + 3 + (names + 1) + (size_of::<Share>() + 5);
    let session =
        size_of::<SessionLine>() + (size_of::<NameSeconds>() + 3) + (size_of::<Share>() + 5);
    let event = size_of::<EventLine>() + 2;
    let note = size_of::<Line>() + 4;
    assert_eq!(
        answer_bytes(&Ok(Arc::new(reply.into()))),
        base + run + episode + session + event + note
    );
    let refused = SourceError::new(ErrorKind::Server, "BadRequest: refused");
    assert_eq!(
        answer_bytes(&Err(refused.clone())),
        refused.detail.capacity()
    );
}

/// 31 days per minute shaped as the development PC's on 2026-12-21, of which only counts and byte totals were read:
/// 2 302 runs, a third of them with a limiter of 7 or 8 bytes, 2.2 tags of 10 bytes per run; 256 episodes, sessions
/// and events (the caps); one note of 170 bytes.
fn month() -> TimelineReply {
    let runs = (0..2_302_i64)
        .map(|i| TimelineRun {
            from: t(i * 19 * 60),
            to: t((i + 1) * 19 * 60),
            seconds: 60,
            state: LabelState::Limited,
            limiter: (i % 3 == 0).then(|| name(if i % 2 == 0 { "CPU_ALL" } else { "GPU 1002" })),
            also_on: Vec::new(),
            workload: Some(3),
            confidence: Some(0.8),
            reason: None,
            tags: (0..if i % 5 == 4 { 3 } else { 2 })
                .map(|k| name(&format!("tag_{:06}", (i + k) % 24)))
                .collect(),
        })
        .collect();
    let at = |i: usize, s: i64| t(i64::try_from(i).unwrap_or(0) * 10_000 + s);
    TimelineReply {
        runs,
        episodes: (0..MAX_EPISODES)
            .map(|i| EpisodeLine {
                start: at(i, 0),
                end: at(i, 600),
                resource: name("CPU_ALL"),
                sustained: true,
                confidence: 0.8,
                workload: Some(3),
                tags: if i % 4 == 0 {
                    Vec::new()
                } else {
                    vec![name("tag_000001")]
                },
                top: vec![share("program_a.exe"), share("program_b.exe")],
            })
            .collect(),
        episodes_left_out: 1_575,
        sessions: (0..MAX_EPISODES)
            .map(|i| SessionLine {
                start: at(i, 0),
                end: at(i, 600),
                workload: 3,
                seconds: 600,
                limiters: vec![NameSeconds {
                    name: name("CPU_ALL"),
                    seconds: 300,
                }],
                top: vec![share("program_a.exe"), share("program_b_longer.exe")],
                fps_p50: None,
                fps_p1: None,
            })
            .collect(),
        sessions_left_out: 53,
        events: (0..MAX_EVENTS)
            .map(|i| EventLine {
                at: at(i, 300),
                kind: EventKind::Change,
                text: Line::cut("display.0.refresh_hz: 60 -> 144 (changed)"),
            })
            .collect(),
        notes: vec![Line::cut(&"n".repeat(170))],
        ..empty()
    }
}

/// A reply filled to every cap of the wire, each name and text at its longest: the most one answer can hold.
fn largest() -> TimelineReply {
    let long_name = |k: usize| name(&format!("{k:0>MAX_NAME$}"));
    let long_line = |k: usize| Line::cut(&format!("{k:0>MAX_LINE$}"));
    let names = |n: usize| (0..n).map(long_name).collect::<Vec<_>>();
    let shares = || {
        (0..MAX_TOP)
            .map(|k| Share {
                name: long_line(k),
                share: 0.5,
            })
            .collect::<Vec<_>>()
    };
    let at = |i: usize, s: i64| t(i64::try_from(i).unwrap_or(0) * 600 + s);
    TimelineReply {
        runs: (0..MAX_RUNS)
            .map(|i| TimelineRun {
                from: at(i, 0),
                to: at(i, 600),
                seconds: 600,
                state: LabelState::Limited,
                limiter: Some(long_name(i)),
                also_on: names(MAX_ALSO_ON),
                workload: Some(3),
                confidence: Some(0.5),
                reason: Some(long_name(i)),
                tags: names(MAX_TAGS),
            })
            .collect(),
        episodes: (0..MAX_EPISODES)
            .map(|i| EpisodeLine {
                start: at(i, 0),
                end: at(i, 600),
                resource: long_name(i),
                sustained: true,
                confidence: 0.5,
                workload: Some(3),
                tags: names(MAX_TAGS),
                top: shares(),
            })
            .collect(),
        sessions: (0..MAX_EPISODES)
            .map(|i| SessionLine {
                start: at(i, 0),
                end: at(i, 600),
                workload: 3,
                seconds: 600,
                limiters: (0..MAX_SESSION_LIMITERS)
                    .map(|k| NameSeconds {
                        name: long_name(k),
                        seconds: 1,
                    })
                    .collect(),
                top: shares(),
                fps_p50: Some(60.0),
                fps_p1: Some(30.0),
            })
            .collect(),
        events: (0..MAX_EVENTS)
            .map(|i| EventLine {
                at: at(i, 300),
                kind: EventKind::Annotation,
                text: long_line(i),
            })
            .collect(),
        notes: (0..MAX_TIMELINE_NOTES).map(long_line).collect(),
        ..empty()
    }
}

/// Item 310: 16 answers of 31 days per minute shaped as the development PC's, decoded from the wire as the window
/// receives them, are all kept, within half of [`MAX_BYTES`]: the bound leaves the answers of real use alone. The
/// reply of the development PC's service counted 833 762 bytes on 2026-12-21.
#[test]
fn sixteen_answers_of_31_days_per_minute_are_all_kept() {
    let wire = perfy_wire::codec::to_bytes(&month()).expect("a valid reply");
    let mut c = TimelineCache::default();
    for i in 0..MAX_ENTRIES {
        let reply: TimelineReply = perfy_wire::codec::from_bytes(&wire).expect("decoded");
        answered(&mut c, key(i), u64::try_from(i).unwrap_or(0) + 1, reply);
    }
    println!(
        "16 answers of 31 days per minute: {} bytes, {} on the wire each",
        c.bytes(),
        wire.len()
    );
    assert_eq!(c.len(), MAX_ENTRIES);
    assert!(c.bytes() <= MAX_BYTES / 2, "{} bytes", c.bytes());
}

/// Item 310: answers filled to every cap of the wire are kept while they hold at most [`MAX_BYTES`] together: 16 of
/// them in turn leave the newest and the one before (before, the 16 were kept: 16 times the bytes of one).
#[test]
fn the_largest_answers_are_kept_within_max_bytes() {
    let largest = {
        let wire = perfy_wire::codec::to_bytes(&largest()).expect("a valid reply");
        assert!(
            wire.len() <= 16 << 20,
            "fits a reply frame: {} bytes",
            wire.len()
        );
        perfy_wire::codec::from_bytes::<TimelineReply>(&wire).expect("decoded")
    };
    let each = answer_bytes(&Ok(Arc::new(largest.clone().into())));
    println!(
        "the largest answer: {each} bytes; 16 of them: {} bytes",
        16 * each
    );
    let mut c = TimelineCache::default();
    for i in 0..MAX_ENTRIES {
        answered(
            &mut c,
            key(i),
            u64::try_from(i).unwrap_or(0) + 1,
            largest.clone(),
        );
        assert!(
            c.bytes() <= MAX_BYTES,
            "{} bytes after {} answers",
            c.bytes(),
            i + 1
        );
        assert!(c.answer(&key(i)).is_some(), "the newest answer is kept");
    }
    assert_eq!(c.len(), MAX_BYTES / each, "{each} bytes each");
}

/// A reply holding `bytes` in one note.
fn sized(bytes: usize) -> TimelineReply {
    TimelineReply {
        notes: vec![Line("n".repeat(bytes))],
        ..empty()
    }
}

/// Item 310: past [`MAX_BYTES`] the least recently asked answer leaves first; a key asked again (after "Refresh")
/// keeps its answer readable while in flight, the newest answer is kept whatever its size, and a late answer of
/// another key does not drive out the answer of the key asked last (the page shown).
#[test]
fn past_max_bytes_the_least_recently_asked_answer_leaves_first() {
    let big = || sized(MAX_BYTES * 2 / 5);
    let mut c = TimelineCache::default();
    answered(&mut c, key(0), 1, big());
    answered(&mut c, key(1), 2, big());
    answered(&mut c, key(2), 3, big());
    assert!(c.answer(&key(0)).is_none(), "the least recently asked");
    assert!(c.answer(&key(1)).is_some() && c.answer(&key(2)).is_some());
    c.refresh();
    let on = Some(t(-5));
    assert!(c.due(key(1), on, &LiveLabels::NONE).is_some());
    c.sent(key(1), 4, on, false);
    answered(&mut c, key(3), 5, big());
    assert!(c.answer(&key(2)).is_none(), "not asked again");
    assert!(
        c.is_pending(&key(1)) && c.answer(&key(1)).is_some(),
        "in flight, readable"
    );
    let huge = sized(MAX_BYTES + 1);
    let huge_bytes = answer_bytes(&Ok(Arc::new(huge.clone().into())));
    answered(&mut c, key(4), 6, huge);
    assert!(c.answer(&key(4)).is_some(), "the newest answer");
    assert!(c.answer(&key(3)).is_none());
    assert!(c.answer(&key(1)).is_some(), "still in flight");
    // Key 1's answer arrives while key 4 is shown.
    assert!(c.accept(4, Ok(sized(10)), on, &LiveLabels::NONE));
    assert!(c.answer(&key(4)).is_some(), "the key asked last stays");
    assert!(c.answer(&key(1)).is_some(), "the answer just taken");
    assert!(c.bytes() <= MAX_BYTES + huge_bytes, "{} bytes", c.bytes());
}
