//! D19 wired link speed (item 410, gap G-15 of the coverage catalogue; advisor.md §3 D19): a wired Ethernet link that
//! runs at 10 or 100 Mbit/s although the adapter supports 1 Gbit/s or more. Gigabit Ethernet over copper (1000BASE-T,
//! IEEE 802.3 clause 40) needs all four pairs of a category 5 or better cable, and a link whose cable or port cannot
//! carry it falls back to 100 Mbit/s or 10 Mbit/s.
//!
//! Inputs ([`WiredLink`], `perfy-collector` `advice_cmd::wired_links`): per network adapter that has no Wi-Fi signal
//! series and that the inventory does not name Wi-Fi, its newest receive link speed (`net.link.rx`) of the last
//! [`LINK_HOURS`] hours, with the adapter's kind (`net.N.kind`, [`kind_is_wired`]) and its highest speed
//! (`net.N.speed_max`, [`speed_max_bits`]) from the inventory (item 419, sensors.md §12: the interface's type and
//! physical medium, and the highest speed its driver lists in the standardized `*SpeedDuplex` keyword). While either
//! is not recorded (an inventory from before item 419, a driver that lists no speed), a link at 10 or 100 Mbit/s is
//! information that states the reading, since the adapter may be a 100 Mbit/s one, or another kind than Ethernet.
//!
//! Source of the step: Intel, "Ethernet Link Speed Capped at 100 Mbps" (support article 000058908, last reviewed
//! 2021-07-08, read 2026-11-22): a Gigabit adapter "reporting as 100 Mbps is almost certainly a physical issue with the
//! networking equipment", usually the cable; "Cat 6 is preferred to Cat 5e"; "Try different ports on your access
//! point (hub, switch, router)" and power-cycle it; the adapter's setting stays on Auto Negotiation.

use super::date::utc_minute_text;
use super::inputs::Telemetry;
use super::{Check, Evidence, Item, RuleId, Severity, State};
use crate::label::ConfidenceClass;
use perfy_model::time::Timestamp;

/// D19: hours before the evaluation in which the newest link speed is taken.
pub const LINK_HOURS: i64 = 24;

/// The speed that the steps aim at: Gigabit Ethernet, in bit/s.
const GIGABIT: f64 = 1e9;

/// One network adapter other than Wi-Fi with a link speed recorded in the last [`LINK_HOURS`] hours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WiredLink {
    /// When the newest link speed was read.
    pub at: Timestamp,
    /// The newest receive link speed, in bit/s.
    pub bits: f64,
    /// The adapter's highest link speed in bit/s, when the inventory records it (`net.N.speed_max`, item 419).
    pub max_bits: Option<f64>,
    /// Whether the inventory records the adapter as wired Ethernet (`net.N.kind`, item 419); `None` when it records
    /// no kind.
    pub ethernet: Option<bool>,
}

/// The longest `net.N.speed_max` number read, in Mbit/s: 1 Tbit/s ([`usable`]).
const MAX_SPEED_MBPS: u64 = 1_000_000;

/// The highest speed of an inventory `net.N.speed_max` value (`<n> Mbit/s`, whole Mbit/s, item 419), in bit/s;
/// `None` for any other text and for a speed no adapter has (0, above 1 Tbit/s).
pub fn speed_max_bits(text: &str) -> Option<f64> {
    let digits = text.trim().strip_suffix(" Mbit/s")?;
    if digits.is_empty() || digits.len() > 7 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mbps: u64 = digits.parse().ok()?;
    (1..=MAX_SPEED_MBPS)
        .contains(&mbps)
        .then_some(mbps as f64 * 1e6)
}

/// Whether an inventory `net.N.kind` value (item 419) names a wired Ethernet adapter: `Some(true)` for `wired`,
/// `Some(false)` for `wifi` and `other`, `None` for any other text.
pub fn kind_is_wired(text: &str) -> Option<bool> {
    match text.trim() {
        "wired" => Some(true),
        "wifi" | "other" => Some(false),
        _ => None,
    }
}

/// A link speed in words: "100 Mbit/s", "1 Gbit/s", "2.5 Gbit/s".
fn speed_text(bits: f64) -> String {
    if bits >= GIGABIT {
        let g = bits / GIGABIT;
        if (g - g.round()).abs() < 0.05 {
            format!("{:.0} Gbit/s", g.round())
        } else {
            format!("{g:.1} Gbit/s")
        }
    } else if bits >= 1e6 {
        format!("{:.0} Mbit/s", bits / 1e6)
    } else {
        format!("{:.0} kbit/s", bits / 1e3)
    }
}

