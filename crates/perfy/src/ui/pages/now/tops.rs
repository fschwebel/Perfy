//! The tops of Now's tiles without a known maximum (DEC-251, item 479; ui.md, TILE-SCALE): what the full height of
//! the Frames, Storage, Network and Power tiles means, written discreetly in the tile's corner.
//!
//! - Frames: the highest refresh rate the display that shows the game advertises (its EDID facts in the inventory,
//!   `display.<n>.refresh_rates` and `display.<n>.vrr`, read as the GAME advice reads them,
//!   `perfy_analyze::advice::workload_rules::advertised_max_hz`), `n` being the per-second `session.display.index`
//!   (display 0 without a valid index), and never below [`FRAMES_FLOOR_HZ`]; frames faster are drawn at the top.
//! - Storage (an SSD's rate), Network and Power: the highest 1-minute mean since the component last changed, which the
//!   service reads from its minute rollups (`QueryRecords`, protocol 9: the drives, the network adapters, the processor
//!   and graphics cards), and at least the stepped top of the last 5 minutes, so the live chart never clips. Without a
//!   record (an older service, a query refused or still asked, a group that changed) the tile keeps the stepped top.
//!
//! The window asks the records while Now is shown ([`ask`]): at the first frame of a connection, when the groups or
//! the inventory change (at most every [`ASK_AGAIN_US`]), and every [`RECORDS_EVERY_US`]. The answer is kept in the
//! model with the query it answers, and a tile uses it only when the answer's group is the tile's own.

use crate::ui::app::App;
use crate::ui::format::FormatProfile;
use crate::ui::model::Model;
use crate::ui::source::Command;
use crate::ui::widgets::tile::Tile;
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_wire::records::{
    Component, MAX_RECORD_GROUP_IDS, MAX_RECORD_IDS, RecordGroup, RecordsQuery,
};

/// The least top of the Frames tile, Hz: a 60 Hz display reads at half height, the typical experience (DEC-251).
pub const FRAMES_FLOOR_HZ: f64 = 120.0;

/// How often the records are asked again while Now is shown, µs: a new highest minute takes at most this long to
/// reach the tile (the live 5 minutes are its floor meanwhile).
pub const RECORDS_EVERY_US: i64 = 5 * 60 * 1_000_000;

/// The least time between two asks when the groups or the inventory changed, µs.
pub const ASK_AGAIN_US: i64 = 30 * 1_000_000;

/// The most series of the Power group: the rest of the query's [`MAX_RECORD_IDS`] after the Network group's
/// [`MAX_RECORD_GROUP_IDS`] and the Storage group's two.
const POWER_IDS: usize = 14;

// The three groups at their caps fit one query.
const _: () = assert!(2 + MAX_RECORD_GROUP_IDS + POWER_IDS <= MAX_RECORD_IDS);

/// The metric whose format the Frames top takes (a display's refresh rate, in Hz).
const REFRESH_METRIC: &str = "session.display.refresh";

/// The Frames tile's top, Hz: the highest refresh rate display `index` advertises (display 0 without a valid index:
/// a whole number from 0 to 15), at least [`FRAMES_FLOOR_HZ`]; [`FRAMES_FLOOR_HZ`] without its facts. `get` gives an
/// inventory fact.
pub fn frames_top<'a>(index: Option<f64>, get: impl Fn(&str) -> Option<&'a str>) -> f64 {
    let range = perfy_model::metrics::DISPLAY_INDEX_RANGE;
    let n = index
        .filter(|i| i.is_finite() && i.fract() == 0.0 && *i >= range.min && *i <= range.max)
        .map_or(0, |i| i as usize);
    perfy_analyze::advice::workload_rules::advertised_max_hz(get, n)
        .map_or(FRAMES_FLOOR_HZ, |hz| hz.max(FRAMES_FLOOR_HZ))
}

/// A tile's top from its live `stepped` top (the 5-minute window's, [`crate::ui::widgets::tile::sparkline_range`]) and
/// its `record`: the larger of the two; a record that is not a positive finite amount is none. `None` without either.
pub fn recorded_top(stepped: Option<f64>, record: Option<f64>) -> Option<f64> {
    let valid = |v: &f64| v.is_finite() && *v > 0.0;
    let stepped = stepped.filter(valid);
    match (stepped, record.filter(valid)) {
        (Some(s), Some(r)) => Some(s.max(r)),
        (s, r) => s.or(r),
    }
}

/// `ids` as a group of `component`: sorted, each once, at most `max`; `None` without a series.
fn group(component: Component, mut ids: Vec<SeriesId>, max: usize) -> Option<RecordGroup> {
    ids.sort_unstable();
    ids.dedup();
    ids.truncate(max.min(MAX_RECORD_GROUP_IDS));
    (!ids.is_empty()).then_some(RecordGroup { component, ids })
}

