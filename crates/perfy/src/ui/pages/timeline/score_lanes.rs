//! The score lanes of Bottlenecks (ui.md §3.3, item 283): with "Details" on, one heat lane per resource of the
//! saturation score S̃ the classifier stores each second (`label.score.*`), read with `QuerySeries` over the range
//! shown, in requests of at most [`MAX_QUERY_IDS`] series and one column per point of the plot (at most one per second
//! up to 6 h, one per minute beyond, the Timeline's own resolution). Each column is drawn in the resource's family
//! colour (DEC-130), more opaque the higher its highest score; the lane's hover text gives the value under the
//! pointer. The Explain panel's Saturation rows are the text equivalent of the second explained.
//!
//! Every value read from the pipe may be absent, NaN, infinite or out of range: a column without a finite value is
//! not drawn and a score is clamped to 0-1 (section 15 of AGENTS.md).
//!
//! A refused request is not sent again at every frame (BC-91, item 297): its range waits [`RETRY_FIRST_US`] before it
//! is asked again, twice as long at each refusal that follows, at most [`RETRY_MAX_US`], until an answer; another
//! range is asked at once. Before, a range refused while no earlier answer was kept was asked again at each answer.
//!
//! "Refresh" or F5 and a new connection ask the scores again, also over an unchanged range ([`Key::refresh`],
//! [`Key::connection`], item 310), once the Timeline answer they bring is shown; the workload filter, which the scores
//! do not depend on, asks nothing. Nothing is asked while the service is not connected.

use super::scores;
use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::FormatProfile;
use crate::ui::kept::Tracked;
use crate::ui::lanes::{Fill, Lane, Segment};
use crate::ui::model::SeriesInfo;
use crate::ui::source::{Command, SourceError};
use perfy_analyze::record::resource_metric;
use perfy_analyze::score::ResourceKind;
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::time::Timestamp;
use perfy_wire::timeline::TimelinePer;
use perfy_wire::ui::{Column, MAX_QUERY_IDS, MAX_QUERY_PX, SeriesData, SeriesQuery};
use std::collections::BTreeMap;

/// The range and the columns of a request, the count of "Refresh" and the connection it is asked on.
///
/// Item 310 (BC-221): before, a range asked or answered last was not asked again, so "Refresh" left the scores of
/// before. Keyed then by the revision of the Timeline answer read, which reading another answer kept by the window's
/// cache renews, each click on another workload filter asked the same scores again and lifted the wait of a refused
/// range (BC-91).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub from: Timestamp,
    pub to: Timestamp,
    /// Item 618: the end of the part of the range the Timeline answer shown tells about ([`super::cache::Answered::labelled_to`]): the
    /// answer of the range asked once more for its pending end asks the scores again, whose last seconds the
    /// service had not stored either.
    pub labelled_to: Timestamp,
    pub px: u16,
    /// How many times "Refresh" or F5 asked both pages again (`HistoryState::refreshes`).
    pub refresh: u64,
    /// The connection the scores are asked on (`Model::connected_at`).
    pub connection: Option<Timestamp>,
}

/// The columns of one series.
type Columns = Vec<(SeriesId, Vec<Column>)>;

#[derive(Debug, Clone)]
struct Asked {
    key: Key,
    pending: Vec<u64>,
    parts: Columns,
}

/// The scores of the range shown: the request in flight, the last complete answer and the last error.
#[derive(Debug, Clone, Default)]
pub struct ScoreLanes {
    asked: Option<Asked>,
    /// The last complete answer, with a revision that each change renews: the page keeps the lanes it builds from
    /// it until then (P-F21).
    pub data: Tracked<Option<(Key, Columns)>>,
    pub error: Option<SourceError>,
    /// The key refused last, until an answer (BC-91).
    refused: Option<Refused>,
}

/// A refused key: when it may be asked again, and the refusals in a row, whatever their keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Refused {
    key: Key,
    until: Timestamp,
    count: u32,
}

/// The wait before a refused key is asked again after the first refusal in a row, µs.
pub const RETRY_FIRST_US: i64 = 2_000_000;

/// The longest wait before a refused key is asked again, µs.
pub const RETRY_MAX_US: i64 = 60_000_000;

/// The wait after `count` refusals in a row: [`RETRY_FIRST_US`], twice as long at each further one, at most
/// [`RETRY_MAX_US`].
fn retry_us(count: u32) -> i64 {
    let doublings = count.saturating_sub(1).min(6);
    RETRY_FIRST_US
        .saturating_mul(1_i64 << doublings)
        .min(RETRY_MAX_US)
}

/// The lowest opacity of a drawn column; a score under [`FAINT`] is not drawn.
const FLOOR: f32 = 0.15;
const FAINT: f32 = 0.05;

