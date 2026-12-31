//! The stored record of the explained second and the Explain panel's "Saturation" block (ui.md §3.3, item 282).
//!
//! Each second the classifier stores its label as series (`perfy_analyze::record`): the state, reason, confidence,
//! frame headroom, tags and workload, and per resource its saturation score S̃ (0 to 1, not a utilisation) and its
//! role (off, on, on but not counted, limiter). When a second is explained the window asks these series of the
//! service for that second, one `QuerySeries` of at most [`MAX_QUERY_IDS`] series per request; past the raw
//! retention it asks the minute's means instead (`QuerySeriesMeans`), which carry no role. The verdict, confidence,
//! headroom and tags of the panel then come from the second's own record, and the block draws one row per resource:
//! its name, a bar on a 0-1 track with a tick at 0.6, and the role word. Rows are sorted by score, highest first,
//! equal scores in the catalogue order; the resources with a score and no row are listed in a fold under the rows,
//! "Not saturated (n)", collapsed by default (item 302); a resource without a score this second is not listed. An
//! idle or unlabelled second has no scores (none are stored) and no block.
//!
//! Item 302: a resource is named as the Limited-by lane and the verdict name its device ([`resource_name`]: "Disk
//! D: ST8000DM004-2CX188 (HDD)", "GPU AMD Radeon RX 9070"), never by its entity key, which holds a drive's escaped
//! model and serial number (BC-2999); a device the inventory no longer lists is not listed (BC-2952).
//!
//! Every value read from the pipe may be absent, NaN, infinite or out of range: a score is clamped to 0-1 and a
//! value that is not finite counts as no data (section 15 of AGENTS.md).

use super::Verdict;
use crate::ui::app::App;
use crate::ui::device_names::DeviceNames;
use crate::ui::format::FormatProfile;
use crate::ui::glossary;
use crate::ui::model::SeriesInfo;
use crate::ui::source::{ColumnMeans, Command, SourceError};
use eframe::egui::{self, Color32, RichText};
use perfy_analyze::label::{LabelReason, State};
use perfy_analyze::record::{Role, StoredLabel, StoredResource};
use perfy_analyze::score::ResourceKind;
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::time::Timestamp;
use perfy_wire::timeline::TimelineRun;
use perfy_wire::ui::{MAX_QUERY_IDS, SeriesData, SeriesQuery, Tier};
use std::collections::BTreeMap;

/// The smoothed score at and above which a resource turns on, drawn as the track's tick.
pub const ON_LEVEL: f64 = 0.6;
/// The smoothed score below which a resource is not saturated again (the classifier's role "off").
pub const OFF_LEVEL: f64 = 0.4;
/// The lead of the limiter under which the panel says by how much it leads.
pub const CLOSE_LEAD: f64 = 0.3;
/// The heading of the block and its hover text.
pub const HEADING: &str = "Saturation";
pub const HEADING_HOVER: &str = "Score from 0 to 1, not a utilisation. A resource is on at 0.6 or more, and not saturated again below 0.4.";
/// The word of a resource's lowest state, the classifier's role "off", everywhere the window names it (item 318):
/// the fold of the resources with a score and no row (item 302), headed "Not saturated (n)", the role word of a row,
/// the legend of the resource lanes, a resource lane's hover text and the value of a `label.role.*` series.
pub const NOT_SATURATED: &str = "Not saturated";
/// [`NOT_SATURATED`] after a comma or as a value: "0.21, not saturated".
pub const NOT_SATURATED_WORD: &str = "not saturated";
/// The fold's hover text: the resources not saturated and below 0.4 that have no row; others not saturated keep
/// theirs (CPU (all cores), CPU (single thread), memory, each discrete GPU and its VRAM always have one), so the
/// fold is not every resource not saturated (review m3).
pub const NOT_SATURATED_HOVER: &str = "The resources not saturated this second, below 0.4 and without a row; the \
                                       CPU, memory and a discrete GPU always have a row.";
/// The fold's hover text past the raw retention, where the rows are the minute's means and no role is known.
pub const NOT_SATURATED_MINUTE_HOVER: &str =
    "The resources whose minute mean is below 0.4: they have no row.";

