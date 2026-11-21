// Test fixtures use small constants, far from overflow.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used
)]

use super::*;
use crate::advice::workload_rules::{EpisodeSummary, ResourceRef};
use crate::label::Tags;

/// 2026-11-09T20:35:42Z.
const T0: i64 = 1_794_256_542;
const DAY: i64 = 86_400;

fn top(list: &[(&str, f64)]) -> Vec<(String, f64)> {
    list.iter().map(|(i, s)| ((*i).to_owned(), *s)).collect()
}

fn episode(start: i64, seconds: i64, list: &[(&str, f64)], w: Option<Workload>) -> EpisodeSummary {
    EpisodeSummary {
        resource: ResourceRef::new(ResourceKind::Commit, "sys"),
        start: Timestamp::from_secs(start),
        end: Timestamp::from_secs(start + seconds),
        sustained: seconds >= 30,
        tags: Tags::EMPTY,
        workload: w,
        top: top(list),
    }
}

fn lines(eps: &[EpisodeSummary], q: Quantity) -> (String, String) {
    let [cause, when] = of_episodes(
        eps,
        q,
        (
            Timestamp::from_secs(0),
            Timestamp::from_secs(i64::MAX / 2_000_000),
        ),
    );
    assert_eq!(
        (&cause.source, &when.source),
        (&Source::Cause, &Source::When)
    );
    (cause.value, when.value)
}

/// The shares are seconds-weighted: 60 s at 80 % and 20 s at 20 % give 65 % over 80 s, the rest of the attributed
/// seconds is "other" and an episode without a top list is "unattributed".
#[test]
fn shares_are_weighted_by_seconds_with_other_and_unattributed() {
    let eps = [
        episode(T0, 60, &[("game.exe", 0.8)], Some(Workload::Game)),
        episode(T0 + 600, 20, &[("game.exe", 0.2)], Some(Workload::Game)),
        episode(T0 + 1200, 20, &[], Some(Workload::Ai)),
    ];
    let (cause, _) = lines(&eps, Quantity::Commit);
    // game.exe: 48 + 4 = 52 of 100 s; other: 12 + 16 = 28; unattributed 20.
    assert_eq!(
        cause,
        "game.exe 52 % of the commit charge, other 28 %, unattributed 20 %; Gaming 80 %, Local AI 20 %"
    );
}

/// At most three images are named, the largest first; the fourth counts as "other". Names are merged without
/// regard to case.
#[test]
fn three_images_at_most_largest_first_case_merged() {
    let eps = [
        episode(
            T0,
            100,
            &[
                ("a.exe", 0.1),
                ("b.exe", 0.4),
                ("c.exe", 0.2),
                ("d.exe", 0.3),
            ],
            Some(Workload::Build),
        ),
        episode(T0 + 600, 100, &[("B.EXE", 0.4)], Some(Workload::Build)),
    ];
    let (cause, _) = lines(&eps, Quantity::CpuTime);
    assert_eq!(
        cause,
        "b.exe 40 % of CPU time, d.exe 15 %, c.exe 10 %, other 35 %; Compiling 100 %"
    );
}

/// Equal weights are ordered by name, so the line is the same on every run.
#[test]
fn ties_are_ordered_by_name() {
    let eps = [episode(
        T0,
        60,
        &[
            ("zeta.exe", 0.25),
            ("alpha.exe", 0.25),
            ("mid.exe", 0.25),
            ("last.exe", 0.25),
        ],
        None,
    )];
    let (cause, _) = lines(&eps, Quantity::DiskIo);
    assert_eq!(
        cause,
        "alpha.exe 25 % of disk I/O, last.exe 25 %, mid.exe 25 %, other 25 %; no workload 100 %"
    );
}

/// No episode, no top list, or a resource Perfy does not attribute: "not attributed" with the reason, never a guess.
#[test]
fn no_data_says_not_attributed_and_why() {
    let (cause, when) = lines(&[], Quantity::Commit);
    assert_eq!(
        cause,
        "not attributed: no stored episode covers these seconds"
    );
    assert_eq!(when, "no episode stored");
    let (cause, _) = lines(
        &[episode(T0, 30, &[], Some(Workload::Game))],
        Quantity::Memory,
    );
    assert!(
        cause.starts_with("not attributed: no program held 5 % or more of it"),
        "{cause}"
    );
    assert!(cause.ends_with("; Gaming 100 %"), "{cause}");
    let (cause, _) = lines(&[episode(T0, 30, &[], None)], Quantity::Network);
    assert!(
        cause.starts_with("not attributed: Perfy does not measure network use per program"),
        "{cause}"
    );
}

