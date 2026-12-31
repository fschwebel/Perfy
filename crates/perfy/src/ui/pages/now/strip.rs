//! The summary strip at the top of Now (UIR-12, ui-review-2026-10-06.md §4.1): seven tiles of equal width (two rows
//! of four and three below 1 400 points of content width, [`TWO_ROWS_BELOW`]), CPU, GPU, Memory, Frames, Storage,
//! Network and Power (estimated, after
//! Network: `power_tile`), each with its main value, secondary values, a 5-minute sparkline on a fixed scale
//! (UIR-25) and, where a limit applies, a bar. A click on a tile scrolls to its card; the Power tile has none and
//! opens Settings (no power supply set) or Measurements.
//! CPU load is Load (`cpu.busy`, UIR-D3) and clocks are in GHz (the plan text of UIR-12).

use super::cards::{absence_reason, delivers, frame_state_text};
use crate::ui::cpu_view::{CpuEntity, GroupKind, parse_entity};
use crate::ui::format::{FormatProfile, UNIT_SPACE, with_unit};
use crate::ui::kept::Kept;
use crate::ui::model::{ClockKey, Domain, Model, Revisions, RingStats, SeriesInfo};
use crate::ui::prefs::PowerSetting;
use crate::ui::widgets::Thresholds;
use crate::ui::widgets::tile::{self, Secondary, Tile, sparkline_range};
use eframe::egui;
use perfy_model::identity::{SeriesId, unescape_part};
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Content width below which the tiles take two rows (four, then three; DEC-177 (2): fewer, larger tiles, so that
/// the number at the title size and the lines keep their room).
pub const TWO_ROWS_BELOW: f32 = 1400.0;

/// Tiles in a row of the strip below [`TWO_ROWS_BELOW`]; the last row has fewer, in columns of the same width.
const TILES_PER_NARROW_ROW: usize = 4;

/// Least height of a tile's content; a row is as high as its tallest tile (TILE-2).
const TILE_HEIGHT: f32 = 128.0;

/// The memory key of the card a tile click asks Now to scroll to.
pub(super) fn scroll_target() -> egui::Id {
    egui::Id::unique("perfy-now-scroll-to")
}

/// Whether a tile click asked Now to scroll to a card that it has not scrolled to yet.
pub(super) fn scroll_pending(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Domain>(scroll_target()).is_some())
}

#[cfg(test)]
thread_local! {
    /// The builds of the six tiles ([`tiles`]) on this thread, those of the debug builds' comparison of a kept strip
    /// with a fresh one left out ([`tile_builds`]).
    static BUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The builds of the six tiles ([`tiles`]) that `run` makes on this thread, as a release build makes them: the fresh
/// strip that debug builds compute at each use of a kept one to compare them is left out (`ui::kept::comparing`).
/// Test seam (item 515): Components builds no tile on a pass without new data.
#[cfg(test)]
pub(crate) fn tile_builds(run: impl FnOnce()) -> u64 {
    let before = BUILDS.with(std::cell::Cell::get);
    run();
    BUILDS.with(std::cell::Cell::get).saturating_sub(before)
}

/// The six tiles and the card each one leads to.
pub fn tiles(model: &Model, profile: &FormatProfile) -> Vec<(Domain, Tile)> {
    #[cfg(test)]
    if !crate::ui::kept::comparing() {
        BUILDS.with(|n| n.set(n.get().saturating_add(1)));
    }
    let mut all = vec![
        (Domain::Cpu, cpu(model, profile)),
        (Domain::Gpu, gpu(model, profile)),
        (Domain::Memory, memory(model, profile)),
        // DEC-251: the tiles without a known maximum get their top (`tops`).
        (
            Domain::Frames,
            super::tops::frames(frames(model, profile), model, profile),
        ),
        (
            Domain::Disk,
            super::tops::storage(storage(model, profile), model, profile),
        ),
        (
            Domain::Network,
            super::tops::network(network(model, profile), model, profile),
        ),
    ];
    // While disconnected the values read as a dash (DEC-119) and the sparklines, dated history, are drawn weak.
    for (_, t) in &mut all {
        t.stale = !model.is_connected();
    }
    all
}

/// The strip's seven tiles: the six of [`tiles`] and the Power (estimated) tile (`power_tile::tile`).
#[derive(Debug, Clone)]
pub struct Strip {
    pub tiles: Vec<(Domain, Tile)>,
    pub power: Tile,
}

impl PartialEq for Strip {
    /// Every tile equal, each number compared by its bits, so that a strip that holds a NaN equals itself (the
    /// debug builds' comparison of a kept value with a fresh one, BC-2976).
    fn eq(&self, other: &Strip) -> bool {
        self.tiles.len() == other.tiles.len()
            && self
                .tiles
                .iter()
                .zip(&other.tiles)
                .all(|((d, a), (e, b))| d == e && same_tile(a, b))
            && same_tile(&self.power, &other.power)
    }
}

/// Whether `a` and `b` are the same tile, their numbers compared by their bits.
fn same_tile(a: &Tile, b: &Tile) -> bool {
    // Every field named, so that a field added to `Tile` is compared too.
    let Tile {
        title,
        value,
        value_weak,
        secondary,
        sparkline,
        window,
        range,
        scale_range,
        thresholds,
        trend,
        bar,
        stale,
        hover,
        open,
        corner,
        scale_note,
        scale_what,
    } = a;
    let pair = |r: Option<(f64, f64)>| r.map(|(lo, hi)| (lo.to_bits(), hi.to_bits()));
    *title == b.title
        && *value == b.value
        && *value_weak == b.value_weak
        && *secondary == b.secondary
        && sparkline.len() == b.sparkline.len()
        && sparkline
            .iter()
            .zip(&b.sparkline)
            .all(|((t, v), (u, w))| t == u && v.to_bits() == w.to_bits())
        && *window == b.window
        && pair(*range) == pair(b.range)
        && *scale_range == b.scale_range
        && pair(thresholds.map(|t| (t.warn, t.error)))
            == pair(b.thresholds.map(|t| (t.warn, t.error)))
        && *trend == b.trend
        && bar.map(f32::to_bits) == b.bar.map(f32::to_bits)
        && *stale == b.stale
        && *hover == b.hover
        && *open == b.open
        && *corner == b.corner
        && *scale_note == b.scale_note
        && *scale_what == b.scale_what
}

/// Everything the strip's tiles are built from (item 509): the model's revisions and the plain values the tiles
/// read beside them (the latest and first ticks, the connection's state, the followed drive), what the clock decides
/// ([`ClockKey`]: staleness, the connection's first seconds and the whole seconds of an age), the number format, and
/// the power settings with the revision of today's energy answer.
#[derive(Debug, PartialEq)]
struct StripKey {
    revisions: Revisions,
    latest: Option<Timestamp>,
    first: Option<Timestamp>,
    connected: bool,
    shown: bool,
    followed: Option<SeriesId>,
    clock: ClockKey,
    profile: FormatProfile,
    setting: PowerSetting,
    today: u64,
}

/// The strip kept from one pass to the next (item 509, P-F06 of the 0.2.4 audit): built again when something it is
/// built from changes ([`StripKey`]): once per second of data while values arrive and at each whole second of a
/// written age, not at each pass that the pointer, a tooltip or a second repaint drives (60 to 240 a second while the
/// pointer moves). Now draws it, and Components reads its key values from its tiles (item 515), each page with its
/// own model (Now's held one while paused); one page is drawn per pass. Debug builds compare the kept strip with a
/// fresh one at each use (`ui::kept`).
#[derive(Debug, Default)]
pub struct KeptStrip {
    strip: Kept<StripKey, Arc<Strip>>,
    /// The estimates of the power tile's ring, computed again only where their inputs changed.
    estimates: crate::ui::power::KeptEstimates,
}

#[cfg(test)]
impl KeptStrip {
    /// The strip kept now, whatever its key; `None` before the first [`KeptStrip::get`].
    pub(crate) fn kept(&self) -> Option<Arc<Strip>> {
        self.strip.kept()
    }
}

impl KeptStrip {
    /// The strip of `model` with `profile`, the power `setting` and `today`'s energy answer: the kept one while
    /// nothing it is built from changed.
    pub fn get(
        &self,
        model: &Model,
        profile: &FormatProfile,
        setting: &PowerSetting,
        today: &crate::ui::power::Asked,
    ) -> Arc<Strip> {
        let key = StripKey {
            revisions: model.revisions(),
            latest: model.latest_tick,
            first: model.first_tick(),
            connected: model.is_connected(),
            shown: model.live_values_shown(),
            followed: model.followed_disk_choice(),
            clock: model.clock_key(),
            profile: profile.clone(),
            setting: setting.clone(),
            today: today.answer_revision(),
        };
        self.strip.get(key, || {
            Arc::new(Strip {
                tiles: tiles(model, profile),
                power: super::power_tile::tile_with(
                    model,
                    profile,
                    setting,
                    today,
                    Some(&self.estimates),
                ),
            })
        })
    }
}

/// Draws the strip: the six tiles of [`tiles`], then the power tile (the Power (estimated) tile, which has no card
/// on Now). Returns whether the power tile was clicked.
pub(super) fn show(ui: &mut egui::Ui, strip: &Strip) -> bool {
    let all: Vec<(Option<Domain>, &Tile)> = strip
        .tiles
        .iter()
        .map(|(d, t)| (Some(*d), t))
        .chain(std::iter::once((None, &strip.power)))
        .collect();
    let per_row = if ui.available_width() < TWO_ROWS_BELOW {
        TILES_PER_NARROW_ROW
    } else {
        all.len()
    };
    let mut power_clicked = false;
    for chunk in all.chunks(per_row) {
        let tiles: Vec<&Tile> = chunk.iter().map(|(_, t)| *t).collect();
        // TILE-2: every tile of a row has the height of the tallest of it.
        let responses = tile::row(ui, &tiles, per_row, TILE_HEIGHT);
        for ((domain, _), response) in chunk.iter().zip(responses) {
            if response.clicked() {
                match domain {
                    Some(domain) => {
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(scroll_target(), *domain));
                    }
                    None => power_clicked = true,
                }
            }
        }
        ui.add_space(6.0);
    }
    power_clicked
}

