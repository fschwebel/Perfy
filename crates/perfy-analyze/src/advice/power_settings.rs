//! D18 power settings (item 410, gap G-07 of the coverage catalogue; advisor.md §3 D18): the power plan, the power mode
//! and Energy saver on every PC. D5 (X3D) and D13 (hybrid processors) check the plan and the mode on their PCs for
//! their own reasons; D18 is one item for all three settings on every PC and never repeats a step that one of them
//! already gives: such a finding is named, with the item that gives its step.
//!
//! Inputs: the inventory's `power.plan` and `power.plan_guid` (read again at each Refresh, LC-06), and the newest
//! readings of the last [`POWER_HOURS`] hours of `power.saver`, `power.effective_mode` (a mode, codes 0 to 4: a game
//! in Game Mode or mixed reality hides it) and `power.ac` ([`PowerState`], `perfy-collector`
//! `advice_cmd::power_state`). The settings are judged as they apply at the latest reading: on battery they save the
//! battery as designed, so only a PC without a battery, or a laptop plugged in, gets the steps.
//!
//! Sources (read 2026-11-22):
//! - Energy saver: Microsoft Learn, "Energy saver" (2024-06-19): it "reduces energy consumption by automatically
//!   managing power usage across your system and apps for an optimal balance of PC performance and energy
//!   efficiency"; while it is on, "Users cannot change the power mode in Windows Settings" and "Display brightness
//!   is reduced by 30%"; users can toggle it in Quick Settings and "configure their devices in Windows Settings to
//!   always run energy saver when their devices are plugged in". Microsoft Support, "Power settings in Windows 11":
//!   Settings, System, Power & battery, Energy saver.
//! - The power mode: Microsoft Support, "Power settings in Windows 11": "Select Best Power Efficiency to reduce power
//!   consumption by limiting background activity both when it's plugged in and when it's on battery power";
//!   "Tips to improve PC performance in Windows": "If power usage is not a concern, selecting Best performance can
//!   help the CPU run at higher performance when needed"; the effective mode codes: Microsoft Learn,
//!   "EFFECTIVE_POWER_MODE" (powersetting.h; 1 is better battery, and energy saver's standard mode shares it).
//! - The plan: Windows describes the Power saver plan in Control Panel, Power Options, as saving energy "by reducing
//!   your computer's performance where possible"; Microsoft Learn, "Customize the Windows performance power slider"
//!   (updated 2025-02-25): the power mode "will appear on a device only when the Balanced power plan, or any plan
//!   that is derived from Balanced, is selected"; Microsoft Support, "Change the power mode for your Windows PC": with
//!   another plan, "open Control Panel > System and Security > Power Options", then select Balanced.

use super::cpu_rules::{BALANCED_PLAN_STEP, POWER_MODE_STEP, is_power_saver};
use super::date::utc_minute_text;
use super::inputs::Telemetry;
use super::rules::{BALANCED_GUID, Gather, Inv, is_laptop};
use super::{Check, Evidence, Item, RuleId, Severity, State};
use crate::label::ConfidenceClass;
use perfy_model::time::Timestamp;

/// D18: hours of power readings before the evaluation in which the newest ones are taken.
pub const POWER_HOURS: i64 = 24;

/// Item 558 (BC-3443): the metric of the [`NotRead`](super::inputs::NotRead) entry of a read of the power state that
/// failed whole (it names no series of its own: the read gives none of the power readings).
pub const POWER_READ: &str = "power.state";

/// One power reading: when it was taken and its value as stored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PowerReading {
    pub at: Timestamp,
    pub value: f64,
}

/// D18's power readings: the newest of the last [`POWER_HOURS`] hours; `None` where the series has none.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PowerState {
    /// `power.saver`: 1 while Energy saver is on.
    pub saver: Option<PowerReading>,
    /// `power.effective_mode` with a power mode (codes 0 to 4 of `EFFECTIVE_POWER_MODE`).
    pub mode: Option<PowerReading>,
    /// `power.ac`: 1 on AC power, 0 on battery.
    pub ac: Option<PowerReading>,
    /// Whether the store holds a `power.ac` series: Windows reported a system battery.
    pub battery: bool,
}

/// The power mode of an `EFFECTIVE_POWER_MODE` code as Settings names it (1 better battery, 2 balanced, 3 the legacy
/// high performance overlay, 4 max performance); 0, battery saver, is Energy saver's.
fn mode_name(code: i64) -> Option<&'static str> {
    match code {
        1 => Some("Best power efficiency"),
        2 => Some("Balanced"),
        3 => Some("High performance"),
        4 => Some("Best performance"),
        _ => None,
    }
}

