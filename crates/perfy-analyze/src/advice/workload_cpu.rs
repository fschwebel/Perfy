//! The CPU-family telemetry rules and wording of cpu-support.md §7.3 (CS-C4, CS-C5): GAME.ecores, X.power and
//! X.vrm, and the family texts that GAME.cpu1t, BUILD.cpu and X.cooling add. A child of `workload_rules`, so that
//! each rule there calls one function here and the shared rule code stays small.
//!
//! The family comes from the inventory (`cpu.vendor`, else the name; the CPU facts table, [`crate::advice::cpus`]).
//! Placement on E-cores or across CCDs is inferred from the load of each core group (§7.1): no text says that Perfy
//! saw the scheduler's decision.

use super::super::cpu_rules::{is_efficiency_mode, is_power_saver};
use super::super::cpus::{CpuMatch, CpuSpec, CpuVendor, Power, VCache};
use super::super::inputs::PowerLimitSummary;
use super::super::rules::{cpu_row, cpu_vendor};
use super::*;

/// GAME.ecores: `ecore_misplaced` share of GAME seconds (cpu-support.md §7.3: ≥ 5 %) [P].
pub const ECORE_SHARE: f64 = 0.05;
/// X.power: power-limit share of CPU-bound (CPU_ALL ON) time (§7.3: ≥ 20 %) [P].
pub const POWER_SHARE: f64 = 0.20;
/// X.power: share of its inferred seconds with a temperature reading for the inferred limit to be named a power limit
/// (N3A-F03) [P].
pub const TEMPERATURE_READ_SHARE: f64 = 0.9;
/// X.vrm: `prochot` seconds over the window (§7.3: ≥ 60 s) [P].
pub const PROCHOT_SECONDS: u64 = 60;
/// X.vrm: days with [`PROCHOT_DAY_SECONDS`] of `prochot` while busy for normal advice (§7.3: ≥ 2) [P].
pub const PROCHOT_DAYS: usize = 2;
/// X.vrm (248, DEC-205): a day counts with this many `prochot` seconds while the processor was busy [P].
pub const PROCHOT_DAY_SECONDS: u64 = 30;

/// The GAME.cpu1t step on a hybrid processor whose game also ran on the E-cores.
pub const ECORES_FIRST: &str = "See Game threads ran on the E-cores first: on an E-core the main thread runs at a \
     lower clock.";

/// Whether the processor has P-cores and E-cores: `cpu.hybrid`, else the group kinds, else the CPU facts table.
fn hybrid(inv: Inv<'_>) -> bool {
    match inv.get("cpu.hybrid").map(str::trim) {
        Some(v) => v == "yes",
        None => {
            let kinds = inv
                .keys_with_prefix("cpu.pkg")
                .into_iter()
                .filter(|k| k.ends_with(".kind"))
                .any(|k| matches!(inv.get(k).map(str::trim), Some("p_cores" | "e_cluster")));
            kinds || cpu_row(inv).is_some_and(|m| m.spec.hybrid())
        }
    }
}