/// Whether the window asks `metric` for the record of a second.
fn wanted(metric: &str) -> bool {
    matches!(
        metric,
        "label.state"
            | "label.workload"
            | "label.reason"
            | "label.confidence"
            | "label.headroom"
            | "label.tags"
    ) || metric.starts_with("label.score.")
        || metric.starts_with("label.role.")
}

/// What a record holds: the second's own values, or the means of its minute (past the raw retention).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Second,
    Minute,
}

/// The record of an explained second as read back.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub at: Timestamp,
    pub scope: Scope,
    pub label: StoredLabel,
}

/// The requests of one second in flight.
#[derive(Debug, Clone)]
struct Asked {
    at: Timestamp,
    scope: Scope,
    pending: Vec<u64>,
    values: Vec<(String, EntityKey, Option<f64>)>,
    /// The service answered a raw request from another tier: its raw data is gone, so the minute is asked.
    past_raw: bool,
}

/// The record of the explained second: the requests in flight, the last complete record (kept, greyed, while the
/// next one is pending) and the last error.
#[derive(Debug, Clone, Default)]
pub struct SecondRecord {
    asked: Option<Asked>,
    pub record: Option<Record>,
    pub error: Option<(Timestamp, SourceError)>,
}

/// What an answer asks the window to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Not an answer to this record's requests.
    NotOurs,
    /// Taken.
    Taken,
    /// The service holds no raw data for the second: ask its minute's means.
    AskMinute(Timestamp),
}

impl SecondRecord {
    /// Whether the record of `at` is still being asked.
    pub fn is_pending(&self, at: Timestamp) -> bool {
        self.asked.as_ref().is_some_and(|a| a.at == at)
    }

    /// The second whose record is being asked.
    pub fn asked_at(&self) -> Option<Timestamp> {
        self.asked.as_ref().map(|a| a.at)
    }

    /// Takes one part of the answer `request`; the values are read with the catalogue `series`. Stale answers (a
    /// request of a second asked before) are not ours.
    fn take(
        &mut self,
        request: u64,
        series: &BTreeMap<SeriesId, SeriesInfo>,
        values: Result<Vec<(SeriesId, Option<f64>)>, SourceError>,
        raw_tier: bool,
    ) -> Next {
        let Some(asked) = self.asked.as_mut() else {
            return Next::NotOurs;
        };
        let Some(i) = asked.pending.iter().position(|r| *r == request) else {
            return Next::NotOurs;
        };
        asked.pending.swap_remove(i);
        match values {
            Ok(values) => {
                if asked.scope == Scope::Second && !raw_tier {
                    asked.past_raw = true;
                }
                asked
                    .values
                    .extend(values.into_iter().filter_map(|(id, v)| {
                        let info = series.get(&id)?;
                        Some((
                            info.metric().to_owned(),
                            info.desc.key.entity.clone(),
                            v.filter(|x| x.is_finite()),
                        ))
                    }));
            }
            Err(e) => {
                let at = asked.at;
                self.asked = None;
                self.error = Some((at, e));
                return Next::Taken;
            }
        }
        if !asked.pending.is_empty() {
            return Next::Taken;
        }
        let Some(asked) = self.asked.take() else {
            return Next::Taken;
        };
        if asked.past_raw {
            return Next::AskMinute(asked.at);
        }
        let label = StoredLabel::from_values(
            asked.at,
            asked.values.iter().map(|(m, e, v)| (m.as_str(), e, *v)),
        );
        self.error = None;
        self.record = Some(Record {
            at: asked.at,
            scope: asked.scope,
            label,
        });
        Next::Taken
    }

    /// Takes an answer to a `QuerySeries` of the second.
    pub fn accept(
        &mut self,
        request: u64,
        result: &Result<SeriesData, SourceError>,
        series: &BTreeMap<SeriesId, SeriesInfo>,
    ) -> Next {
        let (values, raw) = match result {
            Ok(d) => (
                Ok(d.series
                    .iter()
                    .map(|e| (e.id, e.columns.last().map(|c| f64::from(c.last))))
                    .collect()),
                d.tier == Tier::Raw,
            ),
            Err(e) => (Err(e.clone()), true),
        };
        self.take(request, series, values, raw)
    }