/// The columns asked for a range of `seconds` at `per`, on a plot `width` points wide: one per point, at most one
/// per second (per second) or per minute (per minute), at least one, at most the wire's [`MAX_QUERY_PX`].
pub fn columns_for(seconds: i64, per: TimelinePer, width: f32) -> u16 {
    let units = match per {
        TimelinePer::Second => seconds,
        TimelinePer::Minute => seconds / 60,
    };
    let points = if width.is_finite() {
        width.round() as i64
    } else {
        1
    };
    let px = units.min(points).clamp(1, i64::from(MAX_QUERY_PX));
    u16::try_from(px).unwrap_or(MAX_QUERY_PX)
}

impl ScoreLanes {
    /// Takes an answer to a request of the lanes at `now`; `false` when it is not one (an older request included). A
    /// refusal holds its key back ([`RETRY_FIRST_US`]); a complete answer ends the hold.
    pub fn accept(
        &mut self,
        request: u64,
        result: &Result<SeriesData, SourceError>,
        now: Timestamp,
    ) -> bool {
        let Some(asked) = self.asked.as_mut() else {
            return false;
        };
        let Some(i) = asked.pending.iter().position(|r| *r == request) else {
            return false;
        };
        asked.pending.swap_remove(i);
        match result {
            Ok(d) => asked
                .parts
                .extend(d.series.iter().map(|e| (e.id, e.columns.clone()))),
            Err(e) => {
                let count = self.refused.map_or(1, |r| r.count.saturating_add(1));
                self.refused = Some(Refused {
                    key: asked.key,
                    until: Timestamp::from_micros(now.micros().saturating_add(retry_us(count))),
                    count,
                });
                self.asked = None;
                self.error = Some(e.clone());
                return true;
            }
        }
        if asked.pending.is_empty()
            && let Some(done) = self.asked.take()
        {
            self.error = None;
            self.refused = None;
            *self.data = Some((done.key, done.parts));
        }
        true
    }

    /// The key asked or answered last.
    fn last_key(&self) -> Option<Key> {
        self.asked
            .as_ref()
            .map(|a| a.key)
            .or_else(|| self.data.as_ref().map(|(k, _)| *k))
    }

    /// Whether `key` is to be asked at `now`: neither asked nor answered last, nor refused less than its wait ago (a
    /// clock gone back holds it [`RETRY_MAX_US`] at most).
    fn due(&self, key: Key, now: Timestamp) -> bool {
        let held = self.refused.is_some_and(|r| {
            r.key == key && now < r.until && r.until.micros_since(now) <= RETRY_MAX_US
        });
        self.last_key() != Some(key) && !held
    }
}

/// Asks the scores of `key` unless they were asked last or refused less than their wait ago (BC-91); nothing when the
/// catalogue holds no score series, nor while the service is not connected (the scores kept stay drawn).
pub fn ask(app: &mut App, key: Key) {
    if !app.model.is_connected() || !app.timeline.score_lanes.due(key, app.clock.now_utc()) {
        return;
    }
    let ids: Vec<SeriesId> = app
        .model
        .series
        .values()
        .filter(|s| s.metric().starts_with("label.score."))
        .map(|s| s.id)
        .collect();
    if ids.is_empty() || key.to <= key.from {
        return;
    }
    let mut pending = Vec::new();
    for chunk in ids.chunks(MAX_QUERY_IDS) {
        let request = app.request_id();
        pending.push(request);
        app.send(Command::Query {
            request,
            query: SeriesQuery {
                ids: chunk.to_vec(),
                from: key.from,
                to: key.to,
                px: key.px,
            },
        });
    }
    app.timeline.score_lanes.asked = Some(Asked {
        key,
        pending,
        parts: Vec::new(),
    });
}

/// One score lane: the lane, and the values to name under the pointer.
#[derive(Debug, Clone)]
pub struct ScoreLane {
    pub lane: Lane,
    pub name: String,
    key: Key,
    columns: Vec<Column>,
}

/// Equal when everything is, a column's values compared by their bits: a column may hold a NaN from the pipe, and a
/// lane kept by the page must equal itself (`kept::Kept`).
impl PartialEq for ScoreLane {
    fn eq(&self, other: &ScoreLane) -> bool {
        let bits = |c: &Column| {
            (
                c.index,
                c.first.to_bits(),
                c.min.to_bits(),
                c.max.to_bits(),
                c.last.to_bits(),
            )
        };
        self.lane == other.lane
            && self.name == other.name
            && self.key == other.key
            && self.columns.len() == other.columns.len()
            && self
                .columns
                .iter()
                .zip(&other.columns)
                .all(|(a, b)| bits(a) == bits(b))
    }
}