/// The memory profile's name on the platform (CS-C6, #113): XMP on Intel, EXPO on AM5, XMP or DOCP on AM4; `None`
/// when the inventory tells neither ([`super::super::rules::memory_profile`]).
pub(super) fn profile_name(ctx: &Ctx<'_>) -> Option<&'static str> {
    super::super::rules::memory_profile(ctx.inv()).map(super::super::rules::MemoryProfile::name)
}

// --- GAME.ecores ------------------------------------------------------------------------------------------

/// The share of the gaming time in which the processor (the game's main thread, CPU_1T, or every core, CPU_ALL) was
/// dominant: it limited the frames.
fn cpu_bound_share(a: &Agg) -> f64 {
    a.share(
        a.dominant_seconds(kind(ResourceKind::Cpu1T))
            .saturating_add(a.dominant_seconds(kind(ResourceKind::CpuAll))),
    )
}

/// Whether GAME.ecores fires. D-17: the placement matters only while the processor limits the frames, so with the
/// overlap counted by the label rollups the item needs [`ECORE_SHARE`] of the gaming time in which both held; label
/// rollups stored before it give two shares of the whole gaming time, each needed at [`ECORE_SHARE`] (249).
fn ecores_fire(a: &Agg) -> bool {
    match a.overlaps {
        Some(o) => a.share(o.ecore_cpu) >= ECORE_SHARE,
        None => {
            a.share(a.tag_seconds(Tag::EcoreMisplaced)) >= ECORE_SHARE
                && cpu_bound_share(a) >= ECORE_SHARE
        }
    }
}

/// GAME.ecores (CS-C4): the game's busy threads ran on the E-cores while the P-cores were mostly idle.
pub(super) fn game_ecores(ctx: &Ctx<'_>, a: &Agg, met: bool, out: &mut Vec<TelemetryItem>) {
    let w = Workload::Game;
    let ecore_seconds = a.tag_seconds(Tag::EcoreMisplaced);
    let share = a.share(ecore_seconds);
    let cpu_bound = cpu_bound_share(a);
    if !ecores_fire(a) {
        return;
    }
    // D-17: the seconds in which the processor limited the frames while the game ran on the E-cores; `None` with label
    // rollups stored before they were counted.
    let both = a.overlaps.map(|o| o.ecore_cpu);
    let inv = ctx.inv();
    // 249, GAME-TARGET (274): the stored games of the sessions the processor limited.
    let games = session_games(&ctx.sessions(w), |s| {
        s.limiters
            .iter()
            .any(|(r, n)| matches!(r.kind, ResourceKind::Cpu1T | ResourceKind::CpuAll) && *n > 0)
    });
    let named = if games.is_empty() {
        String::new()
    } else {
        format!(" ({})", games.join(", "))
    };
    let mut item = match both {
        // D-17: the overlap, as a part of the E-core time.
        Some(n) => TelemetryItem::new(
            RuleKey::GameEcores,
            Some(w),
            a.share(n),
            format!(
                "In {} of {}{named}, the game's busy threads ran on the E-cores while the P-cores were mostly idle, \
                 and the processor limited the frames in {} of that time: E-cores run at a lower clock and do less \
                 work per clock, so a frame that waits for the processor takes longer while the game runs on them.",
                words::pct(share),
                words::time_of(w, a.seconds, a.days.len()),
                words::pct(WholeUse::share_of(n, ecore_seconds))
            ),
        ),
        // 384 (BC-3102): without the overlap the processor's share is of the whole gaming time, and the text says so.
        None => TelemetryItem::new(
            RuleKey::GameEcores,
            Some(w),
            share,
            format!(
                "In {} of {}{named}, the game's busy threads ran on the E-cores while the P-cores were mostly idle, \
                 and the processor limited the frames in {} of the gaming time: E-cores run at a lower clock and do \
                 less work per clock, so a frame that waits for the processor takes longer while the game runs on \
                 them.",
                words::pct(share),
                words::time_of(w, a.seconds, a.days.len()),
                words::pct(cpu_bound)
            ),
        ),
    };
    item.evidence.push(ev(
        "label.role.cpu_1t",
        format!(
            "the processor (main thread or every core) limited {} of gaming time",
            words::pct(cpu_bound)
        ),
    ));
    item.evidence.push(ev(
        "label.tags",
        format!(
            "game threads on the E-cores with the P-cores mostly idle {} of gaming time (inferred from the load of \
             each core group)",
            words::pct(share)
        ),
    ));
    if let Some(n) = both {
        item.evidence.push(ev(
            "label.tags",
            format!(
                "the processor limited the frames while the game's threads ran on the E-cores {} of gaming time",
                words::pct(a.share(n))
            ),
        ));
    }
    let game_mode = inv.get("game_mode").map(str::trim);
    let plan = inv.get("power.plan");
    let plan_guid = inv.get("power.plan_guid");
    let mode = inv.get("power.mode");
    for (key, value) in [
        ("game_mode", game_mode),
        ("power.plan", plan),
        ("power.mode", mode),
    ] {
        if let Some(v) = value {
            item.evidence.push(Evidence::inventory(key, v));
        }
    }
    // 249 (AR-09): no "keep the game in the foreground" step: the tag counts the seconds the game had the foreground.
    if game_mode == Some("off") {
        item.actions
            .push("Turn Game Mode on in Settings, Gaming, Game Mode.".to_owned());
    }
    let games = ctx
        .inputs
        .history
        .and_then(|h| h.game_listed.as_deref())
        .unwrap_or(&[]);
    match listed_verdict(games) {
        Listed::No => item.actions.push(
            "In Xbox Game Bar (Win+G, Settings), tick \"Remember this is a game\" while the game runs: Windows \
             does not list it as a game."
                .to_owned(),
        ),
        Listed::Unknown => item.actions.push(
            "Check in Xbox Game Bar (Win+G, Settings) that \"Remember this is a game\" is ticked while the game \
             runs."
                .to_owned(),
        ),
        Listed::Yes => {}
    }
    // 384: one step per setting found, each with its own place (the power plan is in Control Panel, the power mode in
    // Settings), worded as the power setup check words them.
    let saver = plan.is_some_and(is_power_saver) || plan_guid.is_some_and(is_power_saver);
    let efficiency = mode.is_some_and(is_efficiency_mode);
    // G-08 (item 408, BC-3157): on a laptop a power-saving plan or mode makes the battery last by design, and Windows
    // keeps the power mode chosen on mains power apart from the one on battery (Microsoft Learn, "Customize the Windows
    // performance power slider", read 2026-11-22): the steps are for the time plugged in, and only while the game's
    // threads ran on the E-cores on mains power in at least the item's share of the gaming time (`ECORE_SHARE`), when
    // the power source of those seconds was read.
    let laptop = super::super::rules::is_laptop(inv);
    let power = super::refresh::laptop_power(ctx, ctx.inputs.telemetry.game_seconds.ecore_power);
    if let Some(p) = power {
        item.evidence.push(super::refresh::power_evidence(
            "game threads on the E-cores",
            p,
        ));
    }
    let on_mains = power.is_none_or(|p| p.mains as f64 >= ECORE_SHARE * a.seconds as f64);
    if (saver || efficiency) && !on_mains {
        item.notes.push(format!(
            "The game's threads ran on the E-cores on battery in {} of that time with a power reading: {}, so Perfy \
             gives no power plan or power mode step for it.",
            words::pct(power.and_then(|p| p.battery_share()).unwrap_or(0.0)),
            super::refresh::BATTERY_BY_DESIGN
        ));
    } else {
        if saver {
            item.actions.push(if laptop {
                "When you game with the laptop plugged in, select the Balanced power plan in Control Panel, Power \
                 Options; on battery, the Power saver plan makes the battery last."
                    .to_owned()
            } else {
                "Select the Balanced power plan in Control Panel, Power Options.".to_owned()
            });
        }
        if efficiency {
            item.actions.push(if laptop {
                "With the laptop plugged in, choose a power mode other than Best power efficiency in Settings, System, \
                 Power & battery: Windows keeps the mode chosen on mains power apart from the one on battery."
                    .to_owned()
            } else {
                "Choose a power mode other than Best power efficiency in Settings, System, Power & battery.".to_owned()
            });
        }
    }
    // REL-F04 (BC-3148): its kind first.
    item.ceiling = Some(
        "An upper bound: moving the game back to the P-cores speeds up those moments by at most the speed difference \
         of the two core types; the rest of the gaming time does not change."
            .to_owned(),
    );
    item.notes.push(
        "Some boards can turn the E-cores off; this lowers the speed of builds and other multithreaded work, and \
         Perfy does not advise it."
            .to_owned(),
    );
    // DEC-205 (AR-04): advice needs the placement on 3 days with 10 min or more each; D-17: with the overlap counted,
    // 10 min of it, while the processor limited the frames.
    let recurrence = match both {
        Some(_) => Recurrence::of(
            &ctx.inputs.telemetry.days,
            w,
            "the processor limited the frames while the game's threads ran on the E-cores",
            (RECURRENCE_SECONDS, RECURRENCE_DAYS),
            |d| d.overlaps.map_or(0, |o| o.ecore_cpu),
        ),
        None => Recurrence::of(
            &ctx.inputs.telemetry.days,
            w,
            "game threads ran on the E-cores",
            (RECURRENCE_SECONDS, RECURRENCE_DAYS),
            |d| day_tag(d, Tag::EcoreMisplaced),
        ),
    };
    let recurred = recur(&mut item, &recurrence, met);
    out.push(finish(
        item,
        ctx.severity(Some(w), ResourceKind::Cpu1T),
        a.confidence(),
        true,
        recurred,
    ));
}

// --- GAME.cpu1t and BUILD.cpu family wording --------------------------------------------------------------

/// GAME.cpu1t on a processor without a V-Cache CCD (CS-C5): the E-core step first on a hybrid part whose game also
/// ran on the E-cores, and the CCD-split note on an AMD part with two CCDs and no V-Cache.
pub(super) fn cpu1t_family(ctx: &Ctx<'_>, a: &Agg, item: &mut TelemetryItem) {
    let inv = ctx.inv();
    // D-17: the step points at GAME.ecores only when that item fires (with the overlap counted, it can stay away
    // although the E-core share alone reaches its threshold).
    if ecores_fire(a) && hybrid(inv) {
        item.actions.insert(0, ECORES_FIRST.to_owned());
    }
    let split = a.share(a.tag_seconds(Tag::CcdSplitGame));
    if split > 0.0 && cpu_vendor(inv) != Some(CpuVendor::Intel) {
        item.evidence.push(ev(
            "label.tags",
            format!(
                "the game's threads on both CCDs {} of gaming time (inferred from the load of each CCD)",
                words::pct(split)
            ),
        ));
        // 384: the processor without V-Cache has no driver that keeps a game on one CCD; Windows prefers the fastest
        // cores, and a game with more busy threads than one CCD holds uses both.
        item.notes.push(format!(
            "In {} of the gaming time the game's threads ran on both core groups (CCDs) of the processor: threads \
             on different groups exchange data more slowly than within one group. Windows puts the busiest threads \
             on the fastest cores first, and a game with more busy threads than one group holds runs on both: \
             nothing to change. Confidence low: inferred from the load of each group.",
            words::pct(split)
        ));
    }
}

/// BUILD.cpu without a CPU line-up fact (CS-F03, N3A-F04): the purchase category of the processor's family, never a
/// model, and only when the CPU facts table lists a processor of the same vendor with more cores for the same
/// socket. Otherwise a note says that the processor has the most cores of its socket, that the table does not list
/// it (its socket is then unknown), or that it is a server processor (cpu-support.md §1.1), and no CPU purchase is
/// given. Nothing without a vendor. 247 (DEC-204): `x` is the all-core share of the workload's time, whose Amdahl
/// bound with the ratio of hardware threads is the ceiling; `limited`: the processor reached a power or temperature
/// limit in the workload's time, which the ceiling says reduces the bound. No purchase below a 10 % bound.
pub(super) fn build_purchase(ctx: &Ctx<'_>, item: &mut TelemetryItem, x: f64, limited: bool) {
    let inv = ctx.inv();
    let Some(vendor) = cpu_vendor(inv) else {
        return;
    };
    // BC-2947: a laptop by its chassis, lid or battery facts, whatever the processor row says (a laptop row is named
    // below with its model).
    let laptop_pc = crate::advice::rules::is_laptop(inv);
    let Some(m) = cpu_row(inv) else {
        item.notes.push(if laptop_pc {
            LAPTOP_NO_CPU_PURCHASE.to_owned()
        } else {
            "Perfy's table of processors does not list this one, so it cannot tell whether a processor with more \
             cores fits this board: no CPU purchase is advised from this data."
                .to_owned()
        });
        return;
    };
    let socket = m.spec.socket.name();
    item.sources.push(format!(
        "fact cpu {}: {}",
        m.name(),
        m.spec.provenance.text()
    ));
    if m.spec.server() {
        // CPU-SUPPORT (2026-11-09): the table lists server processors for their figures, not their line-ups, and a
        // server is often a virtual machine, whose processor count is a setting of the machine, not of the model.
        item.notes.push(format!(
            "The {} is a server processor: Perfy's table of processors lists it for its figures, not for a \
             purchase, so no CPU purchase is advised. On a virtual machine, the number of processors is set by the \
             virtual machine's size.",
            m.name()
        ));
        return;
    }
    if m.spec.mobile() {
        // 221c (cpu-support.md §1.2): a laptop processor is soldered to its board.
        item.notes.push(format!(
            "The {} is a laptop processor soldered to its board: it cannot be replaced, so no CPU purchase is \
             advised.",
            m.name()
        ));
        return;
    }
    if laptop_pc {
        item.notes.push(LAPTOP_NO_CPU_PURCHASE.to_owned());
        return;
    }
    let larger: Vec<&CpuSpec> = m.spec.larger_on_socket().collect();
    if larger.is_empty() {
        // N3V-F03: the basis is Perfy's compiled table (offline knowledge), not every processor that exists.
        item.notes.push(format!(
            "Perfy's table of processors lists none with more cores than the {} for its socket ({socket}), so no CPU \
             purchase is advised.",
            m.name()
        ));
        return;
    }
    // 247 (DEC-204): the gain is bounded from measured data: only the all-core share x of the time speeds up, at most
    // by the ratio of hardware threads at the same clocks; the rest (one-thread phases, I/O) does not.
    let current = u32::from(m.spec.threads);
    let most = larger
        .iter()
        .map(|s| u32::from(s.threads))
        .max()
        .unwrap_or(0);
    if current == 0 || most <= current {
        item.notes.push(
            "Perfy cannot estimate the gain of a processor with more cores: the table gives none with more hardware \
             threads for this socket."
                .to_owned(),
        );
        return;
    }
    let k = f64::from(most) / f64::from(current);
    let bound = amdahl(x, k);
    // BC-3158: the bound counts hardware threads, and an E-core's thread does less work than a P-core's, so on a socket
    // with E-cores (this processor's or a larger one's) the count overstates the gain: no figure. The purchase keeps
    // its gate on the bound: an overstated bound below it leaves the true gain below it too.
    let hybrid = m.spec.hybrid() || larger.iter().any(|s| s.hybrid());
    // T4-30 (item 387): the bound counts threads only; the socket's larger rows can be of another generation, which
    // does more or less work per clock, so the figure holds for the same generation and clocks and the text says what
    // it leaves out (the table's generation names do not order the generations).
    let other_generation = if larger.iter().any(|s| s.generation != m.spec.generation) {
        " A processor of another generation on the same socket also differs in its work per clock, which this figure \
         leaves out."
    } else {
        ""
    };
    // REL-F04 (BC-3148): its kind in its text.
    item.ceiling = words::gain(bound, bound, "speed")
        .filter(|_| !hybrid)
        .map(|g| {
            format!(
                "With a processor of {most} hardware threads instead of {current}, of the same generation and \
                 clocks: {g}, an upper bound. Only the {} of the time in which every core was busy speeds up, at most \
                 in proportion to the threads; the rest does not.{other_generation}",
                words::pct(x)
            )
        });
    if limited {
        item.notes.push(format!(
            "The processor reached a power or temperature limit during this work (see the cross-workload items): a \
             processor with more cores within the same limits gains less{}.",
            if hybrid { "" } else { " than this bound" }
        ));
    }
    if bound < DISPLAY_GAIN_MIN {
        item.notes.push(format!(
            "No CPU purchase: a processor with more cores would give less than {} more speed.",
            words::pct(DISPLAY_GAIN_MIN - 1.0)
        ));
        return;
    }
    if hybrid {
        item.notes.push(
            "Perfy gives no figure of the gain: it would count every hardware thread as a full one, and E-cores do \
             less work than P-cores."
                .to_owned(),
        );
    }
    let text = if vendor == CpuVendor::Intel && larger.iter().any(|s| s.hybrid()) {
        // 384: the purchase is shared by BUILD.cpu and RENDER.cpu; the work it speeds up is the item's own.
        let work = if item.workload == Some(Workload::Render) {
            "renders and exports"
        } else {
            "builds"
        };
        format!(
            "a processor with more cores for the same socket ({socket}; E-cores also speed up {work})"
        )
    } else {
        format!("a processor with more cores for the same socket ({socket})")
    };
    item.purchase = Some(Purchase {
        text,
        cost: Cost::High,
        status: PurchaseStatus::AfterFreeFixes,
    });
}

// --- X.cooling family wording -----------------------------------------------------------------------------

/// X.cooling's family notes (CS-C5): the designed limit of a Zen 4 or Zen 5 part without V-Cache, and Intel's
/// TjMax and power limits. Nothing for other processors (this machine's X3D texts are unchanged).
pub(super) fn cooling_notes(ctx: &Ctx<'_>) -> Vec<String> {
    let inv = ctx.inv();
    let row = cpu_row(inv);
    let mut out = Vec::new();
    match cpu_vendor(inv) {
        Some(CpuVendor::Amd) => {
            let boosts_to_limit = |g: &str| g.starts_with("Zen 4") || g.starts_with("Zen 5");
            if let Some(m) =
                row.filter(|m| m.spec.vcache == VCache::None && boosts_to_limit(m.spec.generation))
                && let Some(tj) = m.spec.tjmax_c
            {
                out.push(format!(
                    "The {} boosts until {tj} °C by design (AMD): at that temperature it runs at the clock its \
                     cooling allows, so the loss is clock speed, not a fault.",
                    m.name()
                ));
            }
        }
        Some(CpuVendor::Intel) => {
            match row.and_then(|m| m.spec.tjmax_c.map(|t| (m, t))) {
                Some((m, tj)) => out.push(format!(
                    "The {} slows itself at its maximum temperature (TjMax {tj} °C){}.",
                    m.name(),
                    if m.spec.tvb {
                        "; the one or two clock steps that Thermal Velocity Boost removes above 70 °C are by design \
                         and do not count here"
                    } else {
                        ""
                    }
                )),
                None => out.push(
                    "The processor slows itself at its maximum temperature (TjMax).".to_owned(),
                ),
            }
            if ctx.day0(RuleId::D14) == Some(Day0State::Advised) {
                out.push(
                    "The board sets power limits above Intel's figure (see Power limits): the processor reaches \
                     its maximum temperature before a power limit applies."
                        .to_owned(),
                );
            }
        }
        None => {}
    }
    out
}

/// 247 (DEC-204, AR-05): whether the processor boosts until its temperature limit by design, from the CPU facts
/// table: AMD Zen 4 and Zen 5 (Precision Boost runs to Tctl's limit when the cooling allows, V-Cache parts to their
/// lower limit) and Intel processors (Turbo Boost runs to TjMax). For any other processor (AMD before Zen 4, one
/// outside the table, none named) the behaviour is not known; REL-F08 (BC-3153): X.cooling is then information.
pub(super) fn boosts_to_limit(ctx: &Ctx<'_>) -> bool {
    let inv = ctx.inv();
    match (cpu_vendor(inv), cpu_row(inv)) {
        (Some(CpuVendor::Amd), Some(m)) => {
            m.spec.generation.starts_with("Zen 4") || m.spec.generation.starts_with("Zen 5")
        }
        (Some(CpuVendor::Intel), Some(_)) => true,
        _ => false,
    }
}

// --- X.power ----------------------------------------------------------------------------------------------

/// X.power (CS-C5): a power limit, not the cooling, set the all-core clock in ≥ 20 % of CPU-bound time. `days` are the
/// cross days with, per day aggregate, the seconds at one or more of X.power's limits (`cross_days`): a second at PL1
/// and PL2 counts once (N3A-F01, BC-1600), in the share and in the day test alike; what of them no stress-tool check
/// covered (N4-DSR-F-01, BC-2730); and their `thermal_limit` seconds without the stress tool's (REL-F15, BC-3154).
pub(super) fn cross_power(
    ctx: &Ctx<'_>,
    clean: &[(Workload, Agg)],
    (clean_days, power_days, unchecked, thermal_days): (
        &[DayAggregate],
        &[u64],
        &[UncheckedDay],
        &[u64],
    ),
    mean_conf: Option<f64>,
    note: Option<&String>,
    out: &mut Vec<TelemetryItem>,
) {
    let sum = |t: Tag| {
        clean
            .iter()
            .fold(0u64, |s, (_, a)| s.saturating_add(a.tag_seconds(t)))
    };
    let pl1 = sum(Tag::Pl1Limit);
    let pl2 = sum(Tag::Pl2Limit);
    let ppt = sum(Tag::PptLimit);
    let probable = sum(Tag::ProbablePowerLimit);
    let cpu_on = clean.iter().fold(0u64, |s, (_, a)| {
        s.saturating_add(a.on_seconds(kind(ResourceKind::CpuAll)))
    });
    // The workloads of `clean` only, as the per-tag counts above.
    let limited = clean_days
        .iter()
        .zip(power_days)
        .filter(|(d, _)| clean.iter().any(|(w, _)| *w == d.workload))
        .fold(0u64, |s, (_, n)| s.saturating_add(*n));
    if cpu_on == 0 || limited == 0 {
        return;
    }
    let share = (limited as f64 / cpu_on as f64).min(1.0);
    if share < POWER_SHARE {
        return;
    }
    // DEC-213 (BC-2956): a day sums the seconds of the workloads the share counts (`days_reaching`), as the share does.
    let in_clean = |d: &DayAggregate| clean.iter().any(|(w, _)| *w == d.workload);
    let days = days_reaching(
        clean_days
            .iter()
            .zip(power_days)
            .filter(|(d, _)| in_clean(d))
            .map(|(d, n)| (d.day, *n)),
    );
    let met = days >= RECURRENCE_DAYS;
    // N4-DSR-F-01 (BC-2730): the verdict with the power-limit seconds not checked for a stress tool left out of the
    // share's two sides and out of their days, as a stress tool's are (a stress test reaches the limit by design).
    let not_checked = NotChecked {
        seconds: clean_days
            .iter()
            .zip(unchecked)
            .filter(|(d, _)| in_clean(d))
            .fold(0u64, |s, (_, u)| s.saturating_add(u.power)),
        hours: unchecked_hours(clean_days, unchecked, in_clean, |r| r.power_hours),
    };
    let (limited_left, cpu_on_left) = (
        limited.saturating_sub(not_checked.seconds),
        cpu_on.saturating_sub(not_checked.seconds),
    );
    let without = Verdict {
        holds: cpu_on_left > 0
            && limited_left > 0
            && limited_left as f64 >= POWER_SHARE * cpu_on_left as f64,
        met: days_reaching(
            clean_days
                .iter()
                .zip(power_days)
                .zip(unchecked)
                .filter(|((d, _), _)| in_clean(d))
                .map(|((d, n), u)| (d.day, n.saturating_sub(u.power))),
        ) >= RECURRENCE_DAYS,
    };
    let measured = power_union_bound(pl1, pl2, ppt, 0);
    let inferred = probable > measured;
    let inv = ctx.inv();
    let intel = cpu_vendor(inv) == Some(CpuVendor::Intel);
    let row = cpu_row(inv);
    // N3A-F03 (BC-1610): the plateau rule takes a missing temperature for one below the limit, so the inferred limit
    // is a power limit only when the temperature was read in its seconds; else a power or a temperature limit.
    let (probable_read, probable_temp) =
        ctx.inputs
            .telemetry
            .cross_days
            .iter()
            .fold((0u64, 0u64), |(r, t), c| {
                (
                    r.saturating_add(c.probable_read),
                    t.saturating_add(c.probable_temp),
                )
            });
    let temperature_read =
        probable_read > 0 && probable_temp as f64 >= TEMPERATURE_READ_SHARE * probable_read as f64;
    let unknown_cause = inferred && !temperature_read;
    // N3V-F06: without the scan's rows (its read failed, or no scanned hour held the inferred seconds) Perfy does not
    // know whether the temperature was read.
    let checked = probable_read > 0;
    // REL-F15 (BC-3154): the label rollups count the temperature limit and the power limits per day, not per second.
    // On a day of the share's workloads with seconds at both, the temperature limit may have held in the seconds at a
    // power limit (RunA S7: PPT 21 s, the temperature limit 118 of 118 s), so a measured limit is not said to have set
    // the clock instead of the cooling. Per day the smaller of the two counts bounds the seconds with both.
    let thermal_too = clean_days
        .iter()
        .zip(power_days)
        .zip(thermal_days)
        .filter(|((d, _), _)| in_clean(d))
        .fold(0u64, |s, ((_, p), t)| s.saturating_add((*p).min(*t)));
    let both = !inferred && thermal_too > 0;
    let held = if pl1 >= pl2 && pl1 >= ppt {
        "the processor held its package power at its long-term limit (PL1)"
    } else if pl2 >= ppt {
        "the processor held its package power at its short-term limit (PL2)"
    } else {
        "the processor ran at its power allowance (PPT)"
    };
    let what = if unknown_cause {
        format!(
            "a power or temperature limit probably held the all-core clock: the processor's power stayed level while \
             its clock stayed below the clock of the first seconds, and {}, so Perfy cannot tell the two apart",
            if checked {
                "its temperature was not read"
            } else {
                "whether its temperature was read could not be checked"
            }
        )
    } else if inferred {
        "the processor probably held a power limit: its power stayed level while its clock stayed below the clock \
         of the first seconds, and its temperature stayed below its limit"
            .to_owned()
    } else if both {
        format!(
            "{held}, and it also reached its temperature limit on those days, in up to {} of that time: a power or \
             temperature limit set the clock",
            words::duration(thermal_too)
        )
    } else {
        format!("{held}: the power limit, not the cooling, set the clock")
    };
    // 247 (DEC-204, AR-05): designed behaviour, with the workloads whose seconds held the limit.
    let during = workloads_text(clean, |a| {
        POWER_TAGS
            .iter()
            .map(|t| a.tag_seconds(*t))
            .max()
            .unwrap_or(0)
    })
    .map_or(String::new(), |t| format!(" (by workload: {t})"));
    let mut item = TelemetryItem::new(
        RuleKey::CrossPower,
        None,
        share,
        // T4-43: the designed behaviour is a power limit's; with the cause unknown, said as a condition.
        format!(
            "In {} of the {} during which all its cores were busy{during}, {what}. {}",
            words::pct(share),
            words::duration(cpu_on),
            if unknown_cause || both {
                "If it was the power limit, this is how the processor is designed to run long all-core work."
            } else {
                "This is how the processor is designed to run long all-core work: it holds its power at the limit \
                 set for it."
            }
        ),
    );
    // N3A-F05 (BC-1630): only the limits of the processor's vendor (PL1 and PL2 on Intel, PPT on AMD), and only those
    // that held.
    let vendor = cpu_vendor(inv);
    let parts: Vec<String> = [
        ("PL1", pl1, vendor != Some(CpuVendor::Amd)),
        ("PL2", pl2, vendor != Some(CpuVendor::Amd)),
        ("PPT", ppt, vendor != Some(CpuVendor::Intel)),
        ("inferred", probable, true),
    ]
    .into_iter()
    .filter(|(_, n, shown)| *shown && *n > 0)
    .map(|(name, n, _)| format!("{name} {}", words::duration(n)))
    .collect();
    item.evidence.push(ev(
        "label.tags",
        format!(
            "at a power limit {} of {} with all cores busy{}{}",
            words::duration(limited),
            words::duration(cpu_on),
            if parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", parts.join(", "))
            },
            // N3A-F01: the total counts a second once.
            if pl1 > 0 && pl2 > 0 {
                "; a second at both PL1 and PL2 counts once"
            } else {
                ""
            }
        ),
    ));
    // N3V-F07 (BC-1650): on Intel the inferred limit's ceiling names no gain above Intel's figure for the model.
    let gain = || intel_gain(row, ctx.inputs.power_limits, pl2 > pl1);
    // 221c (cpu-support.md §1.2): a laptop processor's limits are the PC maker's, never compared with Intel's figure;
    // BC-2947: any laptop by the shared test, not only a laptop row of the table.
    let laptop = laptop(ctx);
    if both {
        item.evidence.push(ev(
            "label.tags",
            format!(
                "at the temperature limit on the same days in up to {} of the time at a power limit (Perfy's hourly \
                 summaries do not tell whether both happened in the same second)",
                words::duration(thermal_too)
            ),
        ));
    }
    // REL-F15 (BC-3154): with the temperature limit on the same days, the ceiling names both changes, as for an
    // unknown cause.
    item.ceiling = if let Some(l) = &laptop {
        Some(laptop_power_ceiling(l, unknown_cause || both))
    } else if unknown_cause || both {
        Some(if intel {
            intel_inferred_ceiling(gain(), true)
        } else {
            "If a power limit held the clock, a higher one would let long all-core work run faster, with more heat \
             and power; if the temperature limit held it, a cooler that removes more heat would."
                .to_owned()
        })
    } else if inferred {
        Some(if intel {
            intel_inferred_ceiling(gain(), false)
        } else {
            "A higher power limit would let long all-core work run faster, with more heat and power.".to_owned()
        })
    } else if ppt > pl1.max(pl2) {
        Some(
            "A higher power allowance would let long all-core work run faster, with more heat and power."
                .to_owned(),
        )
    } else {
        // N3A-F08 (BC-1650): never a gain above Intel's figure for the model.
        intel_ceiling(row, ctx.inputs.power_limits, pl2 > pl1)
    };
    item.notes
        .push("Nothing to change if the all-core speed is acceptable.".to_owned());
    if let Some(l) = &laptop {
        // BC-2947: PL1 and PL2 are Intel's names; another vendor's laptop gets the same point without them.
        item.notes.push(if intel {
            format!(
                "PL1 and PL2 of {} are set by the PC maker in the laptop's firmware, often per performance mode; \
                 Intel's figures for the processor are not a target for a laptop. Perfy does not change them.",
                l.the_cpu()
            )
        } else {
            format!(
                "The power limits of {} are set by the PC maker in the laptop's firmware, often per performance \
                 mode. Perfy does not change them.",
                l.the_cpu()
            )
        });
    } else if intel {
        // N3A-F08: Intel's stability advice concerns the 13th and 14th generation, the rows with a default profile.
        // BC-3136, BC-3138: PL1's bound is the base power where D14 compares PL1 with it.
        item.notes.push(match row.map(|m| (m.name(), m.spec.power)) {
            Some((
                name,
                Power::Intel {
                    base_w, turbo_w, ..
                },
            )) if row.is_some_and(pl1_at_base) => format!(
                "PL1 and PL2 are BIOS settings: Intel's figures for the {name}, its base power ({base_w} W) for PL1 and \
                 its maximum turbo power ({turbo_w} W) for PL2, are the upper bounds Perfy describes. Perfy does not \
                 change them."
            ),
            Some((
                name,
                Power::Intel {
                    default_profile_w: Some((a, b)),
                    ..
                },
            )) => format!(
                "PL1 and PL2 are BIOS settings: Intel's default profile for the {name} ({a} W for PL1, {b} W for PL2) \
                 is the upper bound Perfy describes, and on 13th and 14th generation processors staying within it is \
                 Intel's advice for stability. Perfy does not change them."
            ),
            Some((name, Power::Intel { turbo_w, .. })) => format!(
                "PL1 and PL2 are BIOS settings: Intel's maximum turbo power for the {name} ({turbo_w} W) is the upper \
                 bound Perfy describes. Perfy does not change them."
            ),
            _ => "PL1 and PL2 are BIOS settings: Intel's figures for this processor are the upper bound Perfy \
                  describes. Perfy does not change them."
                .to_owned(),
        });
    } else if ppt > 0 && !inferred {
        // T4-45: a risky option states its precondition and what to do after it (report-style.md §5).
        item.notes.push(
            "Precision Boost Overdrive, a BIOS or Ryzen Master option, raises this allowance. AMD's warranty does \
             not cover a processor run beyond its specifications, which this option does, and the PC needs a \
             stability test after the change. Perfy does not change it."
                .to_owned(),
        );
    }
    if unknown_cause {
        let source = match cpu_vendor(inv) {
            Some(CpuVendor::Intel) => "PawnIO",
            Some(CpuVendor::Amd) => "the Ryzen Master SDK or PawnIO",
            None => "the Ryzen Master SDK or PawnIO on AMD, and PawnIO on Intel",
        };
        item.notes.push(format!(
            "Perfy reads the processor's temperature through {source}; without it Perfy cannot tell a power limit \
             from the temperature limit."
        ));
    }
    item.notes.extend(note.cloned());
    let unsure = settle_unchecked(
        &mut item,
        (Verdict { holds: true, met }, without),
        not_checked,
        ("label.tags", "at a power limit"),
    );
    // Decided 2026-10-15: kept, at low confidence. N3V-F06: the confidence is capped before `finish`, so the
    // item's score is that of a Low item too (it was the Medium-capped one's).
    let conf = if unknown_cause {
        // N3V-F06: the cause is unknown, so the item's class and score are a Low item's.
        mean_conf.map(|c| c.min(LOW_SCORE_CAP))
    } else {
        mean_conf
    };
    // DEC-203: an information item stays information with weaker evidence (Low below its recurrence), never an early
    // signal.
    let mut item = finish_info(
        item,
        ctx.severity(None, ResourceKind::CpuAll),
        conf,
        inferred,
        inferred,
        met && !unsure,
    );
    if unknown_cause {
        item.confidence = ConfidenceClass::Low;
    }
    let reason = format!(
        "{}{} with at least 10 min at a power limit{}",
        // T4-44: a grammatical clause.
        if unknown_cause && !checked {
            "inferred from power and clock; Perfy could not check whether the temperature was read; "
        } else if unknown_cause {
            "inferred from power and clock, without a temperature reading; "
        } else if inferred {
            "inferred from power, clock and temperature; "
        } else {
            "the processor reported the limit; "
        },
        words::count(days, "day", "days"),
        if met {
            String::new()
        } else {
            format!(", fewer than the {RECURRENCE_DAYS} needed")
        }
    );
    sure(
        &mut item,
        &if unsure {
            unchecked_reason(&reason, not_checked)
        } else {
            reason
        },
    );
    // DEC-206: the all-core episodes at one of the power limits, of the workloads the share counts (DEC-213).
    with_cause(&mut item, ctx.inputs.telemetry, ResourceKind::CpuAll, |e| {
        POWER_TAGS.iter().any(|t| e.tags.contains(*t)) && of_workloads(clean, e.workload)
    });
    out.push(item);
}

