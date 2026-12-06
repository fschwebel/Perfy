//! The vendor-source fixture (M5.10): synthetic series of every source added after M5 (the broker's Ryzen Master
//! and PawnIO values, the agent's ADLX, ADL, session and Kraken values, PresentMon frame timing and the
//! classifier's state), built with `perfy_replay::scenario::ScenarioBuilder` from the metric catalogue
//! (`perfy_model::metrics`, docs/design/metrics.md), so that names, units, kinds and resolutions are the ones the
//! providers write. No value comes from a recording: the values are plausible levels for a desktop running a game
//! at 60 Hz with vsync, chosen by hand; GPU, chip and process identities are placeholders.
//!
//! [`overlay`] adds these series to a recorded trace over its own time span: the UI tests use it on the committed
//! scrubbed E2E trace, and so does the screenshot example, so that the README images show the new sources next to
//! the recorded desktop. [`with_foreground`] marks a placeholder foreground process for the session line.

use perfy_model::frame::{GroupFrame, GroupId};
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesId};
use perfy_model::metrics;
use perfy_model::process::ProcessRow;
use perfy_model::time::Timestamp;
use perfy_replay::scenario::{ScenarioBuilder, ScenarioError, Signal, scenarios};
use perfy_replay::trace::{Trace, TraceGroup, TraceSeries};
use std::sync::Arc;

/// Name of the scenario (trace note).
pub const NAME: &str = "ui_vendor_sources";
/// Why the state is synthetic.
pub const REASON: &str = "impractical: needs the broker, PawnIO, the agent, a Kraken and a PresentMon capture live at once";

/// Group of the 1 s series (CPU, GPU, cooler, frames, session, labels).
pub const FAST: GroupId = GroupId(41);
/// Group of the Super I/O series (the PawnIO helper reads the Super I/O every 2 s).
pub const BOARD: GroupId = GroupId(42);
/// Group of the DIMM temperatures (every 5 s).
pub const DIMM: GroupId = GroupId(43);

const SECOND: i64 = 1_000_000;

/// Placeholder image name of the foreground game.
pub const GAME_IMAGE: &str = "game.exe";
/// Placeholder PID of the frame-timing target.
pub const GAME_PID: u64 = 4242;

/// Every metric the fixture holds, as (metric, source): the catalogue rows of the sources added after M5.
pub const METRICS: &[(&str, &str)] = &[
    ("cpu.tctl", "rmsdk"),
    ("cpu.ppt", "rmsdk"),
    ("cpu.ppt.limit", "rmsdk"),
    ("cpu.tdc", "rmsdk"),
    ("cpu.tdc.limit", "rmsdk"),
    ("cpu.edc", "rmsdk"),
    ("cpu.edc.limit", "rmsdk"),
    ("cpu.htc.limit", "rmsdk"),
    ("cpu.voltage.core", "rmsdk"),
    ("cpu.voltage.soc", "rmsdk"),
    ("cpu.tctl", "pawnio"),
    ("cpu.temp.ccd", "pawnio"),
    ("board.temp", "pawnio"),
    ("board.voltage", "pawnio"),
    ("board.fan.speed", "pawnio"),
    ("board.fan.duty", "pawnio"),
    ("mem.dimm.temp", "pawnio"),
    ("gpu.util", "adlx"),
    ("gpu.clock", "adlx"),
    ("gpu.clock.memory", "adlx"),
    ("gpu.temp", "adlx"),
    ("gpu.temp.hotspot", "adlx"),
    ("gpu.temp.memory", "adlx"),
    ("gpu.power.board", "adlx"),
    ("gpu.power.limit", "adlx"),
    ("gpu.temp.hotspot.limit", "adlx"),
    ("gpu.fan.speed", "adlx"),
    ("gpu.fan.duty", "adlx"),
    ("gpu.vram.used", "adlx"),
    ("gpu.voltage", "adlx"),
    ("gpu.util.memory", "adl"),
    ("cooler.temp.coolant", "kraken"),
    ("cooler.pump.speed", "kraken"),
    ("cooler.pump.duty", "kraken"),
    ("cooler.fan.speed", "kraken"),
    ("cooler.fan.duty", "kraken"),
    ("session.interactive", "agent"),
    ("session.game_mode", "agent"),
    ("session.game_listed", "agent"),
    ("session.display.refresh", "agent"),
    ("session.display.index", "agent"),
    ("frame.fps", "presentmon"),
    ("frame.time.p50", "presentmon"),
    ("frame.time.p99", "presentmon"),
    ("frame.cpu.busy", "presentmon"),
    ("frame.cpu.wait", "presentmon"),
    ("frame.gpu.busy", "presentmon"),
    ("frame.latency.display", "presentmon"),
    ("frame.latency.input", "presentmon"),
    ("frame.dropped", "presentmon"),
    ("frame.present_mode", "presentmon"),
    ("frame.sync_interval", "presentmon"),
    ("frame.pid", "presentmon"),
    ("frame.capture.cpu", "presentmon"),
    ("frame.capture.rejected", "presentmon"),
    ("label.state", "analytics"),
    ("label.reason", "analytics"),
];

