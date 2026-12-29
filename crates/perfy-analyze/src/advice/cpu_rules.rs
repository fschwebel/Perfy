//! The CPU-family day-0 rules of cpu-support.md §7.2 (CS-C3): D12 integrated graphics memory, D13 hybrid processor
//! setup and D14 Intel power limits. D1's Intel microcode check and D5's scope are in `rules` (CS-C2).
//!
//! Each rule returns one item and never fires without the evidence it cites. The inputs are the inventory facts of
//! cpu-support.md §5.2 and sensors.md §12, the CPU facts table ([`super::cpus`]) and [`super::inputs::CpuTelemetry`],
//! which the caller passes with [`super::evaluate_with`].

use super::cpus::{self, CpuMatch, CpuVendor};
use super::inputs::{AC_WINDOW_ENTITY, AcPower, IgpuUse, NotRead, PowerLimitSummary, Telemetry};
use super::lookback::{CPU_DAYS, WORKLOAD_DAYS};
use super::rules::{
    BALANCED_GUID, Gather, Inv, NOT_READ, cpu_row, cpu_vendor, is_laptop, note_laptop,
};
use super::value::{self, gib_text};
use super::words;
use super::{Check, Evidence, Item, RuleId, Severity, State};
use crate::label::ConfidenceClass;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// D12: an integrated GPU that reserves at least this much RAM is worth a look [P].
pub const IGPU_RESERVE_MIN: u64 = GIB;
/// D12: below this share of 3D use over the active time, the integrated GPU counts as unused [P].
pub const IGPU_UNUSED_SHARE: f64 = 0.01;
/// D12: seconds of active time with the integrated GPU's use recorded before "unused" is concluded [P].
pub const IGPU_ACTIVE_MIN_SECONDS: u64 = 3600;
/// D13 (432, BC-3236): labelled seconds before "no game ran" is said: a game session is at least that long to count
/// for the GAME workload's evidence minimum (3 h in all), so under an hour of labelled use says nothing of whether
/// games run on this PC [P].
pub const GAME_LABELLED_MIN_SECONDS: u64 = 3600;
/// D14: a limit at or above this reads as "no limit" (boards write 4095.875 W, the field's maximum).
pub const NO_LIMIT_W: f64 = 4000.0;
/// D14: a limit counts as above Intel's figure only by more than this (the register's resolution is 0.125 W).
pub const LIMIT_TOLERANCE_W: f64 = 0.5;
/// The Power saver scheme (`SCHEME_MAX`).
pub const POWER_SAVER_GUID: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";

// --- D12 integrated graphics memory -----------------------------------------------------------------------