/// BUILD.cpu on a laptop whose processor the table does not list as a laptop processor (BC-2947).
const LAPTOP_NO_CPU_PURCHASE: &str = "This PC is a laptop: its processor is part of the laptop's board, so no CPU \
                                      purchase is advised.";

/// A laptop as the workload rules read it (BC-2947): its power limits are the PC maker's and its cooling is the
/// laptop's, so the texts name no BIOS limit, Intel figure, cooler purchase or socket.
pub(super) struct Laptop {
    /// The processor's model from the CPU facts table, when it lists it.
    cpu: Option<String>,
}

impl Laptop {
    /// "the <model>", else "the processor".
    fn the_cpu(&self) -> String {
        self.cpu
            .as_ref()
            .map_or_else(|| "the processor".to_owned(), |n| format!("the {n}"))
    }
}

/// `Some` when the PC is a laptop by the shared test ([`crate::advice::rules::is_laptop`]: the lid, battery and chassis facts,
/// or a laptop processor of the CPU facts table, cpu-support.md §1.2), with the table's model name when it lists the
/// processor. Before 249 the workload rules read the table's laptop rows only, so a laptop with a processor the table
/// lists as a desktop one, or does not list, got the desktop texts (BC-2947).
pub(super) fn laptop(ctx: &Ctx<'_>) -> Option<Laptop> {
    let inv = ctx.inv();
    crate::advice::rules::is_laptop(inv).then(|| Laptop {
        cpu: cpu_row(inv).map(|m| m.name()),
    })
}