/// `37.2 / 61.6 GiB`: `used` against `total`, the unit said once when both carry the same one (TILE-2: the
/// headline of the Memory tile must fit the tile without a cut).
pub fn used_of_total(used: &str, total: &str) -> String {
    let unit = |text: &str| {
        text.rsplit_once(UNIT_SPACE)
            .map(|(n, u)| (n.to_owned(), u.to_owned()))
    };
    match (unit(used), unit(total)) {
        (Some((number, a)), Some((_, b))) if a == b => format!("{number} / {total}"),
        _ => format!("{used} / {total}"),
    }
}

const DASH: &str = "\u{2013}";

/// The value of `info` as a tile shows it: the latest usable value, "implausible reading" for a value flagged
/// IMPLAUSIBLE (item 433: a dash with no reason before; the value as read is in the tile's hover text,
/// [`implausible_line`]), a dash otherwise.
fn value_text(model: &Model, profile: &FormatProfile, info: Option<&SeriesInfo>) -> String {
    if let Some(text) = info.and_then(|s| super::cards::implausible_text(model, s)) {
        return text;
    }
    info.and_then(|s| {
        model
            .last_value(s.id)
            .map(|v| profile.quantity(s.desc.unit, s.metric(), v))
    })
    .unwrap_or_else(|| DASH.to_owned())
}

/// The hover line that gives the value as read of a tile's headline series when it is flagged IMPLAUSIBLE
/// ([`super::cards::implausible_hover`]); `None` otherwise.
fn implausible_line(
    model: &Model,
    profile: &FormatProfile,
    info: Option<&SeriesInfo>,
) -> Option<String> {
    super::cards::implausible_hover(model, profile, info?)
}

/// `text`, a value computed from the series `ids`, as a tile shows it (UIR-07, [`super::cards::aged`]): with the age
/// of a stale input ("68.9 %, 21 s old"), and whether it is drawn weak (stale or estimated).
fn aged((model, profile): Context, ids: &[SeriesId], text: String) -> (String, bool) {
    super::cards::aged(model, profile, ids, text)
}

fn ring(model: &Model, id: SeriesId) -> Vec<(i64, f64)> {
    model
        .live
        .get(&id)
        .map(|l| l.ring.iter().copied().collect())
        .unwrap_or_default()
}

/// The sum of several rings, tick by tick (series of one group share their ticks).
fn summed_ring(model: &Model, ids: &[SeriesId]) -> Vec<(i64, f64)> {
    let mut sum: BTreeMap<i64, f64> = BTreeMap::new();
    for id in ids {
        for (t, v) in ring(model, *id) {
            *sum.entry(t).or_default() += v;
        }
    }
    sum.into_iter().collect()
}

/// The model and profile a tile's sparkline is built with.
pub(super) type Context<'a> = (&'a Model, &'a FormatProfile);

/// `t` with its chart of `points` (values of `metric` in `unit`; UIR-25): the last [`tile::CHART_SPAN_US`] (5 minutes)
/// up to the latest tick, the only samples it keeps and the only ones its stepped range ([`sparkline_range`]) is
/// computed on (TILE-SCALE, TILE-SPAN), its description, the threshold colours at 80 % and 95 % of `limit`, and the
/// statistics in words, over all of `points` (the 15-minute ring, as the cards' columns).
pub(super) fn with_sparkline(
    mut t: Tile,
    (model, profile): Context,
    unit: Unit,
    metric: &str,
    mut points: Vec<(i64, f64)>,
    limit: Option<f64>,
) -> Tile {
    // LD-03: the span the window holds ("Since 08:05:12" while it holds less than 15 minutes).
    let span = super::cards::ring_span_start(model, profile);
    t.trend = trend_text(&span, profile, unit, metric, &points);
    t.window = model.latest_tick.map(|end| {
        (
            end.micros().saturating_sub(tile::CHART_SPAN_US),
            end.micros(),
        )
    });
    if let Some((from, _)) = t.window {
        points.retain(|(at, _)| *at >= from);
    }
    let values: Vec<f64> = points.iter().map(|(_, v)| *v).collect();
    t.range = sparkline_range(unit, metric, &values, limit);
    t.scale_range = t
        .range
        .map(|(lo, hi)| profile.range_compact(unit, metric, lo, hi));
    t.thresholds = limit
        .filter(|l| l.is_finite() && *l > 0.0)
        .map(Thresholds::of_limit);
    t.sparkline = points;
    t
}

