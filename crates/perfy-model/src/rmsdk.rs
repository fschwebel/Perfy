//! The judgement of a Ryzen Master SDK record (sensors.md §3.4): which records are readings, and which of their
//! values a record of readings keeps. The broker's `rmsdk` helper judges each record it reads, and the store's
//! one-time repair (`perfy-store` `rmsdk_repair`) judges the records stored before that judgement existed, with the
//! same function.
//!
//! Rule (2026-11-16, item 301): a record that holds any physically impossible value is not readings and is refused
//! whole, since one impossible value shows that the SDK did not fill the record. A value of exactly 0 is the one
//! exception: the shim zeroes `CPUParameters` before each call, so a field the SDK did not fill reads 0, which the
//! record then drops (item 292); and a CPU may report a limit it does not have as 0 (#152), which drops that limit.
//!
//! [`judge`] applies, in this order:
//! 1. The limits below [`MIN_LIMIT`] (#152): a PPT limit below it, two or more limits below it, or a single other
//!    limit below it that is not 0 refuse the record ([`Refusal::LowLimit`], the first one named); a single limit
//!    of 0 other than the PPT limit is dropped.
//! 2. The readings (item 292): a record whose every reading present is 0 is refused ([`Refusal::Unfilled`]),
//!    whatever its limits and clock settings.
//! 3. Every other value (item 301): a limit above the ceiling of its unit ([`MAX_LIMIT_W`], [`MAX_LIMIT_A`],
//!    [`MAX_LIMIT_C`]) refuses the record ([`Refusal::HighLimit`]); a reading or clock setting of exactly 0 is
//!    dropped; any other reading or clock setting outside its physical range ([`Field::range`]), or a value that is
//!    not finite, refuses the record ([`Refusal::OutOfRange`]).
//!
//! The order decides only which reason a refused record gives: a record of zeros beside an impossible limit is
//! [`Refusal::Unfilled`] (the helper skips it, item 292 review L1), a record with a PPT limit of 0.2 W is
//! [`Refusal::LowLimit`] (a failed read, #152).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

/// Fields per record.
pub const COUNT: usize = 16;

/// The version of the judgement. Raised when it refuses or drops more, so that the store's one-time repair of the
/// records stored before (`perfy-store` `rmsdk_repair`) runs again with the new judgement. Raised as well by the
/// change that makes the broker refuse more (its helper applies checks 1 and 2 today): the repair judges only the
/// records stored before the first start of its build, and the broker stored the later ones (`perfy-broker` test
/// `the_repair_version_is_raised_when_the_broker_refuses_more`).
pub const VERSION: u32 = 1;

/// The fields of a record, in the order of the shim's record of `GetCPUParameters` (the broker's
/// `perfy_wire::broker::RmField::ALL`, whose variants carry the same names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// `dTemperature`: Tctl, °C.
    Temperature,
    /// `fPPTValue`, W.
    PptValue,
    /// `fPPTLimit`, W.
    PptLimit,
    /// `fTDCValue_VDD`, A.
    TdcValue,
    /// `fTDCLimit_VDD`, A.
    TdcLimit,
    /// `fEDCValue_VDD`, A.
    EdcValue,
    /// `fEDCLimit_VDD`, A.
    EdcLimit,
    /// `fcHTCLimit`, °C.
    HtcLimit,
    /// `dPeakCoreVoltage`, V.
    PeakCoreVoltage,
    /// `dAvgCoreVoltage`, V.
    AvgCoreVoltage,
    /// `dSocVoltage`, V.
    SocVoltage,
    /// `dPeakSpeed`, MHz.
    PeakSpeed,
    /// `fVDDCR_VDD_Power`, W.
    VddPower,
    /// `fVDDCR_SOC_Power`, W.
    SocPower,
    /// `fFCLKP0Freq`, MHz.
    FclkFreq,
    /// `fCCLK_Fmax`, MHz.
    CclkFmax,
}

/// The fields in record order.
pub const FIELDS: [Field; COUNT] = [
    Field::Temperature,
    Field::PptValue,
    Field::PptLimit,
    Field::TdcValue,
    Field::TdcLimit,
    Field::EdcValue,
    Field::EdcLimit,
    Field::HtcLimit,
    Field::PeakCoreVoltage,
    Field::AvgCoreVoltage,
    Field::SocVoltage,
    Field::PeakSpeed,
    Field::VddPower,
    Field::SocPower,
    Field::FclkFreq,
    Field::CclkFmax,
];