/// X.power's ceiling on a laptop (221c): the PC maker's performance mode, never a BIOS limit or Intel's figure; with
/// `unknown_cause`, the cooling as well.
fn laptop_power_ceiling(l: &Laptop, unknown_cause: bool) -> String {
    let mode = format!(
        "The PC maker sets the power limits of {}: a higher performance mode in the maker's app or in Windows \
         (Settings, System, Power & battery, Power mode) may raise them, with more heat, fan noise and power",
        l.the_cpu()
    );
    if unknown_cause {
        format!(
            "{mode}; if the temperature limit held the clock, clean dust from the air vents and fans and keep the \
             vents free."
        )
    } else {
        format!("{mode}.")
    }
}

/// Whether X.power holds PL1 to the base power, as D14 does (BC-3136, BC-3138): a row without a default profile whose
/// default PL1 Intel's documents give (the Core i5-12400's 65 W, the datasheet's recommended PL1 for its line). D14
/// compares PL1 with that figure, so a higher PL1 that X.power described (up to the maximum turbo power, 117 W on the
/// Core i5-12400) made D14 advise the board's default limits again.
fn pl1_at_base(m: CpuMatch) -> bool {
    matches!(
        m.spec.power,
        Power::Intel {
            default_profile_w: None,
            ..
        }
    ) && m.spec.intel_pl1_default_documented()
}