pub fn d12(inv: Inv<'_>, telemetry: &Telemetry, igpu_use: &[IgpuUse]) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D12, Check::DayZero, State::InsufficientEvidence, "");
    let gpus = inv.indices("gpu");
    if gpus.is_empty() {
        g.missing.push("inventory gpu.<i>.kind".to_owned());
        g.missing.push("inventory gpu.<i>.vram".to_owned());
        item.summary = "No GPU is in the inventory.".to_owned();
        return g.finish(item);
    }
    let kind = |i: &str| inv.get(&format!("gpu.{i}.kind"));
    for i in gpus.iter().filter(|i| kind(i).is_none()) {
        g.missing.push(format!("inventory gpu.{i}.kind"));
    }
    let integrated: Vec<&String> = gpus
        .iter()
        .filter(|i| kind(i) == Some("integrated"))
        .collect();
    let discrete = gpus.iter().any(|i| kind(i) == Some("discrete"));
    let kinds_unknown = !g.missing.is_empty();
    let Some(igpu) = integrated.first() else {
        if g.missing.is_empty() {
            item.state = State::NotApplicable;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some("the kind of each GPU is read from the graphics driver".to_owned());
            item.summary =
                "No integrated graphics are active: no memory is set aside for them.".to_owned();
        } else {
            item.summary = "The kind of each GPU is not fully in the inventory.".to_owned();
        }
        for i in &gpus {
            g.note(&format!("gpu.{i}.kind"));
        }
        return g.finish(item);
    };
    g.need(&format!("gpu.{igpu}.kind"));
    let reserve = g.need(&format!("gpu.{igpu}.vram")).and_then(value::bytes);
    for i in gpus.iter().filter(|i| kind(i) == Some("discrete")) {
        g.note(&format!("gpu.{i}.kind"));
    }
    let Some(reserve) = reserve else {
        if inv.get(&format!("gpu.{igpu}.vram")).is_some() {
            g.missing
                .push(format!("a parsable inventory gpu.{igpu}.vram"));
        }
        item.summary =
            "The memory reserved for the integrated graphics is not in the inventory.".to_owned();
        return g.finish(item);
    };
    let installed = installed_ram(&mut g, inv);
    // Item 530 (BC-3441): the RAM of an older reading is not the RAM Windows sees now when the newest reading could not
    // be read (LC-07), so it is not named then.
    let usable = telemetry
        .memory
        .as_ref()
        .map(|m| m.ram_bytes)
        .filter(|b| *b > 0 && installed.is_none_or(|i| *b <= i))
        .filter(|_| telemetry.not_read_of(&["mem.total"], None).is_none());
    if let Some(b) = usable {
        g.evidence.push(Evidence::telemetry(
            "mem.total",
            format!("{} visible to Windows", gib_text(b)),
        ));
    }
    let of_ram = match (installed, usable) {
        (Some(i), Some(u)) => format!(
            " of the {} of RAM (Windows can use {})",
            gib_text(i),
            gib_text(u)
        ),
        (Some(i), None) => format!(" of the {} of RAM", gib_text(i)),
        _ => " of RAM".to_owned(),
    };
    item.confidence = Some(ConfidenceClass::High);
    item.why = Some("the reservation is read from the graphics driver".to_owned());
    if reserve < IGPU_RESERVE_MIN {
        item.state = State::Ok;
        // Item 383 (T2-31): up to the reservation could be gained, too little for a BIOS change.
        item.summary = format!(
            "The integrated graphics reserve {}{of_ram}: less than 1 GiB, too little to be worth a BIOS change. \
             Nothing to change.",
            reserve_text(reserve)
        );
        return g.finish(item);
    }
    if !discrete && kinds_unknown {
        item.confidence = None;
        item.summary = "The kind of each GPU is not fully in the inventory.".to_owned();
        return g.finish(item);
    }
    if !discrete {
        item.state = State::Ok;
        // Item 383 (T2-32): without a graphics card the integrated graphics run every program's graphics, not only
        // games; dual channel is not two modules only.
        item.summary = format!(
            "The integrated graphics use {} of RAM reserved at start-up and borrow more as programs need it: memory \
             in dual channel at its rated speed matters more for them than for a graphics card (see Memory profile \
             and Memory slot population). Nothing to change.",
            gib_text(reserve)
        );
        item.notes
            .push("No discrete graphics card is in the inventory: the integrated graphics draw the screen.".to_owned());
        return g.finish(item);
    }
    let usage = igpu_use
        .iter()
        .find(|u| u.gpu == **igpu)
        .filter(|u| u.usable());
    // Item 530 (BC-977): readings of their use, or of the labels that tell the seconds in use, that could not be read
    // may hold the use the others do not show: no "almost no work" from the others, and no "not recorded yet" or "too
    // little active time" when they are what is missing (review 530-tests-6).
    let unread: Vec<&NotRead> = telemetry
        .not_read
        .iter()
        .filter(|n| {
            !n.oldest
                && (n.metric == "label.state"
                    || (n.metric.starts_with("gpu.util.")
                        && (n.entity == format!("gpu.{igpu}") || n.is_read_error_of_all())))
        })
        .collect();
    let not_read = |mut g: Gather<'_>, mut item: Item| {
        g.missing.extend(unread.iter().map(|n| n.missing()));
        item.confidence = None;
        item.why = None;
        item.summary = format!(
            "The integrated graphics reserve {}{of_ram}, but some readings of their use could not be read, so Perfy \
             cannot tell whether they are needed.",
            gib_text(reserve)
        );
        g.finish(item)
    };
    let Some(u) = usage else {
        if !unread.is_empty() {
            return not_read(g, item);
        }
        g.missing.push(format!(
            "telemetry gpu.util.3d of the integrated GPU (gpu.{igpu}) over the last {CPU_DAYS} days"
        ));
        item.confidence = None;
        item.summary = format!(
            "The integrated graphics reserve {}{of_ram}, but their use is not recorded yet: Perfy cannot tell \
             whether they are needed.",
            gib_text(reserve)
        );
        return g.finish(item);
    };
    let days = u.days();
    g.evidence.push(Evidence::telemetry(
        "gpu.util.3d",
        format!(
            "integrated GPU busy {} of {} of active time over {}",
            words::pct(u.mean_3d),
            words::duration(u.active_seconds),
            words::count(days, "day", "days")
        ),
    ));
    if u.active_seconds < IGPU_ACTIVE_MIN_SECONDS {
        if !unread.is_empty() {
            return not_read(g, item);
        }
        g.missing.push(format!(
            "at least 1 h of active time with the integrated GPU's use recorded ({} so far)",
            words::duration(u.active_seconds)
        ));
        item.confidence = None;
        item.summary = format!(
            "The integrated graphics reserve {}{of_ram}; their use was recorded over {} of active time only, too \
             little to tell whether they are needed.",
            gib_text(reserve),
            words::duration(u.active_seconds)
        );
        return g.finish(item);
    }
    // 249 (AR-09): video encoding and decoding, and compute, use the integrated graphics as well as 3D.
    for (series, mean, what) in [
        ("gpu.util.video_codec", u.mean_video, "video codec"),
        ("gpu.util.compute", u.mean_compute, "compute"),
    ] {
        match mean {
            Some(m) => g.evidence.push(Evidence::telemetry(
                series,
                format!(
                    "integrated GPU {what} busy {} of the same time",
                    words::pct(m)
                ),
            )),
            None => g.missing.push(format!(
                "telemetry {series} of the integrated GPU (gpu.{igpu})"
            )),
        }
    }
    g.evidence.push(Evidence::derived(
        "days of use",
        format!(
            "{} with {} s or more of 3D, video codec or compute work at {} or more (use recurs from {})",
            words::count(usize::try_from(u.busy_days).unwrap_or(usize::MAX), "day", "days"),
            super::inputs::IGPU_BUSY_DAY_SECONDS,
            words::pct(super::inputs::IGPU_BUSY_SHARE),
            words::count(
                usize::try_from(super::inputs::IGPU_BUSY_DAYS).unwrap_or(usize::MAX),
                "day",
                "days"
            )
        ),
    ));
    // Item 383 (T2-33): the share of each engine read, not the 3D share under the names of three engines.
    let shares = engine_shares(u);
    if u.used() {
        item.state = State::Ok;
        // Item 383 (T2-32): next to a graphics card, games run on the card; the reservation stays for the use found.
        let found = if u.busy_days >= super::inputs::IGPU_BUSY_DAYS {
            format!(
                "3D, video or compute work on {} of {} ({shares})",
                u.busy_days,
                words::count(days, "day", "days")
            )
        } else {
            format!("on average {shares}")
        };
        item.summary = format!(
            "The integrated graphics reserve {}{of_ram} and are in use: {found}. Nothing to change.",
            gib_text(reserve)
        );
        return g.finish(item);
    }
    if !unread.is_empty() {
        return not_read(g, item);
    }
    item.state = State::Advised;
    // 249: at most medium: a program or screen that needs them later (an encoder, a second screen) is not known.
    item.confidence = Some(ConfidenceClass::Medium);
    item.why = Some(
        "the reservation is read from the graphics driver and the use is measured, but whether a program or a screen \
         needs the integrated graphics later is not known"
            .to_owned(),
    );
    let engines = if u.mean_video.is_some() && u.mean_compute.is_some() {
        "3D, video or compute work"
    } else {
        "3D work"
    };
    item.summary = format!(
        "The integrated graphics reserve {}{of_ram}: this memory is set aside at start-up, and the integrated \
         graphics did almost no {engines} in {} ({shares}).",
        gib_text(reserve),
        words::count(days, "day", "days"),
    );
    // 221c, 249 (AR-07): on a laptop the integrated graphics usually draw the built-in screen, also with a discrete
    // GPU; the shared laptop test, not only the Intel laptop rows of the CPU table.
    let laptop = is_laptop(inv);
    if laptop {
        note_laptop(&mut g, inv);
    }
    // Item 383 (T2-34): the option's names on AMD and Intel boards; the condition applies to turning them off only.
    item.actions = vec![if laptop {
        format!(
            "If the laptop's BIOS has an integrated graphics memory option ({IGPU_OPTION_NAMES}), set it to its \
             minimum. Do not turn the integrated graphics off: on most laptops they draw the built-in screen."
        )
    } else {
        format!(
            "Set the integrated graphics memory option in the BIOS ({IGPU_OPTION_NAMES}) to its minimum. If no \
             screen is connected to the board's video outputs, you can turn the integrated graphics off instead."
        )
    }];
    // Item 410 (BC-3148): the figure says its kind.
    item.ceiling = Some(format!(
        "Up to {} more RAM for Windows, an upper bound: the size of the reservation, read from the graphics driver.",
        gib_text(reserve)
    ));
    if !laptop {
        item.notes.push(IGPU_OFF_FALLBACK.to_owned());
    }
    if !g.missing.is_empty() {
        item.notes.push(NOT_READ.to_owned());
    }
    g.finish(item)
}

