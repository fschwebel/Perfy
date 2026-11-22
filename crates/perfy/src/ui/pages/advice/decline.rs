//! Declined advice items (251 ADVICE-DECLINE, DEC-208; ui.md §3.7): an item the user declined leaves the list, its
//! count and the side-bar badge and is listed under "Declined" ("declined on 2026-11-15; comes back by itself if
//! ...") until the user undoes it, or until its finding changes enough to be a different finding: another device, a
//! higher severity, or (D-18, item 393) a workload or cross-workload item that becomes advice after it was declined
//! as an early signal or as information.
//!
//! A decline is kept in the window's own per-user settings (`ui.toml`, `[advice] declined`, `prefs`), keyed by the
//! item's id (its rule and check, "D2 stability watch", "GAME.vram"), with the UTC date, a fingerprint of the devices
//! the finding names and the finding's level. `perfy report` reads the same store.
//!
//! - The fingerprint (FNV-1a, 64 bits) covers the item's id and, from its inventory evidence, each device the
//!   finding is about (`gpu.1`, `disk.0`, `memory.2`, `display.0`, `path.001`: a family and an instance) with the
//!   identity of that device where the evidence carries it (a name, model, part number, PCI device, slot locator or
//!   folder). Readings that change from one evaluation to the next (telemetry shares, facts, dates) are not in it, so
//!   that a decline holds while the same device keeps the same finding. Inventory evidence is the one form in which
//!   an item names a device on the wire: a workload or cross-workload item has no resource field, so its device
//!   counts when its evidence names it (GAME.display's `display.0`, AI.membw's `memory.0`); a drive named only inside
//!   a summary sentence (GAME.disk, X.nvme, X.hdd) is not read out of the wording, which would bring declined items
//!   back whenever the analysis rewords them.
//! - The level ([`level`]) of a setup check is its severity (Info 0, Warning 1, Critical 2) twice, plus one
//!   for an Alert. A workload or cross-workload item has no severity: its level is its phase (D-18), -1 while it is
//!   not to act on (an early signal, or information) and 0 once it is advice. A higher level brings the item back; a
//!   lower one keeps it declined.
//!
//! Declines stored before item 393 keep working: their form is the same, and their level was 0 for every workload
//! and cross-workload item, which reads as declined at the advice phase. That reading never brings back an item
//! that stayed the same (declined as an early signal, it is still at or below the advice level); the other reading,
//! an early signal, would bring back at its next evaluation every advised item declined before the change. An item
//! declined as an early signal before the change therefore stays declined when it becomes advice: the stored form
//! cannot tell. A build before item 393 refuses the level -1 and shows that item again (the safe side).
//!
//! A stored line that does not parse is dropped (the item shows again, the safe side).

use perfy_wire::advice::{AdviceItem, ItemSeverity, ItemState};
use std::collections::BTreeMap;

/// Most declines kept; beyond it the oldest go.
pub const MAX_DECLINED: usize = 128;

/// Longest stored item id, bytes.
pub const MAX_ID: usize = 128;

/// One declined item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declined {
    /// The UTC date of the decline, `YYYY-MM-DD`.
    pub date: String,
    /// The fingerprint of the finding when it was declined ([`fingerprint`]).
    pub fingerprint: u64,
    /// The level of the finding when it was declined ([`level`]): -1 to 5.
    pub level: i8,
}

/// The declined items, by [`key`].
pub type Declines = BTreeMap<String, Declined>;

/// The key of an item: its id without control characters, at most [`MAX_ID`] bytes (cut at a character boundary).
pub fn key(item: &AdviceItem) -> String {
    let mut out = String::new();
    for c in item.id.as_str().chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_ID {
            break;
        }
        out.push(c);
    }
    out
}

/// The lowest and highest stored level.
const LEVELS: std::ops::RangeInclusive<i8> = -1..=5;

/// The level of a finding. A setup check: its severity twice (Info 0, Warning 1, Critical 2), plus one for an Alert
/// (DEC-208). A workload or cross-workload item, which has no severity: its phase (D-18), -1 while it is not to act
/// on (an early signal, or information) and 0 once it is advice (1 for an alert, which these items never are).
pub fn level(item: &AdviceItem) -> i8 {
    let alert = i8::from(item.state == ItemState::Alert);
    match item.severity {
        Some(severity) => {
            let severity: i8 = match severity {
                ItemSeverity::Info => 0,
                ItemSeverity::Warning => 1,
                ItemSeverity::Critical => 2,
            };
            severity * 2 + alert
        }
        None if super::to_act_on(item) => alert,
        None => -1,
    }
}

