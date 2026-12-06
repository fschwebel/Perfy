//! The checks of item 411 (the gaps G-04, G-05 and G-12 of the coverage catalogue,
//! docs/design/review-notes/advice-reliability-2026-11-22/W5-coverage.md §16; DEC-247): the graphics card's cooling
//! (X.gpucooling), its PCIe link under load (X.pcie), and X.cooling on a PC that does not read the processor's
//! temperature. A child of `workload_rules`, as `workload_cpu` is.
//!
//! DEC-247: a step is advice only where the condition rests on a reading and the remedy on a documented source; the
//! rest is information that states the reading.
//!
//! - X.gpucooling reads the GPU tags of the label rollups: `thermal` (the card at its temperature limit: AMD's hotspot
//!   at its limit, NVIDIA's SW or HW Thermal Slowdown), `gpu_hw_thermal` (NVIDIA's HW Thermal Slowdown: the hardware
//!   cut the clocks by half or more because the GPU was too hot), `gpu_fan_stopped` (the fan reading 0 while the card
//!   was at its temperature limit) and `gpu_hot_gap` (the hotspot at its limit 30 °C or more above the edge
//!   temperature). A card at its temperature limit is designed behaviour: AMD states that a junction temperature of up
//!   to 110 °C during typical gaming is expected and within specification (AMD's statement on the RX 5700 series, as
//!   reported by Tom's Hardware and PC Gamer in 2019; source S25 of the coverage catalogue), and NVIDIA's driver keeps
//!   the GPU below its maximum operating temperature by lowering its clocks (NVML API Reference,
//!   `nvmlClocksEventReasons`, SW Thermal Slowdown, R550, read 2026-11-23). That time is information, and so is the
//!   difference between the hotspot and the edge temperature, for which no vendor document gives a limit. A HW Thermal
//!   Slowdown ("reducing the core clocks by a factor of 2 or more", an indicator that "temperature [is] too high",
//!   the same reference) and a stopped fan at the temperature limit are faults: advice, with the steps of a card
//!   maker's guide (ASUS, "[Graphics Card] Cooling – Troubleshooting Guide", FAQ 1056058, last updated 2025-12-16, read
//!   2026-11-23: check that the fans turn and that nothing blocks them, check a 0 dB mode, then the maker's service;
//!   clean the dust from the case, the fans and the heatsinks; keep space around the case's vents; return an
//!   overclocked card to its default clocks).
//! - X.pcie reads the `pcie_slow` tag: an NVIDIA card busy (GPU ON) while its PCIe link ran below the generation or the
//!   width that the card and the system allow (NVML `nvmlDeviceGetMaxPcieLinkGeneration`, "the maximum PCIe link
//!   generation possible with this device and system"). Cards lower the link when they idle, by design (ASUS,
//!   "[Graphics Card/Motherboard] PCIE Interface Operation Mode (Speed) Confirmation", FAQ 1055579, last updated
//!   2026-05-06, read 2026-11-23: "due to the low load of the graphics card and the energy saving of the motherboard and
//!   graphics card"), so only busy seconds count. The steps are that page's: the BIOS link speed setting of the slot,
//!   the board manual's lane sharing with M.2 slots, and seating the card with clean contacts. A riser cable is not in
//!   it: a note only.
//! - X.cooling without a temperature (G-04): `clock_deficit` is measured on every processor, but `thermal_limit` needs
//!   the processor's temperature (PawnIO on Intel; the Ryzen Master SDK or PawnIO on AMD), so on most Intel PCs
//!   X.cooling, X.vrm and D14 had nothing to say, which reads as "no problem". When the processor's temperature is not
//!   read and the clock lost no power limit explains reaches X.cooling's share, X.cooling is insufficient evidence: it
//!   states the loss and names the reading it misses.

use super::*;