/// What turning the integrated graphics off takes away, and the ways back (#143): the board's video outputs no
/// longer give a picture when the graphics card stays black, as it did once after a driver update.
/// Item 383 (T2-34): three statements, three sentences.
pub const IGPU_OFF_FALLBACK: &str = "With the integrated graphics off, the board's video outputs show nothing. If \
     the graphics card ever stays black (after a driver update, for example), restart the PC: the BIOS screen and \
     Windows Safe Mode use the card without its driver. Clearing the BIOS settings (CMOS) turns the integrated \
     graphics on again.";

/// The names of the integrated graphics memory option (item 383, T2-34) *(unverified per board)*.
const IGPU_OPTION_NAMES: &str =
    "often called UMA Frame Buffer Size on AMD boards, DVMT Pre-Allocated on Intel boards";

/// Item 383 (T2-33): the share of each engine of the integrated graphics over the active time ("3D 0.1 %, video 0 %,
/// compute 0 % of 9.0 h of active time"), with the engines whose series were not read named after it.
fn engine_shares(u: &IgpuUse) -> String {
    let mut read = vec![format!("3D {}", words::pct(u.mean_3d))];
    let mut unread = Vec::new();
    for (name, mean) in [("video", u.mean_video), ("compute", u.mean_compute)] {
        match mean {
            Some(m) => read.push(format!("{name} {}", words::pct(m))),
            None => unread.push(name),
        }
    }
    let mut text = format!(
        "{} of {} of active time",
        read.join(", "),
        words::duration(u.active_seconds)
    );
    if !unread.is_empty() {
        text.push_str(&format!("; {} not recorded", unread.join(" and ")));
    }
    text
}

/// A reservation in GiB from 1 GiB, otherwise in MiB.
fn reserve_text(b: u64) -> String {
    if b >= GIB {
        gib_text(b)
    } else {
        format!("{:.0} MiB", b as f64 / MIB as f64)
    }
}

/// The sum of `memory.<i>.size`, recorded as evidence; `None` when a module's size is missing or unparsable.
fn installed_ram(g: &mut Gather<'_>, inv: Inv<'_>) -> Option<u64> {
    let modules = inv.indices("memory");
    if modules.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    for i in &modules {
        let size = g.note(&format!("memory.{i}.size")).and_then(value::bytes)?;
        total = total.checked_add(size)?;
    }
    (total > 0).then_some(total)
}

// --- D13 hybrid processor setup ---------------------------------------------------------------------------

/// D13's certainty reason when it judges the settings (writing rule d, #42).
const SETTINGS_READ: &str = "read from the Windows settings";

/// D13's step for the Power saver plan; Power settings (D18) gives the same step on every other PC and does not
/// repeat it where D13 gives it (item 410).
pub const BALANCED_PLAN_STEP: &str =
    "Select the Balanced power plan in Control Panel, Power Options.";

/// D13's step for the Best power efficiency mode; D18 likewise (item 410).
pub const POWER_MODE_STEP: &str =
    "Choose a power mode other than Best power efficiency in Settings, System, Power & battery.";

/// Whether the processor mixes core types, with the evidence that says so and, for the certainty sentence (writing
/// rule d, #42), its class and where that comes from.
fn hybrid(g: &mut Gather<'_>, inv: Inv<'_>) -> Option<(bool, ConfidenceClass, &'static str)> {
    const WINDOWS: &str = "the core types are read from Windows";
    let high = ConfidenceClass::High;
    match g.note("cpu.hybrid").map(str::trim) {
        Some("yes") => return Some((true, high, WINDOWS)),
        Some("no") => return Some((false, high, WINDOWS)),
        Some(_) => {
            g.missing.push("a parsable inventory cpu.hybrid".to_owned());
            return None;
        }
        None => {}
    }
    // Since cpu-support.md §5.2 the collector writes the group kinds; `cpu.hybrid` is written only as `yes`.
    let kinds: Vec<&str> = inv
        .keys_with_prefix("cpu.pkg")
        .into_iter()
        .filter(|k| k.ends_with(".kind"))
        .collect();
    if !kinds.is_empty() {
        let mut mixed = false;
        for k in kinds {
            if let Some(v) = g.note(k) {
                mixed |= matches!(v.trim(), "p_cores" | "e_cluster");
            }
        }
        return Some((mixed, high, WINDOWS));
    }
    if let Some(m) = cpu_row(inv) {
        g.evidence
            .push(Evidence::fact("CPU facts table", m.summary()));
        return Some((
            m.spec.hybrid(),
            high,
            "the processor's specification gives its core types",
        ));
    }
    // Item 383 (T2-37): an AMD processor outside the table may be a laptop part or a desktop part with Zen 4c or Zen
    // 5c cores; "one core type" is the usual case, not a reading, so the class is Medium.
    if cpu_vendor(inv) == Some(CpuVendor::Amd) {
        if g.note("cpu.vendor").is_none() {
            g.note("cpu.name");
        }
        g.evidence.push(Evidence::derived(
            "core types",
            "not in the inventory for this AMD processor; most AMD processors have one core type",
        ));
        return Some((
            false,
            ConfidenceClass::Medium,
            "the inventory has no core types for this AMD processor, and most AMD processors have one core type",
        ));
    }
    g.missing.push("inventory cpu.hybrid".to_owned());
    None
}