    /// Takes an answer to a `QuerySeriesMeans` of the second's minute.
    pub fn accept_means(
        &mut self,
        request: u64,
        result: &Result<(SeriesData, ColumnMeans), SourceError>,
        series: &BTreeMap<SeriesId, SeriesInfo>,
    ) -> Next {
        let values = match result {
            Ok((d, means)) => Ok(d
                .series
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let mean = means.means.get(i).and_then(|m| m.first()).copied();
                    (e.id, mean.map(f64::from))
                })
                .collect()),
            Err(e) => Err(e.clone()),
        };
        self.take(request, series, values, true)
    }
}

/// The minute that holds `at`.
fn minute_of(at: Timestamp) -> (Timestamp, Timestamp) {
    const MINUTE_US: i64 = 60_000_000;
    let start = at.micros().div_euclid(MINUTE_US).saturating_mul(MINUTE_US);
    (
        Timestamp::from_micros(start),
        Timestamp::from_micros(start.saturating_add(MINUTE_US)),
    )
}

/// Asks the record of `at` (its own second, or its minute's means past the raw retention), in requests of at most
/// [`MAX_QUERY_IDS`] series; nothing when the catalogue holds no label series. A newer second replaces the request
/// in flight, whose answers are then ignored.
pub fn ask(app: &mut App, at: Timestamp, scope: Scope) {
    let ids: Vec<SeriesId> = app
        .model
        .series
        .values()
        .filter(|s| wanted(s.metric()))
        .map(|s| s.id)
        .collect();
    if ids.is_empty() {
        app.timeline.second.asked = None;
        return;
    }
    let (from, to) = match scope {
        Scope::Second => (
            at,
            Timestamp::from_micros(at.micros().saturating_add(1_000_000)),
        ),
        Scope::Minute => minute_of(at),
    };
    let mut pending = Vec::new();
    for chunk in ids.chunks(MAX_QUERY_IDS) {
        let request = app.request_id();
        let query = SeriesQuery {
            ids: chunk.to_vec(),
            from,
            to,
            px: 1,
        };
        pending.push(request);
        app.send(match scope {
            Scope::Second => Command::Query { request, query },
            Scope::Minute => Command::QueryMeans { request, query },
        });
    }
    app.timeline.second.asked = Some(Asked {
        at,
        scope,
        pending,
        values: Vec::new(),
        past_raw: false,
    });
}
// ------------------------------------------------------------------------------------------------------------
// Rows

/// One row of the block: the resource, its name, its score (0-1) and, for a second's own record, its role.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreRow {
    pub kind: ResourceKind,
    pub entity: EntityKey,
    pub name: String,
    pub full: String,
    pub score: f64,
    pub role: Option<Role>,
}

impl ScoreRow {
    /// The role in words: "limiter", "on", "not counted", "not saturated" (the classifier's "off", by the one word of
    /// that state, [`NOT_SATURATED`]; item 318, review m3: the row had no word, while the legend and the fold named
    /// the state).
    pub fn role_word(&self) -> Option<&'static str> {
        match self.role? {
            Role::Dominant => Some("limiter"),
            Role::On => Some("on"),
            Role::Excluded => Some("not counted"),
            Role::Off => Some(NOT_SATURATED_WORD),
        }
    }

    /// Whether the resource is on (dominant, on, or on but not counted).
    pub fn is_on(&self) -> bool {
        matches!(self.role, Some(Role::On | Role::Excluded | Role::Dominant))
    }
}

/// The block of one record: the rows in their order, then the names of the resources left out.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Saturation {
    pub rows: Vec<ScoreRow>,
    /// Resources with a score that get no row (below 0.4 and off): the "Not saturated" fold. A resource without a
    /// score this second is not listed (item 302).
    pub off: Vec<String>,
}

/// The place of a resource in the catalogue order: CPU (all cores), CPU (single thread), memory, each GPU and its
/// VRAM, then the others by kind and entity.
pub(super) fn catalogue_rank(kind: ResourceKind, entity: &EntityKey) -> (u8, String, u8) {
    let e = entity.as_str().to_owned();
    match kind {
        ResourceKind::CpuAll => (0, String::new(), 0),
        ResourceKind::Cpu1T => (1, String::new(), 0),
        ResourceKind::Mem => (2, String::new(), 0),
        ResourceKind::Gpu => (3, e, 0),
        ResourceKind::Vram => (3, e, 1),
        other => (4 + other as u8, e, 0),
    }
}