/// X.gpucooling: the card's temperature-limit time from which the information item is given, a share of the workloads'
/// time (X.cooling's [`THERMAL_SHARE`] for the processor; item 455: of the busy time before) [P].
pub const GPU_COOLING_SHARE: f64 = THERMAL_SHARE;
/// X.gpucooling: the seconds of a fault (HW Thermal Slowdown, a stopped fan at the temperature limit) over the window,
/// and per day on [`GPU_FAULT_DAYS`] days for advice, X.vrm's thresholds for a signal that no design explains [P].
pub const GPU_FAULT_SECONDS: u64 = 60;
pub const GPU_FAULT_DAY_SECONDS: u64 = 30;
pub const GPU_FAULT_DAYS: usize = 2;
/// X.pcie: the share of the card's busy time with its link below what the card and the system allow, and the seconds
/// of it per day on [`PCIE_DAYS`] days for advice [P].
pub const PCIE_SLOW_SHARE: f64 = 0.20;
pub const PCIE_DAY_SECONDS: u64 = RECURRENCE_SECONDS;
pub const PCIE_DAYS: usize = 2;

/// The sum over the workloads of `f`.
fn total(aggs: &[(Workload, Agg)], f: impl Fn(&Agg) -> u64) -> u64 {
    aggs.iter().fold(0u64, |s, (_, a)| s.saturating_add(f(a)))
}

/// Per UTC day, the seconds of `tag` over the days of the workloads of `aggs`: the days on which they reach
/// `per_day`.
fn tag_days(t: &WorkloadTelemetry, aggs: &[(Workload, Agg)], tag: Tag, per_day: u64) -> usize {
    let mut days: std::collections::BTreeMap<Date, u64> = std::collections::BTreeMap::new();
    for d in t
        .days
        .iter()
        .filter(|d| aggs.iter().any(|(w, _)| *w == d.workload))
    {
        let e = days.entry(d.day).or_default();
        *e = e.saturating_add(day_tag(d, tag));
    }
    days.values().filter(|n| **n >= per_day).count()
}

/// The vendor of the card with the most busy seconds over the workloads (the cross items read no workload's card);
/// the primary GPU's without a named card.
fn busiest_vendor(
    ctx: &Ctx<'_>,
    aggs: &[(Workload, Agg)],
) -> Option<super::super::rules::GpuVendor> {
    let mut on: Vec<(&str, u64)> = Vec::new();
    for (r, n) in aggs.iter().flat_map(|(_, a)| a.on.iter()) {
        if r.kind != ResourceKind::Gpu || r.name.is_empty() {
            continue;
        }
        match on.iter_mut().find(|(name, _)| *name == r.name) {
            Some((_, v)) => *v = v.saturating_add(*n),
            None => on.push((r.name.as_str(), *n)),
        }
    }
    match on
        .iter()
        .max_by(|x, y| x.1.cmp(&y.1).then_with(|| y.0.cmp(x.0)))
        .map(|(name, _)| *name)
    {
        Some(device) => super::super::rules::GpuVendor::of_device(device),
        None => super::super::rules::gpu_vendor(ctx.inv()),
    }
}