pub(crate) fn is_power_saver(plan: &str) -> bool {
    let p = plan.trim();
    p.eq_ignore_ascii_case("power saver") || p.eq_ignore_ascii_case(POWER_SAVER_GUID)
}

/// The name of a well-known plan, for the ok text.
fn plan_name(plan: &str) -> Option<&'static str> {
    let p = plan.trim();
    if p.eq_ignore_ascii_case("balanced") || p.eq_ignore_ascii_case(BALANCED_GUID) {
        Some("Balanced")
    } else if p.eq_ignore_ascii_case("high performance") {
        Some("High performance")
    } else if p.eq_ignore_ascii_case("ultimate performance") {
        Some("Ultimate Performance")
    } else {
        None
    }
}

/// `power.mode` names the Best power efficiency mode (agent fact, next step 4 of cpu-support.md).
pub(crate) fn is_efficiency_mode(mode: &str) -> bool {
    let m = mode.trim();
    m.eq_ignore_ascii_case("best_power_efficiency")
        || m.eq_ignore_ascii_case("best power efficiency")
}

/// D13 over the inventory; `telemetry` tells whether games ran (249, AR-06) and `ac` how long the PC ran on battery.
pub fn d13(inv: Inv<'_>, telemetry: &Telemetry, ac: Option<&AcPower>) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D13, Check::DayZero, State::InsufficientEvidence, "");
    let Some((mixed, read, source)) = hybrid(&mut g, inv) else {
        item.summary =
            "Whether the processor has two types of core is not in the inventory.".to_owned();
        return g.finish(item);
    };
    if !mixed {
        item.state = State::NotApplicable;
        item.confidence = Some(read);
        item.why = Some(source.to_owned());
        item.summary =
            "The processor has one type of core: Windows has no choice of core type to make for games.".to_owned();
        return g.finish(item);
    }
    let plan = g.need("power.plan");
    let plan_guid = g.note("power.plan_guid");
    let game_mode = g.need("game_mode");
    let mode = g.note("power.mode");
    let saver = plan.is_some_and(is_power_saver) || plan_guid.is_some_and(is_power_saver);
    // PG-05 (cpu-support.md §7.1, BC-1504): "P-cores" and "E-cores" are Intel's names. An AMD part with two core
    // types (Zen 4c, Zen 5c) reads the neutral names, at Medium: how Windows places a game's threads on its two core
    // types is known from Intel's hybrid parts only.
    let intel = cpu_vendor(inv) == Some(CpuVendor::Intel);
    let (cores, fast, slow) = if intel {
        ("P-cores and E-cores", "the P-cores", "the E-cores")
    } else {
        ("two types of core", "the faster cores", "the slower cores")
    };
    let (class, reason) = if intel {
        (ConfidenceClass::High, SETTINGS_READ.to_owned())
    } else {
        (
            ConfidenceClass::Medium,
            "the settings are read from Windows, but their effect on this processor's two core types is known from \
             Intel's hybrid processors only"
                .to_owned(),
        )
    };
    let mut found = Vec::new();
    let mut why = Vec::new();
    let mut actions = Vec::new();
    if game_mode.map(str::trim) == Some("off") {
        found.push("Game Mode is off".to_owned());
        // Item 383 (T2-35): Microsoft documents that Game Mode helps keep a game's frame rate steady (as Learn's Game
        // Mode page says); that it keeps the game's threads on the faster cores is not documented, and the text says
        // so.
        why.push(format!(
            "Microsoft says Game Mode helps keep a game's frame rate steady, and it may help Windows keep the game's \
             threads on {fast} (unverified)"
        ));
        actions.push("Turn Game Mode on in Settings, Gaming, Game Mode.".to_owned());
    }
    // 249 (AR-06): a power-saving setting on a laptop that runs on battery most of the time saves the battery as
    // designed: a note for games, not advice. Review 530-robustness-2 (BC-977, BC-3442): the seconds of `power.ac`
    // that could not be read are on neither power source; they may all have been on AC power, so "most of the time
    // on battery" needs the battery seconds read to outnumber the AC seconds read plus them. Otherwise the power source
    // is not known, as when it is not recorded.
    let efficiency = mode.is_some_and(is_efficiency_mode);
    // Item 645 (BC-3881): the entry of the read over the window `AcPower` counts, not D18's (a shorter window, first in
    // the list): the seconds added to the AC seconds are those of the window they are compared with.
    let ac_unread = telemetry.not_read_of(&["power.ac"], Some(AC_WINDOW_ENTITY));
    let on_battery = ac.filter(|a| {
        is_laptop(inv)
            && match ac_unread {
                None => a.mostly_on_battery(),
                Some(n) => AcPower {
                    on_ac_seconds: a.on_ac_seconds.saturating_add(n.seconds),
                    on_battery_seconds: a.on_battery_seconds,
                }
                .mostly_on_battery(),
            }
    });
    if let Some(n) = ac_unread.filter(|_| is_laptop(inv) && (saver || efficiency)) {
        g.missing.push(n.missing());
    }
    if let Some(a) = on_battery.filter(|_| saver || efficiency) {
        g.evidence.push(Evidence::telemetry(
            "power.ac",
            format!(
                "on battery {} and on AC power {} of the recorded time",
                words::duration(a.on_battery_seconds),
                words::duration(a.on_ac_seconds)
            ),
        ));
        item.notes.push(
            "This laptop ran on battery most of the time: the Power saver plan and the Best power efficiency mode \
             save the battery as designed. For a game, plug in and choose the Balanced plan or a faster power mode \
             (Settings, System, Power & battery)."
                .to_owned(),
        );
    } else {
        if saver {
            found.push("the Power saver plan is active".to_owned());
            why.push(format!(
                "the Power saver plan sends more work to {slow} and lowers the clocks"
            ));
            actions.push(BALANCED_PLAN_STEP.to_owned());
        }
        if efficiency {
            found.push("the power mode is Best power efficiency".to_owned());
            why.push(format!("this mode sends more work to {slow}"));
            actions.push(POWER_MODE_STEP.to_owned());
        }
    }
    let found: Vec<&str> = found.iter().map(String::as_str).collect();
    let why: Vec<&str> = why.iter().map(String::as_str).collect();
    // 249 (AR-06): these settings matter for games; with labels that show no game in the window, information.
    // 432 (BC-3236): "no game ran" needs labels over at least GAME_LABELLED_MIN_SECONDS; with fewer, whether games
    // run is not known, as without labels.
    let games = telemetry.workload_use.and_then(|u| {
        (u.game_seconds > 0 || u.labelled_seconds >= GAME_LABELLED_MIN_SECONDS)
            .then_some(u.game_seconds)
    });
    if !found.is_empty() && games == Some(0) {
        // 367 (BC-2301): the span the labels cover, not the window's nominal one, when they cover less. They are the
        // days with recorded use of the window, which is no age of the store: a PC used on 8 days of the 30 has
        // labels on 8 days (review of 367).
        let labelled = telemetry.workload_use.map_or(0, |u| u.labelled_days);
        let (on, span) = if i64::from(labelled) < WORKLOAD_DAYS {
            let days = words::count(
                usize::try_from(labelled).unwrap_or(usize::MAX),
                "day",
                "days",
            );
            (
                "on",
                format!("the {days} with recorded use in the last {WORKLOAD_DAYS} days"),
            )
        } else {
            ("in", format!("the last {WORKLOAD_DAYS} days"))
        };
        item.state = State::Ok;
        item.confidence = Some(class);
        item.why = Some(format!(
            "{reason}; the workload labels of {span} show no game"
        ));
        item.summary = format!(
            "{} on a processor with {cores}, but no game ran {on} {span}: these settings matter for games, so \
             nothing to change now.",
            capitalise(&join_and(&found))
        );
        item.notes.push(format!(
            "If you play games on this PC: {}",
            actions.join(" ")
        ));
        return g.finish(item);
    }
    if !found.is_empty() {
        if games.is_none() {
            item.notes.push(match telemetry.workload_use {
                Some(u) => format!(
                    "Perfy has labelled {} of use so far, too little to tell whether games run on this PC; these \
                     settings matter for games.",
                    words::duration(u.labelled_seconds)
                ),
                None => "Perfy has no workload labels yet to tell whether games run on this PC; these settings \
                         matter for games."
                    .to_owned(),
            });
        }
        item.state = State::Advised;
        item.confidence = Some(class);
        item.why = Some(reason);
        item.summary = format!(
            "{} on a processor with {cores}: {}.",
            capitalise(&join_and(&found)),
            join_and(&why)
        );
        item.actions = actions;
        if !g.missing.is_empty() {
            item.notes.push(NOT_READ.to_owned());
        }
        return g.finish(item);
    }
    if game_mode.map(str::trim) != Some("on") || plan.is_none() {
        if game_mode.is_some() && game_mode.map(str::trim) != Some("on") {
            g.missing
                .push("a parsable inventory game_mode (on or off)".to_owned());
        }
        item.summary =
            "The Game Mode and power plan settings are not fully in the inventory: Perfy cannot check them yet."
                .to_owned();
        return g.finish(item);
    }
    item.state = State::Ok;
    item.confidence = Some(class);
    item.why = Some(reason);
    // Item 383 (T2-36): the plan does not change with the power source; a power-saving setting kept as a note on a
    // laptop that ran on battery most of the time is named as such, not as a setting that keeps games on the fast
    // cores.
    let saving: Vec<&str> = [
        (saver, "the Power saver plan is active"),
        (efficiency, "the power mode is Best power efficiency"),
    ]
    .into_iter()
    .filter_map(|(on, text)| on.then_some(text))
    .collect();
    item.summary = if on_battery.is_some() && !saving.is_empty() {
        format!(
            "Game Mode is on; {}, and this laptop ran on battery most of the time, where {} the battery as \
             designed (see the note for games). Nothing to change.",
            join_and(&saving),
            if saving.len() == 1 {
                "it saves"
            } else {
                "they save"
            }
        )
    } else {
        format!(
            "Game Mode is on and {}: Windows can keep games on {fast}. Nothing to change.",
            plan_text_of(plan, plan_guid)
        )
    };
    g.finish(item)
}