/// What a field holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// What the SDK measures.
    Reading,
    /// A limit the CPU is held to: PPT, TDC, EDC or cHTC.
    Limit,
    /// A clock setting: the fabric clock at P0 or the highest core clock. Not a reading, so a record of zeros with its
    /// clock settings filled is still not readings.
    Setting,
}

/// The least value of a limit (W, A, °C): no CPU has a PPT, TDC, EDC or cHTC limit below it (a handheld's PPT limit
/// is several watts; #152).
pub const MIN_LIMIT: f64 = 1.0;

/// The highest PPT limit a record holds, W: ten times the highest setting found, the PPT limit of 1 000 W that boards
/// set for PBO limits "Motherboard" *(forum reports)*. A limit is a configuration value, and "unlimited" settings
/// read high (the store's limit range goes to 1e9, DEC-125), so the ceiling sits far above every setting found and
/// refuses only values no setting reaches: the limits stored beside other values on 2026-11-06 and 2026-11-10
/// (5.0e4 A, 1.8e6 A, 7.8e8 W) lie above it. A false refusal would be systematic, since limits rarely change.
pub const MAX_LIMIT_W: f64 = 10_000.0;

/// The highest TDC or EDC limit a record holds, A: the PPT limit's ceiling in amperes (10 000 W at a core voltage of
/// 1 V), since no TDC or EDC setting of PBO "Motherboard" or range accepted by a BIOS is documented.
pub const MAX_LIMIT_A: f64 = 10_000.0;

/// The highest cHTC limit a record holds, °C: silicon shuts down far below 200 °C (a CPU throttles at its highest
/// junction temperature, about 100 °C). It is the bound of the store's temperature range (`cpu.tctl`).
pub const MAX_LIMIT_C: f64 = 200.0;

/// Hz per MHz: the SDK gives its clocks in MHz, the catalogue's clock range is in Hz.
const HZ_PER_MHZ: f64 = 1e6;

impl Field {
    /// The position of the field in a record.
    pub fn index(self) -> usize {
        FIELDS.iter().position(|f| *f == self).unwrap_or(0)
    }

    /// What the field holds.
    pub const fn kind(self) -> Kind {
        match self {
            Field::PptLimit | Field::TdcLimit | Field::EdcLimit | Field::HtcLimit => Kind::Limit,
            Field::FclkFreq | Field::CclkFmax => Kind::Setting,
            _ => Kind::Reading,
        }
    }