fn invalid(what: &'static str) -> ScenarioError {
    ScenarioError::Invalid(what)
}

fn desc(metric: &str, entity: EntityKey, source: &str) -> Result<SeriesDesc, ScenarioError> {
    metrics::desc(metric, entity, source).map_err(|_| invalid("series not in the metric catalogue"))
}

fn chip(name: &str) -> Result<EntityKey, ScenarioError> {
    EntityKey::chip(name).map_err(|_| invalid("chip key"))
}

/// The scenario over `seconds` seconds from `start` (a whole second), with its GPU series on `gpu`.
pub fn scenario(
    start: Timestamp,
    seconds: u32,
    gpu: &EntityKey,
) -> Result<ScenarioBuilder, ScenarioError> {
    let mut b = ScenarioBuilder::new(NAME, REASON, start, seconds)?;
    b.group(FAST, SECOND)?;
    b.group(BOARD, 2 * SECOND)?;
    b.group(DIMM, 5 * SECOND)?;
    let pkg = EntityKey::cpu_package(0);
    let sys = EntityKey::system();
    let mut add =
        |group: GroupId, metric: &str, entity: &EntityKey, source: &str, signal: Signal| {
            b.series(group, desc(metric, entity.clone(), source)?, signal)
                .map(|_| ())
        };
    // Ryzen Master SDK through the broker: a game load near 100 W.
    add(
        FAST,
        "cpu.tctl",
        &pkg,
        "rmsdk",
        Signal::ramp(58.0, 74.0, 0.0, 40.0).jitter(0.6),
    )?;
    add(
        FAST,
        "cpu.ppt",
        &pkg,
        "rmsdk",
        Signal::ramp(62.0, 104.0, 0.0, 30.0).jitter(3.0),
    )?;
    add(
        FAST,
        "cpu.ppt.limit",
        &pkg,
        "rmsdk",
        Signal::constant(200.0),
    )?;
    add(
        FAST,
        "cpu.tdc",
        &pkg,
        "rmsdk",
        Signal::ramp(41.0, 68.0, 0.0, 30.0).jitter(2.0),
    )?;
    add(
        FAST,
        "cpu.tdc.limit",
        &pkg,
        "rmsdk",
        Signal::constant(160.0),
    )?;
    add(
        FAST,
        "cpu.edc",
        &pkg,
        "rmsdk",
        Signal::ramp(70.0, 118.0, 0.0, 30.0).jitter(4.0),
    )?;
    add(
        FAST,
        "cpu.edc.limit",
        &pkg,
        "rmsdk",
        Signal::constant(225.0),
    )?;
    add(FAST, "cpu.htc.limit", &pkg, "rmsdk", Signal::constant(95.0))?;
    add(
        FAST,
        "cpu.voltage.core",
        &pkg,
        "rmsdk",
        Signal::constant(1.236).jitter(0.012),
    )?;
    add(
        FAST,
        "cpu.voltage.soc",
        &pkg,
        "rmsdk",
        Signal::constant(1.204),
    )?;
    // PawnIO through the broker: Tctl and the per-CCD temperatures from SMN, the Super I/O, two DDR5 hubs.
    add(
        FAST,
        "cpu.tctl",
        &pkg,
        "pawnio",
        Signal::ramp(58.0, 74.0, 0.0, 40.0).jitter(0.5),
    )?;
    for (ccd, base) in [(0u16, 66.0), (1, 57.0)] {
        add(
            FAST,
            "cpu.temp.ccd",
            &EntityKey::cpu_ccd(0, ccd),
            "pawnio",
            Signal::ramp(base - 10.0, base, 0.0, 40.0).jitter(0.8),
        )?;
    }
    for (input, level) in [(0, 61.0), (1, 37.5), (2, 49.0)] {
        add(
            BOARD,
            "board.temp",
            &chip(&format!("nct6687d-r.temp{input}"))?,
            "pawnio",
            Signal::constant(level).jitter(0.5),
        )?;
    }
    // Unnamed inputs that read 0, as on the MSI board the NCT6687D tables were checked on: unconnected (BC-286).
    for input in [4, 7] {
        add(
            BOARD,
            "board.temp",
            &chip(&format!("nct6687d-r.temp{input}"))?,
            "pawnio",
            Signal::constant(0.0),
        )?;
    }
    // vin5 has no name in the board's profile and reads a value: an unidentified input (LUI-20).
    for (input, level) in [(0, 12.096), (1, 5.04), (4, 1.236), (5, 0.348)] {
        add(
            BOARD,
            "board.voltage",
            &chip(&format!("nct6687d-r.vin{input}"))?,
            "pawnio",
            Signal::constant(level),
        )?;
    }
    for (input, rpm, duty) in [(0, 1180.0, 0.45), (1, 1560.0, 0.86)] {
        let fan = chip(&format!("nct6687d-r.fan{input}"))?;
        add(
            BOARD,
            "board.fan.speed",
            &fan,
            "pawnio",
            Signal::constant(rpm).jitter(12.0),
        )?;
        add(
            BOARD,
            "board.fan.duty",
            &fan,
            "pawnio",
            Signal::constant(duty),
        )?;
    }
    // An empty system fan header: a named input at 0 rpm keeps its row, which says no fan is detected (BC-286; its
    // duty is on a page Perfy does not read).
    add(
        BOARD,
        "board.fan.speed",
        &chip("nct6687d-r.fan2")?,
        "pawnio",
        Signal::constant(0.0),
    )?;
    for (address, level) in [("51", 44.25), ("53", 45.5)] {
        add(
            DIMM,
            "mem.dimm.temp",
            &chip(&format!("spd5118-{address}"))?,
            "pawnio",
            Signal::ramp(level - 2.0, level, 0.0, 60.0),
        )?;
    }
    // ADLX and ADL in the agent: a 60 Hz game with vsync.
    add(
        FAST,
        "gpu.util",
        gpu,
        "adlx",
        Signal::constant(0.71).jitter(0.04).clamp(0.0, 1.0),
    )?;
    add(
        FAST,
        "gpu.clock",
        gpu,
        "adlx",
        Signal::constant(2.61e9).jitter(4e7),
    )?;
    add(
        FAST,
        "gpu.clock.memory",
        gpu,
        "adlx",
        Signal::constant(2.518e9),
    )?;
    add(
        FAST,
        "gpu.temp",
        gpu,
        "adlx",
        Signal::ramp(52.0, 63.0, 0.0, 60.0).jitter(0.4),
    )?;
    add(
        FAST,
        "gpu.temp.hotspot",
        gpu,
        "adlx",
        Signal::ramp(64.0, 81.0, 0.0, 60.0).jitter(0.8),
    )?;
    add(
        FAST,
        "gpu.temp.memory",
        gpu,
        "adlx",
        Signal::ramp(60.0, 74.0, 0.0, 60.0),
    )?;
    add(
        FAST,
        "gpu.power.board",
        gpu,
        "adlx",
        Signal::constant(205.0).jitter(9.0),
    )?;
    // #79: the limits as the agent sends them (RX 9070 at its default slider, hotspot range maximum).
    add(
        FAST,
        "gpu.power.limit",
        gpu,
        "adlx",
        Signal::constant(220.0),
    )?;
    add(
        FAST,
        "gpu.temp.hotspot.limit",
        gpu,
        "adlx",
        Signal::constant(110.0),
    )?;
    add(
        FAST,
        "gpu.fan.speed",
        gpu,
        "adlx",
        Signal::ramp(0.0, 1430.0, 10.0, 40.0),
    )?;
    add(
        FAST,
        "gpu.fan.duty",
        gpu,
        "adlx",
        Signal::ramp(0.0, 0.38, 10.0, 40.0),
    )?;
    add(
        FAST,
        "gpu.vram.used",
        gpu,
        "adlx",
        Signal::ramp(3.1e9, 11.6e9, 0.0, 20.0),
    )?;
    add(
        FAST,
        "gpu.voltage",
        gpu,
        "adlx",
        Signal::constant(0.962).jitter(0.01),
    )?;
    add(
        FAST,
        "gpu.util.memory",
        gpu,
        "adl",
        Signal::constant(0.46).jitter(0.05).clamp(0.0, 1.0),
    )?;
    // The Kraken through the agent (read passively).
    let kraken = chip("kraken")?;
    add(
        FAST,
        "cooler.temp.coolant",
        &kraken,
        "kraken",
        Signal::ramp(32.4, 34.8, 0.0, 80.0),
    )?;
    add(
        FAST,
        "cooler.pump.speed",
        &kraken,
        "kraken",
        Signal::constant(2410.0).jitter(15.0),
    )?;
    add(
        FAST,
        "cooler.pump.duty",
        &kraken,
        "kraken",
        Signal::constant(0.70),
    )?;
    add(
        FAST,
        "cooler.fan.speed",
        &kraken,
        "kraken",
        Signal::constant(1190.0).jitter(10.0),
    )?;
    add(
        FAST,
        "cooler.fan.duty",
        &kraken,
        "kraken",
        Signal::constant(0.45),
    )?;
    // The console session from the agent.
    add(
        FAST,
        "session.interactive",
        &sys,
        "agent",
        Signal::constant(1.0),
    )?;
    add(
        FAST,
        "session.game_mode",
        &sys,
        "agent",
        Signal::constant(1.0),
    )?;
    add(
        FAST,
        "session.game_listed",
        &sys,
        "agent",
        Signal::constant(1.0),
    )?;
    // 406: the display showing the foreground window runs at the 60 Hz the fixture's game presents at.
    add(
        FAST,
        "session.display.refresh",
        &sys,
        "agent",
        Signal::constant(60.0),
    )?;
    // 466: that display is the primary one, `display.0`.
    add(
        FAST,
        "session.display.index",
        &sys,
        "agent",
        Signal::constant(0.0),
    )?;
    // PresentMon: the target presents at the 60 Hz refresh with vsync, after 5 s of loading. The jitter on the
    // 0 fps of the loading seconds is clamped: a frame rate is never negative (UIF-63, BC-139).
    let after_load = |v: f64| Signal::steps(&[(0.0, 0.0), (5.0, v)]);
    add(
        FAST,
        "frame.fps",
        &sys,
        "presentmon",
        after_load(60.0).jitter(0.2).clamp(0.0, 1000.0),
    )?;
    add(
        FAST,
        "frame.time.p50",
        &sys,
        "presentmon",
        Signal::constant(0.016_67).jitter(0.000_05),
    )?;
    add(
        FAST,
        "frame.time.p99",
        &sys,
        "presentmon",
        Signal::constant(0.0189).jitter(0.0006),
    )?;
    add(
        FAST,
        "frame.cpu.busy",
        &sys,
        "presentmon",
        Signal::constant(0.0071).jitter(0.0004),
    )?;
    add(
        FAST,
        "frame.cpu.wait",
        &sys,
        "presentmon",
        Signal::constant(0.0095).jitter(0.0004),
    )?;
    add(
        FAST,
        "frame.gpu.busy",
        &sys,
        "presentmon",
        Signal::constant(0.0118).jitter(0.0005),
    )?;
    add(
        FAST,
        "frame.latency.display",
        &sys,
        "presentmon",
        Signal::constant(0.0312).jitter(0.0008),
    )?;
    add(
        FAST,
        "frame.latency.input",
        &sys,
        "presentmon",
        Signal::constant(0.0405).jitter(0.0012),
    )?;
    add(
        FAST,
        "frame.dropped",
        &sys,
        "presentmon",
        Signal::constant(0.0),
    )?;
    add(
        FAST,
        "frame.present_mode",
        &sys,
        "presentmon",
        Signal::constant(3.0),
    )?;
    add(
        FAST,
        "frame.sync_interval",
        &sys,
        "presentmon",
        Signal::constant(1.0),
    )?;
    add(
        FAST,
        "frame.pid",
        &sys,
        "presentmon",
        Signal::constant(GAME_PID as f64),
    )?;
    add(
        FAST,
        "frame.capture.cpu",
        &sys,
        "presentmon",
        Signal::constant(0.0042).jitter(0.0004),
    )?;
    add(
        FAST,
        "frame.capture.rejected",
        &sys,
        "presentmon",
        Signal::constant(0.0),
    )?;
    // The classifier: CAPPED by vsync once frames arrive.
    add(
        FAST,
        "label.state",
        &sys,
        "analytics",
        Signal::steps(&[(0.0, 3.0), (5.0, 4.0)]),
    )?;
    add(
        FAST,
        "label.reason",
        &sys,
        "analytics",
        Signal::steps(&[(0.0, 1.0), (5.0, 4.0)]),
    )?;
    Ok(b)
}