/// D13's ok text of the active plan.
fn plan_text_of(plan: Option<&str>, plan_guid: Option<&str>) -> String {
    plan.and_then(plan_name)
        .or_else(|| plan_guid.and_then(plan_name))
        .map_or_else(
            || "the active power plan is not Power saver".to_owned(),
            |n| format!("the {n} plan is active"),
        )
}

fn join_and(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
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

// --- D14 Intel power limits -------------------------------------------------------------------------------

/// A limit value as the texts write it: whole watts, rounded down (a board's 4095.875 W reads 4095 W).
fn watts(v: f64) -> String {
    format!("{:.0} W", v.floor())
}

/// D14's series, read through the broker (`advice_cpu::power_limits`).
pub const D14_SERIES: [&str; 4] = [
    "cpu.pl1.limit",
    "cpu.pl2.limit",
    "cpu.pl1.time",
    "cpu.throttle",
];

/// D14 over the broker's limits. Review 530-correctness-2 (BC-977, BC-3443): `telemetry` gives D14's series whose
/// readings could not be read (`Telemetry::not_read`): a limit whose newest reading may be in a block that does not
/// decode is passed as `None`, which D14 never takes for a limit the register did not give. With such a limit, D14
/// concludes only the advice the limits read show; "nothing to change", "recorded none" and "gave no value" are not
/// said, and the readings are named as missing inputs.
pub fn d14(inv: Inv<'_>, telemetry: &Telemetry, limits: Option<&PowerLimitSummary>) -> Item {
    let mut g = Gather::new(inv);
    let mut item = Item::new(RuleId::D14, Check::DayZero, State::InsufficientEvidence, "");
    let unread: Vec<&NotRead> = D14_SERIES
        .iter()
        .filter_map(|s| telemetry.not_read_of(&[s], None))
        .collect();
    let unread_of = |series: &str| unread.iter().copied().find(|n| n.metric == series);
    let written = g.note("cpu.vendor");
    if written.is_none() {
        g.note("cpu.name");
    }
    match (cpu_vendor(inv), written) {
        (Some(CpuVendor::Intel), _) => {}
        (Some(CpuVendor::Amd), _) | (None, Some(_)) => {
            item.state = State::NotApplicable;
            item.confidence = Some(ConfidenceClass::High);
            item.why = Some(
                if written.is_some() {
                    "the processor's vendor is read from the processor"
                } else {
                    "the processor's name is read from the firmware"
                }
                .to_owned(),
            );
            item.summary = "The processor is not an Intel processor: this check reads the power limits of Intel \
                            processors."
                .to_owned();
            return g.finish(item);
        }
        (None, None) => {
            g.missing.push("inventory cpu.vendor".to_owned());
            item.summary = "The processor's vendor is not in the inventory.".to_owned();
            return g.finish(item);
        }
    }
    // CPU-SUPPORT (2026-11-09): the check and its step (the board's Intel default profile) are of desktop boards; a
    // server processor's limits are the platform's, and Intel publishes its TDP only.
    if let Some(m) = cpu_row(inv).filter(|m| m.spec.server()) {
        g.evidence
            .push(Evidence::fact("CPU facts table", m.summary()));
        item.state = State::NotApplicable;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("the processor's model is read from the firmware".to_owned());
        item.summary = format!(
            "The {} is a server processor: its power limits are set by the server's firmware, and Intel's desktop \
             default profiles do not apply to it, so this check does not apply.",
            m.name()
        );
        return g.finish(item);
    }
    // 221c (cpu-support.md §1.2): a laptop processor's limits are set by the PC maker for the machine's cooling and
    // power supply, often per performance mode; Intel's figures and the board's desktop default profile do not apply.
    if let Some(m) = cpu_row(inv).filter(|m| m.spec.mobile()) {
        g.evidence
            .push(Evidence::fact("CPU facts table", m.summary()));
        item.state = State::NotApplicable;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("the processor's model is read from the firmware".to_owned());
        let read = limits.filter(|l| l.has_data()).and_then(|l| {
            let pl1 = l.pl1_w.filter(|v| v.is_finite() && *v > 0.0);
            let pl2 = l.pl2_w.filter(|v| v.is_finite() && *v > 0.0);
            (pl1.is_some() || pl2.is_some()).then(|| {
                let span = format!(
                    "latest value; {} with the processor's registers read",
                    words::duration(l.throttle_seconds)
                );
                for (series, v) in [("cpu.pl1.limit", pl1), ("cpu.pl2.limit", pl2)] {
                    if let Some(v) = v {
                        g.evidence
                            .push(Evidence::telemetry(series, format!("{v:.3} W, {span}")));
                    }
                }
                format!(
                    " The PC maker sets {} on this machine.",
                    limits_text(pl1, pl2)
                )
            })
        });
        item.summary = format!(
            "The {} is a laptop processor: the PC maker sets its power limits for the machine's cooling and power \
             supply, often per performance mode, and Intel's desktop default profiles do not apply to it, so this \
             check does not apply.{}",
            m.name(),
            read.unwrap_or_default()
        );
        return g.finish(item);
    }
    // 249 (AR-07): a laptop whose processor is not in the table's laptop rows: the same reason.
    if is_laptop(inv) {
        note_laptop(&mut g, inv);
        item.state = State::NotApplicable;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("the inventory describes a laptop".to_owned());
        item.summary = "This PC is a laptop: the PC maker sets the processor's power limits for the machine's \
                        cooling and power supply, often per performance mode, and Intel's desktop default profiles do \
                        not apply to it, so this check does not apply."
            .to_owned();
        return g.finish(item);
    }
    let Some(l) = limits.filter(|l| l.has_data()) else {
        // Review 530-correctness-2: readings that could not be read are no PawnIO that recorded none.
        if !unread.is_empty() {
            g.missing.extend(unread.iter().map(|n| n.missing()));
            item.summary = "Readings of the processor's power-limit registers could not be read, so the power limits \
                            are not checked."
                .to_owned();
            return g.finish(item);
        }
        // CS-D7: most Intel machines have no PawnIO; an insufficient-evidence card on each would be noise.
        item.state = State::NotApplicable;
        item.confidence = Some(ConfidenceClass::High);
        item.why = Some("Perfy's records hold no power-limit reading".to_owned());
        // Item 383 (T2-39): the check applies to this processor but could not run; the state stays not applicable
        // (CS-D7), and the text says what happened.
        item.summary =
            "Perfy reads the power limits only through the optional PawnIO hardware access, which \
                        recorded none, so this check is skipped."
                .to_owned();
        return g.finish(item);
    };
    let pl1 = l.pl1_w.filter(|v| v.is_finite() && *v > 0.0);
    let pl2 = l.pl2_w.filter(|v| v.is_finite() && *v > 0.0);
    let span = format!(
        "latest value; {} with the processor's registers read",
        words::duration(l.throttle_seconds)
    );
    for (series, v) in [("cpu.pl1.limit", pl1), ("cpu.pl2.limit", pl2)] {
        match (v, unread_of(series)) {
            (Some(v), _) => g
                .evidence
                .push(Evidence::telemetry(series, format!("{v:.3} W, {span}"))),
            // Review 530-correctness-2: the newest reading could not be read.
            (None, Some(n)) => g.missing.push(n.missing()),
            (None, None) => g.missing.push(format!("telemetry {series}")),
        }
    }
    // The other series whose readings could not be read (the time window, the throttle mask) are named too.
    for n in unread
        .iter()
        .filter(|n| !matches!(n.metric.as_str(), "cpu.pl1.limit" | "cpu.pl2.limit"))
    {
        g.missing.push(n.missing());
    }
    // Review 530-correctness-2: a limit not passed because its newest reading could not be read (not a limit the
    // register gave no value for).
    let not_known: Vec<&str> = [
        ("PL1 (the long-duration power limit)", pl1, "cpu.pl1.limit"),
        ("PL2 (the short-duration power limit)", pl2, "cpu.pl2.limit"),
    ]
    .into_iter()
    .filter(|(_, v, series)| v.is_none() && unread_of(series).is_some())
    .map(|(name, _, _)| name)
    .collect();
    if let Some(t) = l.tau_s.filter(|t| t.is_finite() && *t > 0.0) {
        g.evidence.push(Evidence::telemetry(
            "cpu.pl1.time",
            format!("{t:.3} s, {span}"),
        ));
        // Item 383 (T2-41): what Tau means for the user.
        item.notes.push(format!(
            "The processor may stay above PL1, up to PL2, for about {t:.0} s (Tau) before PL1 applies."
        ));
    }
    if pl1.is_none() && pl2.is_none() {
        item.summary = if not_known.is_empty() {
            "The processor's power limits were not read: its power-limit register gave no value."
                .to_owned()
        } else {
            "The newest readings of the processor's power limits could not be read, so they are not checked."
                .to_owned()
        };
        return g.finish(item);
    }
    let row = cpu_row(inv);
    if let Some(m) = row {
        g.evidence
            .push(Evidence::fact("CPU facts table", m.summary()));
    }
    // 249: PL1 is compared with Intel's PL1 figure (the default profile's, else the base power) and PL2 with its PL2
    // figure (else the maximum turbo power), never PL1 with the turbo figure.
    let figures = row.and_then(|m| m.spec.intel_figures_w());
    // REL-F09 (BC-3136): PL1 is compared only where Intel's documents give the model's default PL1. On the K rows where
    // they do not, the base power is not that default (reviews give PL1 = PL2 = the maximum turbo power), and a board
    // at Intel's default would keep the item for good.
    let pl1_documented = row.is_none_or(|m| m.spec.intel_pl1_default_documented());
    let unlimited = |v: Option<f64>| v.is_some_and(|v| v >= NO_LIMIT_W);
    let above = |v: Option<f64>, b: Option<u16>| match (v, b) {
        (Some(v), Some(b)) => v > f64::from(b) + LIMIT_TOLERANCE_W,
        (Some(v), None) => v >= NO_LIMIT_W,
        (None, _) => false,
    };
    let pl1_figure = figures.filter(|_| pl1_documented).map(|f| f.0);
    let fires = above(pl1, pl1_figure) || above(pl2, figures.map(|f| f.1));
    if figures.is_none() && !fires {
        g.missing.push(
            "fact Intel's power figures for this model (not in the CPU facts table)".to_owned(),
        );
        item.summary = format!(
            "The board sets {}; Perfy has no Intel figure for this processor to compare them with.",
            limits_text(pl1, pl2)
        );
        return g.finish(item);
    }
    // REL-F09: on those rows a PL1 above the base power is not judged: insufficient evidence, and no step.
    if let (Some(m), Some((base_w, turbo_w, _))) = (row, figures)
        && !fires
        && !pl1_documented
        && above(pl1, Some(base_w))
    {
        g.missing.push(format!(
            "fact Intel's default PL1 for the {} (Intel's documents read on 2026-11-22 give none)",
            m.name()
        ));
        item.summary = format!(
            "The board sets {}; Intel's documents give no default PL1 for the {} to compare PL1 with{}.",
            limits_text(pl1, pl2),
            m.name(),
            if pl2.is_some() {
                format!(", and PL2 is within its maximum turbo power, {turbo_w} W")
            } else {
                String::new()
            }
        );
        return g.finish(item);
    }
    // The text names Intel's figure: it comes from the facts table, offline knowledge (lower confidence).
    let figure = row.and_then(intel_figure);
    // 249: "no effective limit" from the register alone is medium: the board or the platform may enforce a limit
    // Perfy does not read.
    item.confidence = Some(ConfidenceClass::Medium);
    item.why = Some(
        if row.is_some() {
            // Item 383 (T2-41).
            "the limits are read from the processor; Intel's figures come from Perfy's CPU table and have not been \
             checked against Intel's product pages yet"
        } else {
            "the limits are read from the processor's power-limit register only; the board may enforce another \
             limit that Perfy does not read"
        }
        .to_owned(),
    );
    if !fires {
        let within = figure.map_or_else(String::new, |(what, value)| {
            format!(", within {what}, {value}")
        });
        // Review 530-correctness-2: a limit whose newest reading could not be read may be above Intel's figure.
        if !not_known.is_empty() {
            item.confidence = None;
            item.why = None;
            item.summary = format!(
                "The board sets {}{within}, but the newest reading of {} could not be read, so {} not checked.",
                limits_text(pl1, pl2),
                join_and(&not_known),
                if not_known.len() == 1 {
                    "it is"
                } else {
                    "they are"
                }
            );
            return g.finish(item);
        }
        item.state = State::Ok;
        item.summary = format!(
            "The board sets {}{within}: nothing to change.",
            limits_text(pl1, pl2)
        );
        return g.finish(item);
    }
    let group = row.is_some_and(|m| m.spec.microcode.is_some());
    item.state = State::Advised;
    item.severity = if group && cpus::INTEL_FACTS_CONFIRMED {
        Severity::Warning
    } else {
        Severity::Info
    };
    let no_limit = unlimited(pl1) || unlimited(pl2);
    let effect = if no_limit {
        "without a limit the processor draws as much power as its cooling and temperature allow"
    } else {
        "above Intel's figure the processor draws more power and heat for a higher clock under long all-core load"
    };
    let generation = if group {
        ", and on this generation Intel advises its default profile for stability"
    } else {
        ""
    };
    // ADVICE-ACTION: the finding has a step, in the BIOS (Perfy changes nothing itself).
    // (No setting value: Perfy names the board's own profile, not numbers to type.)
    // 249: the step names the profile at the figure it checks (Intel Default Settings), never the Baseline profile,
    // which sits below it.
    // Item 383 (T2-38, T2-41): the step refers to a figure only when the summary names one; without a row, the
    // older boards' way back to Intel's limits is named too *(unverified per board)*.
    item.actions.push(match (figures, &figure) {
        (Some((_, _, true)), _) => "In the BIOS, select Intel Default Settings and its profile whose limits \
                                    match Intel's figure above (on some boards Intel Default, or the Intel \
                                    Performance profile): free and reversible."
            .to_owned(),
        // REL-F09: only the PL2 figure is named on a row without a documented default PL1.
        (Some(_), Some(_)) if !pl1_documented => "In the BIOS, select the board's Intel default limits (often \
                                                  called Intel Default Settings), then check that PL2 is at most \
                                                  Intel's figure above: free and reversible."
            .to_owned(),
        (Some((_, _, false)), Some(_)) => "In the BIOS, select the board's Intel default limits (often called \
                                           Intel Default Settings), which follow Intel's figures above: free and \
                                           reversible."
            .to_owned(),
        _ => "In the BIOS, select the board's Intel default limits (named Intel Default Settings on boards with a \
              BIOS from 2024 or later; on older boards, turn off the option that lifts the limits, often named \
              Multi-Core Enhancement or Enhanced Multi-Core Performance): free and reversible."
            .to_owned(),
    });
    let figure = figure.map_or_else(String::new, |(what, value)| format!("; {what} is {value}"));
    item.summary = format!(
        "The board sets {}{figure}: {effect}{generation}. The limits are BIOS settings; Perfy does not change \
         them.",
        limits_text(pl1, pl2)
    );
    if !g.missing.is_empty() {
        item.notes.push(NOT_READ.to_owned());
    }
    if group && !cpus::INTEL_FACTS_CONFIRMED {
        g.evidence.push(Evidence::derived(
            "severity",
            "Info until a facts review confirms Intel's list of affected models and its default profiles \
             (unverified)",
        ));
    }
    g.finish(item)
}

/// "PL1 and PL2 (the long- and short-duration power limits) to 4095 W, no effective power limit", "PL1 (the
/// long-duration power limit) to 125 W and PL2 (the short-duration power limit) to 253 W". Item 383 (T2-40): the
/// first use of PL1 and PL2 in a D14 text says what they are.
fn limits_text(pl1: Option<f64>, pl2: Option<f64>) -> String {
    const PL1: &str = "PL1 (the long-duration power limit)";
    const PL2: &str = "PL2 (the short-duration power limit)";
    let one = |v: f64| {
        if v >= NO_LIMIT_W {
            format!("{}, no effective power limit", watts(v))
        } else {
            watts(v)
        }
    };
    match (pl1, pl2) {
        (Some(a), Some(b)) if (a - b).abs() <= LIMIT_TOLERANCE_W => {
            format!(
                "PL1 and PL2 (the long- and short-duration power limits) to {}",
                one(a)
            )
        }
        (Some(a), Some(b)) => format!("{PL1} to {} and {PL2} to {}", one(a), one(b)),
        (Some(a), None) => format!("{PL1} to {}", one(a)),
        (None, Some(b)) => format!("{PL2} to {}", one(b)),
        (None, None) => "no power limit Perfy could read".to_owned(),
    }
}

/// Intel's figure for the model, as (what, value): ("Intel's default for the Core i9-13900K", "253 W for both
/// (default profile, Intel, 2024)"), or the maximum turbo power of a model without a default profile.
fn intel_figure(m: CpuMatch) -> Option<(String, String)> {
    match m.spec.power {
        cpus::Power::Intel {
            default_profile_w: Some((pl1, pl2)),
            ..
        } => Some((
            format!("Intel Default Settings for the {}", m.name()),
            if pl1 == pl2 {
                format!("{pl1} W for both (Intel's default profile, 2024)")
            } else {
                format!("{pl1} W for PL1 and {pl2} W for PL2 (Intel's default profile, 2024)")
            },
        )),
        // REL-F09: without a documented default PL1, only the PL2 figure.
        cpus::Power::Intel { turbo_w, .. } if !m.spec.intel_pl1_default_documented() => Some((
            format!("Intel's maximum turbo power for the {}", m.name()),
            format!(
                "{turbo_w} W, its figure for PL2 (Intel's documents give no default PL1 for it)"
            ),
        )),
        cpus::Power::Intel {
            base_w, turbo_w, ..
        } => Some((
            format!("Intel's specification for the {}", m.name()),
            format!(
                "{base_w} W for PL1 (base power) and {turbo_w} W for PL2 (maximum turbo power)"
            ),
        )),
        // A server row gives the TDP only: no figure for PL1 or PL2.
        cpus::Power::Amd { .. } | cpus::Power::Server { .. } => None,
    }
}

#[cfg(test)]
#[path = "cpu_rules_tests.rs"]
mod tests;
