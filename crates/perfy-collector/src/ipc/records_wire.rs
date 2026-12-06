//! `QueryRecords` (protocol 9, item 479, DEC-251; ipc.md §6.3): for each group of series, when its component last
//! changed (the newest inventory change event of the component's facts, `perfy_store::record::last_changes`) and the
//! highest 1-minute mean of the group's sum since then (`perfy_store::record::minute_record`): over the minutes of
//! `[start, now)`, where `start` is the latest of the change, the oldest sample of the group's series and 366 days
//! before `now` (the collector's clock). Read on the query pool as one of the caller's costly store reads, under the
//! query timeout and its interrupt, like the other history reads.
//!
//! Bounds: the wire caps a query at 4 groups and 32 series ([`perfy_wire::records`]); the change events are read
//! newest first, at most `perfy_store::record::MAX_CHANGE_SCAN`; the minutes are read one day of one series at a time,
//! at most 367 days each. A series that is not in the catalogue is refused (`UnknownSeries`) before any of it.

use super::handlers::{Refusal, internal, open_shared};
use perfy_model::identity::SeriesId;
use perfy_model::inventory::{ADAPTER_FIELDS, DRIVE_FIELDS, PROCESSOR_GPU_FIELDS};
use perfy_model::log::Logger;
use perfy_model::time::Timestamp;
use perfy_store::query::{QUERY_MAX, QUERY_MIN};
use perfy_store::record::MAX_SPAN_US;
use perfy_store::shared_open::SharedOpenBlock;
use perfy_wire::records::{Component, GroupRecord, MinuteRecord, Records, RecordsQuery};
use perfy_wire::ui::ErrorCode;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// The inventory facts whose change starts a record of `component` again.
pub fn fields(component: Component) -> &'static [&'static str] {
    match component {
        Component::Drives => &DRIVE_FIELDS,
        Component::NetworkAdapters => &ADAPTER_FIELDS,
        Component::ProcessorAndGraphics => &PROCESSOR_GPU_FIELDS,
    }
}

/// An f64 mean as a finite f32 (saturated; a value that is not a number, which a sum of finite means never is, as 0).
fn f32_of(v: f64) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    }
}

/// The `Records` reply to `q` as of `now`. A group whose minutes cannot be read (a series without its sample group, a
/// failed read) gets no record, and `log` says why, while the other groups are answered (R479-F3, AGENTS.md section
/// 15); a read stopped by the request's time-out is the request's error.
pub fn records(
    db: &Path,
    shared: &Arc<SharedOpenBlock>,
    q: &RecordsQuery,
    now: Timestamp,
    log: &Logger,
) -> Result<Records, Refusal> {
    let view = open_shared(db, shared)?;
    let first: BTreeMap<SeriesId, Option<Timestamp>> = view
        .series()
        .map_err(internal)?
        .iter()
        .map(|e| (e.id, e.first_ts))
        .collect();
    if let Some(unknown) = q
        .groups
        .iter()
        .flat_map(|g| &g.ids)
        .find(|id| !first.contains_key(id))
    {
        return Err((
            ErrorCode::UnknownSeries,
            format!("series {} is not in the catalogue", unknown.0),
        ));
    }
    let sets: Vec<&[&str]> = q.groups.iter().map(|g| fields(g.component)).collect();
    let now = now.clamp(QUERY_MIN, QUERY_MAX);
    let changes = view.last_changes(&sets, now).map_err(internal)?;
    let oldest = Timestamp::from_micros(now.micros().saturating_sub(MAX_SPAN_US)).max(QUERY_MIN);
    let mut groups = Vec::with_capacity(q.groups.len());
    // The changes are those at or before `now` (a change after a clock set back is not read).
    for (group, since) in q.groups.iter().zip(changes) {
        let data = group
            .ids
            .iter()
            .filter_map(|id| first.get(id).copied().flatten())
            .min();
        let start = [Some(oldest), since, data]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or(oldest);
        let record = if start < now {
            match view.minute_record(&group.ids, start, now) {
                Ok(record) => record,
                Err(e) if e.is_interrupt() => return Err(internal(e)),
                Err(e) => {
                    log.warn(
                        "records",
                        &format!(
                            "the record of a group of {} series was not read: {e}",
                            group.ids.len()
                        ),
                    );
                    None
                }
            }
        } else {
            None
        };
        groups.push(GroupRecord {
            since,
            record: record.map(|r| MinuteRecord {
                at: r.at,
                mean: f32_of(r.mean),
            }),
        });
    }
    Ok(Records { groups })
}

#[cfg(test)]
#[path = "records_wire_tests.rs"]
mod tests;
