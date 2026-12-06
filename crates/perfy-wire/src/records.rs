//! The records of Now's tiles (v9, item 479, DEC-251; docs/design/ipc.md §6.3): `QueryRecords` asks, for each group of
//! series, the highest 1-minute mean of their sum since the group's component last changed (the inventory change
//! events of the drives, the network adapters, or the processor and graphics cards), and the `Records` reply answers
//! one entry per group, in the order asked.
//!
//! Bounds: at most [`MAX_RECORD_GROUPS`] groups of 1 to [`MAX_RECORD_GROUP_IDS`] series each, strictly increasing
//! within a group (no series twice: a sum would count it twice), and at most [`MAX_RECORD_IDS`] series in all, which
//! bounds the minute rollups one request makes the service read (one day of each series per step, at most 366 days).
//! A record's minute starts at or after the change it follows.

use crate::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, encode_list, wire_enum,
};
use perfy_model::identity::SeriesId;
use perfy_model::time::Timestamp;

/// Most groups in one `QueryRecords`.
pub const MAX_RECORD_GROUPS: usize = 4;
/// Most series in one group of `QueryRecords`.
pub const MAX_RECORD_GROUP_IDS: usize = 16;
/// Most series in one `QueryRecords`, over all its groups.
pub const MAX_RECORD_IDS: usize = 32;

wire_enum! {
    /// The component of the machine whose inventory changes start a record again (append-only).
    pub enum Component: u8, "component" {
        /// The drives (`perfy_model::inventory::DRIVE_FIELDS`).
        Drives = 1,
        /// The network adapters (`perfy_model::inventory::ADAPTER_FIELDS`).
        NetworkAdapters = 2,
        /// The processor and the graphics cards (`perfy_model::inventory::PROCESSOR_GPU_FIELDS`).
        ProcessorAndGraphics = 3,
    }
}

/// One group of `QueryRecords`: the series added up minute by minute (1 to [`MAX_RECORD_GROUP_IDS`], strictly
/// increasing), and the component whose last change starts the record.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecordGroup {
    pub component: Component,
    pub ids: Vec<SeriesId>,
}

fn group_valid(g: &RecordGroup) -> Result<(), &'static str> {
    if g.ids.is_empty() {
        return Err("a record group without a series");
    }
    if !g.ids.is_sorted_by(|a, b| a < b) {
        return Err("record group ids not strictly increasing");
    }
    Ok(())
}

impl Wire for RecordGroup {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        group_valid(self).map_err(EncodeError::Invalid)?;
        self.component.encode(w)?;
        encode_list(w, &self.ids, "record group ids", MAX_RECORD_GROUP_IDS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let g = RecordGroup {
            component: Component::decode(r)?,
            ids: decode_list(r, "record group ids", MAX_RECORD_GROUP_IDS)?,
        };
        group_valid(&g).map_err(DecodeError::Invalid)?;
        Ok(g)
    }
}

/// `QueryRecords{groups}`: 1 to [`MAX_RECORD_GROUPS`] groups, at most [`MAX_RECORD_IDS`] series in all.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RecordsQuery {
    pub groups: Vec<RecordGroup>,
}

fn query_valid(q: &RecordsQuery) -> Result<(), &'static str> {
    if q.groups.is_empty() {
        return Err("a records query without a group");
    }
    let ids = q
        .groups
        .iter()
        .fold(0usize, |n, g| n.saturating_add(g.ids.len()));
    if ids > MAX_RECORD_IDS {
        return Err("more than 32 series in a records query");
    }
    Ok(())
}

impl Wire for RecordsQuery {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        query_valid(self).map_err(EncodeError::Invalid)?;
        encode_list(w, &self.groups, "record groups", MAX_RECORD_GROUPS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let q = RecordsQuery {
            groups: decode_list(r, "record groups", MAX_RECORD_GROUPS)?,
        };
        query_valid(&q).map_err(DecodeError::Invalid)?;
        Ok(q)
    }
}

/// The highest minute of a group: its start (on the minute grid) and the sum of the series' means over it (finite,
/// in the series' SI unit).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinuteRecord {
    pub at: Timestamp,
    pub mean: f32,
}

impl Wire for MinuteRecord {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.at.encode(w)?;
        self.mean.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(MinuteRecord {
            at: Timestamp::decode(r)?,
            mean: f32::decode(r)?,
        })
    }
}

/// The answer for one group: when its component last changed (`None`: no change recorded, the record covers the whole
/// minute history the service keeps, at most 366 days), and its highest minute since then (`None`: no minute with
/// half a minute of samples), which starts at or after that change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroupRecord {
    pub since: Option<Timestamp>,
    pub record: Option<MinuteRecord>,
}

fn record_valid(g: &GroupRecord) -> Result<(), &'static str> {
    match (g.since, g.record) {
        (Some(since), Some(r)) if r.at < since => Err("a record before the change it follows"),
        _ => Ok(()),
    }
}

impl Wire for GroupRecord {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        record_valid(self).map_err(EncodeError::Invalid)?;
        self.since.encode(w)?;
        self.record.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let g = GroupRecord {
            since: Option::decode(r)?,
            record: Option::decode(r)?,
        };
        record_valid(&g).map_err(DecodeError::Invalid)?;
        Ok(g)
    }
}

/// The `Records` reply: one entry per group of the query, in its order (at most [`MAX_RECORD_GROUPS`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Records {
    pub groups: Vec<GroupRecord>,
}

impl Wire for Records {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_list(w, &self.groups, "group records", MAX_RECORD_GROUPS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Records {
            groups: decode_list(r, "group records", MAX_RECORD_GROUPS)?,
        })
    }
}