/// N3V-F07: Intel's figure for the model's `limit` (PL2 when `pl2`, else PL1) as the ceilings name it, the one D14
/// compares that limit with (BC-3136, BC-3138): its default profile of 2024; else, for PL1 where Intel's documents give
/// it ([`pl1_at_base`]), its base power; else its maximum turbo power (PL2, and PL1 on the rows where Intel's documents
/// give no default PL1, which D14 does not judge); else (a model outside the table) Intel's figures for the processor.
fn intel_figure(row: Option<CpuMatch>, pl2: bool) -> String {
    match row.map(|m| (m, m.spec.power)) {
        Some((
            m,
            Power::Intel {
                default_profile_w: Some(_),
                ..
            },
        )) => format!("Intel's default profile for the {}", m.name()),
        Some((m, Power::Intel { base_w, .. })) if !pl2 && pl1_at_base(m) => format!(
            "Intel's base power for the {} ({base_w} W), its figure for PL1",
            m.name()
        ),
        Some((m, Power::Intel { .. })) => {
            format!("Intel's maximum turbo power for the {}", m.name())
        }
        _ => "Intel's figures for this processor".to_owned(),
    }
}

/// X.power's ceiling for a measured PL1 (or PL2 when it held most), N3A-F08 (BC-1650): a higher limit only while the
/// broker's reading is below Intel's figure for the model (its default profile of 2024, else its maximum turbo power,
/// the figures D14 compares with, cpu-support.md §7.1); at or above it, that Perfy describes nothing higher; `None`
/// when the reading or the model's figure is not known.
fn intel_ceiling(
    row: Option<CpuMatch>,
    limits: Option<&PowerLimitSummary>,
    pl2_named: bool,
) -> Option<String> {
    match intel_gain(row, limits, pl2_named) {
        // N3V-F09: the short-term limit holds only within its time window, not over long all-core work.
        IntelGain::Below {
            limit: "PL2",
            figure,
        } => Some(format!(
            "A higher PL2, up to {figure}, would let all-core work run faster within the short-term time window \
             (Tau), with more heat and power."
        )),
        IntelGain::Below { limit, figure } => Some(format!(
            "A higher {limit}, up to {figure}, would let long all-core work run up to the clock of its first \
             seconds, with more heat and power."
        )),
        IntelGain::Reached { limit, figure } => Some(format!(
            "{limit} is already at or above {figure}: Perfy describes no higher limit."
        )),
        IntelGain::Unread { .. } => None,
    }
}