/// G-05: the graphics card's cooling. A fan stopped at the temperature limit, or HW Thermal Slowdown, on
/// [`GPU_FAULT_SECONDS`] or more gives advice with a card maker's steps (an early signal below [`GPU_FAULT_DAYS`] days
/// of [`GPU_FAULT_DAY_SECONDS`]); otherwise the temperature-limit time from [`GPU_COOLING_SHARE`] of the workloads' time is
/// information.
pub(super) fn gpu_cooling(
    ctx: &Ctx<'_>,
    aggs: &[(Workload, Agg)],
    mean_conf: Option<f64>,
    out: &mut Vec<TelemetryItem>,
) {
    let t = ctx.inputs.telemetry;
    let busy = total(aggs, |a| a.on_max(kind(ResourceKind::Gpu)));
    let thermal = total(aggs, |a| a.tag_seconds(Tag::Thermal));
    let hw = total(aggs, |a| a.tag_seconds(Tag::GpuHwThermal));
    let fan = total(aggs, |a| a.tag_seconds(Tag::GpuFanStopped));
    let gap = total(aggs, |a| a.tag_seconds(Tag::GpuHotGap));
    let fan_fault = fan >= GPU_FAULT_SECONDS;
    let hw_fault = hw >= GPU_FAULT_SECONDS;
    // Item 455 (review 447, B2-02): the `thermal` tag is set at the limit whether the card is busy or not (a capped
    // game runs it hot below full load), so its seconds can exceed the busy ones ("100 % of the 1.0 h it was busy",
    // "3.0 h of 1.0 h"); the share is of the workloads' time, which holds them.
    let time = total(aggs, |a| a.seconds);
    let share = if time == 0 {
        0.0
    } else {
        (thermal as f64 / time as f64).min(1.0)
    };
    let at_limit = time > 0 && thermal > 0 && share >= GPU_COOLING_SHARE;
    if !(fan_fault || hw_fault || at_limit) {
        return;
    }
    let laptop = super::super::rules::is_laptop(ctx.inv());
    let vendor = busiest_vendor(ctx, aggs);
    let fault = fan_fault || hw_fault;
    // The share of the item: of the workloads' time (item 455), the larger of the fault seconds and the
    // temperature-limit seconds.
    let base = time;
    let item_share = if base == 0 {
        0.0
    } else {
        (fan.max(hw).max(thermal) as f64 / base as f64).min(1.0)
    };
    let during = workloads_text(aggs, |a| a.tag_seconds(Tag::Thermal))
        .map_or(String::new(), |t| format!(" (by workload: {t})"));
    let summary = if fault {
        let mut found = Vec::new();
        if fan_fault {
            found.push(format!(
                "for {} in all the card's fan reading was 0, a stopped fan, while the card was at its temperature \
                 limit",
                words::duration(fan)
            ));
        }
        if hw_fault {
            found.push(format!(
                "for {} in all the graphics driver reported that the hardware cut the clock by half or more because \
                 the card was too hot",
                words::duration(hw)
            ));
        }
        format!(
            "{}: {}",
            capitalise(&found.join(", and ")),
            if hw_fault {
                "the card's cooling did not keep up, and the hardware then runs the card far below its usual clock."
            } else {
                "a fan that does not turn cannot carry the card's heat away."
            }
        )
    } else {
        format!(
            "The graphics card ran at its temperature limit in {} of {} of activity{during}: at the limit it runs at \
             the clock its cooling allows, which is how it is designed to work.",
            words::pct(share),
            words::duration(time)
        )
    };
    let mut item = TelemetryItem::new(RuleKey::CrossGpuCooling, None, item_share, summary);
    item.title = Some(match (fan_fault, hw_fault) {
        (true, _) => "Graphics card fan stopped at its temperature limit",
        (false, true) => "Graphics card slowed by overheating",
        (false, false) => "Graphics card at its temperature limit",
    });
    item.evidence.push(ev(
        "label.tags",
        format!(
            "at its temperature limit {} of {} of activity, the card busy for {}",
            words::duration(thermal),
            words::duration(time),
            words::duration(busy)
        ),
    ));
    if hw > 0 {
        item.evidence.push(ev(
            "gpu.clock.reasons",
            format!("HW Thermal Slowdown {}", words::duration(hw)),
        ));
    }
    if fan > 0 {
        item.evidence.push(ev(
            "label.tags",
            format!(
                "fan reading 0 at the temperature limit {}",
                words::duration(fan)
            ),
        ));
    }
    if gap > 0 {
        item.evidence.push(ev(
            "gpu.temp.hotspot",
            format!(
                "hotspot at its limit {:.0} °C or more above the edge temperature {}",
                crate::tags::GPU_HOT_GAP_C,
                words::duration(gap)
            ),
        ));
        // G-05: AMD's statement covers the hotspot alone; no vendor document gives a limit for the difference.
        item.notes.push(format!(
            "In {} of the time at the limit, the hotspot was {:.0} °C or more above the edge temperature. No graphics \
             card maker gives a limit for this difference, so Perfy does not judge it.",
            words::duration(gap),
            crate::tags::GPU_HOT_GAP_C
        ));
    }
    match vendor {
        Some(super::super::rules::GpuVendor::Amd) => item.notes.push(
            "AMD states that a junction (hotspot) temperature of up to 110 °C during typical gaming is expected and \
             within specification: at its temperature limit alone the card is not faulty."
                .to_owned(),
        ),
        Some(super::super::rules::GpuVendor::Nvidia) => item.notes.push(
            "NVIDIA's driver lowers the clock to keep the GPU below its maximum operating temperature: at its \
             temperature limit alone the card is not faulty."
                .to_owned(),
        ),
        _ => item.notes.push(
            "A graphics card lowers its clock at its temperature limit to protect itself: at the limit alone the card \
             is not faulty."
                .to_owned(),
        ),
    }
    if fan_fault {
        item.notes.push(
            "A card cooled by a water block has no fan of its own: then its fan reading of 0 says nothing, and the \
             pump and radiator are what to check."
                .to_owned(),
        );
    }
    // The steps of a card maker's guide (ASUS FAQ 1056058), only for a fault; on a laptop its own cooling.
    if fault {
        if laptop {
            if fan_fault {
                item.actions.push(
                    "Check that the laptop's fans turn while the graphics chip works hard; if they do not, contact \
                     the PC maker's support."
                        .to_owned(),
                );
            }
            item.actions.push(
                "Clean dust from the air vents and fans, and keep the vents free: use the laptop on a hard, flat \
                 surface."
                    .to_owned(),
            );
            item.actions.push(
                "If the PC maker's app offers a cooling or fan mode, try its strongest one."
                    .to_owned(),
            );
        } else {
            if fan_fault {
                item.actions.push(
                    "Check that the graphics card's fans turn under load and that no cable or part blocks them. If \
                     they do not turn, check whether a fan stop mode (0 dB or Zero RPM, in the card maker's or the \
                     graphics driver's software) keeps them off; if they still do not turn, contact the card maker's \
                     support."
                        .to_owned(),
                );
            }
            item.actions.push(
                "Clean the dust from the graphics card's fans and heatsink, the case fans and the case filters."
                    .to_owned(),
            );
            item.actions.push(
                "Keep space around the case's air vents, and check that the case fans move air through the case."
                    .to_owned(),
            );
            item.actions.push(
                "If the graphics card is overclocked, return it to its default clocks.".to_owned(),
            );
        }
    }
    let severity = ctx.severity(None, ResourceKind::Gpu);
    let item = if fault {
        let fault_tag = if fan_fault {
            Tag::GpuFanStopped
        } else {
            Tag::GpuHwThermal
        };
        let days = tag_days(t, aggs, fault_tag, GPU_FAULT_DAY_SECONDS);
        let met = days >= GPU_FAULT_DAYS;
        let mut item = finish(item, severity, mean_conf, false, met);
        // Item 447: a stopped fan is Perfy's reading of 0, not a report of the card; HW Thermal Slowdown is.
        let source = if fan_fault {
            "its fan read as stopped"
        } else {
            "the graphics card reported it"
        };
        let reason = format!(
            "{source} for {GPU_FAULT_DAY_SECONDS} s or more on {}{}",
            words::count(days, "day", "days"),
            if met {
                String::new()
            } else {
                format!(", fewer than the {GPU_FAULT_DAYS} needed")
            }
        );
        sure(&mut item, &reason);
        item
    } else {
        // Designed behaviour: information, its confidence the label class with 3 days of 10 min, else Low.
        let days = tag_days(t, aggs, Tag::Thermal, RECURRENCE_SECONDS);
        let met = days >= RECURRENCE_DAYS;
        let mut item = finish_info(item, severity, mean_conf, false, false, met);
        let reason = format!(
            "{} with at least 10 min at the limit{}",
            words::count(days, "day", "days"),
            if met {
                String::new()
            } else {
                format!(", fewer than the {RECURRENCE_DAYS} needed")
            }
        );
        sure(&mut item, &reason);
        item
    };
    let mut item = item;
    // DEC-206: the card's episodes with the finding, where they exist.
    let cause_tag = if fan_fault {
        Tag::GpuFanStopped
    } else if hw_fault {
        Tag::GpuHwThermal
    } else {
        Tag::Thermal
    };
    with_cause_if_any(&mut item, t, ResourceKind::Gpu, |e| {
        e.tags.contains(cause_tag) && of_workloads(aggs, e.workload)
    });
    out.push(item);
}