/// The full name of the resource `kind` on `entity`, as the Limited-by lane and Explain's verdict name it (BC-2999):
/// the kind's word with its device ([`DeviceNames::resource_device`]: "GPU AMD Radeon RX 9070", "Disk D:
/// ST8000DM004-2CX188 (HDD)", "Disk CBM Flash Disk" for a drive the inventory does not list, "Network Wi-Fi"), the
/// word alone for the CPU, memory, commit and memory bandwidth. A device the window knows by an identifier only reads
/// as its kind: in a list (`place`, its place among the resources of its kind there, from 1) a GPU by its PCI ids,
/// which name a model and not a unit ("GPU 1002:7550"), any other by its place ("Disk 2", "Network adapter 1");
/// alone, by the word ("Network"). Never by the entity key, which holds a drive's serial number and an adapter's
/// interface GUID.
pub fn resource_name(
    kind: ResourceKind,
    entity: &EntityKey,
    devices: &DeviceNames,
    place: Option<usize>,
) -> String {
    let word = glossary::resource(kind);
    if let Some(device) = devices.resource_device(kind, entity.as_str()) {
        return format!("{word} {device}");
    }
    let Some(n) = place else {
        return word.to_owned();
    };
    match kind {
        ResourceKind::Gpu | ResourceKind::Vram => {
            match crate::ui::device_names::gpu_pci_id(entity.as_str()) {
                Some(pci) => format!("{word} {pci}"),
                None => format!("{word} {n}"),
            }
        }
        ResourceKind::Disk => format!("{word} {n}"),
        ResourceKind::Net => format!("Network adapter {n}"),
        _ => word.to_owned(),
    }
}

/// A resource's names in a list: `name` for its row, its entry or its lane, `full` for its hover text.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub name: String,
    pub full: String,
}

/// The names of the resources `list` shown together, in its order (the rows and the not-saturated list of one second,
/// the score lanes of a range; BC-2999): `full` by [`resource_name`] with each one's place among those of its kind,
/// an adapter's among the catalogue's adapters when the catalogue tells it for each adapter of the list
/// ([`DeviceNames::adapter_number`]: the number Measurements and the resource lanes give it, item 302); `name` the
/// kind's word alone when the list holds one resource of the kind (item 282), else a drive the inventory lists with
/// drive letters by its letters and medium when no other has that label ("Disk D: (HDD)", as its resource lane reads,
/// LD-08), else `full`.
pub fn resource_names(list: &[(ResourceKind, &EntityKey)], devices: &DeviceNames) -> Vec<Named> {
    resource_names_shown(list, &vec![true; list.len()], devices)
}

/// [`resource_names`] where `shown` tells which resources of `list` are on screen (item 323): the kind's word alone is
/// used when one resource of the kind is shown (a discrete GPU next to an integrated one without a score this second
/// reads "GPU"), while `full` keeps each one's place in the whole list.
pub fn resource_names_shown(
    list: &[(ResourceKind, &EntityKey)],
    shown: &[bool],
    devices: &DeviceNames,
) -> Vec<Named> {
    let count = |kind: ResourceKind| {
        list.iter()
            .zip(shown.iter().chain(std::iter::repeat(&true)))
            .filter(|((k, _), s)| *k == kind && **s)
            .count()
    };
    let labels: Vec<Option<String>> = list
        .iter()
        .map(|(kind, entity)| match kind {
            ResourceKind::Disk => devices.disk_label(entity.as_str()),
            _ => None,
        })
        .collect();
    let by_catalogue = list
        .iter()
        .filter(|(k, _)| *k == ResourceKind::Net)
        .all(|(_, e)| devices.adapter_number(e.as_str()).is_some());
    list.iter()
        .enumerate()
        .zip(&labels)
        .map(|((i, (kind, entity)), label)| {
            let place = match kind {
                ResourceKind::Net if by_catalogue => devices.adapter_number(entity.as_str()),
                _ => None,
            }
            .unwrap_or_else(|| list.iter().take(i + 1).filter(|(k, _)| k == kind).count());
            let full = resource_name(*kind, entity, devices, Some(place));
            let name = match label {
                _ if count(*kind) == 1 => glossary::resource(*kind).to_owned(),
                Some(l) if labels.iter().filter(|o| o.as_ref() == Some(l)).count() == 1 => {
                    l.clone()
                }
                _ => full.clone(),
            };
            Named { name, full }
        })
        .collect()
}