    /// The name a refusal's detail gives the field (printable ASCII).
    pub const fn name(self) -> &'static str {
        match self {
            Field::Temperature => "Tctl",
            Field::PptValue => "PPT",
            Field::PptLimit => "PPT limit",
            Field::TdcValue => "TDC",
            Field::TdcLimit => "TDC limit",
            Field::EdcValue => "EDC",
            Field::EdcLimit => "EDC limit",
            Field::HtcLimit => "HTC limit",
            Field::PeakCoreVoltage => "peak core voltage",
            Field::AvgCoreVoltage => "avg core voltage",
            Field::SocVoltage => "SoC voltage",
            Field::PeakSpeed => "peak core clock",
            Field::VddPower => "VDD power",
            Field::SocPower => "SoC power",
            Field::FclkFreq => "FCLK",
            Field::CclkFmax => "Fmax",
        }
    }

    /// The unit of the field's values (printable ASCII).
    pub const fn unit(self) -> &'static str {
        match self {
            Field::Temperature | Field::HtcLimit => "C",
            Field::PptValue | Field::PptLimit | Field::VddPower | Field::SocPower => "W",
            Field::TdcValue | Field::TdcLimit | Field::EdcValue | Field::EdcLimit => "A",
            Field::PeakCoreVoltage | Field::AvgCoreVoltage | Field::SocVoltage => "V",
            Field::PeakSpeed | Field::FclkFreq | Field::CclkFmax => "MHz",
        }
    }

    /// The metric the collector stores the field as (source `rmsdk`, `perfy-collector` `broker_client::SERIES`):
    /// 10 of the 16 fields; the others are judged by the broker only.
    pub const fn metric(self) -> Option<&'static str> {
        match self {
            Field::Temperature => Some("cpu.tctl"),
            Field::PptValue => Some("cpu.ppt"),
            Field::PptLimit => Some("cpu.ppt.limit"),
            Field::TdcValue => Some("cpu.tdc"),
            Field::TdcLimit => Some("cpu.tdc.limit"),
            Field::EdcValue => Some("cpu.edc"),
            Field::EdcLimit => Some("cpu.edc.limit"),
            Field::HtcLimit => Some("cpu.htc.limit"),
            Field::PeakCoreVoltage => Some("cpu.voltage.core"),
            Field::SocVoltage => Some("cpu.voltage.soc"),
            Field::AvgCoreVoltage
            | Field::PeakSpeed
            | Field::VddPower
            | Field::SocPower
            | Field::FclkFreq
            | Field::CclkFmax => None,
        }
    }

    /// The field stored as `metric` (source `rmsdk`).
    pub fn from_metric(metric: &str) -> Option<Field> {
        FIELDS.into_iter().find(|f| f.metric() == Some(metric))
    }

    /// The values a running CPU's record may hold in this field, inclusive. A limit lies from [`MIN_LIMIT`] to the
    /// ceiling of its unit. A reading or a clock setting lies within the physical range the store applies to its
    /// quantity (DEC-125, `metrics::plausible_range`): Tctl -40 to 200 °C; the PPT, VDD and SoC powers 0 to 3 000
    /// W; the TDC and EDC currents 0 to 3 000 A; the core voltages 0 to 3 V; the SoC voltage 0.5 to 2 V (DEC-181);
    /// the clocks 0 to 15 000 MHz. A quantity the catalogue has no range for (none today) has no bound.
    pub fn range(self) -> (f64, f64) {
        // `per`: catalogue units per field unit (an exact power of ten, so the bounds divide exactly).
        let catalogued = |metric: &str, per: f64| {
            crate::metrics::plausible_range(metric)
                .map_or((f64::NEG_INFINITY, f64::INFINITY), |r| {
                    (r.min / per, r.max / per)
                })
        };
        match self {
            Field::PptLimit => (MIN_LIMIT, MAX_LIMIT_W),
            Field::TdcLimit | Field::EdcLimit => (MIN_LIMIT, MAX_LIMIT_A),
            Field::HtcLimit => (MIN_LIMIT, MAX_LIMIT_C),
            Field::Temperature => catalogued("cpu.tctl", 1.0),
            Field::PptValue => catalogued("cpu.ppt", 1.0),
            Field::VddPower | Field::SocPower => catalogued("cpu.power.core", 1.0),
            Field::TdcValue => catalogued("cpu.tdc", 1.0),
            Field::EdcValue => catalogued("cpu.edc", 1.0),
            Field::PeakCoreVoltage | Field::AvgCoreVoltage => catalogued("cpu.voltage.core", 1.0),
            Field::SocVoltage => catalogued("cpu.voltage.soc", 1.0),
            Field::PeakSpeed | Field::FclkFreq | Field::CclkFmax => {
                catalogued("cpu.freq.effective", HZ_PER_MHZ)
            }
        }
    }
}

/// The values of a record in [`FIELDS`] order. `None`: absent (the SDK's -1, or a field the store does not hold).
pub type Values = [Option<f64>; COUNT];

/// Why a record is not readings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Refusal {
    /// A limit below [`MIN_LIMIT`] that the record cannot drop: the PPT limit, the first of two or more such limits, or
    /// a single other one that is not 0 (#152).
    LowLimit(Field, f64),
    /// Every reading present is 0: the SDK did not fill the record (item 292).
    Unfilled,
    /// A limit above the ceiling of its unit (item 301).
    HighLimit(Field, f64),
    /// A reading or a clock setting outside its physical range, or a value that is not finite (item 301).
    OutOfRange(Field, f64),
}

/// The start of every refusal's detail.
pub const NOT_READINGS: &str = "not readings (";

/// The longest detail of a refusal, in bytes: the broker's status detail holds 64 printable ASCII characters, and
/// puts `GetCPUParameters: ` (18) before it.
pub const MAX_DETAIL: usize = 46;

impl Refusal {
    /// The field the refusal names (none for [`Refusal::Unfilled`]).
    pub fn field(&self) -> Option<Field> {
        match self {
            Refusal::LowLimit(f, _) | Refusal::HighLimit(f, _) | Refusal::OutOfRange(f, _) => {
                Some(*f)
            }
            Refusal::Unfilled => None,
        }
    }