/// "15 min: min 2.6 %, max 65.3 %, mean 20.1 %, last at 13:59:59": the statistics of a tile's sparkline over its
/// valid samples (UIR-25) over `span` (`cards::ring_span_start`: "Since 08:05:12" in a window that holds less than 15
/// minutes, LD-03); `None` without one.
pub fn trend_text(
    span: &str,
    profile: &FormatProfile,
    unit: Unit,
    metric: &str,
    points: &[(i64, f64)],
) -> Option<String> {
    let stats = RingStats::of(points.iter().map(|(_, v)| *v))?;
    let last = points.iter().rev().find(|(_, v)| v.is_finite())?.0;
    let q = |v: f64| profile.quantity(unit, metric, v);
    Some(format!(
        "{span}: min {}, max {}, mean {}, last at {}",
        q(stats.min),
        q(stats.max),
        q(stats.mean),
        profile.time(Timestamp::from_micros(last))
    ))
}

/// The series of `metric` on CPU entities of the given level, in catalogue order.
fn cpu_level<'a>(
    model: &'a Model,
    metric: &'a str,
    level: fn(&CpuEntity) -> bool,
) -> impl Iterator<Item = (CpuEntity, &'a SeriesInfo)> + 'a {
    model.series_of(metric).filter_map(move |s| {
        parse_entity(s.desc.key.entity.as_str())
            .filter(level)
            .map(|e| (e, s))
    })
}

/// `5.55 GHz`: a clock as every view but the per-core table writes it (UIR-D6).
pub fn ghz(profile: &FormatProfile, hertz: f64) -> String {
    profile.quantity(Unit::Hertz, "cpu.freq.effective", hertz)
}

fn cpu(model: &Model, profile: &FormatProfile) -> Tile {
    let package = cpu_level(model, "cpu.busy", |e| {
        matches!(e, CpuEntity::Package { .. })
    })
    .min_by_key(|(e, _)| match e {
        CpuEntity::Package { package } => *package,
        _ => 0,
    })
    .map(|(_, s)| s);
    // DEC-190: on several processors the headline is the whole machine's load.
    let series = super::cpu_card::CpuSeries::of(model);
    let machine = series.several().then(|| series.machine_load());
    let mut secondary = Vec::new();
    let mut ccds: Vec<((u16, u16), String)> = Vec::new();
    // The series the group loads are read from (UIR-07: their age on the line).
    let mut ccd_ids: Vec<SeriesId> = Vec::new();
    for (e, s) in cpu_level(model, "cpu.busy", |e| matches!(e, CpuEntity::Ccd { .. })) {
        if let (CpuEntity::Ccd { package, ccd }, Some(v)) = (e, model.last_value(s.id)) {
            ccds.push(((package, ccd), profile.quantity(s.desc.unit, s.metric(), v)));
            ccd_ids.push(s.id);
        }
    }
    ccds.sort_by_key(|(c, _)| *c);
    let topology = &series.topology;
    // One group of all cores (on each processor) is no level to list: the tile's headline is its load, and on
    // several processors the processors' loads follow it.
    let mut per_package: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
    for ((p, c), _) in &ccds {
        per_package.entry(*p).or_default().push(*c);
    }
    let all_cores = per_package.iter().all(
        |(p, groups)| matches!(groups.as_slice(), [c] if topology.kind(*p, *c) == GroupKind::Cores),
    );
    if let Some(m) = machine.as_ref().filter(|_| all_cores || ccds.is_empty()) {
        let text: Vec<String> = m
            .packages
            .iter()
            .map(|p| {
                let load = p.load.map_or_else(
                    || DASH.to_owned(),
                    |v| profile.quantity(Unit::Ratio, "cpu.busy", v),
                );
                format!("{} {load}", crate::ui::cpu_view::processor_label(p.package))
                    .replace(' ', "\u{a0}")
            })
            .collect();
        let shown = aged((model, profile), &m.ids, text.join(", "));
        secondary.push(Secondary::aged("Processor load", shown).lines(2));
    } else if !ccds.is_empty() && !all_cores {
        let text: Vec<String> = ccds
            .iter()
            // No break inside a group's own text ("CCD 0 (V-Cache) 35.0 %"): a wrapped line breaks after the comma.
            .map(|((p, c), v)| format!("{} {v}", topology.label(*p, *c)).replace(' ', "\u{a0}"))
            .collect();
        // "CCD load" where the groups are CCDs, else "Group load" (P-cores, E-cores 1, ...).
        let has_ccd = ccds
            .iter()
            .any(|((p, c), _)| topology.kind(*p, *c) == GroupKind::Ccd);
        let name = if has_ccd { "CCD load" } else { "Group load" };
        // LC-09: two rows reserved, the load of each group does not fit one row in a tile.
        let shown = aged((model, profile), &ccd_ids, text.join(", "));
        secondary.push(Secondary::aged(name, shown).lines(2));
    }
    let clocks: Vec<(SeriesId, f64)> = cpu_level(model, "cpu.freq.effective", |_| true)
        .filter_map(|(_, s)| model.last_value(s.id).map(|v| (s.id, v)))
        .collect();
    if let Some((own, hz)) = super::cards::max_reading(model, &clocks) {
        // As on the CPU card: a stale input makes the maximum not current, an estimated one only when the maximum
        // is its reading (item 346).
        let ids: Vec<SeriesId> = clocks.iter().map(|(id, _)| *id).collect();
        let text = format!("{} max", ghz(profile, hz));
        let shown = super::cards::aged_max(model, profile, &ids, own, text);
        secondary.push(Secondary::aged("Max effective clock", shown));
    }
    // BC-330: the source the CPU card shows (the preferred fresh one), not the first in catalogue order.
    let tctls: Vec<&SeriesInfo> = model.series_of("cpu.tctl").collect();
    let preferred = crate::ui::sources::resolve(model, &tctls)
        .first()
        .map(|r| r.shown);
    if let Some((s, v)) = preferred
        .into_iter()
        .chain(tctls.iter().copied())
        .find_map(|s| model.last_value(s.id).map(|v| (s, v)))
    {
        let text = format!("Tctl {}", profile.quantity(s.desc.unit, s.metric(), v));
        secondary.push(Secondary::aged(
            "Tctl",
            aged((model, profile), &[s.id], text),
        ));
    }
    let ((value, value_weak), points) = match &machine {
        Some(m) => (
            aged(
                (model, profile),
                &m.ids,
                m.load.map_or_else(
                    || DASH.to_owned(),
                    |v| profile.quantity(Unit::Ratio, "cpu.busy", v),
                ),
            ),
            machine_ring(model, m),
        ),
        None => (
            aged(
                (model, profile),
                &package.map(|s| vec![s.id]).unwrap_or_default(),
                value_text(model, profile, package),
            ),
            package.map(|s| ring(model, s.id)).unwrap_or_default(),
        ),
    };
    let t = Tile {
        title: "CPU".to_owned(),
        value,
        value_weak,
        secondary,
        hover: implausible_line(model, profile, package),
        ..Tile::default()
    };
    with_sparkline(t, (model, profile), Unit::Ratio, "cpu.busy", points, None)
}

/// The whole machine's load over the 15-minute ring (DEC-190): per tick, the mean of each processor's series,
/// weighted by its logical processors as the headline is (equal weights when one has none).
fn machine_ring(model: &Model, m: &super::cpu_card::MachineLoad) -> Vec<(i64, f64)> {
    let equal = m.packages.iter().any(|p| p.lps == 0);
    let mut by_tick: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    for p in &m.packages {
        let mut own: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
        for id in &p.ids {
            for (t, v) in ring(model, *id).into_iter().filter(|(_, v)| v.is_finite()) {
                let e = own.entry(t).or_default();
                *e = (e.0 + v, e.1 + 1.0);
            }
        }
        let weight = if equal { 1.0 } else { p.lps as f64 };
        for (t, (sum, n)) in own {
            let e = by_tick.entry(t).or_default();
            *e = (e.0 + weight * sum / n, e.1 + weight);
        }
    }
    by_tick
        .into_iter()
        .filter(|(_, (_, w))| *w > 0.0)
        .map(|(t, (sum, w))| (t, sum / w))
        .collect()
}

/// `1002:7550` from a GPU entity key (`gpu/PCI\VEN_1002&DEV_7550&...`), the form of the inventory's
/// `gpu.N.device`.
pub fn pci_id(entity: &str) -> Option<String> {
    let id = unescape_part(entity.strip_prefix("gpu/")?)?.to_ascii_uppercase();
    let field = |name: &str| {
        id.split(['\\', '&'])
            .find_map(|f| f.strip_prefix(name))
            .map(|v| v.chars().take(4).collect::<String>())
    };
    Some(format!("{}:{}", field("VEN_")?, field("DEV_")?))
}

/// The inventory field `gpu.N.<field>` of the GPU with PCI id `pci` (joined on `gpu.N.device`); `None` without an
/// inventory, a GPU of that id or the field.
pub fn gpu_item<'a>(model: &'a Model, pci: &str, field: &str) -> Option<&'a str> {
    let snapshot = model.inventory.as_ref()?.as_ref()?;
    let index = snapshot.items.iter().find_map(|i| {
        let rest = i.key.as_str().strip_prefix("gpu.")?;
        let (n, name) = rest.split_once('.')?;
        (name == "device" && i.value.eq_ignore_ascii_case(pci)).then_some(n)
    })?;
    let key = format!("gpu.{index}.{field}");
    snapshot
        .items
        .iter()
        .find(|i| i.key.as_str() == key)
        .map(|i| i.value.as_str())
}