/// The Storage tile's group: the read and write rates of the drive it follows, when it shows that drive's rate (an
/// SSD, DEC-182); a hard disk's active time is a ratio, whose top is 100 %.
pub fn storage_group(model: &Model) -> Option<RecordGroup> {
    let (s, _) = super::strip::followed_drive(model)?;
    let entity = &s.desc.key.entity;
    let shown = super::strip::StorageValue::of_class(model.disk_class(entity.as_str()).as_deref());
    if shown != super::strip::StorageValue::Throughput {
        return None;
    }
    group(Component::Drives, model.disk_rate_series(entity), 2)
}

/// The Network tile's group: the received rate of every adapter that read once on this connection (the tile charts
/// the sum of those reading now; one that stopped adds nothing to the minutes it did not read).
pub fn network_group(model: &Model) -> Option<RecordGroup> {
    let ids = model
        .series_of("net.rx")
        .filter(|s| model.last_value(s.id).is_some())
        .map(|s| s.id)
        .collect();
    group(Component::NetworkAdapters, ids, MAX_RECORD_GROUP_IDS)
}

/// The Power tile's group: the CPU power the estimate reads (the first of its series with a value, else the first;
/// every other processor's package power) and each graphics card's board power.
pub fn power_group(model: &Model) -> Option<RecordGroup> {
    let s = crate::ui::power::sources(model);
    let cpu = s
        .cpu
        .iter()
        .copied()
        .find(|id| model.last_value(*id).is_some())
        .or_else(|| s.cpu.first().copied());
    let ids = cpu
        .into_iter()
        .chain(s.more_cpus.iter().map(|(_, id)| *id))
        .chain(s.cards.iter().filter_map(|c| c.power))
        .collect();
    group(Component::ProcessorAndGraphics, ids, POWER_IDS)
}

/// The records query of the tiles now; `None` when no tile has a group.
pub fn query(model: &Model) -> Option<RecordsQuery> {
    let groups: Vec<RecordGroup> = [
        storage_group(model),
        network_group(model),
        power_group(model),
    ]
    .into_iter()
    .flatten()
    .collect();
    let ids = groups.iter().map(|g| g.ids.len()).sum::<usize>();
    (!groups.is_empty() && ids <= MAX_RECORD_IDS).then_some(RecordsQuery { groups })
}

/// The record of `group` in the model's latest answer: its highest minute's mean, when the answer's query holds that
/// group exactly; `None` otherwise (no answer, an error, a group that changed since, a reply of another length).
pub fn record_of(model: &Model, group: &RecordGroup) -> Option<f64> {
    let (query, Ok(records)) = model.records.as_ref()? else {
        return None;
    };
    if records.groups.len() != query.groups.len() {
        return None;
    }
    let i = query.groups.iter().position(|g| g == group)?;
    records.groups.get(i)?.record.map(|r| f64::from(r.mean))
}

/// What [`ask`] last sent on this connection: when (UI clock), the query and the inventory's revision.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Asked {
    last: Option<(Timestamp, RecordsQuery, u64)>,
}

impl Asked {
    /// Whether `query` is due at `now` with the inventory at `revision`: never asked, every [`RECORDS_EVERY_US`], and
    /// after [`ASK_AGAIN_US`] when the query or the inventory changed.
    pub fn due(&self, now: Timestamp, query: &RecordsQuery, revision: u64) -> bool {
        let Some((at, asked, rev)) = &self.last else {
            return true;
        };
        let since = now.micros_since(*at);
        // A clock set back asks again.
        !(0..RECORDS_EVERY_US).contains(&since)
            || (since >= ASK_AGAIN_US && (asked != query || *rev != revision))
    }

    pub fn sent(&mut self, now: Timestamp, query: RecordsQuery, revision: u64) {
        self.last = Some((now, query, revision));
    }
}

/// Asks the records of the tiles while Now is shown and the service is connected ([`Asked::due`]).
pub(super) fn ask(app: &mut App) {
    if !app.model.is_connected() {
        return;
    }
    let (Some(now), Some(query)) = (app.model.now(), query(&app.model)) else {
        return;
    };
    let revision = app.model.inventory.revision();
    if app.now_records.due(now, &query, revision) {
        app.now_records.sent(now, query.clone(), revision);
        app.send(Command::Records(query));
    }
}

/// The fact `key` of the model's inventory.
fn fact<'a>(model: &'a Model, key: &str) -> Option<&'a str> {
    let snapshot = model.inventory.as_ref()?.as_ref()?;
    snapshot
        .items
        .iter()
        .find(|i| i.key.as_str() == key)
        .map(|i| i.value.as_str())
}

/// The word before the top in a tile's corner (decision 488, option A): "max 500 W".
pub const MAX_WORD: &str = "max";

