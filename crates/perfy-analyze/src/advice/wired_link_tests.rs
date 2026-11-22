// Test fixtures use small constants, far from overflow, and index lists whose length they assert.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use crate::advice::inputs::{LinkKind, NetworkSummary};
use crate::advice::words;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;

fn link(bits: f64, max_bits: Option<f64>, ethernet: Option<bool>) -> WiredLink {
    WiredLink {
        at: Timestamp::from_secs(NOW - 60),
        bits,
        max_bits,
        ethernet,
    }
}

fn eval(links: Vec<WiredLink>) -> Item {
    d19(&Telemetry {
        wired_links: links,
        ..Telemetry::default()
    })
}

fn plain(item: &Item) {
    for t in item.user_texts() {
        assert_eq!(words::problems(t), Vec::<String>::new(), "{t}");
    }
}

/// G-15: a wired Ethernet adapter of 1 Gbit/s linked at 100 Mbit/s is advised (Info) with the cable and port steps
/// (Intel's guidance) and a ceiling that says it is an upper bound.
#[test]
fn a_gigabit_adapter_at_100_mbit_s_is_advised_with_the_cable_and_the_port() {
    let item = eval(vec![link(100e6, Some(1e9), Some(true))]);
    assert_eq!(
        (item.state, item.severity),
        (State::Advised, Severity::Info)
    );
    assert_eq!(
        item.summary,
        "A wired Ethernet adapter that supports up to 1 Gbit/s is linked at 100 Mbit/s (latest reading 2026-10-04 \
         11:59 UTC): a wired link falls back to 100 Mbit/s or 10 Mbit/s when its cable is damaged or has fewer than \
         the four working pairs that 1 Gbit/s needs, or when a port at either end is slower."
    );
    assert!(
        item.actions[0].starts_with("Replace the network cable with one labelled Cat 5e or better")
    );
    assert_eq!(
        item.ceiling.as_deref(),
        Some(
            "Transfers through this link at most 10 times as fast (1 Gbit/s against 100 Mbit/s), an upper bound: a \
             connection to the Internet that is slower than the link gains nothing."
        )
    );
    plain(&item);
    // Followed: the link runs at 1 Gbit/s.
    let after = eval(vec![link(1e9, Some(1e9), Some(true))]);
    assert_eq!(after.state, State::Ok);
}

/// The inventory records neither the adapter's type nor its highest speed yet: a link at 10 or 100 Mbit/s is
/// information that states the reading, never advice.
#[test]
fn a_slow_link_of_an_adapter_whose_maximum_is_unknown_is_information() {
    for bits in [10e6, 100e6] {
        let item = eval(vec![link(bits, None, None)]);
        assert_eq!(item.state, State::Ok, "{bits}");
        assert!(item.actions.is_empty() && item.ceiling.is_none());
        assert!(
            item.summary.ends_with(
                "Perfy does not record the adapter's type or its highest speed, so it cannot tell whether this link \
                 runs below what it could."
            ),
            "{}",
            item.summary
        );
        assert_eq!(item.notes.len(), 1);
        plain(&item);
    }
}

/// An adapter of 100 Mbit/s at most, one that is not Ethernet, and links at other speeds are fine.
#[test]
fn links_at_their_highest_speed_are_fine() {
    let item = eval(vec![
        link(100e6, Some(100e6), Some(true)),
        link(2.5e9, None, None),
        link(100e6, None, Some(false)),
    ]);
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "The network adapters other than Wi-Fi are linked at 100 Mbit/s, 100 Mbit/s and 2.5 Gbit/s: no wired link \
         fell back to a lower speed."
    );
    plain(&item);
}

#[test]
fn without_a_wired_link_the_check_does_not_apply_or_lacks_evidence() {
    let none = eval(Vec::new());
    assert_eq!(none.state, State::InsufficientEvidence);
    assert!(!none.missing.is_empty());
    let wifi_only = d19(&Telemetry {
        network: Some(NetworkSummary {
            from: Timestamp::from_secs(NOW - 86_400),
            to: Timestamp::from_secs(NOW),
            primary: LinkKind::WiFi,
            wifi_rssi_median_dbm: Some(-58),
            wifi_degraded_episodes: None,
            wan_bound_episodes: None,
            wifi_degraded_days: None,
            episodes_window: None,
        }),
        ..Telemetry::default()
    });
    assert_eq!(wifi_only.state, State::NotApplicable);
    plain(&wifi_only);
}

/// AGENTS.md §15: speeds no link reports (NaN, infinities, 0, negative, above 1 Tbit/s) are left out and never fire.
#[test]
fn absurd_speeds_are_left_out() {
    for bits in [f64::NAN, f64::INFINITY, 0.0, -100e6, 1e15] {
        let item = eval(vec![link(bits, Some(bits), Some(true))]);
        assert_eq!(item.state, State::InsufficientEvidence, "{bits}");
    }
    let item = eval(vec![link(100e6, Some(f64::NAN), Some(true))]);
    assert_eq!(item.state, State::Ok, "an unusable maximum is not known");
}

/// The text does not depend on the order of the links.
#[test]
fn the_order_of_the_links_does_not_change_the_text() {
    let a = vec![link(1e9, None, None), link(100e6, Some(1e9), Some(true))];
    let mut b = a.clone();
    b.reverse();
    assert_eq!(eval(a), eval(b));
}
