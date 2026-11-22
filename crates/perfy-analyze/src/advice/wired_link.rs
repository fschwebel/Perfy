//! D19 wired link speed (item 410, gap G-15 of the coverage catalogue; advisor.md §3 D19): a wired Ethernet link that
//! runs at 10 or 100 Mbit/s although the adapter supports 1 Gbit/s or more. Gigabit Ethernet over copper (1000BASE-T,
//! IEEE 802.3 clause 40) needs all four pairs of a category 5 or better cable, and a link whose cable or port cannot
//! carry it falls back to 100 Mbit/s or 10 Mbit/s.
//!
//! Inputs ([`WiredLink`], `perfy-collector` `advice_cmd::wired_links`): per network adapter that has no Wi-Fi signal
//! series, its newest receive link speed (`net.link.rx`) of the last [`LINK_HOURS`] hours. The adapter's type and its
//! highest speed are not in the inventory yet (sensors.md §12 lists `net.N.entity` and `net.N.alias` only): until a
//! reading records them, a link at 10 or 100 Mbit/s is information that states the reading, since the adapter may be
//! a 100 Mbit/s one, or another kind of adapter than Ethernet.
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
    /// The adapter's highest link speed in bit/s, when the inventory records it (no reading writes it yet).
    pub max_bits: Option<f64>,
    /// Whether the inventory records the adapter as wired Ethernet; `None` when it records no type (no reading writes
    /// it yet).
    pub ethernet: Option<bool>,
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
    let mut links: Vec<&WiredLink> = telemetry
        .wired_links
        .iter()
        .filter(|l| usable(l.bits))
        .collect();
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
    let (mut slow, mut unsure, mut fine) = (Vec::new(), Vec::new(), Vec::new());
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
        if !fallback(l.bits) || l.ethernet == Some(false) {
            fine.push(speed_text(l.bits));
        } else if l.ethernet == Some(true) && max.is_some_and(|m| m >= GIGABIT) {
            slow.push((l, max.unwrap_or(GIGABIT)));
        } else if max.is_some_and(|m| m < GIGABIT) {
            // An adapter of 100 Mbit/s at most runs at its highest speed.
            fine.push(speed_text(l.bits));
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
        if slow.len() > 1 {
            item.summary.push_str(&format!(
                " {} more wired adapters run below their highest speed in the same way.",
                slow.len().saturating_sub(1)
            ));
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
        return item;
    }
    item.state = State::Ok;
    if let Some(l) = unsure.first() {
        item.summary = format!(
            "A network adapter other than Wi-Fi is linked at {} (latest reading {}): {WHY}. Perfy does not record \
             the adapter's type or its highest speed, so it cannot tell whether this link runs below what it could.",
            speed_text(l.bits),
            utc_minute_text(l.at)
        );
        item.notes.push(
            "If the adapter and the router or switch support 1 Gbit/s, use a cable labelled Cat 5e or better (Cat 6 \
             preferred) and try another port of the router or switch."
                .to_owned(),
        );
        return item;
    }
    item.summary = match fine.as_slice() {
        [one] => format!(
            "The network adapter other than Wi-Fi is linked at {one}: no wired link fell back to a lower speed."
        ),
        many => format!(
            "The network adapters other than Wi-Fi are linked at {}: no wired link fell back to a lower speed.",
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