/// The dedicated VRAM of the GPU with PCI id `pci`, from the inventory (`gpu.N.device`, `gpu.N.dedicated_bytes`).
pub fn dedicated_vram(model: &Model, pci: &str) -> Option<f64> {
    gpu_item(model, pci, "dedicated_bytes")?
        .parse::<u64>()
        .ok()
        .map(|b| b as f64)
}

/// The inventory field `disk.N.<field>` of the drive whose model is `model_text` (joined on `disk.N.model`, the
/// model part of the disk's entity key). The two are compared word by word
/// (`perfy_analyze::mapper::same_disk_model`): the key collapses the whitespace runs that `disk.N.model` keeps
/// (BC-2952).
pub fn disk_item<'a>(model: &'a Model, model_text: &str, field: &str) -> Option<&'a str> {
    let snapshot = model.inventory.as_ref()?.as_ref()?;
    let index = snapshot.items.iter().find_map(|i| {
        let rest = i.key.as_str().strip_prefix("disk.")?;
        let (n, name) = rest.split_once('.')?;
        (name == "model" && perfy_analyze::mapper::same_disk_model(&i.value, model_text))
            .then_some(n)
    })?;
    let key = format!("disk.{index}.{field}");
    snapshot
        .items
        .iter()
        .find(|i| i.key.as_str() == key)
        .map(|i| i.value.as_str())
}

