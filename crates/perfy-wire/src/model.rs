//! Wire encodings of the shared `perfy-model` types.
//!
//! Names and keys are re-validated with the `perfy-model` constructors, which accept only canonical
//! forms, so a decoded value always re-encodes to the same bytes.

use crate::codec::{DecodeError, EncodeError, Reader, Wire, Writer, decode_text, encode_text};
use perfy_model::frame::{GroupFrame, GroupId, Sample, SampleFlags};
use perfy_model::identity::{
    EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
};
use perfy_model::retention::Choice;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_model::time::Timestamp;
use perfy_model::units::{Resolution, Unit};

/// Longest metric name in bytes (the `perfy-model` grammar).
pub const MAX_METRIC_NAME: usize = 96;
/// Longest entity key in bytes (the `perfy-model` grammar).
pub const MAX_ENTITY_KEY: usize = 512;
/// Longest source name in bytes (the `perfy-model` grammar).
pub const MAX_SOURCE_NAME: usize = 32;
/// Longest status or error detail text in bytes.
pub const MAX_DETAIL: usize = 256;
/// Most samples in one live frame.
pub const MAX_FRAME_SAMPLES: usize = 4096;

impl Wire for ReasonCode {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.code().encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let code = u16::decode(r)?;
        ReasonCode::from_code(code).ok_or(DecodeError::UnknownTag {
            what: "reason code",
            tag: u64::from(code),
        })
    }
}

const STATUS_OK: u8 = 1;
const STATUS_DEGRADED: u8 = 2;
const STATUS_UNAVAILABLE: u8 = 3;
const STATUS_DISABLED: u8 = 4;

/// `SourceStatus`: a tag byte (1 Ok, 2 Degraded, 3 Unavailable, 4 Disabled), then the reason code and,
/// for Degraded and Unavailable, the detail text (at most [`MAX_DETAIL`] bytes).
impl Wire for SourceStatus {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            SourceStatus::Ok => w.u8(STATUS_OK),
            SourceStatus::Degraded { reason, detail } => {
                w.u8(STATUS_DEGRADED);
                reason.encode(w)?;
                encode_text(w, detail, "status detail", MAX_DETAIL)?;
            }
            SourceStatus::Unavailable { reason, detail } => {
                w.u8(STATUS_UNAVAILABLE);
                reason.encode(w)?;
                encode_text(w, detail, "status detail", MAX_DETAIL)?;
            }
            SourceStatus::Disabled { reason } => {
                w.u8(STATUS_DISABLED);
                reason.encode(w)?;
            }
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            STATUS_OK => Ok(SourceStatus::Ok),
            STATUS_DEGRADED => Ok(SourceStatus::Degraded {
                reason: ReasonCode::decode(r)?,
                detail: decode_text(r, "status detail", MAX_DETAIL)?,
            }),
            STATUS_UNAVAILABLE => Ok(SourceStatus::Unavailable {
                reason: ReasonCode::decode(r)?,
                detail: decode_text(r, "status detail", MAX_DETAIL)?,
            }),
            STATUS_DISABLED => Ok(SourceStatus::Disabled {
                reason: ReasonCode::decode(r)?,
            }),
            other => Err(DecodeError::UnknownTag {
                what: "source status",
                tag: u64::from(other),
            }),
        }
    }
}

/// A history size choice (#87): its code (1-7) in one byte; any other code is refused.
impl Wire for Choice {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(self.code());
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let code = r.u8()?;
        Choice::from_code(code).ok_or(DecodeError::UnknownTag {
            what: "retention choice",
            tag: u64::from(code),
        })
    }
}

impl Wire for Unit {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(self.code());
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let code = r.u8()?;
        Unit::from_code(code).ok_or(DecodeError::UnknownTag {
            what: "unit",
            tag: u64::from(code),
        })
    }
}

impl Wire for SeriesKind {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(*self as u8);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            1 => Ok(SeriesKind::Gauge),
            2 => Ok(SeriesKind::Delta),
            3 => Ok(SeriesKind::State),
            other => Err(DecodeError::UnknownTag {
                what: "series kind",
                tag: u64::from(other),
            }),
        }
    }
}