/// The inventory fields that name a device (its identity), whose values go into the fingerprint.
const IDENTITY_FIELDS: [&str; 6] = ["name", "model", "part_number", "device", "locator", "dir"];

/// The device an inventory key is about, `family.N` (`gpu.1.bar_max` is `gpu.1`), and the key's last field.
fn device_of(key: &str) -> Option<(&str, &str)> {
    let mut end = 0;
    for (n, part) in key.split('.').enumerate() {
        end += part.len() + usize::from(n > 0);
        if n > 0 && !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
            let field = key.rsplit('.').next().unwrap_or("");
            return key.get(..end).map(|d| (d, field));
        }
    }
    None
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash ^= u64::from(*b);
        *hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    // A separator, so that ("ab", "c") and ("a", "bc") differ.
    *hash ^= 0xff;
    *hash = hash.wrapping_mul(0x0100_0000_01b3);
}

/// The devices of an item's inventory evidence (`gpu.1`, `path.001`), each with the identity its evidence line carries
/// when the line is an identity field (`gpu.1.name`), in the evidence's order.
fn devices(item: &AdviceItem) -> Vec<(&str, Option<&str>)> {
    item.evidence
        .iter()
        .filter_map(|e| {
            let k = e.source.as_str().strip_prefix("inventory ")?;
            let (device, field) = device_of(k)?;
            Some((
                device,
                IDENTITY_FIELDS.contains(&field).then_some(e.value.as_str()),
            ))
        })
        .collect()
}

/// The fingerprint of a finding: its id, and the devices of its inventory evidence with their identity.
pub fn fingerprint(item: &AdviceItem) -> u64 {
    let mut parts: Vec<String> = Vec::new();
    for (device, identity) in devices(item) {
        parts.push(device.to_owned());
        if let Some(identity) = identity {
            parts.push(format!("{device}={identity}"));
        }
    }
    parts.sort();
    parts.dedup();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    fnv(&mut hash, key(item).as_bytes());
    for p in &parts {
        fnv(&mut hash, p.as_bytes());
    }
    hash
}

/// The decline of `item` when it still holds: the same fingerprint and no higher level.
pub fn holding<'a>(declines: &'a Declines, item: &AdviceItem) -> Option<&'a Declined> {
    declines
        .get(&key(item))
        .filter(|d| d.fingerprint == fingerprint(item) && level(item) <= d.level)
}

/// What brings a declined item back by itself, besides Undo (T5-05, D-18), as what follows "if it": "concerns another
/// device" ("another folder" when its devices are PATH folders) while its fingerprint covers a device; for a setup
/// check, "becomes more severe" below Critical and "becomes an alert" while it is none; for a workload or
/// cross-workload item declined before it was advice, "becomes advice". `level` is the level the decline holds: the
/// item's [`level`] when it was declined.
pub fn returns(item: &AdviceItem, level: i8) -> Vec<&'static str> {
    let mut out = Vec::new();
    let devices = devices(item);
    if !devices.is_empty() {
        let folders = devices.iter().all(|(d, _)| d.starts_with("path."));
        out.push(if folders {
            "concerns another folder"
        } else {
            "concerns another device"
        });
    }
    if item.severity.is_some() {
        if level < 4 {
            out.push("becomes more severe");
        }
        if level.rem_euclid(2) == 0 {
            out.push("becomes an alert");
        }
    } else if level < 0 {
        out.push("becomes advice");
    }
    out
}

/// "a", "a or b", "a, b or c".
fn either(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// The hover text of "Decline" in an item's open row (T5-05, D-18): what declining does, and what brings the item back
/// by itself ([`returns`] at the item's level now).
pub fn hover(item: &AdviceItem) -> String {
    let back = returns(item, level(item));
    if back.is_empty() {
        "Hides this item until you undo it under Declined".to_owned()
    } else {
        format!(
            "Hides this item until you undo it under Declined. It also comes back by itself if it {}",
            either(&back)
        )
    }
}

/// What a line under Declined says after its date (D-18): "comes back by itself if it becomes advice", or "comes back
/// only when you undo it" when nothing else brings it back ([`returns`] at the level the decline holds).
pub fn back_text(item: &AdviceItem, declined: &Declined) -> String {
    let back = returns(item, declined.level);
    if back.is_empty() {
        "comes back only when you undo it".to_owned()
    } else {
        format!("comes back by itself if it {}", either(&back))
    }
}

/// Declines `item` on `date` (`YYYY-MM-DD`, UTC); beyond [`MAX_DECLINED`] the oldest decline goes.
pub fn decline(declines: &mut Declines, item: &AdviceItem, date: &str) {
    let k = key(item);
    if k.is_empty() {
        return;
    }
    declines.insert(
        k,
        Declined {
            date: date.to_owned(),
            fingerprint: fingerprint(item),
            level: level(item),
        },
    );
    while declines.len() > MAX_DECLINED {
        let oldest = declines
            .iter()
            .min_by(|a, b| a.1.date.cmp(&b.1.date))
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                declines.remove(&k);
            }
            None => break,
        }
    }
}