/// The GPU of `base` with the scenarios' device id (the discrete AMD GPU, `DEV_7550`), so that the ADLX series
/// join its PDH series; the scenarios' placeholder when `base` has none.
fn adlx_gpu(base: &Trace) -> Result<EntityKey, ScenarioError> {
    let found = base
        .header
        .series
        .iter()
        .map(|s| &s.desc.key.entity)
        .find(|k| {
            k.kind() == "gpu"
                && k.as_str()
                    .to_ascii_uppercase()
                    .contains("VEN_1002&DEV_7550")
        });
    match found {
        Some(k) => Ok(k.clone()),
        None => EntityKey::gpu(scenarios::GPU_ID).map_err(|_| invalid("gpu key")),
    }
}

/// The span of `base` on the grid of every fixture group (2 s, 5 s and 10 s: from its first multiple of 10 s to its
/// last tick), as (start, seconds).
fn span(base: &Trace) -> Result<(Timestamp, u32), ScenarioError> {
    let (Some(first), Some(last)) = (base.frames.first(), base.frames.last()) else {
        return Err(invalid("the base trace has no frames"));
    };
    let align = 10 * SECOND;
    let start_us = first.tick.micros().div_euclid(align) * align
        + if first.tick.micros().rem_euclid(align) == 0 {
            0
        } else {
            align
        };
    let start = Timestamp::from_micros(start_us);
    let seconds = u32::try_from(last.tick.micros_since(start).div_euclid(SECOND) + 1)
        .map_err(|_| invalid("the base trace spans more than a day"))?;
    Ok((start, seconds))
}