/// What a top is, after "Chart scale: 0 to <top>, " in a tile's hover text and chart description.
pub const FRAMES_SCALE: &str =
    "the highest refresh rate the display that shows the game advertises, at least 120 Hz";

/// What a stepped top is (no record, or a record below the last 5 minutes).
pub const STEPPED_SCALE: &str = "a round number above the last 5 minutes";

/// What a record's top is: the highest 1-minute average since `part` last changed.
pub fn record_scale(part: &str) -> String {
    format!("the highest 1-minute average since {part} last changed")
}

/// The parts whose last change starts each tile's record, as the sentence names them.
pub const DRIVES: &str = "the drives";
pub const ADAPTERS: &str = "the network adapters";
pub const PROCESSOR_OR_GPU: &str = "the processor or graphics card";

/// `t` scaled from 0 to `top` (in `unit`, the unit of its chart's `metric`): the top written in its corner after
/// [`MAX_WORD`], "Chart scale: 0 to <top>, `what`" in its hover text, and `what` in brackets after the scale, in
/// the chart's unit, in its description.
fn with_top(
    mut t: Tile,
    profile: &FormatProfile,
    (unit, metric, corner_unit): (Unit, &str, (Unit, &str)),
    top: f64,
    what: &str,
) -> Tile {
    let range = profile.range_compact(unit, metric, 0.0, top);
    let shown = profile.top_compact(corner_unit.0, corner_unit.1, top);
    t.scale_note = Some(format!("Chart scale: 0 to {shown}, {what}"));
    t.scale_what = Some(what.to_owned());
    t.range = Some((0.0, top));
    t.scale_range = Some(range);
    t.corner = Some(format!("{MAX_WORD} {shown}"));
    t
}

/// The Frames tile with its top ([`frames_top`]).
pub fn frames(t: Tile, model: &Model, profile: &FormatProfile) -> Tile {
    let index = model
        .series_of("session.display.index")
        .next()
        .and_then(|s| model.last_value(s.id));
    let hz = frames_top(index, |key| fact(model, key));
    with_top(
        t,
        profile,
        (Unit::PerSecond, "frame.fps", (Unit::Hertz, REFRESH_METRIC)),
        hz,
        FRAMES_SCALE,
    )
}

/// A rate or power tile with its top ([`recorded_top`]): its live stepped top, raised to `record` (in the chart's
/// unit), the record of the last change of `part`. A chart with negative values (absurd for these tiles) keeps its
/// symmetric range and no corner.
pub fn recorded(
    t: Tile,
    profile: &FormatProfile,
    (unit, metric): (Unit, &str),
    (record, part): (Option<f64>, &str),
) -> Tile {
    if t.range.is_some_and(|(lo, _)| lo != 0.0) {
        return t;
    }
    let stepped = t.range.map(|(_, hi)| hi);
    let Some(top) = recorded_top(stepped, record) else {
        return t;
    };
    // The record is the top when it is not below the stepped one (`recorded_top` keeps the larger).
    let what = if record == Some(top) {
        record_scale(part)
    } else {
        STEPPED_SCALE.to_owned()
    };
    with_top(t, profile, (unit, metric, (unit, metric)), top, &what)
}

/// The Storage tile with its top, while it charts an SSD's rate.
pub fn storage(t: Tile, model: &Model, profile: &FormatProfile) -> Tile {
    let Some(g) = storage_group(model) else {
        return t;
    };
    let record = record_of(model, &g);
    recorded(
        t,
        profile,
        (Unit::BytePerSecond, super::strip::DRIVE_RATE_METRIC),
        (record, DRIVES),
    )
}

/// The Network tile with its top.
pub fn network(t: Tile, model: &Model, profile: &FormatProfile) -> Tile {
    let record = network_group(model).and_then(|g| record_of(model, &g));
    recorded(
        t,
        profile,
        (Unit::BytePerSecond, "net.rx"),
        (record, ADAPTERS),
    )
}

/// The Power tile with its top: the record of the CPU and graphics card power turned into wall power by the estimate
/// of `psu`, with the rest-of-PC allowance at load (the larger; the minute's load is not asked).
pub fn power(
    t: Tile,
    model: &Model,
    profile: &FormatProfile,
    psu: &perfy_model::power::Psu,
) -> Tile {
    let record = power_group(model)
        .and_then(|g| record_of(model, &g))
        .and_then(|dc| {
            let inputs = perfy_model::power::Inputs {
                cpu_w: Some(dc),
                gpu_w: Vec::new(),
                load: None,
            };
            perfy_model::power::estimate(psu, &inputs).ok()
        })
        .map(|e| e.wall_w);
    recorded(
        t,
        profile,
        (Unit::Watt, "power.wall"),
        (record, PROCESSOR_OR_GPU),
    )
}

#[cfg(test)]
#[path = "tops_tests.rs"]
mod tests;
