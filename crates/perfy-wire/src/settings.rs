//! The settings messages of the UI pipe (protocol 7; docs/design/ipc.md §6.2-§6.4; #87, #88, DEC-183 to DEC-185):
//! the `Settings` reply, which `Settings`, `SetRetention` and `SetRecording` are answered with. It carries how much
//! history the service keeps ([`Choice`], codes 1-7), the shortening still in its grace (RS-1) with what it will
//! delete, whether recording is stopped and since when, the reason a settings file was rejected (RS-4), and the
//! history profile measured on this PC, from which the window states the size each choice reaches.
//!
//! Every value has one encoding: the recording state is one tagged value, a pending change has no copy of the new
//! choice (it is the reply's), and the texts are bounded.

use crate::codec::{DecodeError, EncodeError, Reader, Wire, Writer, decode_text, encode_text};
use crate::model::MAX_DETAIL;
use perfy_model::retention::Choice;
use perfy_model::time::Timestamp;

/// Longest settings error text in bytes (as a status detail).
pub const MAX_SETTINGS_ERROR: usize = MAX_DETAIL;

/// A share of 1 (all the time recorded) in permille.
pub const PERMILLE_ONE: u32 = 1000;

/// Whether the service records (DEC-184).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recording {
    /// Tag 1.
    On,
    /// Tag 2: stopped from Settings at `since` (the collector's clock when the stop was stored).
    Stopped { since: Timestamp },
}

const RECORDING_ON: u8 = 1;
const RECORDING_STOPPED: u8 = 2;

impl Wire for Recording {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            Recording::On => {
                w.u8(RECORDING_ON);
                Ok(())
            }
            Recording::Stopped { since } => {
                w.u8(RECORDING_STOPPED);
                since.encode(w)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            RECORDING_ON => Ok(Recording::On),
            RECORDING_STOPPED => Ok(Recording::Stopped {
                since: Timestamp::decode(r)?,
            }),
            other => Err(DecodeError::UnknownTag {
                what: "recording state",
                tag: u64::from(other),
            }),
        }
    }
}

/// A shortening in its grace (RS-1): until the first daily run at or after `not_before`, the service still keeps
/// what `kept` keeps; that run, at `at`, deletes per tier the data before the given UTC midnight (`None`: the tier
/// loses nothing). The store's `retention::PendingDeletion` of the change from `kept` to the reply's choice. Undo
/// is a `SetRetention` back to `kept`.
///
/// Rules (both directions): `not_before <= at`, and every boundary is at or before `at`; in the reply, `kept`
/// keeps more than the reply's choice (a higher code: the tiers grow with the code).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingChange {
    pub kept: Choice,
    pub not_before: Timestamp,
    /// The daily run that deletes.
    pub at: Timestamp,
    /// Raw samples and process data.
    pub raw_before: Option<Timestamp>,
    /// Minute rollups.
    pub minute_before: Option<Timestamp>,
    /// Hour rollups, events, episodes, sessions and process aggregates (everything but the inventory, RS-2).
    pub history_before: Option<Timestamp>,
}

/// v8 (item 219): the oldest data the store holds per retention tier, so that the window asks before a shortening
/// only when it deletes something (`None`: the tier holds nothing). A tier's time is a row's time as the retention job
/// compares it with its cutoff: raw samples and process blocks by block start, minute and hour rollups by UTC day,
/// episodes and sessions by end, events, quarantined rows and System-log events by time. Every time is at or before
/// `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistorySpan {
    /// The service's clock when it read the store.
    pub now: Timestamp,
    /// Raw samples and process data.
    pub raw: Option<Timestamp>,
    /// Minute rollups (numeric and label).
    pub minute: Option<Timestamp>,
    /// Hour rollups, events, episodes, sessions, process aggregates, quarantined rows and System-log events (the
    /// inventory is kept whatever the choice). The System-log events of the 30 days before the install make it start
    /// before Perfy recorded anything.
    pub history: Option<Timestamp>,
}

fn span_valid(s: &HistorySpan) -> Result<(), &'static str> {
    if [s.raw, s.minute, s.history]
        .into_iter()
        .flatten()
        .any(|t| t > s.now)
    {
        return Err("a history span starts after its reading");
    }
    Ok(())
}

impl Wire for HistorySpan {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        span_valid(self).map_err(EncodeError::Invalid)?;
        self.now.encode(w)?;
        self.raw.encode(w)?;
        self.minute.encode(w)?;
        self.history.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let s = HistorySpan {
            now: Timestamp::decode(r)?,
            raw: Option::decode(r)?,
            minute: Option::decode(r)?,
            history: Option::decode(r)?,
        };
        span_valid(&s).map_err(DecodeError::Invalid)?;
        Ok(s)
    }
}

fn pending_valid(p: &PendingChange) -> Result<(), &'static str> {
    if p.not_before > p.at {
        return Err("a pending change runs before its grace ends");
    }
    if [p.raw_before, p.minute_before, p.history_before]
        .into_iter()
        .flatten()
        .any(|t| t > p.at)
    {
        return Err("a deletion boundary lies after its run");
    }
    Ok(())
}

impl Wire for PendingChange {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        pending_valid(self).map_err(EncodeError::Invalid)?;
        self.kept.encode(w)?;
        self.not_before.encode(w)?;
        self.at.encode(w)?;
        self.raw_before.encode(w)?;
        self.minute_before.encode(w)?;
        self.history_before.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let p = PendingChange {
            kept: Choice::decode(r)?,
            not_before: Timestamp::decode(r)?,
            at: Timestamp::decode(r)?,
            raw_before: Option::decode(r)?,
            minute_before: Option::decode(r)?,
            history_before: Option::decode(r)?,
        };
        pending_valid(&p).map_err(DecodeError::Invalid)?;
        Ok(p)
    }
}