/// `base` with the groups, series and frames of `extra`: series ids after those of `base`, frames merged in (tick,
/// group) order, process rows unchanged. Fails when `base` already uses one of `extra`'s groups.
fn merged(base: Trace, extra: Trace) -> Result<Trace, ScenarioError> {
    if base
        .header
        .groups
        .iter()
        .any(|g| extra.header.groups.iter().any(|e| e.id == g.id))
    {
        return Err(invalid("the base trace already uses the fixture's groups"));
    }
    let offset = base.header.series.iter().map(|s| s.id.0).max().unwrap_or(0);
    let renumber = |id: SeriesId| SeriesId(id.0.saturating_add(offset));
    let mut merged = base;
    merged
        .header
        .groups
        .extend(extra.header.groups.iter().cloned());
    merged.header.groups.sort_by_key(|g: &TraceGroup| g.id);
    merged
        .header
        .series
        .extend(extra.header.series.iter().map(|s| TraceSeries {
            id: renumber(s.id),
            group: s.group,
            desc: s.desc.clone(),
        }));
    merged.frames.extend(extra.frames.into_iter().map(|f| {
        GroupFrame {
            group: f.group,
            tick: f.tick,
            samples: f
                .samples
                .into_iter()
                .map(|(id, s)| (renumber(id), s))
                .collect(),
        }
    }));
    merged.frames.sort_by_key(|f| (f.tick, f.group));
    Ok(merged)
}