    /// The detail: printable ASCII, at most [`MAX_DETAIL`] bytes, starting with [`NOT_READINGS`]: `not readings
    /// (every reading 0)` or the field with its value, `not readings (PPT limit 0.2 W)`, in scientific notation
    /// from 10^4 on (`not readings (EDC limit 9.8e8 A)`).
    pub fn detail(&self) -> String {
        match self {
            Refusal::Unfilled => format!("{NOT_READINGS}every reading 0)"),
            Refusal::LowLimit(f, v) | Refusal::HighLimit(f, v) | Refusal::OutOfRange(f, v) => {
                let shown = if v.abs() < 1.0e4 {
                    format!("{v:.1}")
                } else {
                    format!("{v:.1e}")
                };
                format!("{NOT_READINGS}{} {shown} {})", f.name(), f.unit())
            }
        }
    }
}

/// The fields a record of readings drops: a reading or clock setting of exactly 0 (not filled), a single limit of 0
/// other than the PPT limit (a limit the CPU does not have).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Dropped(u16);

impl Dropped {
    /// No field dropped.
    pub const NONE: Dropped = Dropped(0);

    fn bit(field: Field) -> u16 {
        u16::try_from(field.index())
            .ok()
            .and_then(|i| 1u16.checked_shl(u32::from(i)))
            .unwrap_or(0)
    }

    /// `self` with `field` dropped too.
    #[must_use]
    pub fn with(self, field: Field) -> Dropped {
        Dropped(self.0 | Dropped::bit(field))
    }

    /// Whether `field` is dropped.
    pub fn contains(self, field: Field) -> bool {
        self.0 & Dropped::bit(field) != 0
    }

    /// Whether no field is dropped.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The dropped fields, in record order.
    pub fn fields(self) -> impl Iterator<Item = Field> {
        FIELDS.into_iter().filter(move |f| self.contains(*f))
    }
}

/// The judgement of a record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// Readings: every present field is kept, except the dropped ones.
    Keep(Dropped),
    /// Not readings: no field is kept.
    Refuse(Refusal),
}

impl Verdict {
    /// Whether the record is refused.
    pub fn is_refused(&self) -> bool {
        matches!(self, Verdict::Refuse(_))
    }
}

/// Judges a record (module documentation: the rule and the order of the checks).
pub fn judge(values: &Values) -> Verdict {
    let present = |field: Field| values.get(field.index()).copied().flatten();
    let mut dropped = Dropped::NONE;
    // 1. Limits below MIN_LIMIT (#152). `<` is false for NaN, which step 3 refuses.
    let mut low = FIELDS
        .into_iter()
        .filter(|f| f.kind() == Kind::Limit)
        .filter_map(|f| present(f).filter(|v| *v < MIN_LIMIT).map(|v| (f, v)));
    if let Some((field, value)) = low.next() {
        let only = low.next().is_none();
        if only && field != Field::PptLimit && value == 0.0 {
            dropped = dropped.with(field);
        } else {
            return Verdict::Refuse(Refusal::LowLimit(field, value));
        }
    }
    // 2. A record of zeros (item 292).
    let mut readings = FIELDS
        .into_iter()
        .filter(|f| f.kind() == Kind::Reading)
        .filter_map(present)
        .peekable();
    if readings.peek().is_some() && readings.all(|v| v == 0.0) {
        return Verdict::Refuse(Refusal::Unfilled);
    }
    // 3. Every other value (item 301).
    for field in FIELDS {
        let Some(value) = present(field) else {
            continue;
        };
        if dropped.contains(field) {
            continue;
        }
        let (min, max) = field.range();
        if !value.is_finite() {
            return Verdict::Refuse(Refusal::OutOfRange(field, value));
        }
        match field.kind() {
            // Step 1 dealt with the limits below MIN_LIMIT.
            Kind::Limit => {
                if value > max {
                    return Verdict::Refuse(Refusal::HighLimit(field, value));
                }
            }
            Kind::Reading | Kind::Setting => {
                if value == 0.0 {
                    dropped = dropped.with(field);
                } else if value < min || value > max {
                    return Verdict::Refuse(Refusal::OutOfRange(field, value));
                }
            }
        }
    }
    Verdict::Keep(dropped)
}

#[cfg(test)]
#[path = "rmsdk_tests.rs"]
mod tests;
