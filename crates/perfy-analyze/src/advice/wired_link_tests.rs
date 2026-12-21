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

/// When the inventory does not record the adapter's type (an inventory from before item 419), or the driver of a wired
/// adapter lists no speed, a link at 10 or 100 Mbit/s is information that states the reading and what is not known,
/// never advice.
#[test]
fn a_slow_link_of_an_adapter_whose_maximum_is_unknown_is_information() {
    for bits in [10e6, 100e6] {
        let item = eval(vec![link(bits, None, None)]);
        assert_eq!(item.state, State::Ok, "{bits}");
        assert!(item.actions.is_empty() && item.ceiling.is_none());
        assert!(
            item.summary.ends_with(
                "Perfy has not recorded the adapter's type and highest speed, so it cannot tell whether this link \
                 runs below what it could."
            ),
            "{}",
            item.summary
        );
        assert_eq!(item.notes.len(), 1);
        plain(&item);
        let unlisted = eval(vec![link(bits, None, Some(true))]);
        assert_eq!(unlisted.state, State::Ok, "{bits}");
        assert!(
            unlisted.summary.starts_with("A wired Ethernet adapter is linked at")
                && unlisted.summary.ends_with(
                    "Its driver does not list the speeds the adapter supports, so Perfy cannot tell whether this \
                     link runs below what it could."
                ),
            "{}",
            unlisted.summary
        );
        plain(&unlisted);
    }
}

/// An adapter of 100 Mbit/s at most linked at 100 Mbit/s, one that is not Ethernet, and links at other speeds are
/// fine; the text says what was checked (item 419: "fell back to a lower speed" was not true of every such case).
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
         fell back to 100 Mbit/s or 10 Mbit/s below what its adapter supports."
    );
    plain(&item);
}

/// Item 419 (this PC's case): a wired adapter that supports up to 2.5 Gbit/s linked at 1 Gbit/s is ok, named wired, and
/// its highest speed is in the evidence; the text claims no more than the check (a port of 1 Gbit/s gives 1 Gbit/s).
#[test]
fn a_faster_adapter_on_a_gigabit_link_is_ok() {
    let item = eval(vec![link(1e9, Some(2.5e9), Some(true))]);
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "The wired network adapter is linked at 1 Gbit/s: no wired link fell back to 100 Mbit/s or 10 Mbit/s below \
         what its adapter supports."
    );
    assert_eq!(
        item.evidence[0].value,
        "1 Gbit/s at 2026-10-04 11:59 UTC; the adapter supports up to 2.5 Gbit/s; wired Ethernet"
    );
    plain(&item);
}

/// Item 419: a wired adapter of 100 Mbit/s at most linked at 10 Mbit/s runs below its highest speed: information that
/// says so (the advised rule's source covers adapters of 1 Gbit/s or more). Fails on the former code, which called it
/// fine ("no wired link fell back to a lower speed").
#[test]
fn a_link_below_the_highest_speed_of_a_slower_adapter_is_information() {
    let item = eval(vec![link(10e6, Some(100e6), Some(true))]);
    assert_eq!(item.state, State::Ok);
    assert_eq!(
        item.summary,
        "A wired Ethernet adapter that supports up to 100 Mbit/s is linked at 10 Mbit/s (latest reading 2026-10-04 \
         11:59 UTC): a wired link runs below its adapter's highest speed when its cable is damaged or a port at either \
         end is slower."
    );
    assert!(item.actions.is_empty() && item.ceiling.is_none());
    assert_eq!(item.notes.len(), 1);
    plain(&item);
}

/// Two adapters below their highest speed: the second is counted in the summary, in the singular.
#[test]
fn a_second_slow_adapter_is_counted() {
    let item = eval(vec![
        link(100e6, Some(1e9), Some(true)),
        link(100e6, Some(2.5e9), Some(true)),
    ]);
    assert_eq!(item.state, State::Advised);
    assert!(
        item.summary
            .ends_with(" 1 more wired adapter runs below its highest speed in the same way."),
        "{}",
        item.summary
    );
    plain(&item);
}