/// Whether `date` is a stored date: `YYYY-MM-DD` in digits.
fn is_date(date: &str) -> bool {
    let b = date.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// The stored line of a decline: "<date> <fingerprint, 16 hex digits> <level, -1 to 5> <key>" (the key last: it may
/// hold spaces). The form is the one of DEC-208; the level -1 came with item 393 (D-18).
pub fn line(key: &str, d: &Declined) -> String {
    format!("{} {:016x} {} {key}", d.date, d.fingerprint, d.level)
}

/// A stored line read back; `None` for anything else.
pub fn parse_line(text: &str) -> Option<(String, Declined)> {
    let mut parts = text.splitn(4, ' ');
    let date = parts.next()?;
    let fingerprint = parts.next()?;
    let level = parts.next()?;
    let key = parts.next()?;
    if !is_date(date)
        || fingerprint.len() != 16
        || key.is_empty()
        || key.len() > MAX_ID
        || key.chars().any(char::is_control)
    {
        return None;
    }
    Some((
        key.to_owned(),
        Declined {
            date: date.to_owned(),
            fingerprint: u64::from_str_radix(fingerprint, 16).ok()?,
            level: level.parse::<i8>().ok().filter(|l| LEVELS.contains(l))?,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::advice::{EvidenceLine, Line};

    fn item(id: &str) -> AdviceItem {
        AdviceItem {
            id: Line(id.to_owned()),
            title: Line("Title".to_owned()),
            state: ItemState::Advised,
            state_text: Line(String::new()),
            severity: Some(ItemSeverity::Warning),
            cost: None,
            confidence: None,
            score: None,
            summary: Line("A finding.".to_owned()),
            evidence: vec![
                ev("inventory disk.1.model", "Drive A"),
                ev("inventory disk.1.fill", "91 %"),
                ev("telemetry disk.busy", "12 %"),
            ],
            missing: Vec::new(),
            after: Vec::new(),
            actions: Vec::new(),
            purchase: None,
            ceiling: None,
            sources: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn ev(source: &str, value: &str) -> EvidenceLine {
        EvidenceLine {
            source: Line(source.to_owned()),
            value: Line(value.to_owned()),
        }
    }

    /// A workload item as the service sends it: no severity, telemetry evidence only.
    fn workload(id: &str, state: ItemState) -> AdviceItem {
        AdviceItem {
            severity: None,
            state,
            evidence: vec![
                ev(
                    "telemetry label.role.vram",
                    "graphics memory under pressure 6.2 % of gaming time",
                ),
                ev(
                    "telemetry data period",
                    "16 h of gaming in 4 sessions on 4 days",
                ),
            ],
            ..item(id)
        }
    }

    /// DEC-208: a decline holds while the finding is the same; another device, another identity at the same place
    /// or a higher level brings the item back; changing readings and a lower level do not.
    #[test]
    fn a_decline_holds_until_the_finding_changes() {
        let mut declines = Declines::new();
        let declined = item("D11");
        decline(&mut declines, &declined, "2026-11-15");
        assert!(holding(&declines, &declined).is_some());
        let mut readings = declined.clone();
        readings.evidence[1].value = Line("95 %".to_owned());
        readings.evidence[2].value = Line("40 %".to_owned());
        readings.summary = Line("Another wording.".to_owned());
        assert!(holding(&declines, &readings).is_some(), "readings change");
        let mut lower = declined.clone();
        lower.severity = Some(ItemSeverity::Info);
        assert!(holding(&declines, &lower).is_some(), "a lower severity");
        let mut other_device = declined.clone();
        other_device.evidence[0].source = Line("inventory disk.2.model".to_owned());
        assert!(holding(&declines, &other_device).is_none(), "another disk");
        let mut swapped = declined.clone();
        swapped.evidence[0].value = Line("Drive B".to_owned());
        assert!(holding(&declines, &swapped).is_none(), "another model");
        let mut higher = declined.clone();
        higher.severity = Some(ItemSeverity::Critical);
        assert!(holding(&declines, &higher).is_none(), "a higher severity");
        let mut alert = declined.clone();
        alert.state = ItemState::Alert;
        assert!(holding(&declines, &alert).is_none(), "an alert");
        assert!(holding(&declines, &item("D6")).is_none(), "another item");
    }

    /// D-18: a workload or cross-workload item declined as an early signal (or as information) holds while it stays
    /// one and comes back once it is advice; declined as advice, it holds whatever its phase. Readings that change
    /// keep it declined.
    #[test]
    fn a_workload_item_declined_before_it_was_advice_comes_back_once_it_is() {
        let mut declines = Declines::new();
        let early = workload("GAME.vram", ItemState::EarlySignal);
        assert_eq!(level(&early), -1);
        decline(&mut declines, &early, "2026-11-15");
        assert!(
            holding(&declines, &early).is_some(),
            "the same early signal"
        );
        let mut readings = early.clone();
        readings.evidence[0].value =
            Line("graphics memory under pressure 9 % of gaming time".to_owned());
        readings.summary = Line("Another wording.".to_owned());
        assert!(holding(&declines, &readings).is_some(), "readings change");
        let information = workload("GAME.vram", ItemState::Ok);
        assert!(holding(&declines, &information).is_some(), "information");
        let advised = workload("GAME.vram", ItemState::Advised);
        assert_eq!(level(&advised), 0);
        assert!(holding(&declines, &advised).is_none(), "advice now");
        let mut declines = Declines::new();
        decline(&mut declines, &advised, "2026-11-15");
        assert!(holding(&declines, &advised).is_some(), "the same advice");
        assert!(
            holding(&declines, &early).is_some(),
            "back to an early signal"
        );
    }

    /// D-18: a decline stored before the phase was part of the level (level 0 for every workload item) reads as declined
    /// at the advice phase: it holds for the item as an early signal and as advice, so that an item declined while it
    /// stayed the same never comes back.
    #[test]
    fn a_decline_stored_before_the_phase_reads_as_declined_at_the_advice_phase() {
        let early = workload("GAME.vram", ItemState::EarlySignal);
        let stored = format!("2026-11-15 {:016x} 0 GAME.vram", fingerprint(&early));
        let (key, d) = parse_line(&stored).expect("the former form reads");
        let declines: Declines = [(key, d)].into();
        assert!(holding(&declines, &early).is_some(), "an early signal");
        assert!(
            holding(&declines, &workload("GAME.vram", ItemState::Advised)).is_some(),
            "advice"
        );
    }

    /// DEC-208 and D-18: a workload item whose inventory evidence names a device comes back when it names another one
    /// (GAME.display on another display); its phase and the device together.
    #[test]
    fn a_workload_item_that_names_another_device_comes_back() {
        let on = |display: &str| AdviceItem {
            evidence: vec![ev(
                &format!("inventory {display}.mode"),
                "3840x2160 60.00 Hz",
            )],
            ..workload("GAME.display", ItemState::Advised)
        };
        let mut declines = Declines::new();
        decline(&mut declines, &on("display.0"), "2026-11-15");
        assert!(holding(&declines, &on("display.0")).is_some());
        assert!(
            holding(&declines, &on("display.1")).is_none(),
            "another display"
        );
    }

    /// T5-05, D-18: the hover text of "Decline" and the Declined line say what brings an item back by itself, and only
    /// what can: another device (a folder for PATH folders), a higher severity, an alert, advice.
    #[test]
    fn the_texts_say_what_brings_an_item_back() {
        let setup = item("D11");
        assert_eq!(
            hover(&setup),
            "Hides this item until you undo it under Declined. It also comes back by itself if it concerns another \
             device, becomes more severe or becomes an alert"
        );
        let critical_alert = AdviceItem {
            severity: Some(ItemSeverity::Critical),
            state: ItemState::Alert,
            evidence: Vec::new(),
            ..item("D2 stability watch")
        };
        assert_eq!(
            hover(&critical_alert),
            "Hides this item until you undo it under Declined"
        );
        let warning_alert = AdviceItem {
            state: ItemState::Alert,
            evidence: Vec::new(),
            ..item("D6")
        };
        assert_eq!(
            returns(&warning_alert, level(&warning_alert)),
            ["becomes more severe"]
        );
        let critical = AdviceItem {
            severity: Some(ItemSeverity::Critical),
            ..item("D11")
        };
        assert_eq!(
            returns(&critical, level(&critical)),
            ["concerns another device", "becomes an alert"]
        );
        let path = AdviceItem {
            evidence: vec![
                ev("inventory path.001.dir", "C:\\Tools"),
                ev("inventory path.002.dir", "C:\\Bin"),
            ],
            ..item("D8")
        };
        assert_eq!(returns(&path, level(&path))[0], "concerns another folder");
        let early = workload("BUILD.cpu", ItemState::EarlySignal);
        assert_eq!(
            hover(&early),
            "Hides this item until you undo it under Declined. It also comes back by itself if it becomes advice"
        );
        let advised = workload("BUILD.cpu", ItemState::Advised);
        assert_eq!(
            hover(&advised),
            "Hides this item until you undo it under Declined"
        );
        let mut declines = Declines::new();
        decline(&mut declines, &early, "2026-11-15");
        let d = holding(&declines, &early).expect("declined");
        assert_eq!(
            back_text(&early, d),
            "comes back by itself if it becomes advice"
        );
        decline(&mut declines, &advised, "2026-11-15");
        let d = holding(&declines, &advised).expect("declined");
        assert_eq!(back_text(&advised, d), "comes back only when you undo it");
        decline(&mut declines, &setup, "2026-11-15");
        let d = holding(&declines, &setup).expect("declined");
        assert_eq!(
            back_text(&setup, d),
            "comes back by itself if it concerns another device, becomes more severe or becomes an alert"
        );
    }

    #[test]
    fn devices_are_read_from_inventory_keys() {
        assert_eq!(device_of("gpu.1.bar_max"), Some(("gpu.1", "bar_max")));
        assert_eq!(device_of("path.001.dir"), Some(("path.001", "dir")));
        assert_eq!(
            device_of("memory.slot.2.locator"),
            Some(("memory.slot.2", "locator"))
        );
        assert_eq!(device_of("bios.version"), None);
        assert_eq!(device_of("7.x"), None);
        assert_eq!(device_of(""), None);
    }

    /// A stored line round-trips; damaged lines are refused.
    #[test]
    fn stored_lines_round_trip_and_damaged_ones_are_refused() {
        let d = Declined {
            date: "2026-11-15".to_owned(),
            fingerprint: 0x0123_4567_89ab_cdef,
            level: 3,
        };
        let text = line("D2 stability watch", &d);
        assert_eq!(text, "2026-11-15 0123456789abcdef 3 D2 stability watch");
        assert_eq!(
            parse_line(&text),
            Some(("D2 stability watch".to_owned(), d.clone()))
        );
        // D-18: a workload item declined as an early signal.
        let early = Declined { level: -1, ..d };
        let text = line("GAME.vram", &early);
        assert_eq!(text, "2026-11-15 0123456789abcdef -1 GAME.vram");
        assert_eq!(parse_line(&text), Some(("GAME.vram".to_owned(), early)));
        for bad in [
            "",
            "2026-11-15",
            "2026-11-15 0123456789abcdef 3",
            "2026-11-15 0123456789abcdef 3 ",
            "2026-11-15 0123456789abcdeg 3 D1",
            "2026-11-15 0123456789abcde 3 D1",
            "2026-11-15 0123456789abcdef 9 D1",
            "2026-11-15 0123456789abcdef -2 D1",
            "2026-11-15 0123456789abcdef 6 D1",
            "2026-11-15 0123456789abcdef x D1",
            "20261115xx 0123456789abcdef 3 D1",
            "2026-11-15 0123456789abcdef 3 D\u{7}1",
        ] {
            assert_eq!(parse_line(bad), None, "{bad:?}");
        }
    }

    /// The store keeps at most [`MAX_DECLINED`] declines, dropping the oldest; an item without an id is not declined.
    #[test]
    fn the_oldest_declines_go_beyond_the_cap() {
        let mut declines = Declines::new();
        decline(&mut declines, &item("old"), "2026-01-01");
        for n in 0..MAX_DECLINED {
            decline(&mut declines, &item(&format!("I{n}")), "2026-11-15");
        }
        assert_eq!(declines.len(), MAX_DECLINED);
        assert!(!declines.contains_key("old"));
        decline(&mut declines, &item(""), "2026-11-15");
        assert!(!declines.contains_key(""));
        let long = "x".repeat(MAX_ID + 10);
        assert_eq!(key(&item(&long)).len(), MAX_ID);
    }
}