/// Whether a GPU's entity is an integrated GPU (the inventory says so).
fn integrated(entity: &EntityKey, devices: &DeviceNames) -> bool {
    crate::ui::device_names::gpu_pci_id(entity.as_str())
        .is_some_and(|pci| devices.is_integrated_gpu(&pci))
}

/// The rows of `resources`: a row for CPU (all cores), CPU (single thread), memory and each discrete GPU and its
/// VRAM whenever they have a score; memory bandwidth only while on (its score is inferred, 1 while a rule holds);
/// any other resource (commit, disks, adapters, an integrated GPU or one the inventory no longer lists) only while on
/// or at [`OFF_LEVEL`] and above. Past
/// the raw retention (`minute`) no role is known: a resource other than the first ones gets a row at
/// [`OFF_LEVEL`] and above. Rows are sorted by score, highest first; equal scores (at the stored 0.001) keep the
/// catalogue order. The resources with a score and no row are listed in [`Saturation::off`]; a resource without a
/// score this second is left out (item 302). A device the inventory no longer lists ([`DeviceNames::lists_device`],
/// a drive unplugged since) is left out of both, unless it is the second's limiter, which the verdict names (item
/// 302, BC-2952). Names come from [`resource_names_shown`] over every resource of the record (BC-2999), the kind's word
/// alone when one resource of the kind is listed (item 323).
pub fn saturation(resources: &[StoredResource], minute: bool, devices: &DeviceNames) -> Saturation {
    let mut out = Saturation::default();
    let mut sorted: Vec<&StoredResource> = resources.iter().collect();
    sorted.sort_by_key(|r| catalogue_rank(r.kind, &r.entity));
    let list: Vec<(ResourceKind, &EntityKey)> =
        sorted.iter().map(|r| (r.kind, &r.entity)).collect();
    // Item 302: a resource without a score this second (a drive not connected, a source not read) is not listed.
    // BC-2952: whether the device is connected now is decided before any fact of the inventory is read; one the
    // inventory no longer lists is shown only as the limiter.
    let score_of =
        |r: &StoredResource| r.score.filter(|s| s.is_finite()).map(|s| s.clamp(0.0, 1.0));
    let role_of = |r: &StoredResource| if minute { None } else { r.role };
    let shown: Vec<bool> = sorted
        .iter()
        .map(|r| {
            score_of(r).is_some()
                && (devices.lists_device(r.entity.as_str()) || role_of(r) == Some(Role::Dominant))
        })
        .collect();
    let names = resource_names_shown(&list, &shown, devices);
    for ((r, named), shown) in sorted.into_iter().zip(names).zip(shown) {
        let (Some(score), true) = (score_of(r), shown) else {
            continue;
        };
        let role = role_of(r);
        let present = devices.lists_device(r.entity.as_str());
        let row = ScoreRow {
            kind: r.kind,
            entity: r.entity.clone(),
            name: named.name,
            full: named.full,
            score,
            role,
        };
        let first = match r.kind {
            ResourceKind::CpuAll | ResourceKind::Cpu1T | ResourceKind::Mem => true,
            ResourceKind::Gpu | ResourceKind::Vram => present && !integrated(&r.entity, devices),
            _ => false,
        };
        let shown = if first {
            true
        } else if r.kind == ResourceKind::MemBw && !minute {
            row.is_on()
        } else {
            row.is_on() || score >= OFF_LEVEL
        };
        if shown {
            out.rows.push(row);
        } else {
            out.off.push(row.name);
        }
    }
    // A stable sort: equal scores keep the catalogue order.
    out.rows.sort_by_key(|r| std::cmp::Reverse(milli(r.score)));
    out
}

/// A score in thousandths, the stored resolution.
fn milli(score: f64) -> i64 {
    (score * 1000.0).round() as i64
}

// ------------------------------------------------------------------------------------------------------------
// The "why" line

