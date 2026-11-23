//! The GPU telemetry rules that read the graphics card's own limits (#80 GPU-ADVICE): GAME.gpupower and VR.gpupower,
//! an information item when the discrete GPU held its board power at its limit in GPU-bound gaming or VR time. A
//! child of `workload_rules`, as `workload_cpu` is.
//!
//! The evidence is the GPU `power` tag (#79: board power at 0.97 × the cap the graphics driver reports, else the
//! per-model prior), counted in the workload's label rollups: the rule reads the stored labels, whether the live
//! classifier stored them or the relabel (DEC-153) recomputed them. The `power` and `thermal` tags are set on every
//! scored GPU whenever their condition holds, GPU-bound or not (analytics.md §6; unlike `vram_bw`, they do not test
//! GPU ON), and the rollups count every second that has them (N4-ANL-07): the item's share is of all the workload's
//! time (advisor.md §6.2), not of its GPU-bound time.
//!
//! The item explains and does not push (decided 2026-10-16; wording W2 with the rollback sentence of
//! W3, docs/design/advisor.md, item `GAME.gpupower`): the power budget, not the heat, set the clock; the
//! power limit is the user's setting in the vendor's software, with its costs (power draw, heat, fan noise), the
//! likely gain (estimated, not measured) and how to undo it. It names no value to type, has no step and is
//! information (`ok`): not counted in "To act on" nor in the side-bar badge.

use super::super::rules::GpuVendor;
use super::*;

/// GAME.gpupower and VR.gpupower: share of the workload's seconds with the GPU `power` tag [P] (as X.power's 20 % of
/// CPU-bound time for the processor).
pub const GPU_POWER_SHARE: f64 = 0.20;
/// The item needs the hotspot limit (`thermal` tag) in less than this share of the `power` seconds [P]: when the
/// heat limits as well, a higher power limit gives little, and "not by heat" would be false.
pub const GPU_POWER_THERMAL_MAX: f64 = 0.10;