/// Why each setting matters, after a colon.
const PLAN_WHY: &str = "Windows describes this plan as saving energy by reducing the computer's performance where \
                        possible, and the power mode can be chosen only with the Balanced plan";
const SAVER_WHY: &str = "Microsoft describes it as balancing performance against energy use, and while it is on \
                         Windows lowers the screen brightness by 30 % and does not let the power mode be changed";
const MODE_WHY: &str = "Microsoft describes this mode as reducing power use by limiting background activity, and its \
                        performance tips say that Best performance helps the processor run faster when power use is \
                        not a concern";
/// D18's step for Energy saver.
pub const SAVER_STEP: &str = "Turn Energy saver off in Quick Settings, or in Settings, System, Power & battery, Energy \
                              saver, where you can also turn off Always use energy saver.";

/// The active plan in words, for the passed text.
fn plan_text(plan: Option<&str>, guid: Option<&str>) -> String {
    let named = |p: &str| {
        let p = p.trim();
        let name = if p.eq_ignore_ascii_case("balanced") || p.eq_ignore_ascii_case(BALANCED_GUID) {
            "the Balanced plan"
        } else if p.eq_ignore_ascii_case("custom") {
            "a custom power plan"
        } else if p.eq_ignore_ascii_case("high performance") {
            "the High performance plan"
        } else if p.eq_ignore_ascii_case("ultimate performance") {
            "the Ultimate Performance plan"
        } else if p.eq_ignore_ascii_case("amd ryzen balanced") {
            "the AMD Ryzen Balanced plan"
        } else {
            return None;
        };
        Some(format!("{name} is active"))
    };
    plan.and_then(named)
        .or_else(|| guid.and_then(named))
        .unwrap_or_else(|| match plan {
            Some(_) => "a power plan other than Power saver is active".to_owned(),
            None => "the power plan is not recorded".to_owned(),
        })
}

/// The title of the item of `rules` that gives a step starting with `head` (D5's and D13's plan step, D13's mode
/// step): an advised day-0 item, as `evaluate_with` built it before D18.
fn given_by(items: &[Item], rules: &[RuleId], head: &str) -> Option<&'static str> {
    items
        .iter()
        .find(|i| {
            rules.contains(&i.rule)
                && i.check == Check::DayZero
                && i.state == State::Advised
                && i.actions.iter().any(|a| a.starts_with(head))
        })
        .map(Item::title)
}

/// One setting that saves power: the setting, the finding, why it matters, its step, and the item that gives that
/// step already.
struct Finding {
    setting: &'static str,
    found: String,
    why: &'static str,
    step: &'static str,
    elsewhere: Option<&'static str>,
}

/// Review 558-correctness-2: adds the missing input `m` once. A read of the power state that failed whole is the one
/// entry of the power mode, Energy saver and the power source, which each name it.
fn push_once(missing: &mut Vec<String>, m: String) {
    if !missing.contains(&m) {
        missing.push(m);
    }
}