/// `base` with the fixture's series over its span (from its first multiple of 10 s to its last tick): new groups
/// and series ids after those of `base`, frames merged in (tick, group) order, process rows unchanged.
pub fn overlay(base: Trace) -> Result<Trace, ScenarioError> {
    let (start, seconds) = span(&base)?;
    let gpu = adlx_gpu(&base)?;
    let extra = scenario(start, seconds, &gpu)?.build()?;
    merged(base, extra)
}

/// [`overlay`] with the game already running when `base` starts: the scenario starts `lead` seconds earlier (a whole
/// multiple of 10 s, so that every fixture group keeps its grid), so that its loading seconds (0 fps for 5 s, the
/// classifier's first label), its warm-up ramps (40 s) and their jitter's start fall before `base`, and only its
/// frames within `base`'s span are kept. The review gallery's hour shows a game that runs through it (item 296: its
/// 1-hour Frame rate chart read 0 fps at its left edge); the UI tests keep [`overlay`], whose span starts with the
/// loading.
pub fn overlay_running(base: Trace, lead: u32) -> Result<Trace, ScenarioError> {
    if !lead.is_multiple_of(10) {
        return Err(invalid("the lead is not a whole multiple of 10 s"));
    }
    let (start, seconds) = span(&base)?;
    let gpu = adlx_gpu(&base)?;
    let early = start
        .checked_add_micros(-(i64::from(lead) * SECOND))
        .ok_or_else(|| invalid("the lead starts before the earliest time"))?;
    let longer = seconds
        .checked_add(lead)
        .ok_or_else(|| invalid("the lead makes the scenario too long"))?;
    let mut extra = scenario(early, longer, &gpu)?.build()?;
    extra.frames.retain(|f| f.tick >= start);
    merged(base, extra)
}