/// G-12: the card's PCIe link below what the card and the system allow while the card was busy, in
/// [`PCIE_SLOW_SHARE`] or more of its busy time: advice with the steps of a board maker's page (ASUS FAQ 1055579), an
/// early signal below [`PCIE_DAYS`] days of [`PCIE_DAY_SECONDS`]; information on a laptop, whose graphics chip is
/// part of its board.
pub(super) fn pcie_link(
    ctx: &Ctx<'_>,
    aggs: &[(Workload, Agg)],
    mean_conf: Option<f64>,
    out: &mut Vec<TelemetryItem>,
) {
    let t = ctx.inputs.telemetry;
    let busy = total(aggs, |a| a.on_max(kind(ResourceKind::Gpu)));
    let slow = total(aggs, |a| a.tag_seconds(Tag::PcieSlow));
    if busy == 0 || slow == 0 {
        return;
    }
    let share = (slow as f64 / busy as f64).min(1.0);
    if share < PCIE_SLOW_SHARE {
        return;
    }
    let laptop = super::super::rules::is_laptop(ctx.inv());
    let during = workloads_text(aggs, |a| a.tag_seconds(Tag::PcieSlow))
        .map_or(String::new(), |t| format!(" (by workload: {t})"));
    let mut item = TelemetryItem::new(
        RuleKey::CrossPcie,
        None,
        share,
        format!(
            "In {} of the {} the graphics card was busy{during}, its PCIe link ran below the generation or the number \
             of lanes that the card and the system allow: the card then exchanges data with the processor and the \
             memory more slowly than it can.",
            words::pct(share),
            words::duration(busy)
        ),
    );
    item.evidence.push(ev(
        "gpu.pcie.gen",
        format!(
            "link below what the card and the system allow {} of {} with the card busy",
            words::duration(slow),
            words::duration(busy)
        ),
    ));
    item.notes.push(
        "Graphics cards lower their link while they idle, to save power: only the seconds in which the card was busy \
         count."
            .to_owned(),
    );
    if laptop {
        item.notes.push(
            "This PC is a laptop: its graphics chip and its link are part of the laptop's board, so there is no slot \
             or card to check."
                .to_owned(),
        );
    } else {
        item.actions.push(
            "In the BIOS, check the PCIe link speed setting of the graphics card's slot: Auto, or the highest \
             generation the card supports."
                .to_owned(),
        );
        item.actions.push(
            "Check in the board's manual whether an M.2 drive or a card in another slot shares lanes with the \
             graphics card's slot, which then runs it with fewer lanes."
                .to_owned(),
        );
        item.actions.push(
            "Seat the graphics card fully in its slot, and check the slot and the card's contacts for dust or damage."
                .to_owned(),
        );
        item.notes.push(
            "A riser cable between the card and the slot can also lower the link; Perfy cannot see one.".to_owned(),
        );
    }
    item.notes.push(
        "Perfy reads the link of NVIDIA cards only, through their driver's library; how much a slower link costs \
         depends on the work, so Perfy gives no figure."
            .to_owned(),
    );
    let days = tag_days(t, aggs, Tag::PcieSlow, PCIE_DAY_SECONDS);
    let met = days >= PCIE_DAYS;
    let severity = ctx.severity(None, ResourceKind::Gpu);
    let mut item = if laptop {
        finish_info(item, severity, mean_conf, false, false, met)
    } else {
        finish(item, severity, mean_conf, false, met)
    };
    let reason = format!(
        "{} with at least 10 min of it{}",
        words::count(days, "day", "days"),
        if met {
            String::new()
        } else {
            format!(", fewer than the {PCIE_DAYS} needed")
        }
    );
    sure(&mut item, &reason);
    out.push(item);
}

