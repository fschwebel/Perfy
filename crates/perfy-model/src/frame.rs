//! Sample flags, sample groups and per-tick frames.

use crate::identity::SeriesId;
use crate::time::{TickGrid, Timestamp};
use std::fmt;

/// Per-sample quality flags (a stored bitset; values are stable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SampleFlags(u8);

impl SampleFlags {
    pub const NONE: SampleFlags = SampleFlags(0);
    /// A cumulative counter restarted or wrapped unexpectedly; this delta is not comparable.
    pub const RESET: SampleFlags = SampleFlags(1);
    /// The value was outside the representable range and saturated.
    pub const CLAMPED: SampleFlags = SampleFlags(2);
    /// No fresh reading arrived for this tick; the last value was not repeated.
    pub const STALE: SampleFlags = SampleFlags(4);
    /// The reading arrived more than the tolerated time after the scheduled tick.
    pub const LATE: SampleFlags = SampleFlags(8);
    /// The value is derived or interpolated rather than measured.
    pub const ESTIMATED: SampleFlags = SampleFlags(16);
    /// The source reported an error for this reading: the read failed, so there is no value.
    pub const SOURCE_ERROR: SampleFlags = SampleFlags(32);
    /// The read succeeded but gave nonsense (DEC-125): a value outside the metric's physical range
    /// ([`crate::metrics::plausible_range`]), or a non-finite one. A finite value is kept as read (so the UI can
    /// show it, tagged); a NaN or an infinity has no value. Analytics, rollups, charts and advice ignore every
    /// sample with this flag ([`Sample::usable`]). Added before the v1 freeze; data written earlier never has it.
    pub const IMPLAUSIBLE: SampleFlags = SampleFlags(64);

    const ALL_BITS: u8 = 0b0111_1111;

    /// Every flag this build knows: [`SampleFlags::from_bits`] accepts exactly the combinations of these bits. A test
    /// generator draws its flags under this mask, so that a flag added later is drawn too (BC-3428).
    pub const ALL: SampleFlags = SampleFlags(Self::ALL_BITS);

    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Rejects unknown bits, so that stored flags always mean what this version understands.
    pub const fn from_bits(bits: u8) -> Option<SampleFlags> {
        if bits & !Self::ALL_BITS == 0 {
            Some(SampleFlags(bits))
        } else {
            None
        }
    }

    pub const fn contains(self, other: SampleFlags) -> bool {
        self.0 & other.0 == other.0
    }

    #[must_use]
    pub const fn with(self, other: SampleFlags) -> SampleFlags {
        SampleFlags(self.0 | other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether a value with these flags may be used by analytics, rollups, charts and advice (DEC-125: not
    /// IMPLAUSIBLE).
    pub const fn is_usable(self) -> bool {
        !self.contains(SampleFlags::IMPLAUSIBLE)
    }

    /// The value a consumer may use: `value` unless `self` marks it IMPLAUSIBLE.
    pub fn usable(self, value: Option<f64>) -> Option<f64> {
        value.filter(|_| self.is_usable())
    }
}

/// Identifies a group of series sampled on the same tick grid (they share one timestamp column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub u16);

/// A sample group and its schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleGroup {
    pub id: GroupId,
    pub grid: TickGrid,
}

/// One sample: `None` means no valid value for this tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub value: Option<f64>,
    pub flags: SampleFlags,
}

impl Sample {
    /// The value analytics, rollups, charts and advice may use: none for an IMPLAUSIBLE sample (DEC-125).
    pub fn usable(&self) -> Option<f64> {
        self.flags.usable(self.value)
    }
}

/// All samples of one group for one scheduled tick, ordered by series id.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupFrame {
    pub group: GroupId,
    pub tick: Timestamp,
    pub samples: Vec<(SeriesId, Sample)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    /// The tick is not on the group's grid.
    OffGrid,
    /// The same series appears twice in one frame.
    DuplicateSeries(SeriesId),
    /// A value marked valid is NaN or infinite.
    NonFiniteValue(SeriesId),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::OffGrid => f.write_str("tick is not on the group's grid"),
            FrameError::DuplicateSeries(s) => write!(f, "series {} appears twice", s.0),
            FrameError::NonFiniteValue(s) => write!(f, "series {} has a non-finite value", s.0),
        }
    }
}

impl std::error::Error for FrameError {}

/// Builds a [`GroupFrame`], enforcing its invariants.
#[derive(Debug)]
pub struct FrameBuilder {
    frame: GroupFrame,
}

impl FrameBuilder {
    pub fn new(group: SampleGroup, tick: Timestamp) -> Result<FrameBuilder, FrameError> {
        if !group.grid.is_on_grid(tick) {
            return Err(FrameError::OffGrid);
        }
        Ok(FrameBuilder {
            frame: GroupFrame {
                group: group.id,
                tick,
                samples: Vec::new(),
            },
        })
    }

