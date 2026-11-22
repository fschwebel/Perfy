//! Advice D9, memory slot population (DEC-87, advisor.md §3 D9): the channel of each module from its SMBIOS
//! bank locator, else its device locator; a Warning when every module sits on one channel of a board with
//! slots on more than one; Info when two modules run dual channel outside the slots the board's manual prefers
//! (a platform fact with its source); "not checked" when a channel is unknown. The locator forms recognised
//! here are listed on [`channel_from_bank`] and [`channel_from_locator`]; any other text gives no channel, never
//! a guess.

use super::date::Date;
use super::facts::PlatformFacts;
use super::rules::{Gather, Inv};
use super::{Check, Evidence, Item, RuleId, Severity, State, plural, value};
use crate::label::ConfidenceClass;

/// The channel of a module or slot, and whether the locator form it came from was measured on a real board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// `A`, `B`, ..., or `<x> of controller <n>` for the Intel form (the texts write "channel A of controller 0").
    pub channel: String,
    /// `false` for forms taken from vendor conventions without a measurement *(unverified)*.
    pub measured: bool,
}

/// The channel of one module or slot: known, or unknown with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Channel {
    Known(Position),
    Unknown(String),
}

/// The upper-case alphanumeric runs of a locator (`P0 CHANNEL A` gives `P0`, `CHANNEL`, `A`).
fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_uppercase)
        .collect()
}

/// A channel letter: one of `A` to `H` (desktop and workstation boards name at most eight channels).
fn letter(t: &str) -> Option<char> {
    let mut c = t.chars();
    match (c.next(), c.next()) {
        (Some(l @ 'A'..='H'), None) => Some(l),
        _ => None,
    }
}

