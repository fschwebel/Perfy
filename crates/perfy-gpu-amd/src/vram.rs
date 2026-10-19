//! Whether an ADLX "MB" value means 10^6 or 2^20 bytes, settled against a byte count from D3DKMT
//! (`docs/design/sensors.md` §5.4, M0b.6). The two readings differ by 4.86 %, so a reference within
//! [`TOLERANCE`] of one and beyond twice that from the other decides; anything else stays undecided.

/// Largest relative difference accepted for the matching reading.
pub const TOLERANCE: f64 = 0.015;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MbUnit {
    /// 2^20 bytes.
    Mib,
    /// 10^6 bytes.
    Mb,
    Undecided,
}

impl MbUnit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mib => "MiB",
            Self::Mb => "MB",
            Self::Undecided => "undecided",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Comparison {
    /// The ADLX value read as MiB, in bytes.
    pub as_mib: u64,
    /// The ADLX value read as MB, in bytes.
    pub as_mb: u64,
    pub reference: u64,
    /// Relative difference of each reading from the reference.
    pub error_mib: f64,
    pub error_mb: f64,
    pub unit: MbUnit,
}

fn relative(value: u64, reference: u64) -> f64 {
    if reference == 0 {
        return f64::INFINITY;
    }
    (value as f64 - reference as f64).abs() / reference as f64
}

/// Compares `adlx_mb` (an ADLX "MB" value) with `reference` bytes.
pub fn compare(adlx_mb: u64, reference: u64) -> Comparison {
    let as_mib = adlx_mb.saturating_mul(1 << 20);
    let as_mb = adlx_mb.saturating_mul(1_000_000);
    let error_mib = relative(as_mib, reference);
    let error_mb = relative(as_mb, reference);
    let unit = if error_mib <= TOLERANCE && error_mb > 2.0 * TOLERANCE {
        MbUnit::Mib
    } else if error_mb <= TOLERANCE && error_mib > 2.0 * TOLERANCE {
        MbUnit::Mb
    } else {
        MbUnit::Undecided
    };
    Comparison {
        as_mib,
        as_mb,
        reference,
        error_mib,
        error_mb,
        unit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The RX 9070: D3DKMT dedicated segment 16,974,905,344 B; registry `qwMemorySize`
    /// 17,095,983,104 B = 16,304 MiB exactly (sensors.md §5.1).
    #[test]
    fn a_mib_total_is_recognised_against_the_dedicated_segment() {
        let c = compare(16_304, 16_974_905_344);
        assert_eq!(c.unit, MbUnit::Mib);
        assert_eq!(c.as_mib, 17_095_983_104);
    }

    #[test]
    fn a_decimal_total_is_recognised() {
        assert_eq!(compare(16_975, 16_974_905_344).unit, MbUnit::Mb);
    }

    #[test]
    fn values_between_the_readings_or_far_from_both_stay_undecided() {
        // 2.4 % above the reference as MB and 2.4 % below it as MiB.
        assert_eq!(compare(1_000, 1_024_000_000).unit, MbUnit::Undecided);
        assert_eq!(compare(1_000, 5_000_000_000).unit, MbUnit::Undecided);
        assert_eq!(compare(0, 0).unit, MbUnit::Undecided);
        assert_eq!(compare(u64::MAX, 1).unit, MbUnit::Undecided);
    }
}
