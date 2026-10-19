//! Units and per-series resolutions.
//!
//! Every stored value is in one of these units (SI or metric-compatible; never imperial). Values are
//! stored as integers counting LSBs of a per-series [`Resolution`], chosen as max(sensor LSB, analysis
//! step) — see docs/design/storage.md.

/// Physical unit of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Unit {
    /// Dimensionless fraction, 0 to 1 (utilisation; displayed as %).
    Ratio = 1,
    Celsius = 2,
    Watt = 3,
    Joule = 4,
    Volt = 5,
    Ampere = 6,
    Hertz = 7,
    Byte = 8,
    BytePerSecond = 9,
    Second = 10,
    /// A plain count (threads, instances).
    Count = 11,
    /// Events per second (page faults, context switches).
    PerSecond = 12,
    /// Fan and pump speed.
    RevolutionsPerMinute = 13,
    /// Received signal strength (Wi-Fi RSSI).
    DecibelMilliwatt = 14,
}

const ALL_UNITS: [Unit; 14] = [
    Unit::Ratio,
    Unit::Celsius,
    Unit::Watt,
    Unit::Joule,
    Unit::Volt,
    Unit::Ampere,
    Unit::Hertz,
    Unit::Byte,
    Unit::BytePerSecond,
    Unit::Second,
    Unit::Count,
    Unit::PerSecond,
    Unit::RevolutionsPerMinute,
    Unit::DecibelMilliwatt,
];

impl Unit {
    /// Display symbol (used in CSV headers as `name [symbol]`).
    pub const fn symbol(self) -> &'static str {
        match self {
            Unit::Ratio => "1",
            Unit::Celsius => "°C",
            Unit::Watt => "W",
            Unit::Joule => "J",
            Unit::Volt => "V",
            Unit::Ampere => "A",
            Unit::Hertz => "Hz",
            Unit::Byte => "B",
            Unit::BytePerSecond => "B/s",
            Unit::Second => "s",
            Unit::Count => "count",
            Unit::PerSecond => "1/s",
            Unit::RevolutionsPerMinute => "rpm",
            Unit::DecibelMilliwatt => "dBm",
        }
    }

    /// Stable numeric code used in storage and on the wire.
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<Unit> {
        ALL_UNITS.iter().copied().find(|u| u.code() == code)
    }

    pub fn from_symbol(symbol: &str) -> Option<Unit> {
        ALL_UNITS.iter().copied().find(|u| u.symbol() == symbol)
    }

    pub fn all() -> &'static [Unit] {
        &ALL_UNITS
    }
}

/// Result of quantizing one value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantized {
    /// In range: the nearest integer count of LSBs.
    Value(i64),
    /// Out of the representable range: saturated (the sample gets the CLAMPED flag).
    Clamped(i64),
    /// NaN or infinite: no value (the sample is invalid).
    Invalid,
}

/// The value of one least-significant bit of a series, in the series unit. Always finite and positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolution(f64);

/// Largest magnitude (in LSBs) a quantized value may take; leaves headroom for delta arithmetic.
pub const MAX_QUANTUM: i64 = 1 << 62;

impl Resolution {
    pub fn new(lsb: f64) -> Option<Resolution> {
        (lsb.is_finite() && lsb > 0.0).then_some(Resolution(lsb))
    }

    pub fn lsb(self) -> f64 {
        self.0
    }

    /// Rounds `value` to the nearest multiple of the LSB.
    pub fn quantize(self, value: f64) -> Quantized {
        if !value.is_finite() {
            return Quantized::Invalid;
        }
        let q = (value / self.0).round();
        if q > MAX_QUANTUM as f64 {
            Quantized::Clamped(MAX_QUANTUM)
        } else if q < -(MAX_QUANTUM as f64) {
            Quantized::Clamped(-MAX_QUANTUM)
        } else {
            Quantized::Value(q as i64)
        }
    }

    /// Converts an integer count of LSBs back to the unit.
    pub fn dequantize(self, q: i64) -> f64 {
        q as f64 * self.0
    }
}

/// Picowatt-hours (Windows energy meter interface) to joules: 1 pWh = 3.6e-9 J.
pub fn picowatt_hours_to_joules(pwh: u64) -> f64 {
    pwh as f64 * 3.6e-9
}

/// Tenths of a degree Celsius (D3DKMT adapter temperature) to degrees Celsius.
pub fn deci_celsius_to_celsius(deci: i64) -> f64 {
    deci as f64 / 10.0
}

/// Kelvin (NVMe composite temperature) to degrees Celsius.
pub fn kelvin_to_celsius(kelvin: f64) -> f64 {
    kelvin - 273.15
}

/// Units of 100 ns (Windows FILETIME and kernel times) to seconds.
pub fn hundred_ns_to_seconds(ticks: u64) -> f64 {
    ticks as f64 * 1e-7
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    #[test]
    fn codes_and_symbols_round_trip() {
        for &u in Unit::all() {
            assert_eq!(Unit::from_code(u.code()), Some(u));
            assert_eq!(Unit::from_symbol(u.symbol()), Some(u));
        }
        assert_eq!(Unit::from_code(0), None);
        assert_eq!(Unit::from_symbol("degF"), None);
    }

    #[test]
    fn resolution_rejects_non_positive_and_non_finite() {
        assert!(Resolution::new(0.0).is_none());
        assert!(Resolution::new(-0.1).is_none());
        assert!(Resolution::new(f64::NAN).is_none());
        assert!(Resolution::new(f64::INFINITY).is_none());
        assert!(Resolution::new(0.1).is_some());
    }

    #[test]
    fn quantize_error_is_at_most_half_an_lsb() {
        check("quantize-error-bound", 20_000, |rng, _| {
            let lsb = [0.001, 0.1, 1.0, 1024.0, 1e6][rng.below(5) as usize];
            let res = Resolution::new(lsb).ok_or("valid lsb")?;
            let value = (rng.unit_f64() - 0.5) * 2.0e9;
            match res.quantize(value) {
                Quantized::Value(q) => {
                    let err = (res.dequantize(q) - value).abs();
                    // Half an LSB plus floating-point slack relative to the magnitude.
                    let bound = lsb / 2.0 + value.abs() * 4.0 * f64::EPSILON;
                    if err <= bound {
                        Ok(())
                    } else {
                        Err(format!("value {value} lsb {lsb}: error {err} > {bound}"))
                    }
                }
                other => Err(format!("unexpected {other:?} for {value}")),
            }
        });
    }

    #[test]
    fn non_finite_is_invalid_and_huge_is_clamped() {
        let res = Resolution::new(0.001).expect("valid");
        assert_eq!(res.quantize(f64::NAN), Quantized::Invalid);
        assert_eq!(res.quantize(f64::NEG_INFINITY), Quantized::Invalid);
        assert_eq!(res.quantize(1e300), Quantized::Clamped(MAX_QUANTUM));
        assert_eq!(res.quantize(-1e300), Quantized::Clamped(-MAX_QUANTUM));
        assert_eq!(res.quantize(-0.0004), Quantized::Value(0));
    }

    #[test]
    fn conversions_match_reference_values() {
        // 1 Wh = 1e12 pWh = 3600 J.
        assert!((picowatt_hours_to_joules(1_000_000_000_000) - 3600.0).abs() < 1e-9);
        assert_eq!(deci_celsius_to_celsius(330), 33.0);
        assert!((kelvin_to_celsius(315.0) - 41.85).abs() < 1e-9);
        assert!((hundred_ns_to_seconds(10_000_000) - 1.0).abs() < 1e-12);
    }
}