/// The one line under the rows that says why the verdict is not what the bars suggest, at most one, in this order: a
/// tie broken by priority, a higher bar not counted (caused by another resource, or ruled out by the frame timing),
/// frames held to vsync steps, a lead under [`CLOSE_LEAD`] when the confidence is not high (the lead is part of
/// it); and, for a second that is not limited, a resource on but
/// not counted. `None` otherwise, and past the raw retention.
pub fn why_line(
    state: Option<State>,
    reason: Option<LabelReason>,
    rows: &[ScoreRow],
    p: &crate::ui::format::FormatProfile,
    confidence: Option<f64>,
) -> Option<String> {
    let dominant = rows.iter().find(|r| r.role == Some(Role::Dominant));
    let on_others = || {
        rows.iter()
            .filter(move |r| r.is_on() && r.role != Some(Role::Dominant))
    };
    let not_counted = |r: &ScoreRow| match r.role {
        Some(Role::Excluded) => "is caused by another resource",
        _ => "is ruled out by the frame timing",
    };
    match (state?, dominant) {
        (State::Limited, Some(d)) => {
            if reason == Some(LabelReason::TieBreak) {
                let other = on_others()
                    .filter(|r| (r.score - d.score).abs() <= 0.05 + 1e-9)
                    .max_by(|a, b| a.score.total_cmp(&b.score))?;
                return Some(format!(
                    "Tie with {} at {}, broken by priority.",
                    other.name,
                    p.number(d.score, 2)
                ));
            }
            if let Some(higher) = on_others()
                .filter(|r| milli(r.score) > milli(d.score))
                .max_by(|a, b| a.score.total_cmp(&b.score))
            {
                return Some(format!(
                    "{} scores higher but {}.",
                    higher.name,
                    not_counted(higher)
                ));
            }
            if reason == Some(LabelReason::VsyncQuantised) {
                return Some("The frame rate is held to vsync steps.".to_owned());
            }
            let next = rows
                .iter()
                .filter(|r| r.role != Some(Role::Dominant))
                .max_by(|a, b| a.score.total_cmp(&b.score))?;
            let lead = d.score - next.score;
            let unsure = confidence.is_some_and(|c| {
                perfy_analyze::label::class(c) != perfy_analyze::label::ConfidenceClass::High
            });
            // Item 323: only a lead that shows as positive at the two decimals printed; a limiter level with or
            // below the next row leads nothing.
            let shown = (lead * 100.0).round() >= 1.0;
            (unsure && shown && lead < CLOSE_LEAD)
                .then(|| format!("Leads {} by {}.", next.name, p.number(lead, 2)))
        }
        (State::Unconstrained | State::Capped, _) => {
            let on = on_others().max_by(|a, b| a.score.total_cmp(&b.score))?;
            Some(format!("{} is on but {}.", on.name, not_counted(on)))
        }
        _ => None,
    }
}
// ------------------------------------------------------------------------------------------------------------
// Drawing

/// The widest name column of the rows, in points.
const NAME_MAX: f32 = 135.0;
/// The role words of the rows ([`ScoreRow::role_word`]): the word column is as wide as the widest (BC-3249: a
/// fixed 75-point column was narrower than "not saturated", and the rows ran past the panel).
const ROLE_WORDS: [&str; 4] = ["limiter", "on", "not counted", NOT_SATURATED_WORD];
/// The narrowest bar, in points.
const BAR_MIN: f32 = 60.0;
/// The opacity of the previous second's rows while the explained second's record is pending.
const PENDING_OPACITY: f32 = 0.35;
/// The space between two rows, in points.
const ROW_GAP: f32 = 3.0;

/// The value of a row's node and its hover text: "0.97, limiter", "0.12", "0.42, minute mean".
pub fn row_value(row: &ScoreRow, minute: bool, p: &crate::ui::format::FormatProfile) -> String {
    let score = p.number(row.score, 2);
    match (minute, row.role_word()) {
        (true, _) => format!("{score}, minute mean"),
        (false, Some(word)) => format!("{score}, {word}"),
        (false, None) => score,
    }
}

/// The family colour of a row's resource, as its lane and the legend draw it (DEC-130).
pub fn row_colour(kind: ResourceKind, dark: bool) -> Color32 {
    let (family, second) = family_of(kind);
    family.colour(second, dark)
}

/// The family of a resource kind and whether it is the family's second shade (DEC-130, `timeline::resource_family`).
fn family_of(kind: ResourceKind) -> (crate::ui::palette::Family, bool) {
    super::resource_family(kind.name()).unwrap_or((crate::ui::palette::Family::Cpu, false))
}