/// The entity keys of the GPUs in the catalogue, in catalogue order.
fn gpu_entities(model: &Model) -> Vec<&str> {
    let mut keys: Vec<&str> = Vec::new();
    for s in model.series.values().filter(|s| s.domain == Domain::Gpu) {
        let key = s.desc.key.entity.as_str();
        if key.starts_with("gpu/") && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// What ranks a GPU for the GPU tile, in order of weight.
#[derive(Debug, Clone, Copy)]
struct GpuRank {
    /// The inventory's `gpu.N.kind` is "discrete".
    discrete: bool,
    /// The inventory's dedicated VRAM, bytes (0 without).
    vram: f64,
    /// It has ADLX series.
    vendor: bool,
    /// The mean load over the 15-minute ring (0-1).
    load: f64,
}

/// The GPU the GPU tile shows (BC-330): the discrete GPU of the inventory (`gpu.N.kind`), then the one with the
/// most dedicated VRAM (inventory), then one with vendor sensors (ADLX), then the busiest over the 15-minute ring
/// (mean load), then the first in catalogue order. ADLX also reports the integrated GPU, whose series may come
/// first in the catalogue.
pub fn primary_gpu(model: &Model) -> Option<String> {
    let rank = |entity: &str| {
        let pci = pci_id(entity);
        let discrete = pci
            .as_deref()
            .and_then(|p| gpu_item(model, p, "kind"))
            .is_some_and(|k| k == "discrete");
        let vram = pci
            .as_deref()
            .and_then(|p| dedicated_vram(model, p))
            .unwrap_or(0.0);
        let on = |s: &&SeriesInfo| s.desc.key.entity.as_str() == entity;
        let vendor = model
            .series
            .values()
            .filter(on)
            .any(|s| matches!(s.desc.key.source.as_str(), "adlx" | "nvml"));
        let load = model
            .series_of("gpu.util")
            .chain(model.series_of("gpu.util.3d"))
            .filter(on)
            .filter_map(|s| model.ring_stats(s.id).map(|r| r.mean))
            .fold(0.0, f64::max);
        GpuRank {
            discrete,
            vram,
            vendor,
            load,
        }
    };
    let mut best: Option<(&str, GpuRank)> = None;
    for entity in gpu_entities(model) {
        let r = rank(entity);
        let better = best.is_none_or(|(_, b)| {
            r.discrete
                .cmp(&b.discrete)
                .then(r.vram.total_cmp(&b.vram))
                .then(r.vendor.cmp(&b.vendor))
                .then(r.load.total_cmp(&b.load))
                .is_gt()
        });
        if better {
            best = Some((entity, r));
        }
    }
    best.map(|(e, _)| e.to_owned())
}

/// The name of the GPU `entity` on its tile: the inventory's `gpu.N.name`, else "GPU VEN:DEV".
fn gpu_name(model: &Model, entity: &str) -> String {
    let pci = pci_id(entity);
    pci.as_deref()
        .and_then(|p| gpu_item(model, p, "name"))
        .map(str::to_owned)
        .or_else(|| pci.map(|p| format!("GPU {p}")))
        .unwrap_or_else(|| "GPU".to_owned())
}

fn gpu(model: &Model, profile: &FormatProfile) -> Tile {
    // Of one metric on the GPU, the ADLX series first.
    let on = |entity: &str, metric: &'static str| {
        model
            .series_of(metric)
            .filter(|s| s.desc.key.entity.as_str() == entity)
            .find(|s| s.desc.key.source.as_str() == "adlx")
            .or_else(|| {
                model
                    .series_of(metric)
                    .find(|s| s.desc.key.entity.as_str() == entity)
            })
    };
    let Some(entity) = primary_gpu(model) else {
        return Tile {
            title: "GPU".to_owned(),
            value: DASH.to_owned(),
            ..Tile::default()
        };
    };
    let load = on(&entity, "gpu.util").or_else(|| on(&entity, "gpu.util.3d"));
    let mut secondary = Vec::new();
    // With several GPUs, the tile names the one it shows (BC-330).
    if gpu_entities(model).len() > 1 {
        secondary.push(Secondary::sentence("Device", gpu_name(model, &entity)));
    }
    for (metric, name, prefix) in [
        ("gpu.temp.hotspot", "Hotspot", "Hotspot "),
        ("gpu.power.board", "Board power", ""),
    ] {
        if let Some(s) = on(&entity, metric).filter(|s| model.last_value(s.id).is_some()) {
            // UIR-07: the age of a stale value follows the value, before the maximum ("Hotspot 80.9 °C, 21 s old
            // (max 81.8 °C)"), so that Components' GPU row, which leaves the maximum out, keeps it.
            let (mut text, weak) = aged(
                (model, profile),
                &[s.id],
                format!("{prefix}{}", value_text(model, profile, Some(s))),
            );
            // UIR-22 (UIR-D12): the hotspot has no documented limit, so no bar; its 15-minute maximum instead.
            if metric == "gpu.temp.hotspot"
                && let Some(r) = model.ring_stats(s.id)
            {
                text.push_str(&format!(
                    " (max {})",
                    profile.quantity(s.desc.unit, metric, r.max)
                ));
            }
            // LC-09: the hotspot line, with its maximum, wraps to a second row in a narrow tile.
            secondary.push(Secondary::aged(name, (text, weak)));
        }
    }
    let used = on(&entity, "gpu.vram.used").and_then(|s| model.last_value(s.id).map(|v| (s, v)));
    let dedicated = pci_id(&entity).and_then(|p| dedicated_vram(model, &p));
    let mut bar = None;
    if let Some((s, v)) = used {
        let q = |x: f64| profile.quantity(s.desc.unit, s.metric(), x);
        let text = match dedicated {
            Some(d) if d > 0.0 => {
                bar = Some((v / d) as f32);
                format!("VRAM {}", used_of_total(&q(v), &q(d)))
            }
            _ => format!("VRAM {}", q(v)),
        };
        secondary.push(Secondary::aged(
            "VRAM",
            aged((model, profile), &[s.id], text),
        ));
    }
    let (value, value_weak) = aged(
        (model, profile),
        &load.map(|s| vec![s.id]).unwrap_or_default(),
        value_text(model, profile, load),
    );
    let t = Tile {
        title: "GPU".to_owned(),
        value,
        value_weak,
        secondary,
        bar,
        hover: implausible_line(model, profile, load),
        ..Tile::default()
    };
    let points = load.map(|s| ring(model, s.id)).unwrap_or_default();
    with_sparkline(t, (model, profile), Unit::Ratio, "gpu.util", points, None)
}

fn memory(model: &Model, profile: &FormatProfile) -> Tile {
    let last = |metric: &'static str| {
        model
            .series_of(metric)
            .find_map(|s| model.last_value(s.id).map(|v| (s, v)))
    };
    let used = last("mem.used");
    let installed = last("mem.total");
    let available = installed.is_none().then(|| last("mem.available")).flatten();
    let total = installed.map(|(_, v)| v).or_else(|| {
        let (_, u) = used?;
        available.map(|(_, a)| u + a)
    });
    let mut t = Tile {
        title: "Memory".to_owned(),
        value: DASH.to_owned(),
        ..Tile::default()
    };
    if let Some((s, u)) = used {
        let q = |x: f64| profile.quantity(s.desc.unit, s.metric(), x);
        let text = match total {
            Some(total) if total > 0.0 => {
                t.bar = Some((u / total) as f32);
                used_of_total(&q(u), &q(total))
            }
            _ => q(u),
        };
        let ids: Vec<SeriesId> = [used, installed, available]
            .into_iter()
            .flatten()
            .map(|(s, _)| s.id)
            .collect();
        (t.value, t.value_weak) = aged((model, profile), &ids, text);
    }
    if let (Some((cs, c)), Some((ls, l))) = (last("mem.commit"), last("mem.commit.limit"))
        && l > 0.0
    {
        let text = format!(
            "Commit {}",
            with_unit(&profile.number(c / l * 100.0, 0), "%")
        );
        t.secondary.push(Secondary::aged(
            "Commit",
            aged((model, profile), &[cs.id, ls.id], text),
        ));
    }
    // LUI-56: the installed capacity, from the inventory's modules, and what Windows cannot use of it.
    let modules = installed_modules(model);
    if !modules.is_empty() {
        let q = |x: f64| profile.quantity(Unit::Byte, "mem.total", x);
        let installed = installed_total(&modules);
        let mut line = format!("{} installed", q(installed as f64));
        let reserved = total.map(|t| installed as f64 - t).filter(|r| *r > 0.0);
        if let Some(r) = reserved {
            line.push_str(&format!(", {} reserved", q(r)));
        }
        t.secondary.push(Secondary::sentence("Installed", line));
        let first = modules.first().copied().unwrap_or(0);
        let layout = if modules.iter().all(|m| *m == first) {
            format!("{} \u{d7} {}", modules.len(), q(first as f64))
        } else {
            let sizes: Vec<String> = modules.iter().map(|m| q(*m as f64)).collect();
            sizes.join(" + ")
        };
        let mut hover = format!("Installed: {} ({layout}).", q(installed as f64));
        if let (Some(total), Some(r)) = (total, reserved) {
            hover.push_str(&format!(
                " Windows can use {}; the {} reserved are held by the firmware and the hardware, the integrated \
                 GPU's memory included.",
                q(total),
                q(r)
            ));
        }
        t.hover = Some(hover);
    }
    let points = used.map(|(s, _)| ring(model, s.id)).unwrap_or_default();
    with_sparkline(t, (model, profile), Unit::Byte, "mem.used", points, total)
}