impl ScoreLane {
    /// The hover line at `t` (µs): "GPU score: 0.97" for a column of one second, "GPU score: highest 0.97 over
    /// 11:30:00–11:30:04" for a longer one; `None` outside its columns.
    pub fn value_at(&self, t: i64, p: &FormatProfile, dated: bool) -> Option<String> {
        let span = self.key.to.micros().saturating_sub(self.key.from.micros());
        if span <= 0 {
            return None;
        }
        let px = i64::from(self.key.px.max(1));
        let offset = t.checked_sub(self.key.from.micros())?;
        if offset < 0 || offset >= span {
            return None;
        }
        let index = offset.saturating_mul(px) / span;
        let c = self.columns.iter().find(|c| i64::from(c.index) == index)?;
        let v = finite(c.max)?;
        let (a, b) = column_span(self.key, c.index);
        let value = p.number(f64::from(v), 2);
        if b.micros_since(a) <= 1_000_000 {
            Some(format!("{}: {value}", self.name))
        } else {
            Some(format!(
                "{}: highest {value} over {}",
                self.name,
                super::span_text(p, a, b, dated)
            ))
        }
    }
}

/// A score read from the pipe, clamped to 0-1; `None` when not finite.
fn finite(v: f32) -> Option<f32> {
    v.is_finite().then(|| v.clamp(0.0, 1.0))
}

/// The time span of column `index` of `key`.
fn column_span(key: Key, index: u16) -> (Timestamp, Timestamp) {
    let span = i128::from(key.to.micros()) - i128::from(key.from.micros());
    let px = i128::from(key.px.max(1));
    let at = |i: i128| {
        let t = i128::from(key.from.micros()) + span * i / px;
        Timestamp::from_micros(i64::try_from(t).unwrap_or(i64::MAX))
    };
    (at(i128::from(index)), at(i128::from(index) + 1))
}

/// The score lanes of `data`, in the catalogue order of their resources (`series` names them), each a column per
/// segment in its family colour, more opaque the higher its highest score. A series without a drawn column has no
/// lane, nor has a device the inventory no longer lists (item 302, BC-2952); a lane names its resource as the
/// Saturation rows do (`scores::resource_names`, never the entity key: BC-2999).
pub fn lanes(
    data: &(Key, Columns),
    series: &BTreeMap<SeriesId, SeriesInfo>,
    devices: &DeviceNames,
    dark: bool,
) -> Vec<ScoreLane> {
    let (key, columns) = data;
    let mut found: Vec<(ResourceKind, EntityKey, &Vec<Column>)> = columns
        .iter()
        .filter_map(|(id, cols)| {
            let info = series.get(id)?;
            let (kind, role) = resource_metric(info.metric())?;
            (!role).then(|| (kind, info.desc.key.entity.clone(), cols))
        })
        .collect();
    found.sort_by_key(|(k, e, _)| scores::catalogue_rank(*k, e));
    let list: Vec<(ResourceKind, &EntityKey)> = found.iter().map(|(k, e, _)| (*k, e)).collect();
    let names = scores::resource_names(&list, devices);
    let mut out = Vec::new();
    for ((kind, entity, cols), named) in found.iter().zip(names) {
        if !devices.lists_device(entity.as_str()) {
            continue;
        }
        let colour = scores::row_colour(*kind, dark);
        // Touching columns of the same level (tenths) are one segment: fewer shapes, and no seams between
        // translucent columns on a scaled display.
        let mut segments: Vec<(i64, i64, u8)> = Vec::new();
        for c in cols.iter().filter(|c| c.index < key.px) {
            let Some(v) = finite(c.max).filter(|v| *v >= FAINT) else {
                continue;
            };
            let level = (v * 10.0).round() as u8;
            let (a, b) = column_span(*key, c.index);
            match segments.last_mut() {
                Some(last) if last.1 == a.micros() && last.2 == level => last.1 = b.micros(),
                _ => segments.push((a.micros(), b.micros(), level)),
            }
        }
        let segments: Vec<Segment> = segments
            .into_iter()
            .map(|(from, to, level)| Segment {
                from,
                to,
                fill: Fill::Solid(
                    colour.gamma_multiply(FLOOR + (1.0 - FLOOR) * f32::from(level) / 10.0),
                ),
                text: None,
            })
            .collect();
        if segments.is_empty() {
            continue;
        }
        let name = format!("{} score", named.name);
        out.push(ScoreLane {
            lane: Lane {
                name: name.clone(),
                hover: Some(format!(
                    "{}: saturation score, 0 to 1 (not a utilisation), the highest of each column; darker is \
                     higher",
                    named.full
                )),
                segments,
                ..Lane::default()
            },
            name,
            key: *key,
            columns: (*cols).clone(),
        });
    }
    out
}

#[cfg(test)]
#[path = "score_lanes_tests.rs"]
mod tests;