    pub fn push(
        &mut self,
        series: SeriesId,
        value: Option<f64>,
        flags: SampleFlags,
    ) -> Result<(), FrameError> {
        if value.is_some_and(|v| !v.is_finite()) {
            return Err(FrameError::NonFiniteValue(series));
        }
        if self.frame.samples.iter().any(|(s, _)| *s == series) {
            return Err(FrameError::DuplicateSeries(series));
        }
        self.frame.samples.push((series, Sample { value, flags }));
        Ok(())
    }

    pub fn finish(mut self) -> GroupFrame {
        self.frame.samples.sort_by_key(|(s, _)| *s);
        self.frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> SampleGroup {
        SampleGroup {
            id: GroupId(1),
            grid: TickGrid::new(1_000_000).expect("period"),
        }
    }

    #[test]
    fn flags_round_trip_and_reject_unknown_bits() {
        let f = SampleFlags::RESET.with(SampleFlags::LATE);
        assert!(f.contains(SampleFlags::RESET) && f.contains(SampleFlags::LATE));
        assert!(!f.contains(SampleFlags::CLAMPED));
        assert_eq!(SampleFlags::from_bits(f.bits()), Some(f));
        assert_eq!(SampleFlags::from_bits(0b1000_0000), None);
        assert!(SampleFlags::NONE.is_empty());
    }

    /// DEC-125: bit 6 is IMPLAUSIBLE, every earlier bit keeps its value, and data written before (no bit 6)
    /// decodes unchanged.
    #[test]
    fn implausible_is_bit_6_and_every_older_combination_still_decodes() {
        assert_eq!(SampleFlags::IMPLAUSIBLE.bits(), 64);
        for bits in 0..64u8 {
            assert_eq!(
                SampleFlags::from_bits(bits).map(SampleFlags::bits),
                Some(bits)
            );
            let f = SampleFlags::from_bits(bits | 64).expect("with IMPLAUSIBLE");
            assert!(f.contains(SampleFlags::IMPLAUSIBLE));
        }
        assert_eq!(SampleFlags::from_bits(0x80), None);
    }

    /// BC-3428: `ALL` holds every named flag, and `from_bits` accepts a byte exactly when its bits are in `ALL`.
    #[test]
    fn all_holds_every_flag_and_bounds_what_from_bits_accepts() {
        for flag in [
            SampleFlags::RESET,
            SampleFlags::CLAMPED,
            SampleFlags::STALE,
            SampleFlags::LATE,
            SampleFlags::ESTIMATED,
            SampleFlags::SOURCE_ERROR,
            SampleFlags::IMPLAUSIBLE,
        ] {
            assert!(SampleFlags::ALL.contains(flag), "{flag:?}");
        }
        for bits in 0..=u8::MAX {
            assert_eq!(
                SampleFlags::from_bits(bits).is_some(),
                bits & !SampleFlags::ALL.bits() == 0,
                "{bits:#010b}"
            );
        }
    }

    #[test]
    fn implausible_samples_have_no_usable_value() {
        let kept = Sample {
            value: Some(900.0),
            flags: SampleFlags::IMPLAUSIBLE.with(SampleFlags::LATE),
        };
        assert_eq!(kept.usable(), None);
        let fine = Sample {
            value: Some(45.0),
            flags: SampleFlags::LATE.with(SampleFlags::CLAMPED),
        };
        assert_eq!(fine.usable(), Some(45.0));
    }

    #[test]
    fn builder_sorts_and_enforces_invariants() {
        let mut b = FrameBuilder::new(group(), Timestamp::from_secs(5)).expect("on grid");
        b.push(SeriesId(3), Some(1.5), SampleFlags::NONE)
            .expect("ok");
        b.push(SeriesId(1), None, SampleFlags::STALE).expect("ok");
        assert_eq!(
            b.push(SeriesId(3), Some(2.0), SampleFlags::NONE),
            Err(FrameError::DuplicateSeries(SeriesId(3)))
        );
        assert_eq!(
            b.push(SeriesId(4), Some(f64::NAN), SampleFlags::NONE),
            Err(FrameError::NonFiniteValue(SeriesId(4)))
        );
        let frame = b.finish();
        let ids: Vec<u32> = frame.samples.iter().map(|(s, _)| s.0).collect();
        assert_eq!(ids, [1, 3]);
    }

    #[test]
    fn off_grid_ticks_are_rejected() {
        assert_eq!(
            FrameBuilder::new(group(), Timestamp::from_micros(1_500_000)).err(),
            Some(FrameError::OffGrid)
        );
    }
}