/// The history profile measured on this PC (the store's `stats::HistoryProfile`; storage.md §9): the payload
/// bytes (before the file overhead) per recorded day of each tier, the file overhead and the share of the time recorded, each `None`
/// while unknown (no data of the tier yet). Ratios travel in permille ([`ratio_permille`], [`share_permille`]);
/// the recording share is at most [`PERMILLE_ONE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MeasuredProfile {
    /// Raw samples and process rows.
    pub raw_bytes_per_day: Option<u64>,
    /// Minute rollups (numeric and label).
    pub minute_bytes_per_day: Option<u64>,
    /// Hour rollups (numeric and label).
    pub hour_bytes_per_day: Option<u64>,
    /// Events, episodes, sessions, process aggregates and inventory snapshots.
    pub rest_bytes_per_day: Option<u64>,
    /// File bytes in use per payload byte, in permille (1130: 1.13).
    pub overhead_permille: Option<u32>,
    /// Recorded time over elapsed time in the last 30 days, in permille (0-1000).
    pub recording_permille: Option<u32>,
    /// UTC days with recorded data the profile is measured over (how far the figures can be trusted).
    pub observed_days: u32,
}

fn profile_valid(p: &MeasuredProfile) -> Result<(), &'static str> {
    if p.recording_permille.is_some_and(|s| s > PERMILLE_ONE) {
        return Err("a recording share above 1000 permille");
    }
    Ok(())
}

impl Wire for MeasuredProfile {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        profile_valid(self).map_err(EncodeError::Invalid)?;
        self.raw_bytes_per_day.encode(w)?;
        self.minute_bytes_per_day.encode(w)?;
        self.hour_bytes_per_day.encode(w)?;
        self.rest_bytes_per_day.encode(w)?;
        self.overhead_permille.encode(w)?;
        self.recording_permille.encode(w)?;
        self.observed_days.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let p = MeasuredProfile {
            raw_bytes_per_day: Option::decode(r)?,
            minute_bytes_per_day: Option::decode(r)?,
            hour_bytes_per_day: Option::decode(r)?,
            rest_bytes_per_day: Option::decode(r)?,
            overhead_permille: Option::decode(r)?,
            recording_permille: Option::decode(r)?,
            observed_days: u32::decode(r)?,
        };
        profile_valid(&p).map_err(DecodeError::Invalid)?;
        Ok(p)
    }
}

/// Whole bytes of a measured size: `None` for an unknown, negative or non-finite value; saturates at `u64::MAX`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn bytes_per_day(value: Option<f64>) -> Option<u64> {
    // `as` saturates and never panics; the checks rule out NaN and negatives.
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.round() as u64)
}

/// A non-negative ratio in permille: `None` for an unknown, negative or non-finite value; saturates at `u32::MAX`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn ratio_permille(value: Option<f64>) -> Option<u32> {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| (v * 1000.0).round() as u32)
}

/// A share (0 to 1) in permille: as [`ratio_permille`], at most [`PERMILLE_ONE`].
pub fn share_permille(value: Option<f64>) -> Option<u32> {
    ratio_permille(value).map(|p| p.min(PERMILLE_ONE))
}

/// The reply to `Settings`, `SetRetention` and `SetRecording` (the state after the change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsReply {
    /// How much history the service keeps (the last choice stored; [`Choice::KeepSummaries`] by default and after a rejected
    /// settings file, RS-4).
    pub choice: Choice,
    /// The shortening to `choice` still in its grace, if any.
    pub pending: Option<PendingChange>,
    pub recording: Recording,
    /// Why the settings file was rejected or could not be written: 1 to 256 bytes of the collector's words, which
    /// may quote external text (clients pass it through `sanitize` before display); `None` when it was read and
    /// written.
    pub error: Option<String>,
    pub profile: MeasuredProfile,
}

fn reply_valid(s: &SettingsReply) -> Result<(), &'static str> {
    if s.pending.is_some_and(|p| p.kept.code() <= s.choice.code()) {
        return Err("a pending change that does not shorten");
    }
    if s.error.as_ref().is_some_and(String::is_empty) {
        return Err("an empty settings error");
    }
    Ok(())
}

impl Wire for SettingsReply {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        reply_valid(self).map_err(EncodeError::Invalid)?;
        self.choice.encode(w)?;
        self.pending.encode(w)?;
        self.recording.encode(w)?;
        match &self.error {
            None => w.u8(0),
            Some(text) => {
                w.u8(1);
                encode_text(w, text, "settings error", MAX_SETTINGS_ERROR)?;
            }
        }
        self.profile.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let choice = Choice::decode(r)?;
        let pending = Option::decode(r)?;
        let recording = Recording::decode(r)?;
        let error = match r.u8()? {
            0 => None,
            1 => Some(decode_text(r, "settings error", MAX_SETTINGS_ERROR)?),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "option marker",
                    tag: u64::from(other),
                });
            }
        };
        let profile = MeasuredProfile::decode(r)?;
        let s = SettingsReply {
            choice,
            pending,
            recording,
            error,
            profile,
        };
        reply_valid(&s).map_err(DecodeError::Invalid)?;
        Ok(s)
    }
}