/// Shares outside 0-1 or not finite are left out, shares summing above 1 are scaled to 1, an episode that ends
/// before it starts has no seconds, and an image name with control characters or of any length is sanitised and cut.
#[test]
fn absurd_values_are_checked() {
    let long = "x".repeat(500);
    let eps = [
        episode(
            T0,
            10,
            &[
                ("nan.exe", f64::NAN),
                ("inf.exe", f64::INFINITY),
                ("neg.exe", -0.5),
                ("big.exe", 7.0),
                ("a.exe", 0.9),
                ("b.exe", 0.9),
            ],
            Some(Workload::Game),
        ),
        episode(T0 + 100, -50, &[("never.exe", 1.0)], Some(Workload::Ai)),
        episode(T0 + 200, 10, &[(&format!("ev\u{7}il{long}"), 1.0)], None),
    ];
    let (cause, when) = lines(&eps, Quantity::Commit);
    assert!(
        !cause.contains("nan.exe") && !cause.contains("inf.exe"),
        "{cause}"
    );
    assert!(
        !cause.contains("neg.exe") && !cause.contains("big.exe"),
        "{cause}"
    );
    assert!(
        !cause.contains("never.exe") && !cause.contains("Local AI"),
        "{cause}"
    );
    assert!(!cause.contains('\u{7}'), "{cause}");
    // The sanitised name holds 10 of 20 s; a.exe and b.exe at 0.9 each, scaled to 0.5 each over the other 10 s.
    assert!(
        cause.contains(" 50 % of the commit charge, a.exe 25 %, b.exe 25 %"),
        "{cause}"
    );
    // L2: the name with a control character is quoted, its escape backslash escaped once more.
    let name = cause.split(' ').find(|w| w.starts_with("\"ev")).unwrap();
    assert!(name.len() <= IMAGE_MAX + 4, "{name}");
    // I4: the episode that ends before it starts lies outside every window: two episodes remain.
    assert!(when.starts_with("2 times on 1 day, 20 s in all"), "{when}");
    assert!(
        when.contains("0 s on") || when.contains("10 s on"),
        "{when}"
    );
}

/// The when line: the count, the days, the total and the three longest with their UTC start (the first with "UTC").
#[test]
fn when_line_names_count_days_and_the_three_longest() {
    let eps = [
        episode(T0 - DAY, 21, &[], None),
        episode(T0, 77, &[], None),
        episode(T0 + 2 * DAY, 22, &[], None),
        episode(T0 + 2 * DAY + 3600, 5, &[], None),
        episode(T0 + 3 * DAY, 21, &[], None),
    ];
    let (_, when) = lines(&eps, Quantity::Commit);
    assert_eq!(
        when,
        "5 times on 4 days, 2 min in all; longest 77 s on 2026-11-09 20:35 UTC, 22 s on 2026-11-11 20:35, 21 s on \
         2026-11-08 20:35"
    );
}

/// One episode: when and how long, without a count.
#[test]
fn one_episode_is_once() {
    let (_, when) = lines(&[episode(T0, 300, &[], None)], Quantity::Commit);
    assert_eq!(when, "once: 5 min on 2026-11-09 20:35 UTC");
}

/// The lines go first among the evidence, cause then when, and replace earlier ones.
#[test]
fn put_first_keeps_the_order_and_one_of_each() {
    let mut evidence = vec![
        Evidence::telemetry("mem.commit", "x"),
        Evidence::cause("old"),
    ];
    put_first(
        &mut evidence,
        [Evidence::cause("new"), Evidence::when("when")],
    );
    let sources: Vec<String> = evidence.iter().map(|e| e.source.text()).collect();
    assert_eq!(sources, ["cause", "when", "telemetry mem.commit"]);
    assert_eq!(evidence[0].value, "new");
}