/// Group of the laptop's battery and power-mode series (LAP-04, LAP-03: the collector reads them every second).
pub const BATTERY: GroupId = GroupId(44);

/// The laptop overlay's metrics (LAP-06), as (metric, source): the battery and power-mode rows of the catalogue.
pub const LAPTOP_METRICS: &[(&str, &str)] = &[
    ("power.ac", "battery"),
    ("battery.charge", "battery"),
    ("battery.energy", "battery"),
    ("battery.rate", "battery"),
    ("battery.capacity.full", "battery"),
    ("battery.capacity.design", "battery"),
    ("battery.cycles", "battery"),
    ("power.saver", "power"),
    ("power.effective_mode", "power"),
];

/// The laptop's battery facts (LAP-05 keys, generic names): one system battery of 72 Wh.
pub const LAPTOP_FACTS: &[(&str, &str)] = &[
    ("battery.count", "1"),
    ("battery.0.name", "Laptop battery"),
    ("battery.0.maker", "Cell maker"),
    ("battery.0.kind", "system"),
    ("battery.0.chemistry", "LiP"),
    ("battery.0.design", "72.0 Wh"),
    ("battery.0.units", "mWh"),
    ("system.chassis", "notebook"),
    ("system.lid", "yes"),
    ("sleep.modern_standby", "yes"),
];

/// The laptop scenario over `seconds` seconds from `start`: on battery, the charge falling from 64 % at a
/// discharge of about 24 W, Energy saver off, the balanced power mode. Plausible levels chosen by hand.
pub fn laptop_scenario(start: Timestamp, seconds: u32) -> Result<ScenarioBuilder, ScenarioError> {
    let mut b = ScenarioBuilder::new(
        "ui_laptop_battery",
        "impractical: this desktop has no battery",
        start,
        seconds,
    )?;
    b.group(BATTERY, SECOND)?;
    let sys = EntityKey::system();
    let full_j = 70.0 * 3600.0;
    let span_s = f64::from(seconds);
    for (metric, source, signal) in [
        ("power.ac", "battery", Signal::constant(0.0)),
        (
            "battery.charge",
            "battery",
            Signal::ramp(0.64, 0.64 - span_s * 24.0 / full_j, 0.0, span_s),
        ),
        (
            "battery.energy",
            "battery",
            Signal::ramp(0.64 * full_j, 0.64 * full_j - span_s * 24.0, 0.0, span_s),
        ),
        (
            "battery.rate",
            "battery",
            Signal::constant(-24.0).jitter(1.5),
        ),
        ("battery.capacity.full", "battery", Signal::constant(full_j)),
        (
            "battery.capacity.design",
            "battery",
            Signal::constant(72.0 * 3600.0),
        ),
        ("battery.cycles", "battery", Signal::constant(118.0)),
        ("power.saver", "power", Signal::constant(0.0)),
        ("power.effective_mode", "power", Signal::constant(2.0)),
    ] {
        b.series(BATTERY, desc(metric, sys.clone(), source)?, signal)?;
    }
    Ok(b)
}

/// `base` with the laptop's battery and power-mode series over its span (LAP-06), merged as [`overlay`] merges.
pub fn laptop_overlay(base: Trace) -> Result<Trace, ScenarioError> {
    let (start, seconds) = span(&base)?;
    let extra = laptop_scenario(start, seconds)?.build()?;
    merged(base, extra)
}

