//! Declined advice items (251 ADVICE-DECLINE, DEC-208; ui.md §3.7): an item the user declined leaves the list, its
//! count and the side-bar badge and is listed under "Declined" ("declined on 2026-11-15") until the user undoes it,
//! or until its finding changes enough to be a different finding: another device, or a higher severity. A workload
//! or cross-workload item has no severity, no inventory evidence and is never an alert, so it returns only when
//! undone (T5-05).
//!
//! A decline is kept in the window's own per-user settings (`ui.toml`, `[advice] declined`, `prefs`), keyed by the
//! item's id (its rule and check, "D2 stability watch", "GAME.vram"), with the UTC date, a fingerprint of the devices
//! the finding names and the finding's level. `perfy report` reads the same store.
//!
//! - The fingerprint (FNV-1a, 64 bits) covers the item's id and, from its inventory evidence, each device the
//!   finding is about (`gpu.1`, `disk.0`, `memory.2`, `path.001`: a family and an instance) with the identity of that
//!   device where the evidence carries it (a name, model, part number, PCI device, slot locator or folder). Readings
//!   that change from one evaluation to the next (telemetry shares, facts, dates) are not in it, so that a decline
//!   holds while the same device keeps the same finding.
//! - The level is the severity (none or Info 0, Warning 1, Critical 2) twice, plus one for an Alert: a higher level
//!   brings the item back; a lower one keeps it declined.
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
    /// The level of the finding when it was declined ([`level`]).
    pub level: u8,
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

/// The level of a finding: the severity twice (none or Info 0, Warning 1, Critical 2), plus one for an Alert.
pub fn level(item: &AdviceItem) -> u8 {
    let severity = match item.severity {
        None | Some(ItemSeverity::Info) => 0,
        Some(ItemSeverity::Warning) => 1,
        Some(ItemSeverity::Critical) => 2,
    };
    severity * 2 + u8::from(item.state == ItemState::Alert)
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

/// The fingerprint of a finding: its id, and the devices of its inventory evidence with their identity.
pub fn fingerprint(item: &AdviceItem) -> u64 {
    let mut parts: Vec<String> = Vec::new();
    for e in &item.evidence {
        let Some(k) = e.source.as_str().strip_prefix("inventory ") else {
            continue;
        };
        let Some((device, field)) = device_of(k) else {
            continue;
        };
        parts.push(device.to_owned());
        if IDENTITY_FIELDS.contains(&field) {
            parts.push(format!("{device}={}", e.value.as_str()));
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

/// The stored line of a decline: "<date> <fingerprint, 16 hex digits> <level> <key>" (the key last: it may hold
/// spaces).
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
            level: level.parse::<u8>().ok().filter(|l| *l <= 5)?,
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
            Some(("D2 stability watch".to_owned(), d))
        );
        for bad in [
            "",
            "2026-11-15",
            "2026-11-15 0123456789abcdef 3",
            "2026-11-15 0123456789abcdef 3 ",
            "2026-11-15 0123456789abcdeg 3 D1",
            "2026-11-15 0123456789abcde 3 D1",
            "2026-11-15 0123456789abcdef 9 D1",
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