/// Item 419: the inventory's values, `<n> Mbit/s` and the kind words, and anything else as not known (AGENTS.md §15).
#[test]
fn the_inventory_values_parse_strictly() {
    assert_eq!(speed_max_bits("2500 Mbit/s"), Some(2.5e9));
    assert_eq!(speed_max_bits(" 100 Mbit/s "), Some(1e8));
    assert_eq!(speed_max_bits("1000000 Mbit/s"), Some(1e12));
    for absurd in [
        "",
        "0 Mbit/s",
        "1000001 Mbit/s",
        "18446744073709551616 Mbit/s",
        "-100 Mbit/s",
        "2.5 Gbit/s",
        "2500",
        "2500 mbit/s",
        "NaN Mbit/s",
        "+100 Mbit/s",
        " Mbit/s",
    ] {
        assert_eq!(speed_max_bits(absurd), None, "{absurd:?}");
    }
    assert_eq!(kind_is_wired("wired"), Some(true));
    assert_eq!(kind_is_wired("wifi"), Some(false));
    assert_eq!(kind_is_wired("other"), Some(false));
    for absurd in ["", "Wired", "ethernet", "unknown", "wired other"] {
        assert_eq!(kind_is_wired(absurd), None, "{absurd:?}");
    }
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

/// Item 530 (BC-977): `links` and an adapter whose newest link speed could not be read, with a primary network link.
fn eval_not_read(links: Vec<WiredLink>) -> Item {
    d19(&Telemetry {
        wired_links: links,
        network: Some(NetworkSummary {
            from: Timestamp::from_secs(NOW - 86_400),
            to: Timestamp::from_secs(NOW),
            primary: LinkKind::Other,
            wifi_rssi_median_dbm: None,
            wifi_degraded_episodes: None,
            wan_bound_episodes: None,
            wifi_degraded_days: None,
            episodes_window: None,
        }),
        not_read: vec![crate::advice::inputs::NotRead {
            metric: "net.link.rx".to_owned(),
            entity: "#7".to_owned(),
            seconds: 4 * 3600,
            cause: "net.link.rx: the block of 2026-10-04T08:00:00Z does not decode (bad checksum)"
                .to_owned(),
            oldest: false,
        }],
        ..Telemetry::default()
    })
}

/// Item 530 (BC-977): with an adapter whose newest link speed could not be read, D19 never says that no link fell back
/// or that no adapter other than Wi-Fi had a link; a link read that fell back is still advised, and one that runs
/// below its adapter's speed still said, each with the adapter not read in a note.
#[test]
fn an_adapter_whose_newest_speed_was_not_read_leaves_no_link_judged_fine() {
    const NOT_KNOWN: &str = "The newest link speed of a network adapter other than Wi-Fi could not be read, so whether \
                             its link fell back is not known.";
    for links in [Vec::new(), vec![link(1e9, Some(1e9), Some(true))]] {
        let item = eval_not_read(links.clone());
        assert_eq!(
            item.state,
            State::InsufficientEvidence,
            "{links:?}: {}",
            item.summary
        );
        assert_eq!(item.summary, NOT_KNOWN);
        assert!(item.confidence.is_none());
        assert!(
            item.missing.iter().any(
                |m| m.starts_with("telemetry net.link.rx: 4.0 h of readings could not be read")
            ),
            "{:?}",
            item.missing
        );
        plain(&item);
    }
    for links in [
        vec![link(100e6, Some(1e9), Some(true))],
        vec![link(10e6, Some(100e6), Some(true))],
        vec![link(100e6, None, None)],
    ] {
        let item = eval_not_read(links.clone());
        assert_ne!(item.state, State::InsufficientEvidence, "{links:?}");
        assert!(
            item.notes.iter().any(|n| n == NOT_KNOWN),
            "{:?}",
            item.notes
        );
        plain(&item);
    }
    // BC-3443: a read error of the links (the collector's entry of 0 s) is no PC without a wired link.
    let mut t = Telemetry {
        network: Some(NetworkSummary {
            from: Timestamp::from_secs(NOW - 86_400),
            to: Timestamp::from_secs(NOW),
            primary: LinkKind::Other,
            wifi_rssi_median_dbm: None,
            wifi_degraded_episodes: None,
            wan_bound_episodes: None,
            wifi_degraded_days: None,
            episodes_window: None,
        }),
        ..Telemetry::default()
    };
    assert_eq!(d19(&t).state, State::NotApplicable);
    t.not_read = vec![crate::advice::inputs::NotRead {
        metric: "net.link.rx".to_owned(),
        entity: String::new(),
        seconds: 0,
        cause: "read: SQLite: disk I/O error".to_owned(),
        oldest: false,
    }];
    let item = d19(&t);
    assert_eq!(item.state, State::InsufficientEvidence, "{}", item.summary);
    assert_eq!(
        item.missing,
        ["telemetry net.link.rx: could not be read (read: SQLite: disk I/O error)"]
    );
}