/// Marks a placeholder game ([`GAME_IMAGE`], PID [`GAME_PID`], session 1, driving the 3D engine) as the
/// foreground process of every process section of `trace` from `from` on, adding its row to those sections.
pub fn with_foreground(mut trace: Trace, from: Timestamp) -> Trace {
    let create_time = 134_000_000_000_000_000;
    for section in trace.processes.iter_mut().filter(|s| s.tick >= from) {
        section.data.rows.retain(|r| r.pid != GAME_PID);
        section.data.rows.insert(
            0,
            ProcessRow {
                pid: GAME_PID,
                create_time,
                parent_pid: 4,
                image: Arc::from(GAME_IMAGE),
                cpu_time: Some(1_400_000),
                working_set: 3_200_000_000,
                private_bytes: 4_100_000_000,
                io_read_bytes: Some(2_000_000),
                io_write_bytes: Some(100_000),
                threads: 96,
                max_thread_busy: Some(0.62),
                busiest_thread_id: Some(9_001),
                saturated_threads: 0,
                session: Some(1),
                in_run: false,
                run_render: false,
                gpu: Some(perfy_model::process::GpuUse {
                    util_3d: 0.71,
                    util_compute: 0.02,
                    util_video_codec: 0.0,
                }),
            },
        );
        section.data.bound();
        section.data.foreground = Some((GAME_PID, create_time));
    }
    trace
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn start() -> Timestamp {
        scenarios::START
    }

    fn gpu() -> EntityKey {
        EntityKey::gpu(scenarios::GPU_ID).expect("gpu key")
    }

    /// LAP-06: the laptop overlay holds a catalogue row for every metric it lists, in the catalogue's plausible
    /// ranges, merged after a base trace's series and frames.
    #[test]
    fn the_laptop_overlay_builds_every_listed_battery_series() {
        let trace = laptop_scenario(start(), 120)
            .expect("scenario")
            .build()
            .expect("trace");
        let built: BTreeSet<(String, String)> = trace
            .header
            .series
            .iter()
            .map(|s| {
                metrics::check(&s.desc).expect("catalogued");
                (
                    s.desc.key.metric.as_str().to_owned(),
                    s.desc.key.source.as_str().to_owned(),
                )
            })
            .collect();
        let listed: BTreeSet<(String, String)> = LAPTOP_METRICS
            .iter()
            .map(|(m, s)| ((*m).to_owned(), (*s).to_owned()))
            .collect();
        assert_eq!(built, listed);
        for frame in &trace.frames {
            for (id, sample) in &frame.samples {
                let desc = &trace
                    .header
                    .series
                    .iter()
                    .find(|s| s.id == *id)
                    .expect("series")
                    .desc;
                let v = sample.value.expect("a value");
                if let Some(r) = metrics::plausible_range(desc.key.metric.as_str()) {
                    assert!(
                        (r.min..=r.max).contains(&v),
                        "{}: {v}",
                        desc.key.metric.as_str()
                    );
                }
            }
        }
        let base = scenario(start(), 60, &gpu())
            .expect("scenario")
            .build()
            .expect("trace");
        let series = base.header.series.len();
        let laptop = laptop_overlay(base).expect("overlay");
        assert_eq!(laptop.header.series.len(), series + LAPTOP_METRICS.len());
        assert!(laptop.frames.windows(2).all(|w| w[0].tick <= w[1].tick));
    }

    #[test]
    fn every_fixture_series_is_a_catalogue_row_and_every_listed_metric_is_built() {
        let trace = scenario(start(), 60, &gpu())
            .expect("scenario")
            .build()
            .expect("trace");
        let built: BTreeSet<(String, String)> = trace
            .header
            .series
            .iter()
            .map(|s| {
                metrics::check(&s.desc).expect("catalogued");
                (
                    s.desc.key.metric.as_str().to_owned(),
                    s.desc.key.source.as_str().to_owned(),
                )
            })
            .collect();
        let listed: BTreeSet<(String, String)> = METRICS
            .iter()
            .map(|(m, s)| ((*m).to_owned(), (*s).to_owned()))
            .collect();
        assert_eq!(built, listed);
    }

    #[test]
    fn the_fixture_covers_every_catalogue_row_of_the_sources_added_after_m5() {
        let sources = [
            "rmsdk",
            "pawnio",
            "adlx",
            "adl",
            "kraken",
            "agent",
            "presentmon",
        ];
        for row in metrics::METRICS
            .iter()
            .filter(|m| sources.contains(&m.source))
            // A planned row has no provider yet; its track adds it here with the provider.
            .filter(|m| matches!(m.status, metrics::Status::Implemented(_)))
        {
            assert!(
                METRICS.contains(&(row.metric, row.source)),
                "{} from {} is missing",
                row.metric,
                row.source
            );
        }
    }

    const E2E: &[u8] =
        include_bytes!("../../../../tests/fixtures/traces/e2e-native-20261004.ptrace");

    #[test]
    fn the_overlay_adds_every_fixture_series_over_the_recorded_span() {
        let base = Trace::read(E2E).expect("the committed trace reads");
        let merged = with_foreground(
            overlay(base.clone()).expect("overlay"),
            Timestamp::from_micros(0),
        );
        assert_eq!(
            merged.header.series[..base.header.series.len()],
            base.header.series[..]
        );
        let added = &merged.header.series[base.header.series.len()..];
        let metrics: BTreeSet<(&str, &str)> = added
            .iter()
            .map(|s| (s.desc.key.metric.as_str(), s.desc.key.source.as_str()))
            .collect();
        assert_eq!(metrics.len(), METRICS.len());
        // ADLX values join the recorded discrete GPU.
        let gpu = added
            .iter()
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .expect("adlx series");
        assert!(
            base.header
                .series
                .iter()
                .any(|s| s.desc.key.entity == gpu.desc.key.entity)
        );
        // Inside the recorded span, in (tick, group) order, and a valid trace.
        let (first, last) = (
            base.frames[0].tick,
            base.frames.last().expect("frames").tick,
        );
        assert!(
            merged
                .frames
                .iter()
                .all(|f| f.tick >= first && f.tick <= last)
        );
        assert!(
            merged
                .frames
                .windows(2)
                .all(|w| (w[0].tick, w[0].group) < (w[1].tick, w[1].group))
        );
        assert_eq!(merged.processes.len(), base.processes.len());
        assert!(merged.processes.iter().all(|p| p.data.foreground.is_some()));
        merged.to_bytes().expect("the merged trace encodes");
    }

    /// The frame rates of `trace`, in time order.
    fn frame_rates(trace: &Trace) -> Vec<f64> {
        let fps: BTreeSet<SeriesId> = trace
            .header
            .series
            .iter()
            .filter(|s| s.desc.key.metric.as_str() == "frame.fps")
            .map(|s| s.id)
            .collect();
        trace
            .frames
            .iter()
            .flat_map(|f| &f.samples)
            .filter(|(id, _)| fps.contains(id))
            .filter_map(|(_, s)| s.value)
            .collect()
    }

    /// Item 296 (BC-139): with a lead, the overlay holds the running game from the first second of the base: the
    /// series of [`overlay`], no frame outside the base's span, and no frame rate of the loading seconds. The plain
    /// overlay starts with them (0 fps), which the gallery's 1-hour Frame rate chart showed at its left edge.
    #[test]
    fn the_running_overlay_starts_with_the_game_loaded() {
        let base = Trace::read(E2E).expect("the committed trace reads");
        let plain = overlay(base.clone()).expect("overlay");
        let running = overlay_running(base.clone(), 60).expect("running overlay");
        assert_eq!(running.header.series, plain.header.series);
        let (first, last) = (
            base.frames[0].tick,
            base.frames.last().expect("frames").tick,
        );
        assert!(
            running
                .frames
                .iter()
                .all(|f| f.tick >= first && f.tick <= last)
        );
        let lowest = |t: &Trace| frame_rates(t).into_iter().fold(f64::INFINITY, f64::min);
        assert!(lowest(&plain) < 1.0, "the plain overlay starts loading");
        let rates = frame_rates(&running);
        assert_eq!(rates.len(), frame_rates(&plain).len());
        assert!(lowest(&running) > 55.0, "lowest {}", lowest(&running));
        running.to_bytes().expect("the running overlay encodes");
        assert!(overlay_running(base, 5).is_err(), "off the 10 s grid");
    }

    /// UIF-63 (BC-139): the jitter on the 0 fps of the loading seconds gave -0.1 fps; a frame rate is never
    /// negative.
    #[test]
    fn the_frame_rate_is_never_negative() {
        let trace = scenario(start(), 60, &gpu())
            .expect("scenario")
            .build()
            .expect("trace");
        let fps: BTreeSet<SeriesId> = trace
            .header
            .series
            .iter()
            .filter(|s| s.desc.key.metric.as_str() == "frame.fps")
            .map(|s| s.id)
            .collect();
        assert_eq!(fps.len(), 1);
        let values: Vec<f64> = trace
            .frames
            .iter()
            .flat_map(|f| &f.samples)
            .filter(|(id, _)| fps.contains(id))
            .filter_map(|(_, s)| s.value)
            .collect();
        assert!(values.len() >= 60, "{} frame-rate samples", values.len());
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        assert!(low >= 0.0, "lowest frame rate {low}");
    }

    #[test]
    fn the_same_scenario_gives_the_same_trace() {
        let a = scenario(start(), 30, &gpu())
            .expect("a")
            .build()
            .expect("a");
        let b = scenario(start(), 30, &gpu())
            .expect("b")
            .build()
            .expect("b");
        assert_eq!(a.to_bytes().expect("a"), b.to_bytes().expect("b"));
    }
}