impl Wire for MetricName {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, self.as_str(), "metric name", MAX_METRIC_NAME)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "metric name", MAX_METRIC_NAME)?;
        MetricName::new(&text).map_err(|_| DecodeError::Invalid("metric name"))
    }
}

impl Wire for SourceName {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, self.as_str(), "source name", MAX_SOURCE_NAME)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "source name", MAX_SOURCE_NAME)?;
        SourceName::new(&text).map_err(|_| DecodeError::Invalid("source name"))
    }
}

impl Wire for EntityKey {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, self.as_str(), "entity key", MAX_ENTITY_KEY)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "entity key", MAX_ENTITY_KEY)?;
        EntityKey::parse(&text).map_err(|_| DecodeError::Invalid("entity key"))
    }
}

/// A resolution is the finite, positive `f64` value of one LSB.
impl Wire for Resolution {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.lsb().encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Resolution::new(f64::decode(r)?).ok_or(DecodeError::Invalid("resolution"))
    }
}

/// `SeriesDesc`: metric, entity, source, unit, kind, resolution, then the counter width as an option
/// (present only for 1 to 64 bits).
impl Wire for SeriesDesc {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.counter_bits.is_some_and(|b| !(1..=64).contains(&b)) {
            return Err(EncodeError::Invalid("counter bits outside 1..=64"));
        }
        self.key.metric.encode(w)?;
        self.key.entity.encode(w)?;
        self.key.source.encode(w)?;
        self.unit.encode(w)?;
        self.kind.encode(w)?;
        self.resolution.encode(w)?;
        self.counter_bits.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let key = SeriesKey {
            metric: MetricName::decode(r)?,
            entity: EntityKey::decode(r)?,
            source: SourceName::decode(r)?,
        };
        let unit = Unit::decode(r)?;
        let kind = SeriesKind::decode(r)?;
        let resolution = Resolution::decode(r)?;
        let counter_bits = Option::<u8>::decode(r)?;
        if counter_bits.is_some_and(|b| !(1..=64).contains(&b)) {
            return Err(DecodeError::Invalid("counter bits outside 1..=64"));
        }
        Ok(SeriesDesc {
            key,
            unit,
            kind,
            resolution,
            counter_bits,
        })
    }
}

impl Wire for SampleFlags {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        w.u8(self.bits());
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        SampleFlags::from_bits(r.u8()?).ok_or(DecodeError::Invalid("unknown sample flag bits"))
    }
}

/// `GroupFrame`: group id, tick, then the samples as a list of (series id, flags, optional finite
/// value), with series ids strictly increasing (the `FrameBuilder` invariant).
impl Wire for GroupFrame {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.samples.len() > MAX_FRAME_SAMPLES {
            return Err(EncodeError::TooLarge {
                what: "frame samples",
                max: MAX_FRAME_SAMPLES as u64,
            });
        }
        if !self.samples.is_sorted_by(|a, b| a.0 < b.0) {
            return Err(EncodeError::Invalid(
                "frame series ids not strictly increasing",
            ));
        }
        self.group.encode(w)?;
        self.tick.encode(w)?;
        w.varint(self.samples.len() as u64);
        for (id, sample) in &self.samples {
            id.encode(w)?;
            sample.flags.encode(w)?;
            sample.value.encode(w)?;
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let group = GroupId::decode(r)?;
        let tick = Timestamp::decode(r)?;
        let n = r.count("frame samples", MAX_FRAME_SAMPLES)?;
        let mut samples: Vec<(SeriesId, Sample)> = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            let id = SeriesId::decode(r)?;
            if samples.last().is_some_and(|(prev, _)| *prev >= id) {
                return Err(DecodeError::Invalid(
                    "frame series ids not strictly increasing",
                ));
            }
            let flags = SampleFlags::decode(r)?;
            let value = Option::<f64>::decode(r)?;
            samples.push((id, Sample { value, flags }));
        }
        Ok(GroupFrame {
            group,
            tick,
            samples,
        })
    }
}