/// Where the board's PL1 (or PL2) stands against Intel's figure for the model (N3A-F08, N3V-F07).
enum IntelGain {
    /// The broker's reading of `limit` is below `figure`.
    Below { limit: &'static str, figure: String },
    /// The reading is at or above `figure`.
    Reached { limit: &'static str, figure: String },
    /// No reading, or no figure for the model ([`intel_figure`] then names Intel's figures for the processor).
    Unread { figure: String },
}

fn intel_gain(
    row: Option<CpuMatch>,
    limits: Option<&PowerLimitSummary>,
    pl2_named: bool,
) -> IntelGain {
    let unread = || IntelGain::Unread {
        figure: intel_figure(row, pl2_named),
    };
    let Some(Power::Intel {
        base_w,
        turbo_w,
        default_profile_w,
        ..
    }) = row.map(|m| m.spec.power)
    else {
        return unread();
    };
    let (limit, reading, watts) = if pl2_named {
        (
            "PL2",
            limits.and_then(|l| l.pl2_w),
            default_profile_w.map_or(turbo_w, |p| p.1),
        )
    } else {
        // BC-3136, BC-3138: D14's PL1 figure, the base power where Intel's documents give it as the default PL1.
        let without_profile = if row.is_some_and(pl1_at_base) {
            base_w
        } else {
            turbo_w
        };
        (
            "PL1",
            limits.and_then(|l| l.pl1_w),
            default_profile_w.map_or(without_profile, |p| p.0),
        )
    };
    let Some(reading) = reading.filter(|w| w.is_finite() && *w > 0.0) else {
        return unread();
    };
    let figure = intel_figure(row, pl2_named);
    if reading < f64::from(watts) - 1.0 {
        IntelGain::Below { limit, figure }
    } else {
        IntelGain::Reached { limit, figure }
    }
}

/// N3V-F07 (BC-1650): X.power's ceiling on Intel for the inferred limit, which comes without the broker's reads, so
/// the board's limit is usually not known: a gain only up to Intel's figure for the model, and while no reading says
/// the board is at it, only if the board's limit is below it. `unknown_cause`: the temperature limit may have held
/// the clock instead.
fn intel_inferred_ceiling(gain: IntelGain, unknown_cause: bool) -> String {
    const COOLER: &str = "if the temperature limit held it, a cooler that removes more heat would.";
    match (gain, unknown_cause) {
        (IntelGain::Below { figure, .. }, false) => format!(
            "A higher power limit, up to {figure}, would let long all-core work run faster, with more heat and power."
        ),
        (IntelGain::Below { figure, .. }, true) => format!(
            "If a power limit held the clock, a higher one, up to {figure}, would let long all-core work run faster, \
             with more heat and power; {COOLER}"
        ),
        (IntelGain::Reached { limit, figure }, false) => {
            format!("{limit} is already at or above {figure}: Perfy describes no higher limit.")
        }
        (IntelGain::Reached { limit, figure }, true) => format!(
            "If a power limit held the clock, {limit} is already at or above {figure}: Perfy describes no higher \
             limit; {COOLER}"
        ),
        (IntelGain::Unread { figure }, false) => format!(
            "A higher power limit, up to {figure}, would let long all-core work run faster, with more heat and power, \
             if the board's limit is below it (Perfy reads the board's limits through PawnIO)."
        ),
        (IntelGain::Unread { figure }, true) => format!(
            "If a power limit held the clock, a higher one, up to {figure}, would let long all-core work run faster, \
             with more heat and power, if the board's limit is below it; {COOLER}"
        ),
    }
}

// --- X.vrm ------------------------------------------------------------------------------------------------

/// X.vrm (CS-C5): the board asserted PROCHOT while the processor was below its maximum temperature.
pub(super) fn cross_vrm(
    ctx: &Ctx<'_>,
    aggs: &[(Workload, Agg)],
    mean_conf: Option<f64>,
    out: &mut Vec<TelemetryItem>,
) {
    let t = ctx.inputs.telemetry;
    // 248 (DEC-205, AR-04): the PROCHOT seconds while the processor was busy: per day aggregate at most its CPU_ALL ON
    // seconds (the rollups do not pair the two per second, so this is an upper bound of the busy seconds with the
    // signal); a signal while the processor idles slows nothing that waits for it.
    let mut per_day: std::collections::BTreeMap<Date, u64> = std::collections::BTreeMap::new();
    for d in &t.days {
        let busy = day_tag(d, Tag::Prochot).min(day_on(d, ResourceKind::CpuAll));
        if busy > 0 {
            let e = per_day.entry(d.day).or_default();
            *e = e.saturating_add(busy);
        }
    }
    let seconds = per_day.values().fold(0u64, |s, n| s.saturating_add(*n));
    if seconds < PROCHOT_SECONDS {
        return;
    }
    let days: BTreeSet<Date> = per_day.keys().copied().collect();
    let long_days: Vec<Date> = per_day
        .iter()
        .filter(|(_, n)| **n >= PROCHOT_DAY_SECONDS)
        .map(|(d, _)| *d)
        .collect();
    let total = aggs
        .iter()
        .fold(0u64, |s, (_, a)| s.saturating_add(a.seconds));
    let share = if total == 0 {
        0.0
    } else {
        (seconds as f64 / total as f64).min(1.0)
    };
    let met = long_days.len() >= PROCHOT_DAYS;
    // 221c (cpu-support.md §1.2): on a laptop the embedded controller asserts PROCHOT, usually for its power supply;
    // BC-2947: any laptop by the shared test.
    let laptop = laptop(ctx);
    let mut item = TelemetryItem::new(
        RuleKey::CrossVrm,
        None,
        share,
        // T4-46: the busy seconds with the signal are an upper bound (the rollups do not pair them per second).
        format!(
            "On {}, for up to {} in all while the processor was busy, the board told the processor to slow down (PROCHOT) \
             while the processor itself was below its maximum temperature: {}",
            words::count(days.len(), "day", "days"),
            words::duration(seconds),
            if laptop.is_some() {
                "on a laptop this usually means its controller limited the power, for example with a power adapter \
                 weaker than the laptop's own, a worn battery, or other parts too hot."
            } else {
                // 248 (AR-04): the regulators' own thermal bit is not among the stored tags, so the cause is not named.
                "the board's voltage regulators were too hot or the board reached its own current limit; Perfy \
                 cannot tell heat from a current limit."
            }
        ),
    );
    item.evidence.push(ev(
        "label.tags",
        format!(
            "slowed by the board {} while busy on {}; {} with {} s or more (advice needs {PROCHOT_DAYS})",
            words::duration(seconds),
            words::count(days.len(), "day", "days"),
            words::count(long_days.len(), "day", "days"),
            PROCHOT_DAY_SECONDS
        ),
    ));
    item.notes.push(
        "Perfy reads this signal from Intel processors only (their throttle reasons); seconds while the processor \
         idled are not counted."
            .to_owned(),
    );
    if laptop.is_some() {
        item.actions.push(
            "Use the laptop's own power adapter, or one of at least its wattage, and check the battery's health in \
             the PC maker's app."
                .to_owned(),
        );
        item.actions
            .push("Clean dust from the air vents and fans, and keep the vents free.".to_owned());
    } else {
        item.actions.push(
            "Check the airflow over the heatsinks next to the processor socket: if heat caused the signal, better \
             airflow can remove it."
                .to_owned(),
        );
    }
    item.actions
        .push("A BIOS update can change the board's limits (see BIOS update).".to_owned());
    let mut item = finish(
        item,
        ctx.severity(None, ResourceKind::CpuAll),
        mean_conf,
        false,
        met,
    );
    let reason = format!(
        "the processor reported the signal for {PROCHOT_DAY_SECONDS} s or more on {}{}",
        words::count(long_days.len(), "day", "days"),
        if met {
            String::new()
        } else {
            format!(", fewer than the {PROCHOT_DAYS} needed")
        }
    );
    sure(&mut item, &reason);
    // DEC-206: the all-core episodes with the signal, where they exist.
    with_cause_if_any(&mut item, t, ResourceKind::CpuAll, |e| {
        e.tags.contains(Tag::Prochot)
    });
    out.push(item);
}