/// Whether a link runs at one of the fallback speeds of copper Ethernet, 10 or 100 Mbit/s (within 0.5 %).
fn fallback(bits: f64) -> bool {
    [10e6, 100e6].iter().any(|s| (bits - s).abs() <= s * 0.005)
}

/// A speed that can be a reading: above 0 and at most 1 Tbit/s.
fn usable(bits: f64) -> bool {
    bits.is_finite() && bits > 0.0 && bits <= 1e12
}

/// D19 over the link speeds of the network adapters other than Wi-Fi.
pub fn d19(telemetry: &Telemetry) -> Item {
    let mut item = Item::new(RuleId::D19, Check::DayZero, State::InsufficientEvidence, "");
    // Item 530 (BC-977): the adapters whose newest link speed could not be read (a stored block after the newest
    // reading read does not decode) are not among the links: a link read that fell back is still advised, and one that
    // runs below its adapter's speed still said, but no verdict says that no link fell back or that no adapter other
    // than Wi-Fi had a link.
    let unread: Vec<_> = telemetry
        .not_read
        .iter()
        .filter(|n| n.metric == "net.link.rx")
        .collect();
    item.missing.extend(unread.iter().map(|n| n.missing()));
    let not_known = (!unread.is_empty()).then(|| {
        format!(
            "The newest link speed of {} other than Wi-Fi could not be read, so whether {} fell back is not known.",
            if unread.len() == 1 {
                "a network adapter".to_owned()
            } else {
                format!("{} network adapters", unread.len())
            },
            if unread.len() == 1 {
                "its link"
            } else {
                "their links"
            }
        )
    });
    let mut links: Vec<&WiredLink> = telemetry
        .wired_links
        .iter()
        .filter(|l| usable(l.bits))
        .collect();
    if let Some(sentence) = not_known.clone().filter(|_| links.is_empty()) {
        item.summary = sentence;
        return item;
    }
    if links.is_empty() {
        if telemetry.wired_links.is_empty() && telemetry.network.is_some() {
            item.state = State::NotApplicable;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some("the network links are read from Windows".to_owned());
            item.summary = format!(
                "No network adapter other than Wi-Fi had a link in the last {LINK_HOURS} h, so there is no wired \
                 link to check."
            );
        } else {
            item.missing.push(format!(
                "telemetry net.link.rx of the network adapters other than Wi-Fi in the last {LINK_HOURS} h"
            ));
            item.summary = format!(
                "No link speed of a network adapter other than Wi-Fi was recorded in the last {LINK_HOURS} h."
            );
        }
        return item;
    }
    // The same text whatever the order of the input: every field decides a tie.
    links.sort_by(|a, b| {
        let max = |l: &WiredLink| (l.max_bits.is_some(), l.max_bits.unwrap_or(0.0));
        a.bits
            .total_cmp(&b.bits)
            .then(a.at.cmp(&b.at))
            .then(max(a).0.cmp(&max(b).0))
            .then(max(a).1.total_cmp(&max(b).1))
            .then(a.ethernet.cmp(&b.ethernet))
    });
    let (mut slow, mut below, mut unsure, mut fine) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for l in &links {
        let max = l.max_bits.filter(|m| usable(*m));
        let mut line = format!("{} at {}", speed_text(l.bits), utc_minute_text(l.at));
        if let Some(m) = max {
            line.push_str(&format!("; the adapter supports up to {}", speed_text(m)));
        }
        match l.ethernet {
            Some(true) => line.push_str("; wired Ethernet"),
            Some(false) => line.push_str("; not Ethernet"),
            None => line.push_str("; type not recorded"),
        }
        item.evidence.push(Evidence::telemetry("net.link.rx", line));
        // A link at its adapter's highest speed (within 0.5 %) runs as fast as the adapter can.
        let at_max = max.is_some_and(|m| l.bits >= m * 0.995);
        if !fallback(l.bits) || l.ethernet == Some(false) || at_max {
            fine.push(speed_text(l.bits));
        } else if l.ethernet == Some(true) && max.is_some_and(|m| m >= GIGABIT) {
            slow.push((l, max.unwrap_or(GIGABIT)));
        } else if let (Some(true), Some(m)) = (l.ethernet, max) {
            // Item 419: below the highest speed of an adapter of less than 1 Gbit/s (10 Mbit/s on a 100 Mbit/s one),
            // outside the advised rule's source: information that says so, never "fine".
            below.push((l, m));
        } else {
            unsure.push(l);
        }
    }
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some("the link speed is read from Windows".to_owned());
    const WHY: &str = "a wired link falls back to 100 Mbit/s or 10 Mbit/s when its cable is damaged or has fewer \
                       than the four working pairs that 1 Gbit/s needs, or when a port at either end is slower";
    if let Some((l, max)) = slow.first() {
        item.state = State::Advised;
        item.severity = Severity::Info;
        item.summary = format!(
            "A wired Ethernet adapter that supports up to {} is linked at {} (latest reading {}): {WHY}.",
            speed_text(*max),
            speed_text(l.bits),
            utc_minute_text(l.at)
        );
        match slow.len() {
            0 | 1 => {}
            2 => item
                .summary
                .push_str(" 1 more wired adapter runs below its highest speed in the same way."),
            n => item.summary.push_str(&format!(
                " {} more wired adapters run below their highest speed in the same way.",
                n.saturating_sub(1)
            )),
        }
        item.actions = vec![
            "Replace the network cable with one labelled Cat 5e or better (Cat 6 preferred), and check that both \
             plugs click into place."
                .to_owned(),
            "If the link stays slow, plug the cable into another port of the router or switch, one that supports \
             1 Gbit/s, and switch the router or switch off and on again. Leave the adapter's speed setting on Auto \
             Negotiation."
                .to_owned(),
        ];
        item.ceiling = Some(format!(
            "Transfers through this link at most {:.0} times as fast ({} against {}), an upper bound: a connection to \
             the Internet that is slower than the link gains nothing.",
            (GIGABIT.min(*max) / l.bits).floor(),
            speed_text(GIGABIT.min(*max)),
            speed_text(l.bits)
        ));
        item.notes.extend(not_known);
        return item;
    }
    item.state = State::Ok;
    const CABLE_NOTE: &str = "If the adapter and the router or switch support 1 Gbit/s, use a cable labelled Cat 5e or \
                              better (Cat 6 preferred) and try another port of the router or switch.";
    if let Some((l, max)) = below.first() {
        item.summary = format!(
            "A wired Ethernet adapter that supports up to {} is linked at {} (latest reading {}): a wired link runs \
             below its adapter's highest speed when its cable is damaged or a port at either end is slower.",
            speed_text(*max),
            speed_text(l.bits),
            utc_minute_text(l.at)
        );
        item.notes.push(
            "Use a cable labelled Cat 5e or better and try another port of the router or switch, one that supports \
             the adapter's highest speed."
                .to_owned(),
        );
        item.notes.extend(not_known);
        return item;
    }
    if let Some(l) = unsure.first() {
        // Item 419: what is not recorded, the adapter's kind (an inventory from before the kinds) or, for a wired
        // adapter, its highest speed (a driver that lists none).
        item.summary = if l.ethernet == Some(true) {
            format!(
                "A wired Ethernet adapter is linked at {} (latest reading {}): {WHY}. Its driver does not list the \
                 speeds the adapter supports, so Perfy cannot tell whether this link runs below what it could.",
                speed_text(l.bits),
                utc_minute_text(l.at)
            )
        } else {
            format!(
                "A network adapter other than Wi-Fi is linked at {} (latest reading {}): {WHY}. Perfy has not \
                 recorded the adapter's type and highest speed, so it cannot tell whether this link runs below what \
                 it could.",
                speed_text(l.bits),
                utc_minute_text(l.at)
            )
        };
        item.notes.push(CABLE_NOTE.to_owned());
        item.notes.extend(not_known);
        return item;
    }
    // Item 530: with an adapter whose newest link speed could not be read, the links read are evidence and nothing is
    // concluded.
    if let Some(sentence) = not_known {
        item.state = State::InsufficientEvidence;
        item.confidence = None;
        item.why = None;
        item.summary = sentence;
        return item;
    }
    // Item 419: adapters the inventory records as wired are named so. What the check verified is said as such: no
    // wired link is at 100 or 10 Mbit/s below what its adapter supports (a 2.5 Gbit/s adapter at 1 Gbit/s may sit on
    // a port of 1 Gbit/s; Perfy does not judge it).
    let which = if links.iter().all(|l| l.ethernet == Some(true)) {
        "wired network"
    } else {
        "network"
    };
    let other = if which == "network" {
        " other than Wi-Fi"
    } else {
        ""
    };
    const NONE_FELL: &str =
        "no wired link fell back to 100 Mbit/s or 10 Mbit/s below what its adapter supports";
    item.summary = match fine.as_slice() {
        [one] => format!("The {which} adapter{other} is linked at {one}: {NONE_FELL}."),
        many => format!(
            "The {which} adapters{other} are linked at {}: {NONE_FELL}.",
            and_list(many)
        ),
    };
    item
}

/// "A", "A and B", "A, B and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

#[cfg(test)]
#[path = "wired_link_tests.rs"]
mod tests;