/// Draws the block: the heading (its scale in the hover text), one row per resource (its node "Explain score
/// <name>"), then the fold "Not saturated (n)", collapsed by default, with the list "Explain not saturated" inside
/// (item 302). `pending`: the rows are the previous second's, drawn faint until the new record arrives.
pub fn show(
    ui: &mut egui::Ui,
    block: &Saturation,
    minute: bool,
    pending: bool,
    p: &crate::ui::format::FormatProfile,
) {
    let heading = if minute {
        format!("{HEADING} (minute means)")
    } else {
        HEADING.to_owned()
    };
    crate::ui::widgets::named_value(ui, "Explain saturation", &heading, true)
        .on_hover_text(HEADING_HOVER);
    let dark = ui.visuals().dark_mode;
    let width = ui.available_width();
    let name_width = block
        .rows
        .iter()
        .map(|r| super::text_width(ui, &r.name))
        .fold(0.0, f32::max)
        .min(NAME_MAX);
    let spacing = ui.spacing().item_spacing.x;
    let role_width = if minute {
        0.0
    } else {
        ROLE_WORDS
            .iter()
            .map(|w| super::text_width(ui, w))
            .fold(0.0, f32::max)
    };
    let bar_width = (width - name_width - role_width - 2.0 * spacing).max(BAR_MIN);
    for row in &block.rows {
        // BC-2955: the row's identity is its resource, not its place, which changes with the scores.
        ui.push_id(
            ("explain-score", row.kind.name(), row.entity.as_str()),
            |ui| {
                let height = ui.text_style_height(&egui::TextStyle::Body);
                // Rows one text line high, close together.
                ui.spacing_mut().interact_size.y = height;
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                ui.horizontal(|ui| {
                    let opacity = if pending { PENDING_OPACITY } else { 1.0 };
                    let text = ui.visuals().text_color().gamma_multiply(opacity);
                    // The name in its column, left-aligned and cut with "…" when longer (the full name on hover).
                    let (slot, named) = ui
                        .allocate_exact_size(egui::vec2(name_width, height), egui::Sense::hover());
                    let galley = egui::WidgetText::from(RichText::new(&row.name)).into_galley(
                        ui,
                        Some(egui::TextWrapMode::Truncate),
                        name_width,
                        egui::TextStyle::Body,
                    );
                    if ui.is_rect_visible(slot) {
                        let at = egui::pos2(slot.left(), slot.center().y - galley.size().y / 2.0);
                        ui.painter().galley(at, galley, text);
                    }
                    named.on_hover_text(&row.full);
                    let (rect, response) =
                        ui.allocate_exact_size(egui::vec2(bar_width, height), egui::Sense::hover());
                    let value = row_value(row, minute, p);
                    response.widget_info(|| {
                        let mut info = egui::WidgetInfo::labeled(
                            egui::Role::Unknown,
                            true,
                            format!("Explain score {}", row.name),
                        );
                        info.current_text_value = Some(value.clone());
                        info
                    });
                    if ui.is_rect_visible(rect) {
                        let track = egui::Rect::from_min_max(
                            egui::pos2(rect.left(), rect.center().y - 4.0),
                            egui::pos2(rect.right(), rect.center().y + 4.0),
                        );
                        let painter = ui.painter();
                        painter.rect_filled(track, 1.0, ui.visuals().extreme_bg_color);
                        // The track's edge, as the lanes' plot has one: on the light theme the track is the card's white.
                        painter.rect_stroke(
                            track,
                            1.0,
                            ui.visuals().widgets.noninteractive.bg_stroke,
                            egui::StrokeKind::Outside,
                        );
                        let mut filled = track;
                        filled.set_width(track.width() * row.score.clamp(0.0, 1.0) as f32);
                        painter.rect_filled(
                            filled,
                            1.0,
                            row_colour(row.kind, dark).gamma_multiply(opacity),
                        );
                        let x = track.left() + track.width() * ON_LEVEL as f32;
                        painter.line_segment(
                            [
                                egui::pos2(x, rect.top() + 1.0),
                                egui::pos2(x, rect.bottom() - 1.0),
                            ],
                            egui::Stroke::new(1.0, text),
                        );
                    }
                    response.on_hover_text(format!("{}: {value}", row.full));
                    // Item 334: a row not saturated draws no word (its bar says it, and its hover and value keep
                    // the word), so that "not saturated" on screen is the fold alone.
                    if let Some(word) = row.role_word().filter(|_| !minute && row.is_on()) {
                        ui.label(RichText::new(word).color(text));
                    } else if !minute {
                        // The word's column keeps the width of the longest word, so that the panel does not change
                        // width from one second to the next with the roles.
                        ui.add_space(role_width);
                    }
                });
            },
        );
    }
    if !block.off.is_empty() {
        // Item 302: the list was a line "Off: ..." under the rows. A fold of its own id, so that it stays open or
        // closed from one second to the next whatever its count.
        let fold = egui::CollapsingHeader::new(format!("{NOT_SATURATED} ({})", block.off.len()))
            .id_salt("explain-not-saturated")
            .default_open(false)
            .show(ui, |ui| {
                crate::ui::widgets::named_value(
                    ui,
                    "Explain not saturated",
                    &block.off.join(", "),
                    false,
                );
            });
        // egui gives the header no expanded state: AccessKit reads it from here.
        let id = fold.header_response.id;
        let open = egui::collapsing_header::CollapsingState::load(ui.ctx(), id)
            .is_some_and(|s| s.is_open());
        ui.ctx()
            .accesskit_node_builder(id, |node| node.set_expanded(open));
        fold.header_response.on_hover_text(if minute {
            NOT_SATURATED_MINUTE_HOVER
        } else {
            NOT_SATURATED_HOVER
        });
    }
}