/// G-04: X.cooling where the processor's temperature is not read (`cpu_temperature_read`, no `cpu.tctl`,
/// `cpu.temp.package` or `cpu.throttle` in the window): the all-core seconds with `clock_deficit` that no power limit
/// explains (per day, the `clock_deficit` seconds less the seconds at a power limit, a lower bound) reach
/// [`THERMAL_SHARE`] of the CPU-bound time. Insufficient evidence: the item states the loss and names the reading
/// it misses, gives no step and no purchase; X.cooling's own item needs the temperature limit.
pub(super) fn cooling_unread(
    ctx: &Ctx<'_>,
    clean: &[(Workload, Agg)],
    (clean_days, power_days): (&[DayAggregate], &[u64]),
    cpu_on: u64,
    mean_conf: Option<f64>,
    out: &mut Vec<TelemetryItem>,
) {
    if ctx.inputs.telemetry.cpu_temperature_read != Some(false) || cpu_on == 0 {
        return;
    }
    let in_clean = |d: &DayAggregate| clean.iter().any(|(w, _)| *w == d.workload);
    let rows: Vec<(Date, u64)> = clean_days
        .iter()
        .zip(power_days)
        .filter(|(d, _)| in_clean(d))
        .map(|(d, p)| (d.day, day_tag(d, Tag::ClockDeficit).saturating_sub(*p)))
        .collect();
    let lost = rows.iter().fold(0u64, |s, (_, n)| s.saturating_add(*n));
    let share = (lost as f64 / cpu_on as f64).min(1.0);
    if lost == 0 || share < THERMAL_SHARE {
        return;
    }
    let days = days_reaching(rows.iter().copied());
    let met = days >= RECURRENCE_DAYS;
    let during = workloads_text(clean, |a| a.tag_seconds(Tag::ClockDeficit))
        .map_or(String::new(), |t| format!(" (by workload: {t})"));
    let source = match super::super::rules::cpu_vendor(ctx.inv()) {
        Some(super::super::cpus::CpuVendor::Intel) => "PawnIO",
        Some(super::super::cpus::CpuVendor::Amd) => "the Ryzen Master SDK or PawnIO",
        None => "the Ryzen Master SDK or PawnIO on AMD, and PawnIO on Intel",
    };
    let mut item = TelemetryItem::new(
        RuleKey::CrossCooling,
        None,
        share,
        format!(
            "In at least {} of the {} during which all its cores were busy{during}, the processor ran at least {:.0} \
             % below the clock of the first seconds of the same runs, and no power limit Perfy reads explains it: \
             Perfy does not read this processor's temperature, so it cannot tell whether the temperature limit \
             lowered the clock.",
            words::pct(share),
            words::duration(cpu_on),
            // 1 - 0.9 is 0.0999... in binary: rounded, as the threshold is a whole percent.
            ((1.0 - crate::tags::CLOCK_DEFICIT_RATIO) * 100.0).round()
        ),
    );
    item.title = Some("All-core clock lost, temperature not read");
    item.phase = Phase::InsufficientEvidence;
    item.missing.push(format!(
        "telemetry cpu.temp.package (the processor's temperature and its limit; Perfy reads them through {source})"
    ));
    item.evidence.push(ev(
        "label.tags",
        format!(
            "clock at least 10 % below the first seconds of the run, without a power limit, at least {} of {} with \
             all cores busy",
            words::duration(lost),
            words::duration(cpu_on)
        ),
    ));
    item.notes.push(format!(
        "Perfy reads the processor's temperature through {source}; without it Perfy cannot tell a temperature limit \
         from the board slowing the processor or a current limit."
    ));
    let mut item = finish_info(
        item,
        ctx.severity(None, ResourceKind::CpuAll),
        mean_conf.map(|c| c.min(LOW_SCORE_CAP)),
        false,
        false,
        met,
    );
    item.phase = Phase::InsufficientEvidence;
    item.confidence = ConfidenceClass::Low;
    let reason = format!(
        "{} with at least 10 min of it{}; the cause is not read",
        words::count(days, "day", "days"),
        if met {
            String::new()
        } else {
            format!(", fewer than the {RECURRENCE_DAYS} needed")
        }
    );
    sure(&mut item, &reason);
    out.push(item);
}

/// The text with its first letter upper case.
fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| {
        f.to_uppercase().collect::<String>() + c.as_str()
    })
}

#[cfg(test)]
#[path = "workload_checks_tests.rs"]
mod tests;