/// D18 over the inventory's plan and the power readings; `items` are the setup checks evaluated before it (D5, D13),
/// whose steps it does not repeat.
pub fn d18(inv: Inv<'_>, telemetry: &Telemetry, items: &[Item]) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D18, Check::DayZero, State::InsufficientEvidence, "");
    let plan = g.note("power.plan");
    let guid = g.note("power.plan_guid");
    let p = telemetry.power_state.unwrap_or_default();
    // Values that can be readings only (AGENTS.md §15): a 0 or 1 flag, a mode code from 0 to 4.
    let flag = |r: Option<PowerReading>| r.filter(|r| r.value == 0.0 || r.value == 1.0);
    let saver = flag(p.saver);
    let ac = flag(p.ac);
    let mode = p
        .mode
        .filter(|r| r.value.is_finite() && r.value.fract() == 0.0 && (0.0..=4.0).contains(&r.value))
        .map(|r| (r.at, r.value as i64));
    if let Some(r) = saver {
        g.evidence.push(Evidence::telemetry(
            "power.saver",
            format!(
                "{} at {}",
                if r.value == 1.0 { "on" } else { "off" },
                utc_minute_text(r.at)
            ),
        ));
    }
    if let Some((at, code)) = mode {
        g.evidence.push(Evidence::telemetry(
            "power.effective_mode",
            format!(
                "{code} ({}) at {}",
                mode_name(code).unwrap_or("Energy saver"),
                utc_minute_text(at)
            ),
        ));
    }
    // Review 530-tests-6 (BC-977, BC-3443): a newest reading that may be in a stored block that does not decode is not
    // passed, and `Telemetry::not_read` names it: D18 says that it could not be read, never that it is not recorded.
    // Item 558 (BC-3443): a read of the power state that failed whole is the same for each of them.
    let state_failed = telemetry.not_read_of(&[POWER_READ], None);
    let saver_unread = telemetry
        .not_read_of(&["power.saver"], None)
        .or(state_failed)
        .filter(|_| saver.is_none());
    let mode_unread = telemetry
        .not_read_of(&["power.effective_mode"], None)
        .or(state_failed)
        .filter(|_| mode.is_none());
    // Item 645 (BC-3881): D18's own entry (the newest readings), not D13's read over the 7-day window.
    let ac_unread = telemetry
        .not_read_of(&["power.ac"], Some(super::inputs::POWER_STATE_ENTITY))
        .or(state_failed)
        .filter(|_| ac.is_none());
    if plan.is_none() && saver.is_none() && mode.is_none() {
        g.missing.push("inventory power.plan".to_owned());
        let not_read: Vec<String> = [
            ("the power mode", mode_unread),
            ("Energy saver", saver_unread),
        ]
        .into_iter()
        .filter_map(|(what, n)| n.map(|n| (what, n)))
        .map(|(what, n)| {
            push_once(&mut g.missing, n.missing());
            what.to_owned()
        })
        .collect();
        if not_read.is_empty() {
            g.missing.push(format!(
                "telemetry power.effective_mode and power.saver of the last {POWER_HOURS} h"
            ));
            item.summary =
                "The power plan, the power mode and Energy saver are not recorded.".to_owned();
        } else {
            let mut absent = vec!["the power plan".to_owned()];
            if mode_unread.is_none() {
                g.missing.push(format!(
                    "telemetry power.effective_mode of the last {POWER_HOURS} h with a power mode"
                ));
                absent.push("the power mode".to_owned());
            }
            if saver_unread.is_none() {
                g.missing
                    .push(format!("telemetry power.saver of the last {POWER_HOURS} h"));
                absent.push("Energy saver".to_owned());
            }
            item.summary = format!(
                "{} {} not recorded, and the newest {} of {} could not be read, so the power settings are not \
                 checked.",
                capitalise(&and_list(&absent)),
                if absent.len() == 1 { "is" } else { "are" },
                if not_read.len() == 1 {
                    "reading"
                } else {
                    "readings"
                },
                and_list(&not_read)
            );
        }
        return g.finish(item);
    }
    if plan.is_none() {
        g.missing.push("inventory power.plan".to_owned());
    }
    match (saver, saver_unread) {
        (Some(_), _) => {}
        (None, Some(n)) => push_once(&mut g.missing, n.missing()),
        (None, None) => g
            .missing
            .push(format!("telemetry power.saver of the last {POWER_HOURS} h")),
    }
    match (mode, mode_unread) {
        (Some(_), _) => {}
        (None, Some(n)) => push_once(&mut g.missing, n.missing()),
        (None, None) => g.missing.push(format!(
            "telemetry power.effective_mode of the last {POWER_HOURS} h with a power mode"
        )),
    }
    let battery = p.battery || is_laptop(inv);
    if let Some(r) = ac.filter(|_| battery) {
        g.evidence.push(Evidence::telemetry(
            "power.ac",
            format!(
                "{} at {}",
                if r.value == 1.0 {
                    "on AC power"
                } else {
                    "on battery"
                },
                utc_minute_text(r.at)
            ),
        ));
    }
    // A PC without a battery is always on AC power.
    let plugged = if battery {
        ac.map(|r| r.value == 1.0)
    } else {
        Some(true)
    };
    let plugged_in = if battery && plugged == Some(true) {
        " while the laptop is plugged in"
    } else {
        ""
    };
    let saver_on = saver.is_some_and(|r| r.value == 1.0);
    let plan_saver = plan.is_some_and(is_power_saver) || guid.is_some_and(is_power_saver);
    // With the Power saver plan the power mode is not offered (Microsoft): the plan's step comes first. Code 1 is also
    // Energy saver's standard mode, so it is the Best power efficiency mode only while Energy saver is off.
    let efficiency = !saver_on && !plan_saver && mode.is_some_and(|(_, c)| c == 1);
    let mut findings = Vec::new();
    if plan_saver {
        findings.push(Finding {
            setting: "the power plan",
            found: "The Power saver plan is active".to_owned(),
            why: PLAN_WHY,
            step: BALANCED_PLAN_STEP,
            elsewhere: given_by(
                items,
                &[RuleId::D5, RuleId::D13],
                "Select the Balanced power plan",
            ),
        });
    }
    if saver_on {
        findings.push(Finding {
            setting: "Energy saver",
            found: format!("Energy saver is on{plugged_in}"),
            why: SAVER_WHY,
            step: SAVER_STEP,
            elsewhere: None,
        });
    }
    if efficiency {
        findings.push(Finding {
            setting: "the power mode",
            found: format!("The power mode is Best power efficiency{plugged_in}"),
            why: MODE_WHY,
            step: POWER_MODE_STEP,
            elsewhere: given_by(items, &[RuleId::D13], POWER_MODE_STEP),
        });
    }
    if findings.is_empty() {
        // Only what was read is judged; the rest is named as not checked. Review 530-tests-6: a newest reading that
        // could not be read is named so, apart from those that are not recorded.
        let (mut checked, mut unread, mut not_read) = (Vec::new(), Vec::new(), Vec::new());
        match plan {
            Some(_) => checked.push(plan_text(plan, guid)),
            None => unread.push("the power plan".to_owned()),
        }
        match mode.and_then(|(_, c)| mode_name(c)) {
            Some(m) => checked.push(format!("the power mode is {m}")),
            None if mode_unread.is_some() => not_read.push("the power mode".to_owned()),
            None => unread.push("the power mode".to_owned()),
        }
        match saver {
            Some(_) => checked.push("Energy saver is off".to_owned()),
            None if saver_unread.is_some() => not_read.push("Energy saver".to_owned()),
            None => unread.push("Energy saver".to_owned()),
        }
        item.state = State::Ok;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some(
            match (plan.is_some(), saver.is_some() || mode.is_some()) {
                (true, false) => "the plan is read from Windows' settings",
                (false, _) => {
                    "the power mode and Energy saver are read from Windows' power readings"
                }
                (true, true) => READ,
            }
            .to_owned(),
        );
        item.summary = format!("{}: nothing to change.", capitalise(&and_list(&checked)));
        let they = |n: usize| if n == 1 { "it is" } else { "they are" };
        if !unread.is_empty() {
            item.summary.push_str(&format!(
                " Perfy has no recent reading of {}, so {} not checked.",
                and_list(&unread),
                they(unread.len())
            ));
        }
        if !not_read.is_empty() {
            item.summary.push_str(&format!(
                " The newest {} of {} could not be read, so {} not checked.",
                if not_read.len() == 1 {
                    "reading"
                } else {
                    "readings"
                },
                and_list(&not_read),
                they(not_read.len())
            ));
        }
        return g.finish(item);
    }
    let listed: Vec<String> = findings.iter().map(|f| uncapitalise(&f.found)).collect();
    match plugged {
        Some(false) => {
            // On battery the settings save the battery as designed (D13's rule for a laptop, 249 AR-06).
            item.state = State::Ok;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some(READ.to_owned());
            item.summary = format!(
                "At the latest reading this laptop ran on battery, where {} the battery as designed: {}. Nothing to \
                 change on battery.",
                if listed.len() == 1 {
                    "this setting saves"
                } else {
                    "these settings save"
                },
                and_list(&listed)
            );
            item.notes.push(
                "Plugged in, these settings lower performance: Perfy checks them again at its next reading while the \
                 laptop is plugged in."
                    .to_owned(),
            );
        }
        None => {
            // Review 530-tests-6: a newest reading of the power source that could not be read is named so.
            match ac_unread {
                Some(n) => push_once(&mut g.missing, n.missing()),
                None => g
                    .missing
                    .push("telemetry power.ac (whether the laptop was plugged in)".to_owned()),
            }
            item.summary = format!(
                "{}, but whether the laptop was plugged in at the latest reading is {}: on battery these settings \
                 save the battery as designed.",
                capitalise(&and_list(&listed)),
                if ac_unread.is_some() {
                    "not known (the newest reading of the power source could not be read)"
                } else {
                    "not recorded"
                }
            );
        }
        Some(true) => {
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some(READ.to_owned());
            item.summary = findings
                .iter()
                .map(|f| format!("{}: {}.", f.found, f.why))
                .collect::<Vec<_>>()
                .join(" ");
            for f in &findings {
                match f.elsewhere {
                    Some(title) => item
                        .notes
                        .push(format!("{title} gives the step for {}.", f.setting)),
                    None => item.actions.push(f.step.to_owned()),
                }
            }
            if item.actions.is_empty() {
                // Every step is in another item: information here, so that it is not counted twice.
                item.state = State::Ok;
            } else {
                item.state = State::Advised;
                item.severity = Severity::Info;
            }
        }
    }
    g.finish(item)
}

/// D18's certainty reason.
const READ: &str = "the plan is read from Windows' settings, and the power mode and Energy saver from Windows' power readings";

/// "A", "A and B", "A, B and C".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// "the Power saver plan is active" for a finding that opens a sentence elsewhere; "Energy saver" keeps its capital.
fn uncapitalise(s: &str) -> String {
    match s.strip_prefix("The ") {
        Some(rest) => format!("the {rest}"),
        None => s.to_owned(),
    }
}

#[cfg(test)]
#[path = "power_settings_tests.rs"]
mod tests;