// ------------------------------------------------------------------------------------------------------------
// The verdict of the second's record

/// The headroom line of a capped second and its hover text.
pub const HEADROOM_HOVER: &str = "The share of the frame time that the busier of the CPU and the GPU left unused \
                                  (1 - the busier one's time / the frame time).";

/// The verdict of a second from its own record (`label`): its state, the limiter (the resource whose role is
/// limiter; named as the run names it when the run's limiter is of the same kind, else by [`resource_name`], never
/// by its entity key), the second's own confidence
/// ("low confidence (42 %): few signals" when coverage made it low), its workload, tags and, while capped, the
/// frame headroom. `None` for a record without a state (an unlabelled second, a minute's means), whose verdict
/// stays the run's.
pub fn record_verdict(
    label: &StoredLabel,
    run: Option<&TimelineRun>,
    p: &FormatProfile,
    devices: &DeviceNames,
) -> Option<Verdict> {
    let state = label.state?;
    let limiter = (state == State::Limited).then(|| {
        let dominant = label
            .resources
            .iter()
            .find(|r| r.role == Some(Role::Dominant))?;
        let from_run = run
            .and_then(|r| r.limiter.as_ref())
            .filter(|l| l.as_str().split(' ').next() == Some(dominant.kind.name()));
        Some(match from_run {
            Some(l) => super::resource_text(l.as_str(), devices).0,
            None => resource_name(dominant.kind, &dominant.entity, devices, None),
        })
    });
    let confidence = label
        .confidence
        .filter(|c| c.is_finite())
        .map(|c| c.clamp(0.0, 1.0) as f32);
    let mut limit = glossary::with_confidence(
        glossary::limit_phrase(state, label.reason, limiter.flatten().as_deref()),
        super::confidence_text(confidence, p),
    );
    if label.reason == Some(LabelReason::LowCoverage) {
        limit.push_str(": few signals");
    }
    let workload = match label.workload {
        // Item 458 (b): "No workload" alone, not "Workload: No workload".
        Some(w) if state != State::Idle => format!("Workload: {}", glossary::workload(w)),
        _ => "No workload".to_owned(),
    };
    let tags: Vec<String> = label
        .tags
        .iter()
        .map(|t| super::tag_name(t.name(), devices.cpu()))
        .collect();
    let headroom = label
        .headroom
        .filter(|h| h.is_finite() && state == State::Capped)
        .map(|h| {
            format!(
                "Frame headroom: {}",
                super::percent(p, h.clamp(0.0, 1.0) * 100.0)
            )
        });
    Some(Verdict {
        workload,
        limit,
        limit_hover: None,
        tags: (!tags.is_empty()).then(|| format!("Tags: {}", tags.join(", "))),
        reason: None,
        headroom,
    })
}

#[cfg(test)]
#[path = "scores_tests.rs"]
mod tests;