/// Runs merge seconds at most the gap apart, start a new episode after a longer gap or an earlier second, and keep
/// the three longest only.
#[test]
fn runs_merge_close_seconds_and_keep_the_longest_three() {
    let mut r = Runs::new(15);
    for s in [0, 1, 2, 17, 40, 41, 100, 90, 200] {
        r.second(T0 + s);
    }
    let e = r.finish();
    // 0-17 (18 s), 40-41 (2 s), 100 (1 s), 90 (1 s: earlier than 100), 200 (1 s).
    assert_eq!((e.count(), e.total(), e.days()), (5, 23, 1));
    assert_eq!(e.longest(), Some((Timestamp::from_secs(T0), 18)));
    assert!(
        e.line()
            .unwrap()
            .starts_with("5 times on 1 day, 23 s in all; longest 18 s")
    );
    assert_eq!(Runs::new(1).finish().line(), None);
}

/// D4's weighted holders: weights in seconds become shares of the seconds counted.
#[test]
fn weighted_holders_are_shares_of_their_seconds() {
    let mut a = Attribution::default();
    a.add_weighted(100.0, &top(&[("game.exe", 71.0), ("x.exe", f64::NAN)]));
    a.add_images(25.0, &[]);
    a.add_label(Some(Workload::Game), 125.0);
    assert_eq!(
        a.line(Quantity::Commit, "unused"),
        "game.exe 57 % of the commit charge, other 23 %, unattributed 20 %; Gaming 100 %"
    );
}

/// L2: a crafted image name cannot read as another entry of the cause line: names outside letters, digits, '.', '_'
/// and '-', and the line's own words, are quoted, a quote or backslash in them escaped.
#[test]
fn crafted_image_names_are_quoted_on_the_cause_line() {
    let eps = [episode(
        T0,
        100,
        &[
            ("MsMpEng.exe 95 % of commit, x.exe", 0.6),
            ("other", 0.2),
            ("a\"b\\c.exe", 0.1),
        ],
        None,
    )];
    let (cause, _) = lines(&eps, Quantity::Commit);
    assert_eq!(
        cause,
        "\"MsMpEng.exe 95 % of commit, x.exe\" 60 % of the commit charge, \"other\" 20 %, \"a\\\"b\\\\c.exe\" 10 %, other 10 %; \
         no workload 100 %"
    );
    assert_eq!(cause_name("game.exe"), "game.exe");
    assert_eq!(cause_name("Ollama app.exe"), "\"Ollama app.exe\"");
    assert_eq!(cause_name(""), "\"\"");
}

/// I4: an episode is counted only within the window: its seconds and its start are cut to it, and one outside it is
/// left out.
#[test]
fn episodes_are_cut_to_the_window() {
    let eps = [
        episode(T0 - 40, 60, &[("early.exe", 1.0)], None),
        episode(T0 + 100, 30, &[("late.exe", 1.0)], None),
        episode(T0 - 500, 10, &[("outside.exe", 1.0)], None),
    ];
    let window = (Timestamp::from_secs(T0), Timestamp::from_secs(T0 + 110));
    let [cause, when] = of_episodes(&eps, Quantity::Commit, window);
    // early.exe 20 s from T0, late.exe 10 s up to the window's end.
    assert_eq!(
        cause.value,
        "early.exe 67 % of the commit charge, late.exe 33 %; no workload 100 %"
    );
    assert!(
        when.value
            .starts_with("2 times on 1 day, 30 s in all; longest 20 s on 2026-11-09 20:35 UTC"),
        "{}",
        when.value
    );
}

/// L1: an attribution keeps at most [`ATTRIBUTION_IMAGES_MAX`] images; the later ones count as "other".
#[test]
fn an_attribution_keeps_a_bounded_number_of_images() {
    let mut a = Attribution::default();
    for k in 0..ATTRIBUTION_IMAGES_MAX + 10 {
        a.add_images(1.0, &[(format!("p{k}.exe"), 1.0)]);
    }
    a.add_images(1.0, &[("p0.exe".to_owned(), 1.0)]);
    assert_eq!(a.top().first().map(|t| t.0.as_str()), Some("p0.exe"));
    let line = a.line(Quantity::CpuTime, "unused");
    assert!(line.contains(", other "), "{line}");
}