/// `<prefix><digits>` with at least one digit.
fn numbered(t: &str, prefix: &str) -> bool {
    t.strip_prefix(prefix)
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// `<letter><digits>` (`A2`): the channel letter.
fn letter_slot(t: &str) -> Option<char> {
    let mut c = t.chars();
    let l = c.next().filter(|l| ('A'..='H').contains(l))?;
    let rest = c.as_str();
    (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then_some(l)
}

fn known(channel: impl Into<String>, measured: bool) -> Option<Position> {
    Some(Position {
        channel: channel.into(),
        measured,
    })
}

/// The channel named by an SMBIOS Bank Locator (type 17 offset 0x11):
/// - `P0 CHANNEL A`: the AMD AGESA form, measured on a real MSI AM5 board (2026-10-04);
/// - `CHANNEL A` or `CHANNELA` with other words around it *(unverified)*.
///
/// Intel boards write `BANK 0`, `BANK 1`, ... there, which names no channel: the device locator decides.
pub fn channel_from_bank(bank: &str) -> Option<Position> {
    let t = tokens(bank);
    if let [p, ch, l] = t.as_slice()
        && numbered(p, "P")
        && ch == "CHANNEL"
        && let Some(l) = letter(l)
    {
        return known(l.to_string(), true);
    }
    let mut found = None;
    for (i, tok) in t.iter().enumerate() {
        let l = if tok == "CHANNEL" {
            t.get(i.saturating_add(1)).and_then(|n| letter(n))
        } else {
            tok.strip_prefix("CHANNEL").and_then(letter)
        };
        if let Some(l) = l {
            if found.is_some_and(|f| f != l) {
                return None;
            }
            found = Some(l);
        }
    }
    found.and_then(|l| known(l.to_string(), false))
}

/// The channel named by an SMBIOS device locator (type 17 offset 0x10):
/// - `DIMMA2`: channel A, slot 2; measured on a real MSI board (2026-10-04);
/// - `DIMM_A2`, `DIMM A2` *(unverified: ASUS-style form)*;
/// - `DDR5_A1`, `DDR4_B2` *(unverified: ASRock-style form)*;
/// - `ChannelA-DIMM0` *(unverified: Intel client form)*;
/// - `Controller0-ChannelA-DIMM1` *(unverified: Intel client form with two memory controllers)*, whose channel
///   is `A of controller 0`, since each controller has its own channel A (item 383, T2-23: "channel controller 0
///   channel A" repeated the word).
///
/// `DIMM 0`, `DIMM1`, `ChannelA` alone and any other text name no channel.
pub fn channel_from_locator(locator: &str) -> Option<Position> {
    let t = tokens(locator);
    match t.as_slice() {
        [one] => one
            .strip_prefix("DIMM")
            .and_then(letter_slot)
            .and_then(|l| known(l.to_string(), true)),
        [a, b] if a == "DIMM" || a == "DDR4" || a == "DDR5" => {
            letter_slot(b).and_then(|l| known(l.to_string(), false))
        }
        [ch, dimm] if numbered(dimm, "DIMM") => ch
            .strip_prefix("CHANNEL")
            .and_then(letter)
            .and_then(|l| known(l.to_string(), false)),
        [ctrl, ch, dimm] if numbered(ctrl, "CONTROLLER") && numbered(dimm, "DIMM") => {
            let n = ctrl.trim_start_matches("CONTROLLER");
            ch.strip_prefix("CHANNEL")
                .and_then(letter)
                .and_then(|l| known(format!("{l} of controller {n}"), false))
        }
        _ => None,
    }
}

/// The channel of a module or slot: from the bank locator, else from the device locator; unknown when
/// neither names one, or when they disagree.
pub fn channel_of(bank: Option<&str>, locator: Option<&str>) -> Channel {
    let from_bank = bank.and_then(channel_from_bank);
    let from_locator = locator.and_then(channel_from_locator);
    let quoted = |s: Option<&str>| s.map_or_else(|| "absent".to_owned(), |s| format!("\"{s}\""));
    match (from_bank, from_locator) {
        (Some(b), Some(l)) if b.channel != l.channel => Channel::Unknown(format!(
            "the bank locator {} names channel {} and the device locator {} channel {}",
            quoted(bank),
            b.channel,
            quoted(locator),
            l.channel
        )),
        (Some(b), Some(l)) => Channel::Known(Position {
            channel: b.channel,
            measured: b.measured || l.measured,
        }),
        (Some(p), None) | (None, Some(p)) => Channel::Known(p),
        (None, None) => Channel::Unknown(format!(
            "neither the bank locator ({}) nor the device locator ({}) names a channel",
            quoted(bank),
            quoted(locator)
        )),
    }
}

/// A locator compared with the facts' slot names: upper case, letters and digits only (`DIMM_A2` is `DIMMA2`).
fn slot_name(s: &str) -> String {
    tokens(s).concat()
}

/// One slot of the board, from `memory.slot.<j>.*`.
struct Slot {
    locator: Option<String>,
    channel: Option<Position>,
    populated: Option<bool>,
}

fn slots(inv: Inv<'_>) -> Vec<Slot> {
    inv.indices("memory.slot")
        .iter()
        .map(|j| {
            let get = |name: &str| inv.get(&format!("memory.slot.{j}.{name}"));
            let locator = get("locator");
            Slot {
                locator: locator.map(str::to_owned),
                channel: match channel_of(get("bank"), locator) {
                    Channel::Known(p) => Some(p),
                    Channel::Unknown(_) => None,
                },
                populated: match get("populated") {
                    Some("yes") => Some(true),
                    Some("no") => Some(false),
                    _ => None,
                },
            }
        })
        .collect()
}

/// "A", "A and B", "A, B and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// "A", "A or B", "A, B or C": one of the slots.
fn or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    }
}