/// The sizes in bytes of the memory modules the inventory lists (`memory.N.size`: "32 GiB", "512 MiB",
/// "524288 B"), in inventory order; a size that does not parse is left out.
pub fn installed_modules(model: &Model) -> Vec<u64> {
    let Some(Some(snapshot)) = model.inventory.as_ref() else {
        return Vec::new();
    };
    snapshot
        .items
        .iter()
        .filter(|i| {
            i.key
                .as_str()
                .strip_prefix("memory.")
                .and_then(|r| r.split_once('.'))
                .is_some_and(|(n, field)| field == "size" && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter_map(|i| size_bytes(&i.value))
        .collect()
}

/// The installed capacity of the inventory's module sizes; it saturates (item 447, BC-66: the sum of sizes read
/// from the inventory overflowed, a panic with the release build's overflow checks).
pub fn installed_total(modules: &[u64]) -> u64 {
    modules.iter().fold(0u64, |s, m| s.saturating_add(*m))
}

/// "32 GiB" as bytes; `None` for any other form.
fn size_bytes(text: &str) -> Option<u64> {
    let (n, unit) = text.split_once(' ')?;
    let n: u64 = n.parse().ok()?;
    let shift = match unit {
        "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        "TiB" => 40,
        _ => return None,
    };
    n.checked_mul(1u64 << shift)
}

/// The Frames tile's value while PresentMon delivers no frame.
pub const NO_CAPTURE: &str = "No capture";

/// Why no frame arrives (LUI-16): with PresentMon running, no game is in the foreground (a game in the background is
/// not captured); otherwise the source's state, as the Frame timing card words it.
fn no_capture_reason(model: &Model) -> String {
    if matches!(
        model.source_status("presentmon"),
        Some(perfy_model::status::SourceStatus::Ok)
    ) {
        return "No game in the foreground".to_owned();
    }
    let reason = absence_reason(model, "presentmon");
    let mut chars = reason.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn frames(model: &Model, profile: &FormatProfile) -> Tile {
    let fps = model.series_of("frame.fps").next();
    // DEC-119: while disconnected, whether a game is captured is not known; the sparkline stays.
    if !model.live_values_shown() {
        let t = Tile {
            title: "Frames".to_owned(),
            value: DASH.to_owned(),
            ..Tile::default()
        };
        let points = fps.map(|s| ring(model, s.id)).unwrap_or_default();
        return with_sparkline(
            t,
            (model, profile),
            Unit::PerSecond,
            "frame.fps",
            points,
            None,
        );
    }
    if !delivers(model, Domain::Frames, "presentmon") {
        let mut secondary = vec![Secondary::sentence("Reason", no_capture_reason(model))];
        // The end of the last capture in the 15-minute ring, if any: the card below still lists its values.
        let last = fps.and_then(|s| {
            ring(model, s.id)
                .into_iter()
                .rev()
                .find(|(_, v)| v.is_finite() && *v > 0.0)
        });
        if let Some((tick, _)) = last {
            secondary.push(Secondary::sentence(
                "Last capture",
                format!(
                    "Last capture ended {}",
                    profile.time(Timestamp::from_micros(tick))
                ),
            ));
        }
        // 286: the 15-minute frame rate stays drawn while nothing is captured: switching to Perfy (Alt+Tab) ends the
        // game's capture, and that is when its graph is looked at; the gap shows when the capture ended.
        let t = Tile {
            title: "Frames".to_owned(),
            value: NO_CAPTURE.to_owned(),
            secondary,
            ..Tile::default()
        };
        let points = fps.map(|s| ring(model, s.id)).unwrap_or_default();
        return with_sparkline(
            t,
            (model, profile),
            Unit::PerSecond,
            "frame.fps",
            points,
            None,
        );
    }
    let mut secondary = Vec::new();
    if let Some(s) = model.series_of("frame.time.p99").next()
        && model.last_value(s.id).is_some()
    {
        // BC-302, as on the card: a frame time is undefined while the game presents no frame (a dash, not an old
        // value).
        let shown = if super::cards::idle_reason(model, s).is_some() {
            (format!("p99 {DASH}"), false)
        } else {
            aged(
                (model, profile),
                &[s.id],
                format!("p99 {}", value_text(model, profile, Some(s))),
            )
        };
        secondary.push(Secondary::aged("p99 frame time", shown));
    }
    if let Some(state) = frame_state_text(model) {
        secondary.push(Secondary::new("State", state));
    }
    let (value, value_weak) = aged(
        (model, profile),
        &fps.map(|s| vec![s.id]).unwrap_or_default(),
        value_text(model, profile, fps),
    );
    let t = Tile {
        title: "Frames".to_owned(),
        value,
        value_weak,
        secondary,
        hover: implausible_line(model, profile, fps),
        ..Tile::default()
    };
    let points = fps.map(|s| ring(model, s.id)).unwrap_or_default();
    with_sparkline(
        t,
        (model, profile),
        Unit::PerSecond,
        "frame.fps",
        points,
        None,
    )
}

/// The sum of the latest values of `metric` over its entities, and the series summed: the current values only while
/// one device has one (UIR-07: a device that stopped reading, a drive or adapter removed, is left out; its card
/// says so), else the last values, which the tile shows with their age.
fn total(model: &Model, metric: &str) -> Option<(f64, Vec<SeriesId>)> {
    let with_value: Vec<&SeriesInfo> = model
        .series_of(metric)
        .filter(|s| model.last_value(s.id).is_some())
        .collect();
    let current: Vec<&SeriesInfo> = with_value
        .iter()
        .copied()
        .filter(|s| super::cards::stale_age(model, &[s.id]).is_none())
        .collect();
    let series = if current.is_empty() {
        with_value
    } else {
        current
    };
    if series.is_empty() {
        return None;
    }
    let sum = series.iter().filter_map(|s| model.last_value(s.id)).sum();
    Some((sum, series.iter().map(|s| s.id).collect()))
}

/// The drive the Storage tile follows (TILE-CHART, TILE-DRIVE): [`Model::followed_disk`], its active-time series and
/// its active time now.
pub fn followed_drive(model: &Model) -> Option<(&SeriesInfo, f64)> {
    let info = model.series.get(&model.followed_disk()?)?;
    model.last_value(info.id).map(|v| (info, v))
}

/// What the Storage tile shows for its drive (DEC-182).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageValue {
    /// Its active time: a hard disk serves one request at a time, so 100 % active is saturation. Also a drive of
    /// unknown class (no inventory yet, an unknown or garbage class code), as before the decision.
    ActiveTime,
    /// Its read plus write rate, with its latency: an NVMe or SATA SSD, active while one request is outstanding,
    /// reads 100 % active far below what it can do.
    Throughput,
}

impl StorageValue {
    /// The value for a drive of inventory class `class` (`disk.N.class`; `None` without one).
    pub fn of_class(class: Option<&str>) -> StorageValue {
        if class.is_some_and(crate::ui::device_names::is_solid_state) {
            StorageValue::Throughput
        } else {
            StorageValue::ActiveTime
        }
    }

    /// The words that name the value on the line under it ("Active time · <drive>").
    pub fn name(self) -> &'static str {
        match self {
            StorageValue::ActiveTime => "Active time",
            StorageValue::Throughput => "Read and write",
        }
    }
}

/// The metric whose format a drive's rate takes (MB/s).
pub(super) const DRIVE_RATE_METRIC: &str = "disk.read.bytes";

/// A drive's rate now (DEC-182): the sum of its read and write rates that are finite and not negative (absurd values
/// are left out); `None` without one, or when the sum is not finite.
pub fn drive_rate(rates: impl IntoIterator<Item = Option<f64>>) -> Option<f64> {
    let valid: Vec<f64> = rates
        .into_iter()
        .flatten()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .collect();
    let sum: f64 = valid.iter().sum();
    (!valid.is_empty() && sum.is_finite()).then_some(sum)
}

/// A drive's latency per transfer (DEC-182): the read and write latencies weighted by their operations per second,
/// as PDH's `Avg. Disk sec/Transfer`; each pair is (latency in s, operations per second). A direction without
/// operations, or with an absurd value (not finite, negative), is left out; `None` without any transfer.
pub fn transfer_latency(pairs: &[(Option<f64>, Option<f64>)]) -> Option<f64> {
    let (time, ops) = pairs
        .iter()
        .filter_map(|(latency, ops)| {
            let (l, o) = ((*latency)?, (*ops)?);
            (l.is_finite() && l >= 0.0 && o.is_finite() && o > 0.0).then_some((l * o, o))
        })
        .fold((0.0, 0.0), |(t, n), (lt, o)| (t + lt, n + o));
    (ops > 0.0)
        .then(|| time / ops)
        .filter(|v: &f64| v.is_finite())
}

/// The series of `metric` on the entity `entity`, with its latest value.
fn entity_value<'a>(
    model: &'a Model,
    metric: &'a str,
    entity: &perfy_model::identity::EntityKey,
) -> Option<(&'a SeriesInfo, f64)> {
    model
        .series_of(metric)
        .find(|s| s.desc.key.entity == *entity)
        .and_then(|s| model.last_value(s.id).map(|v| (s, v)))
}

fn storage(model: &Model, profile: &FormatProfile) -> Tile {
    let busiest = followed_drive(model);
    let mut t = Tile {
        title: "Storage".to_owned(),
        value: DASH.to_owned(),
        ..Tile::default()
    };
    // DEC-182: an SSD's rate, not its active time; `None` for a hard disk or a drive of unknown class.
    let mut rate_ids = None;
    // LUI-17: the value is the followed drive's active time (an SSD's rate, DEC-182), named with its drive; the rates
    // of the last line are those of all drives.
    if let Some((s, v)) = busiest {
        let entity = &s.desc.key.entity;
        let shown = StorageValue::of_class(model.disk_class(entity.as_str()).as_deref());
        let heading =
            super::cards::entity_heading(model, Domain::Disk, &s.entity_label, entity.as_str());
        let drive = match heading.tag {
            Some(tag) => format!("{} ({tag})", heading.title),
            None => heading.title,
        };
        match shown {
            StorageValue::ActiveTime => {
                (t.value, t.value_weak) = aged(
                    (model, profile),
                    &[s.id],
                    profile.quantity(s.desc.unit, s.metric(), v),
                );
            }
            StorageValue::Throughput => {
                let ids = model.disk_rate_series(entity);
                if let Some(rate) = drive_rate(ids.iter().map(|id| model.last_value(*id))) {
                    let read: Vec<SeriesId> = ids
                        .iter()
                        .copied()
                        .filter(|id| model.last_value(*id).is_some())
                        .collect();
                    (t.value, t.value_weak) = aged(
                        (model, profile),
                        &read,
                        profile.quantity(Unit::BytePerSecond, DRIVE_RATE_METRIC, rate),
                    );
                }
                rate_ids = Some(ids);
            }
        }
        t.secondary
            .push(Secondary::new("Drive", format!("{} \u{b7} {drive}", shown.name())).lines(2));
        if shown == StorageValue::Throughput {
            let pairs = [
                ("disk.read.latency", "disk.read.ops"),
                ("disk.write.latency", "disk.write.ops"),
            ]
            .map(|(latency, ops)| {
                (
                    entity_value(model, latency, entity),
                    entity_value(model, ops, entity),
                )
            });
            let values = pairs.map(|(l, o)| (l.map(|(_, v)| v), o.map(|(_, v)| v)));
            // The series of the directions the latency weighs (those with operations), for its age.
            let ids: Vec<SeriesId> = pairs
                .iter()
                .filter_map(|(l, o)| match (l, o) {
                    (Some((l, _)), Some((o, ops))) if *ops > 0.0 => Some([l.id, o.id]),
                    _ => None,
                })
                .flatten()
                .collect();
            let shown = transfer_latency(&values).map_or_else(
                || (format!("Latency {DASH}"), false),
                |l| {
                    let text = format!(
                        "Latency {}",
                        profile.quantity(Unit::Second, "disk.read.latency", l)
                    );
                    aged((model, profile), &ids, text)
                },
            );
            t.secondary.push(Secondary::aged("Latency", shown));
        }
    }
    let mut rate_inputs: Vec<SeriesId> = Vec::new();
    let rates: Vec<String> = [("disk.read.bytes", "read"), ("disk.write.bytes", "write")]
        .into_iter()
        .filter_map(|(metric, name)| {
            total(model, metric).map(|(sum, ids)| {
                rate_inputs.extend(ids);
                format!(
                    "{name} {}",
                    profile.quantity(Unit::BytePerSecond, metric, sum)
                )
            })
        })
        .collect();
    if !rates.is_empty() {
        let text = format!("All drives: {}", rates.join(", "));
        t.secondary.push(
            Secondary::aged("All drives", aged((model, profile), &rate_inputs, text)).lines(2),
        );
    }
    // The chart is that of the value: the SSD's rate (no limit, as Network), else the active time.
    if let Some(ids) = rate_ids {
        let points = summed_ring(model, &ids);
        return with_sparkline(
            t,
            (model, profile),
            Unit::BytePerSecond,
            DRIVE_RATE_METRIC,
            points,
            None,
        );
    }
    let points = busiest.map(|(s, _)| ring(model, s.id)).unwrap_or_default();
    with_sparkline(t, (model, profile), Unit::Ratio, "disk.busy", points, None)
}

fn network(model: &Model, profile: &FormatProfile) -> Tile {
    let mut t = Tile {
        title: "Network".to_owned(),
        value: DASH.to_owned(),
        ..Tile::default()
    };
    let mut points = Vec::new();
    let received = total(model, "net.rx");
    if let Some((rx, ids)) = &received {
        (t.value, t.value_weak) = aged(
            (model, profile),
            ids,
            profile.quantity(Unit::BytePerSecond, "net.rx", *rx),
        );
        points = summed_ring(model, ids);
    }
    // One line under the value (UIR-12, LUI-55): both directions, so the value is named too.
    let mut inputs: Vec<SeriesId> = Vec::new();
    let mut rate = |metric: &str| {
        total(model, metric).map(|(v, ids)| {
            inputs.extend(ids);
            profile.quantity(Unit::BytePerSecond, metric, v)
        })
    };
    let (rx, tx) = (rate("net.rx"), rate("net.tx"));
    if let Some(line) = network_line(rx.as_deref(), tx.as_deref()) {
        t.secondary
            .push(Secondary::aged("Direction", aged((model, profile), &inputs, line)).lines(2));
    }
    // LA-17: a dash says why, as the card's absence lines (DEC-119: not while disconnected, the banner says why).
    if received.is_none() && model.live_values_shown() {
        t.secondary.push(Secondary::sentence(
            "Reason",
            absence_reason(model, "iphlp"),
        ));
    }
    with_sparkline(
        t,
        (model, profile),
        Unit::BytePerSecond,
        "net.rx",
        points,
        None,
    )
}

/// The line under the Network tile's value (the received rate): "Received 11.2 kbit/s · sent 4.2 kbit/s", so the
/// value is named and both directions read alike; one direction alone when the other has no value. The bundled
/// fonts have no arrows.
pub fn network_line(received: Option<&str>, sent: Option<&str>) -> Option<String> {
    match (received, sent) {
        (Some(rx), Some(tx)) => Some(format!("Received {rx} \u{b7} sent {tx}")),
        (Some(rx), None) => Some(format!("Received {rx}")),
        (None, Some(tx)) => Some(format!("Sent {tx}")),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 447 (BC-66): two absurd module sizes from the inventory saturate instead of overflowing.
    #[test]
    fn the_installed_capacity_of_absurd_module_sizes_saturates() {
        let huge = size_bytes("17179869183 GiB").expect("a size");
        assert_eq!(installed_total(&[huge, huge]), u64::MAX);
        assert_eq!(installed_total(&[32 << 30, 32 << 30]), 64 << 30);
        assert_eq!(installed_total(&[]), 0);
    }

    #[test]
    fn gpu_entity_keys_give_the_inventory_pci_id() {
        assert_eq!(
            pci_id(r"gpu/PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0&0&0&00000002").as_deref(),
            Some("1002:7550")
        );
        assert_eq!(pci_id("gpu/other"), None);
        assert_eq!(pci_id("cpu/pkg0"), None);
    }

    /// M5.315 (LUI-55): received then sent, each named; one direction alone says which it is.
    #[test]
    fn the_network_line_names_both_directions() {
        assert_eq!(
            network_line(Some("11.2 kbit/s"), Some("4.2 kbit/s")).as_deref(),
            Some("Received 11.2 kbit/s \u{b7} sent 4.2 kbit/s")
        );
        assert_eq!(
            network_line(Some("1 kbit/s"), None).as_deref(),
            Some("Received 1 kbit/s")
        );
        assert_eq!(
            network_line(None, Some("2 kbit/s")).as_deref(),
            Some("Sent 2 kbit/s")
        );
        assert_eq!(network_line(None, None), None);
    }

    #[test]
    fn module_sizes_parse_in_iec_units() {
        assert_eq!(size_bytes("32 GiB"), Some(34_359_738_368));
        assert_eq!(size_bytes("512 MiB"), Some(536_870_912));
        assert_eq!(size_bytes("524288 B"), Some(524_288));
        assert_eq!(size_bytes("32GiB"), None);
        assert_eq!(size_bytes("32 GB"), None);
    }

    /// TILE-2: the unit is said once when both sides carry it; otherwise both are written out.
    #[test]
    fn a_used_of_total_text_says_its_unit_once() {
        assert_eq!(
            used_of_total("37.2\u{a0}GiB", "61.6\u{a0}GiB"),
            "37.2 / 61.6\u{a0}GiB"
        );
        assert_eq!(
            used_of_total("37,2\u{a0}GiB", "61,6\u{a0}GiB"),
            "37,2 / 61,6\u{a0}GiB"
        );
        assert_eq!(
            used_of_total("512\u{a0}MiB", "61.6\u{a0}GiB"),
            "512\u{a0}MiB / 61.6\u{a0}GiB"
        );
        assert_eq!(used_of_total("5", "6"), "5 / 6");
        assert_eq!(
            used_of_total("\u{2013}", "6\u{a0}GiB"),
            "\u{2013} / 6\u{a0}GiB"
        );
    }

    /// DEC-182 (NVME-TILE): an NVMe or SATA SSD shows its rate; a hard disk, an unknown or garbage class and a
    /// missing class (no inventory yet) keep active time, as before.
    #[test]
    fn the_storage_value_follows_the_drive_class() {
        assert_eq!(
            StorageValue::of_class(Some("nvme")),
            StorageValue::Throughput
        );
        assert_eq!(
            StorageValue::of_class(Some("ssd")),
            StorageValue::Throughput
        );
        for class in [
            Some("hdd"),
            Some("unknown"),
            Some(""),
            Some("NVME"),
            Some("nvme2"),
            Some("\u{fffd}"),
            None,
        ] {
            assert_eq!(
                StorageValue::of_class(class),
                StorageValue::ActiveTime,
                "{class:?}"
            );
        }
        assert_eq!(StorageValue::ActiveTime.name(), "Active time");
        assert_eq!(StorageValue::Throughput.name(), "Read and write");
    }

    /// BC-2952 (item 308): twin drives keep the catalogue label, the model their keys hold ("Twin HDD", each
    /// whitespace run collapsed), and the heading of each one's block takes its medium from the inventory, whose
    /// model keeps a double space ("Twin  HDD"). Compared whole, the heading had no medium.
    #[test]
    fn a_drive_heading_takes_its_medium_whatever_the_whitespace_runs_of_its_model() {
        let mut m = Model::default();
        m.apply(crate::ui::source::Event::Inventory(Some(
            perfy_wire::ui::InventorySnapshot {
                taken_at: Timestamp::from_micros(0),
                items: [
                    ("disk.0.model", "Twin  HDD"),
                    ("disk.0.class", "hdd"),
                    ("disk.1.model", "Twin  HDD"),
                    ("disk.1.class", "hdd"),
                ]
                .iter()
                .map(|(k, v)| perfy_wire::ui::InventoryItem {
                    key: perfy_wire::ui::InventoryKey::new(k).expect("key"),
                    value: (*v).to_owned(),
                })
                .collect(),
            },
        )));
        let entity = perfy_model::identity::EntityKey::disk("Twin  HDD", "0002").expect("key");
        let heading =
            super::super::cards::entity_heading(&m, Domain::Disk, "Twin HDD", entity.as_str());
        assert_eq!(heading.name(), "Twin HDD (HDD)");
    }

    /// DEC-182: a drive's rate is its read plus write rate; absurd values (NaN, infinities, negatives) are left
    /// out, and a sum beyond a float is no value.
    #[test]
    fn a_drive_rate_sums_its_valid_read_and_write_rates() {
        assert_eq!(drive_rate([Some(2.0e6), Some(1.0e6)]), Some(3.0e6));
        assert_eq!(drive_rate([None, Some(1.0e6)]), Some(1.0e6));
        assert_eq!(drive_rate([Some(0.0), Some(0.0)]), Some(0.0));
        assert_eq!(drive_rate([None, None]), None);
        assert_eq!(drive_rate([]), None);
        assert_eq!(drive_rate([Some(f64::NAN), Some(1.0e6)]), Some(1.0e6));
        assert_eq!(drive_rate([Some(f64::INFINITY), Some(1.0e6)]), Some(1.0e6));
        assert_eq!(drive_rate([Some(-5.0e6), Some(1.0e6)]), Some(1.0e6));
        assert_eq!(drive_rate([Some(f64::NAN), Some(f64::NEG_INFINITY)]), None);
        assert_eq!(drive_rate([Some(1e300), Some(1e300)]), Some(2e300));
        assert_eq!(drive_rate([Some(f64::MAX), Some(f64::MAX)]), None);
    }

    /// DEC-182: the latency per transfer weighs the read and write latencies by their operations (PDH's
    /// `Avg. Disk sec/Transfer`); a direction without operations or with an absurd value is left out.
    #[test]
    fn the_transfer_latency_weighs_reads_and_writes_by_their_operations() {
        // 1 000 reads at 0.2 ms and 500 writes at 1 ms: 0.7 ms of 1 500 operations.
        let near = |l: Option<f64>, want: f64| l.is_some_and(|l| (l - want).abs() < 1e-12);
        let l = transfer_latency(&[(Some(0.0002), Some(1000.0)), (Some(0.001), Some(500.0))]);
        assert!(near(l, 0.0007 / 1.5), "{l:?}");
        // No reads: the read latency is undefined (PDH gives none), the write latency alone.
        let l = transfer_latency(&[(None, Some(0.0)), (Some(0.0017), Some(40.0))]);
        assert!(near(l, 0.0017), "{l:?}");
        let l = transfer_latency(&[(Some(0.005), Some(0.0)), (Some(0.0017), Some(40.0))]);
        assert!(near(l, 0.0017), "{l:?}");
        // No transfer at all, or no operations series.
        assert_eq!(
            transfer_latency(&[(None, Some(0.0)), (None, Some(0.0))]),
            None
        );
        assert_eq!(transfer_latency(&[(Some(0.001), None)]), None);
        assert_eq!(transfer_latency(&[]), None);
        // Absurd values.
        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            let l = transfer_latency(&[(Some(bad), Some(10.0)), (Some(0.001), Some(10.0))]);
            assert!(near(l, 0.001), "latency {bad}: {l:?}");
            let l = transfer_latency(&[(Some(0.002), Some(bad)), (Some(0.001), Some(10.0))]);
            assert!(near(l, 0.001), "operations {bad}: {l:?}");
        }
        assert_eq!(
            transfer_latency(&[(Some(f64::MAX), Some(f64::MAX))]),
            None,
            "a product beyond a float"
        );
    }

    #[test]
    fn clocks_read_in_ghz_with_two_decimals() {
        let p = FormatProfile::en_us();
        assert_eq!(ghz(&p, 5.551e9), "5.55\u{a0}GHz");
    }
}