/// GAME.gpupower and VR.gpupower (#80): the graphics card held its board power at its limit in at least
/// [`GPU_POWER_SHARE`] of the workload's seconds, while the hotspot limit held in less than [`GPU_POWER_THERMAL_MAX`]
/// of those seconds. DEC-203: below the evidence minimum it stays information, with confidence Low, as every
/// information item does (never an early signal).
pub(super) fn gpu_power(
    ctx: &Ctx<'_>,
    a: &Agg,
    w: Workload,
    met: bool,
    out: &mut Vec<TelemetryItem>,
) {
    let power = a.tag_seconds(Tag::Power);
    let share = a.share(power);
    if share < GPU_POWER_SHARE {
        return;
    }
    let thermal = a.tag_seconds(Tag::Thermal);
    if thermal as f64 >= GPU_POWER_THERMAL_MAX * power as f64 {
        return;
    }
    let rule = if w == Workload::Vr {
        RuleKey::VrGpuPower
    } else {
        RuleKey::GameGpuPower
    };
    let activity = words::activity(w);
    // Item 411 (G-04): on an NVIDIA card the tags come from the driver's clock-event reasons (SW Power Cap; SW or HW
    // Thermal Slowdown, which concern the GPU's own temperature), and NVML reads no hotspot.
    let card = super::device::card_vendor(ctx, a, ResourceKind::Gpu);
    let temperature = if card == Some(GpuVendor::Nvidia) {
        "temperature"
    } else {
        "hotspot temperature"
    };
    // 384: the hotspot limit may hold in up to GPU_POWER_THERMAL_MAX of the power seconds (counted over the whole
    // workload, so at most that share within them), so the text gives that bound instead of "stayed below".
    let mut item = TelemetryItem::new(
        rule,
        Some(w),
        share,
        format!(
            "The graphics card held its board power at its limit in {} of {}, while its {temperature} was at its \
             limit in less than {} of that time: the power budget, not the temperature, set its clock in those \
             seconds.",
            words::pct(share),
            words::time_of(w, a.seconds, a.days.len()),
            words::pct(GPU_POWER_THERMAL_MAX)
        ),
    );
    item.evidence.push(ev(
        "label.tags",
        format!(
            "board power at its limit {} of {activity} time",
            words::pct(share)
        ),
    ));
    let gpu = a.share(a.dominant_seconds(kind(ResourceKind::Gpu)));
    item.evidence.push(ev(
        "label.role.gpu",
        format!("GPU limited {} of {activity} time", words::pct(gpu)),
    ));
    item.evidence.push(ev(
        "label.tags",
        format!(
            "{} at its limit {} of {activity} time",
            if card == Some(GpuVendor::Nvidia) {
                "temperature"
            } else {
                "hotspot"
            },
            words::pct(a.share(thermal))
        ),
    ));
    let frames = if w == Workload::Vr {
        "frames per second in VR"
    } else {
        "frames per second"
    };
    // 247 (DEC-204): a game already close to the display's refresh (from GPU_AT_REFRESH of it) gains few frames the
    // display can show, so no figure then. RD-08 (item 408, BC-3146): the rate Windows ran the display at, else the
    // monitor's highest rate (the preferred mode can be lower than the rate Windows runs), and the sessions at it;
    // BC-3155: each game's own median frame rate, so the sentence holds for every game, not only for the median.
    let at_refresh = (w == Workload::Game)
        .then(|| {
            let gr = super::refresh::game_rate(ctx);
            let r = super::refresh::bound_rate(ctx, &gr)?;
            let figures = super::refresh::per_game(&gr.sessions, |_| true);
            let lowest = super::refresh::every_game_at(&figures, GPU_AT_REFRESH, r.hz)?;
            Some((
                lowest,
                r,
                figures.iter().filter(|g| g.fps.is_some()).count(),
            ))
        })
        .flatten();
    // G-08 (item 408, BC-3157): on a laptop, the seconds at the power limit on battery are at the battery's limit,
    // which a laptop lowers by design; the card's own setting and the figure are about the seconds on mains power.
    let laptop = super::super::rules::is_laptop(ctx.inv());
    let power = (w == Workload::Game)
        .then(|| {
            super::refresh::laptop_power(ctx, ctx.inputs.telemetry.game_seconds.gpu_limit_power)
        })
        .flatten();
    let mostly_battery = power.is_some_and(|p| p.battery > p.mains);
    if let Some(p) = power {
        item.evidence.push(super::refresh::power_evidence(
            "board power at its limit",
            p,
        ));
    }
    // 384: the estimate is a range, and it applies only while the GPU limits the frames (the item fires on the power
    // tag alone); in VR the runtime's fixed frame rates can hide so small a gain.
    let vr_steps = if w == Workload::Vr {
        " In VR the runtime holds the frame rate at the headset's refresh or at half of it, so a gain this small may \
         change no frame."
    } else {
        ""
    };
    item.ceiling = Some(match at_refresh {
        _ if mostly_battery => format!(
            "Most of those seconds were on battery: {}, so the limit there is the battery's, not a setting of the card; \
             plugged in, the card can draw more power. Perfy gives no figure for it.",
            super::refresh::BATTERY_BY_DESIGN
        ),
        Some((f, r, 1)) => format!(
            "The game already runs close to {} (about {f:.0} frames per second {}): a higher power limit would add few \
             frames the display can show, with more power draw, heat and fan noise.",
            r.refresh_word(),
            r.on()
        ),
        Some((f, r, _)) => format!(
            "Every game already runs close to {} (a median of at least {f:.0} frames per second {}): a higher power \
             limit would add few frames the display can show, with more power draw, heat and fan noise.",
            r.refresh_word(),
            r.on()
        ),
        None => format!(
            "A higher power limit lets the card hold higher clocks under load: about 1-3 % more {frames}, and only \
             while the GPU limits the frames (estimated from published tests of similar cards, not measured on this \
             PC); it costs more power draw, heat and fan noise.{vr_steps}"
        ),
    });
    // 247: without the driver's reading in the window, the tag used the card model's typical limit.
    let prior = ctx.inputs.telemetry.gpu_power_limit_read != Some(true);
    if prior {
        item.notes.push(
            "The graphics driver's power limit was not read in this period: Perfy compared the board power with the \
             typical limit of the card model, so it is fairly sure at most."
                .to_owned(),
        );
    }
    match power {
        Some(p) if p.battery > 0 && !mostly_battery => item.notes.push(format!(
            "{} of those seconds were on battery: {}, so the limit in them was the battery's, not a setting of the \
             card.",
            words::pct(p.battery_share().unwrap_or(0.0)),
            super::refresh::BATTERY_BY_DESIGN
        )),
        None if laptop && w == Workload::Game => item.notes.push(format!(
            "Perfy did not read whether those seconds were on battery: {}.",
            super::refresh::BATTERY_BY_DESIGN
        )),
        _ => {}
    }
    // The setting's place by the vendor of the card the item is about (BC-3150: the card of the workload's GPU seconds,
    // its device line; the primary GPU only without one); none when the limit was the battery's (G-08).
    if mostly_battery {
        // G-08: no setting of the card to name, the limit was the battery's.
    } else if card == Some(GpuVendor::Amd) {
        item.notes.push(
            "The power limit is a setting of the card in AMD Software (Performance, Tuning); changing it is your \
             choice, and Perfy does not change it."
                .to_owned(),
        );
        item.notes.push(
            "To undo a change, return the power limit slider to its default (Reset on the same page); do so also if \
             the fans become too loud."
                .to_owned(),
        );
    } else {
        item.notes.push(
            "The power limit is a setting of the card in its vendor's tuning software; changing it is your choice, \
             and Perfy does not change it."
                .to_owned(),
        );
        item.notes.push(
            "To undo a change, return the power limit to its default in the same software; do so also if the fans \
             become too loud."
                .to_owned(),
        );
    }
    // Decision 5 of the spec: the classifier's confidence class, not capped in GAME; VR items stay at Medium at most,
    // as every VR item. Either way without the "inferred from other readings" sentence (N4-ANL-06): the limit is the
    // driver's reading or the card model's prior.
    // DEC-203: one policy for information items: below the evidence minimum it stays information, confidence Low.
    // T5-22 (item 387): the certainty sentence of an item the cap lowered names the cap's reason.
    let cap_reason = if prior {
        Some(PRIOR_CAP_REASON)
    } else if w == Workload::Vr {
        Some(VR_CAP_REASON)
    } else {
        None
    };
    let (severity, confidence) = (ctx.severity(Some(w), ResourceKind::Gpu), a.confidence());
    out.push(match cap_reason {
        Some(reason) => finish_info_capped(item, severity, confidence, reason, met),
        None => finish_info(item, severity, confidence, false, false, met),
    });
}

/// Why a power-limit item compared with the card model's typical limit is rated fairly sure at most (T5-22).
pub(super) const PRIOR_CAP_REASON: &str = "the power limit it compared with is the card model's typical value, not the graphics driver's reading";
/// Why a VR item is rated fairly sure at most (analytics.md §7.3: the headset's frames are not read, T5-22).
pub(super) const VR_CAP_REASON: &str = "in VR it does not read the headset's own frame timing";

#[cfg(test)]
#[path = "workload_gpu_tests.rs"]
mod tests;