/// The channels in first-seen order, each once.
fn distinct(channels: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in channels {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out.sort();
    out
}

pub fn d9(inv: Inv<'_>, facts: &PlatformFacts, today: Date) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D9, Check::DayZero, State::InsufficientEvidence, "");
    let modules = inv.indices("memory");
    if modules.is_empty() {
        g.missing
            .push("inventory memory.<i>.bank or memory.<i>.locator".to_owned());
        item.summary = "No memory module is in the inventory.".to_owned();
        return g.finish(item);
    }
    // (slot name, channel) per module.
    let mut placed: Vec<(String, Position)> = Vec::new();
    let mut unknown = Vec::new();
    let mut speeds = Vec::new();
    for i in &modules {
        let locator = g.note(&format!("memory.{i}.locator"));
        let bank = g.note(&format!("memory.{i}.bank"));
        if let Some(s) = inv
            .get(&format!("memory.{i}.configured_speed"))
            .and_then(value::mts)
        {
            speeds.push(s);
        }
        match channel_of(bank, locator) {
            Channel::Known(p) => placed.push((
                locator.map_or_else(|| format!("module {i}"), str::to_owned),
                p,
            )),
            Channel::Unknown(why) => unknown.push(format!("the channel of memory.{i}: {why}")),
        }
    }
    if !unknown.is_empty() {
        item.summary = format!(
            "The memory channel of {} is not known, so Perfy cannot check which slots hold the modules.",
            plural(unknown.len(), "module", "modules")
        );
        g.missing.extend(unknown);
        return g.finish(item);
    }
    let board = slots(inv);
    if !board.is_empty() {
        g.note("memory.slots");
        let listed: Vec<String> = board
            .iter()
            .map(|s| {
                format!(
                    "{} ({}, {})",
                    s.locator.as_deref().unwrap_or("unnamed"),
                    s.channel.as_ref().map_or_else(
                        || "channel unknown".to_owned(),
                        |p| format!("channel {}", p.channel)
                    ),
                    match s.populated {
                        Some(true) => "populated",
                        Some(false) => "empty",
                        None => "population unknown",
                    }
                )
            })
            .collect();
        g.evidence.push(Evidence::derived(
            "board slots from memory.slot.<j>.{locator,bank,populated}",
            listed.join("; "),
        ));
    }
    let used = distinct(placed.iter().map(|(_, p)| p.channel.clone()));
    let on_board = distinct(
        board
            .iter()
            .filter_map(|s| s.channel.as_ref().map(|p| p.channel.clone())),
    );
    let unmeasured: Vec<&str> = placed
        .iter()
        .filter(|(_, p)| !p.measured)
        .map(|(slot, _)| slot.as_str())
        .collect();
    let mut confidence = ConfidenceClass::High;
    if !unmeasured.is_empty() {
        confidence = ConfidenceClass::Medium;
        item.notes.push(format!(
            "The channel of {} comes from a locator form Perfy has not measured on a real board \
             (unverified).",
            and_list(
                &unmeasured
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect::<Vec<_>>()
            )
        ));
    }
    // The board's documented slots for two modules, when the facts file has them; cited where it is used.
    let product = inv.get("board.product");
    let fact = product.and_then(|p| facts.slots.iter().find(|f| f.value.matches(p)));
    let preference = fact.filter(|f| f.valid_on(today));
    // Writing rule d (#42): what the conclusion rests on, with the Medium reasons of the unmeasured locator forms
    // and of a slot preference fact with a caveat.
    let why = |cited: bool| {
        let cited = cited.then_some(preference).flatten();
        let mut w = "the slots and their channels are read from the firmware".to_owned();
        if cited.is_some() {
            w.push_str(", and the board's slot preference from the facts file");
        }
        if !unmeasured.is_empty() {
            w.push_str(
                "; the channel of a slot comes from a locator form not measured on a real board",
            );
        }
        if cited.is_some_and(|f| f.caveat.is_some()) {
            w.push_str("; that preference comes with a caveat (see the notes)");
        }
        w
    };
    let cite = |g: &mut Gather<'_>, item: &mut Item, confidence: &mut ConfidenceClass| {
        match fact {
        Some(f) if f.valid_on(today) => {
            g.note("board.product");
            g.evidence.push(Evidence::fact(
                "slots the board prefers for two modules",
                format!("{} ({})", and_list(&f.value.two_modules), f.provenance()),
            ));
            if let Some(c) = &f.caveat {
                *confidence = ConfidenceClass::Medium;
                item.notes.push(format!(
                    "The slot preference comes from a fact marked \"{c}\": confirm it in the memory \
                     installation section of the board manual."
                ));
            }
        }
        Some(f) => item.notes.push(format!(
            "The slot preference for this board expired after {}: the slots are not judged against it.",
            f.expires()
        )),
        None => {}
    }
    };
    let n = placed.len();
    let here: Vec<String> = placed.iter().map(|(s, _)| s.clone()).collect();
    if used.len() >= 2 {
        let counts: Vec<usize> = used
            .iter()
            .map(|c| placed.iter().filter(|(_, p)| &p.channel == c).count())
            .collect();
        let channels = and_list(&used);
        if n == 2 {
            cite(&mut g, &mut item, &mut confidence);
        }
        item.confidence = Some(confidence);
        item.why = Some(why(n == 2));
        if n == 2
            && let Some(f) = preference
        {
            let preferred = &f.value.two_modules;
            let mut want: Vec<String> = preferred.iter().map(|s| slot_name(s)).collect();
            let mut have: Vec<String> = here.iter().map(|s| slot_name(s)).collect();
            want.sort();
            have.sort();
            if want == have {
                item.state = State::Ok;
                item.summary = format!(
                    "The two modules run dual channel (channels {channels}) in the slots the board prefers for \
                     two modules ({}).",
                    and_list(preferred)
                );
            } else {
                item.state = State::Advised;
                item.severity = Severity::Info;
                item.summary = format!(
                    "The two modules run dual channel (channels {channels}), but in {}, not in the slots the \
                     board prefers for two modules ({}).",
                    and_list(&here),
                    and_list(preferred)
                );
                item.actions = vec![
                    format!(
                        "Shut down, switch off the power supply and move the modules to {}, as the board manual \
                         recommends for two modules.",
                        and_list(preferred)
                    ),
                    "The first boot after the move retrains the memory and can take several minutes: do not \
                     power off."
                        .to_owned(),
                ];
                item.notes.push(
                    format!(
                        "On most boards the two slots of a channel share one set of wires, and the slot the manual \
                         prefers gives the cleanest signal with one module per channel; it matters most at high \
                         memory speeds{}.",
                        // #113 (BC-2881): the profile named as the platform names it, none when unknown.
                        super::rules::memory_profile(inv)
                            .map(|p| format!(" ({})", p.name()))
                            .unwrap_or_default()
                    ),
                );
            }
        } else {
            item.state = State::Ok;
            item.summary = format!(
                "The {} run on {} channels ({channels}).",
                plural(n, "module", "modules"),
                used.len()
            );
            if n == 2 && fact.is_none() {
                item.notes.push(
                    "The facts file has no documented slot preference for this board: the choice of slots is \
                     not judged."
                        .to_owned(),
                );
            }
            if counts.iter().any(|c| Some(c) != counts.first()) {
                let per: Vec<String> = used
                    .iter()
                    .zip(&counts)
                    .map(|(c, k)| format!("{c}: {k}"))
                    .collect();
                // Item 383 (T2-24): "interleaved" in plain words; the use of every channel at once depends on
                // the amount of memory per channel.
                item.notes.push(format!(
                    "The channels hold different numbers of modules ({}); the same amount of memory on each \
                     channel lets all of it use {} at once.",
                    per.join(", "),
                    if used.len() == 2 {
                        "both channels".to_owned()
                    } else {
                        format!("all {} channels", used.len())
                    }
                ));
            }
        }
        manual_first(&mut item);
        return g.finish(item);
    }
    // Every module on one channel.
    let channel = used.first().cloned().unwrap_or_default();
    let others: Vec<String> = on_board
        .iter()
        .filter(|c| **c != channel)
        .cloned()
        .collect();
    if others.is_empty() {
        let unknown_slots = board.iter().filter(|s| s.channel.is_none()).count();
        if board.is_empty() || unknown_slots > 0 {
            g.missing.push(if board.is_empty() {
                "inventory memory.slot.<j>.{locator,bank} (the channels of the board's slots; absent from an \
                 older collector)"
                    .to_owned()
            } else {
                format!(
                    "the channel of {} of the board",
                    plural(unknown_slots, "slot", "slots")
                )
            });
            item.summary = format!(
                "Every module is on channel {channel}; the channels of the board's other slots are not known."
            );
            return g.finish(item);
        }
        item.state = State::NotApplicable;
        item.confidence = Some(confidence);
        item.why = Some(why(false));
        item.summary = format!(
            "Every memory slot of the board is on channel {channel}: one channel is the only configuration."
        );
        return g.finish(item);
    }
    item.state = State::Advised;
    item.severity = Severity::Warning;
    if n <= 2 {
        cite(&mut g, &mut item, &mut confidence);
    }
    item.confidence = Some(confidence);
    item.why = Some(why(n <= 2));
    let empty_elsewhere: Vec<String> = board
        .iter()
        .filter(|s| {
            s.populated == Some(false) && s.channel.as_ref().is_some_and(|p| p.channel != channel)
        })
        .filter_map(|s| s.locator.clone())
        .collect();
    let other_text = format!("channel {}", and_list(&others));
    item.summary = if n == 1 {
        format!(
            "One module runs single channel (channel {channel}) on a board with slots on {} channels: half the \
             memory bandwidth of dual channel.",
            on_board.len()
        )
    } else {
        format!(
            "{} run on channel {channel} (single channel) on a board with slots on {} channels: \
             half the memory bandwidth of dual channel.",
            if n == 2 {
                "Both modules".to_owned()
            } else {
                format!("All {n} modules")
            },
            on_board.len()
        )
    };
    let preferred = preference.map(|f| f.value.two_modules.clone());
    if n == 1 {
        item.cost = None;
        let target = preferred
            .as_ref()
            .and_then(|p| {
                p.iter()
                    .find(|s| empty_elsewhere.iter().any(|e| slot_name(e) == slot_name(s)))
                    .cloned()
            })
            .map_or_else(
                // Item 383 (T2-21): one of the empty slots ("or"), and no empty parentheses when the board names
                // none.
                || {
                    if empty_elsewhere.is_empty() {
                        format!("an empty slot of {other_text}")
                    } else {
                        format!("{} ({other_text})", or_list(&empty_elsewhere))
                    }
                },
                |s| format!("{s} (the board's preferred slot)"),
            );
        item.actions.push(format!(
            "Dual channel needs a second module: add one of the same model and size in {target}. This is a \
             purchase: the ceiling says which work gains from it."
        ));
        if let Some(p) = &preferred
            && !p
                .iter()
                .any(|s| here.iter().any(|h| slot_name(h) == slot_name(s)))
        {
            item.actions.insert(
                0,
                format!(
                "Shut down, switch off the power supply and move the present module to {} (the board's \
                 preferred slots for two modules are {}).",
                p.iter()
                    .find(|s| !empty_elsewhere.iter().any(|e| slot_name(e) == slot_name(s)))
                    .cloned()
                    .unwrap_or_default(),
                and_list(p)
            ),
            );
        }
    } else if let Some(p) = preferred.as_ref().filter(|_| n == 2) {
        item.actions.push(format!(
            "Shut down, switch off the power supply and move the modules to {} (one per channel, the slots the \
             board manual recommends for two modules).",
            and_list(p)
        ));
    } else {
        // Item 383 (T2-22): one module goes to one slot; an odd count or more than two channels cannot give each
        // channel the same number of modules.
        let half = n.checked_div(2).unwrap_or_default();
        let listed = match (half, empty_elsewhere.is_empty()) {
            (_, true) => String::new(),
            (1, false) => format!(" ({})", or_list(&empty_elsewhere)),
            (_, false) => format!(" ({})", and_list(&empty_elsewhere)),
        };
        let target = if half == 1 {
            format!("an empty slot of {other_text}{listed}")
        } else {
            format!("empty slots of {other_text}{listed}")
        };
        let goal = if others.len() != 1 || !n.is_multiple_of(2) {
            "so that the modules are spread as evenly as the channels allow"
        } else if n == 2 {
            "so that each channel holds one module"
        } else {
            "so that each channel holds the same number of modules"
        };
        item.actions.push(format!(
            "Shut down, switch off the power supply and move {} to {target}, {goal}.",
            plural(half, "module", "modules"),
        ));
    }
    if n > 1 {
        item.actions.push(
            "The first boot after the move retrains the memory and can take several minutes: do not power off."
                .to_owned(),
        );
    }
    if let Some(mts) = speeds.iter().copied().min() {
        let single = 8.0 * f64::from(mts) / 1000.0;
        // Item 383 (T2-20): no formula; the same words as the Memory profile ceiling. Item 410 (BC-3148): the figure
        // says its kind.
        item.ceiling = Some(format!(
            "Dual-channel memory moves at most {:.1} GB/s at {mts} MT/s, against {single:.1} GB/s on one channel: \
             up to twice as much (100 % more), an upper bound from the memory's theoretical speed; programs that \
             wait on memory gain at most that, local language models that run from system memory and integrated \
             graphics the most, games and builds less.",
            single * 2.0
        ));
    }
    manual_first(&mut item);
    g.finish(item)
}

/// 250: before moving modules, the board manual's slot table first, and the anti-static precaution.
fn manual_first(item: &mut Item) {
    if !item.actions.iter().any(|a| a.contains("move")) {
        return;
    }
    item.actions.insert(
        0,
        "Confirm in the board manual's memory installation section which slots to use before moving any module: \
         some boards differ from the usual layout."
            .to_owned(),
    );
    item.notes.push(
        "Before touching the modules, discharge static electricity by touching a bare metal part of the case, and \
         hold the modules by their edges."
            .to_owned(),
    );
}

#[cfg(test)]
#[path = "slots_tests.rs"]
mod tests;
