//! The judgement of a Ryzen Master SDK record (sensors.md §3.4): which records are readings, and which of their
//! values a record of readings keeps. The broker's `rmsdk` helper judges each record it reads, and the store's
//! one-time repair (`perfy-store` `rmsdk_repair`) judges the records stored before that judgement existed, with the
//! same function.
//!
//! Rule (2026-11-16, item 301, DEC-217): a record that holds any physically impossible value is not readings and is
//! refused whole, since one impossible value shows that the SDK did not fill the record. The exceptions are the values
//! a record of readings drops: a reading or clock setting of exactly 0 in a field this machine has not reported (the
//! shim zeroes `CPUParameters` before each call, so a field the SDK did not fill reads 0, and a field a CPU does not
//! support reads 0 in every record; item 292), a single limit from 0 to below [`MIN_LIMIT`] other than the PPT limit
//! (a CPU may report a limit it does not have as 0 rather than -1; #152 review M1, as the broker's helper has dropped
//! it since),
//! and a value outside its range in one of the six fields the store does not hold ([`Field::metric`] `None`: the
//! average core voltage, the peak core clock, the VDD and SoC powers and the two clock settings; integration security
//! review M1, 2026-11-17: no stored value depends on them, and their ranges rest on 40 samples of one PC, so a range
//! that a CPU's normal value left would refuse every record of that CPU). Since 2026-11-18 a stored reading of
//! exactly 0 in a field this machine reports ([`Reported`]; item 304, DEC-220: no reading of a running CPU that
//! reports the field is 0) and a single limit below 0 other than the PPT limit (item 305, DEC-221: no setting of a
//! limit is negative, and a limit the CPU does not have reads 0 or -1) are impossible values too. Each value is
//! judged as the store keeps it: a stored field rounded to
//! the resolution of its series ([`Field::as_stored`], integration security review I1: a Tctl of 0.05 °C is stored as
//! 0 °C, so it is judged as 0); a refusal names the value as read.
//!
//! [`judge`] applies, in this order:
//! 0. The fields the store does not hold: a value other than 0 outside its range is dropped, as if absent.
//! 1. The readings (item 292): a record with a reading present, every one of them 0, is refused
//!    ([`Refusal::Unfilled`]), whatever its limits, low or high, and its clock settings.
//! 2. The limits below [`MIN_LIMIT`] (#152): a PPT limit below it, or two or more limits below it, refuse the record
//!    ([`Refusal::LowLimit`], the first one named); a single other limit below it is dropped, or refused at step 4
//!    when it is below 0.
//! 3. Every other value (item 301): a limit above the ceiling of its unit ([`MAX_LIMIT_W`], [`MAX_LIMIT_A`],
//!    [`MAX_LIMIT_C`]) refuses the record ([`Refusal::HighLimit`]); a reading or clock setting of exactly 0 is
//!    dropped, or refused at step 5 when the machine reports its field; any other reading or clock setting outside its
//!    physical range ([`Field::range`]), or a value that is not finite, refuses the record ([`Refusal::OutOfRange`]).
//! 4. The single limit below 0 of step 2 refuses the record (item 305, [`Refusal::NegativeLimit`]).
//! 5. A stored reading of exactly 0 in a field this machine reports refuses the record (item 304,
//!    [`Refusal::Zero`], the first such field named).
//!
//! The order decides which reason a refused record gives, and with it what the broker's helper does with it
//! (`perfy-broker` `rmsdk_helper`): a record of zeros is [`Refusal::Unfilled`] whatever its limits, the record of #152
//! (every value 0 beside a PPT limit of 0.2 W) among them, so that every record of zeros is skipped alike (item 292
//! follow-up review I-2); a record with readings and a PPT limit of 0.2 W is [`Refusal::LowLimit`], a failed read
//! (#152); the helper skips the records refused for any other reason as records of zeros, so a false refusal costs
//! readings and, while it lasts, one restart of the helper and `Init` of the SDK per 30 minutes (`UNFILLED_LIMIT`),
//! until two runs in a row end on the same field and the broker holds the source `NotSupported` (TM-57; integration
//! security review M1 and L1). Steps 4 and 5 come last, so a record that the judgement of version 3 refused gets the
//! same refusal: the judgement of version 4 refuses more, never otherwise ([`judge`] with [`Reported::NONE`] is that
//! of version 3 on every record without a single limit below 0 other than the PPT limit).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::units::{Quantized, Resolution};
use std::collections::VecDeque;
use std::time::Duration;

/// Fields per record.
pub const COUNT: usize = 16;

/// The version of the judgement, which the store's one-time repair of the stored records names in its marks
/// (`perfy-store` `rmsdk_repair`). Raised when the judgement refuses or drops more, or when the broker's verdicts
/// change: the repair judges only the records stored before the first start of its build, and the broker judged the
/// later ones, so a new version runs the repair again, with a cover of its own, over the records stored before it
/// (`perfy-broker` `broker::rmsdk_version_tests` compares the broker's verdicts with this judgement's and pins the
/// version). 4: a stored reading of exactly 0 in a field the machine reports refuses the record (item 304, DEC-220),
/// and so does a single limit below 0 other than the PPT limit (item 305, DEC-221; both after 0.2.850, whose repair
/// was version 3, and in one release); 3: a value outside its range in a field the store does not hold is dropped, and each stored field is
/// judged as the store keeps it (integration security review M1 and I1; the broker's verdicts change, the repair's do
/// not); 2: the broker's helper applies this judgement (item 301 integration); 1 was the repair's alone, beside a
/// helper that applied only the checks of #152 and item 292.
pub const VERSION: u32 = 4;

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
/// read high (the store's ranges of a power or current limit end at the same ceilings since item 309, ING-08), so the
/// ceiling sits far above every setting found and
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

    /// The value the store keeps of `value` in this field (integration security review I1): rounded to the resolution
    /// of the field's series (its catalogue row, which the store's writer rounds every sample to, saturated as the
    /// writer saturates it), so that the judgement of a record read and of the same record stored agree; `value` itself
    /// for a field the store does not hold, or a value that is not finite.
    pub fn as_stored(self, value: f64) -> f64 {
        let resolution = self
            .metric()
            .and_then(|metric| crate::metrics::spec(metric, "rmsdk"))
            .and_then(|spec| Resolution::new(spec.resolution));
        match resolution.map(|r| (r, r.quantize(value))) {
            Some((r, Quantized::Value(q) | Quantized::Clamped(q))) => r.dequantize(q),
            Some((_, Quantized::Invalid)) | None => value,
        }
    }

    /// Whether `value` lies in [`Field::range`], its bounds included (a value that is not finite does not).
    fn holds(self, value: f64) -> bool {
        let (min, max) = self.range();
        value.is_finite() && min <= value && value <= max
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
    /// A limit below [`MIN_LIMIT`] that the record cannot drop: the PPT limit, or the first of two or more such limits
    /// (#152).
    LowLimit(Field, f64),
    /// Every reading present is 0, at least one present: the SDK did not fill the record (item 292).
    Unfilled,
    /// A limit above the ceiling of its unit (item 301). Its detail ends with `too high`, so that a reader of the
    /// broker's state events tells it from a [`Refusal::LowLimit`] (`scripts/admin/PerfyAdmin.psm1`).
    HighLimit(Field, f64),
    /// A reading or a clock setting outside its physical range, or a value that is not finite (item 301).
    OutOfRange(Field, f64),
    /// A single limit other than the PPT limit whose stored value is below 0 (item 305): no limit setting is negative,
    /// and a CPU reports a limit it does not have as 0 or -1. Its detail ends with [`BELOW_0`], so that a reader of
    /// the broker's state events tells it from a [`Refusal::LowLimit`] (`scripts/admin/PerfyAdmin.psm1`).
    NegativeLimit(Field, f64),
    /// A stored reading of exactly 0 (as the store keeps it, [`Field::as_stored`]) in a field this machine reports
    /// ([`Reported`], item 304): its detail names the field and the value 0, `not readings (Tctl 0 C)`.
    Zero(Field),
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
            Refusal::LowLimit(f, _)
            | Refusal::HighLimit(f, _)
            | Refusal::OutOfRange(f, _)
            | Refusal::NegativeLimit(f, _) => Some(*f),
            Refusal::Zero(f) => Some(*f),
            Refusal::Unfilled => None,
        }
    }

    /// The detail: printable ASCII, at most [`MAX_DETAIL`] bytes for the refusals [`judge`] gives, starting with
    /// [`NOT_READINGS`]: `not readings (every reading 0)` or the field with its value and unit, `not readings (PPT
    /// limit 0.2 W)`, `not readings (SoC voltage 2.3 V)`, in scientific notation from 10^4 on, a limit above its
    /// ceiling with [`TOO_HIGH`]: `not readings (EDC limit 9.8e8 A too high)`, a single limit below 0 with
    /// [`BELOW_0`]: `not readings (TDC limit -2.0 A below 0)`, and a reading of 0 in a field the
    /// machine reports with the value as stored: `not readings (Tctl 0 C)` (a Tctl read as 0.05 °C is stored as 0).
    pub fn detail(&self) -> String {
        let shown = |v: f64| {
            if v.abs() < 1.0e4 {
                format!("{v:.1}")
            } else {
                format!("{v:.1e}")
            }
        };
        match self {
            Refusal::Unfilled => format!("{NOT_READINGS}every reading 0)"),
            Refusal::LowLimit(f, v) | Refusal::OutOfRange(f, v) => {
                format!("{NOT_READINGS}{} {} {})", f.name(), shown(*v), f.unit())
            }
            Refusal::HighLimit(f, v) => format!(
                "{NOT_READINGS}{} {} {}{TOO_HIGH})",
                f.name(),
                shown(*v),
                f.unit()
            ),
            Refusal::NegativeLimit(f, v) => format!(
                "{NOT_READINGS}{} {} {}{BELOW_0})",
                f.name(),
                shown(*v),
                f.unit()
            ),
            Refusal::Zero(f) => format!("{NOT_READINGS}{} 0 {})", f.name(), f.unit()),
        }
    }
}

/// What the detail of a [`Refusal::HighLimit`] puts after the value and its unit.
pub const TOO_HIGH: &str = " too high";

/// What the detail of a [`Refusal::NegativeLimit`] puts after the value and its unit (item 305).
pub const BELOW_0: &str = " below 0";

/// The fields a record of readings drops: a reading or clock setting of exactly 0 in a field the machine has not
/// reported (not filled, or not supported), a single limit from 0 to below [`MIN_LIMIT`] other than the PPT limit (a
/// limit the CPU does not have, #152 review M1).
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

/// The stored readings this machine reports (item 304, DEC-220): the fields in which a reading of exactly 0 refuses a
/// record ([`Refusal::Zero`]). Only the six readings the store keeps can be reported ([`Reported::can_hold`]: Tctl,
/// the PPT power, the TDC and EDC currents, the peak core and SoC voltages); the six fields the store does not keep
/// and the limits keep their own rules.
///
/// Why: the shim zeroes the SDK's record before each call, so a field the SDK did not fill reads 0, and a field a CPU
/// does not support reads 0 in every record (refusing those would refuse every record of that CPU). A field that a
/// record of readings has given a value other than 0 is one this CPU supports, and none of these readings of a
/// running CPU is 0: the package draws power and current while it runs the very call, its cores and SoC are powered,
/// and the stored resolutions (0.125 °C, 0.1 W, 0.1 A, 0.001 V) keep only values below half a step at 0. A Tctl of
/// 0 °C needs sub-ambient cooling; a CPU held there loses the records read within half a step of 0 °C (a Tctl that
/// stays inside that step for 30 minutes would hold the source, which no cooling holds that still). The development
/// PC's stored records (2026-10-19 to 2026-11-18, about 1.1 million) hold no reading of 0 outside the four days of
/// SDK failures (2026-11-06, 2026-11-08 to 2026-11-10).
///
/// Who decides: the broker, from the records of readings of its process ([`Learner`]: enough of them, passed to each
/// helper start, the held field forgotten when the source is held `NotSupported`, and a field un-learned when its
/// zeros come and go among readings); the store's repair, from the stored `rmsdk` samples ([`Reported::with`] for each
/// field with a usable sample other than 0), so that it never refuses a record for a field whose every stored sample
/// is 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Reported(u16);

impl Reported {
    /// No field reported: a reading of 0 is dropped, as by the judgement of version 3.
    pub const NONE: Reported = Reported(0);

    /// Whether `field` can be reported: a reading the store keeps.
    pub fn can_hold(field: Field) -> bool {
        field.kind() == Kind::Reading && field.metric().is_some()
    }

    /// `self` with `field` reported too (unchanged when the field cannot be, [`Reported::can_hold`]).
    #[must_use]
    pub fn with(self, field: Field) -> Reported {
        if Reported::can_hold(field) {
            Reported(self.0 | Dropped::bit(field))
        } else {
            self
        }
    }

    /// Whether `field` is reported.
    pub fn contains(self, field: Field) -> bool {
        self.0 & Dropped::bit(field) != 0
    }

    /// Whether no field is reported.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The reported fields, in record order.
    pub fn fields(self) -> impl Iterator<Item = Field> {
        FIELDS.into_iter().filter(move |f| self.contains(*f))
    }

    /// The fields reported by either set.
    #[must_use]
    pub fn union(self, other: Reported) -> Reported {
        Reported(self.0 | other.0)
    }

    /// `self` without `field`.
    #[must_use]
    pub fn without(self, field: Field) -> Reported {
        Reported(self.0 & !Dropped::bit(field))
    }

    /// The fields of `self` that `other` does not hold.
    #[must_use]
    pub fn minus(self, other: Reported) -> Reported {
        Reported(self.0 & !other.0)
    }

    /// The set as a number: bit `i` for the field at position `i` of a record (the broker passes it to a helper start
    /// as `--reported <bits>`).
    pub fn bits(self) -> u16 {
        self.0
    }

    /// The set of `bits` ([`Reported::bits`]); `None` when a bit names a field that cannot be reported.
    pub fn from_bits(bits: u16) -> Option<Reported> {
        let all = FIELDS
            .into_iter()
            .filter(|f| Reported::can_hold(*f))
            .fold(0u16, |all, f| all | Dropped::bit(f));
        (bits & !all == 0).then_some(Reported(bits))
    }

    /// `self` with the fields that `values`, judged `verdict`, report: for a record of readings, each reading the store
    /// keeps that the record keeps (present and not dropped) with a stored value other than 0. A refused record reports
    /// nothing: its values are not readings (a garbage record's SoC voltage of 0.001 V or PPT of 4.4 W proves nothing).
    #[must_use]
    pub fn with_record(self, values: &Values, verdict: &Verdict) -> Reported {
        let Verdict::Keep(dropped) = verdict else {
            return self;
        };
        FIELDS
            .into_iter()
            .filter(|f| Reported::can_hold(*f) && !dropped.contains(*f))
            .filter(|f| {
                values
                    .get(f.index())
                    .copied()
                    .flatten()
                    .map(|v| f.as_stored(v))
                    .is_some_and(|v| v.is_finite() && v != 0.0)
            })
            .fold(self, Reported::with)
    }
}

/// The records of readings a field needs before it counts as reported ([`Learner`], item 304 follow-up review L2):
/// 600, ten minutes of the broker's samples (one a second).
pub const REPORT_RECORDS: u32 = 600;

/// The least time from the first to the last of those records ([`Learner`]).
pub const REPORT_SPAN: Duration = Duration::from_secs(600);

/// The stored readings other than 0 that a record of readings must hold to count as evidence ([`Learner`]).
pub const REPORT_READINGS: usize = 3;

/// The runs of refused zeros of a reported field, each right after a record of readings, that un-learn the field
/// within [`UNLEARN_WINDOW`] ([`Learner`], item 304 follow-up review L3).
pub const UNLEARN_RUNS: usize = 10;

/// The window of [`UNLEARN_RUNS`].
pub const UNLEARN_WINDOW: Duration = Duration::from_secs(3600);

/// How long an un-learning lasts ([`Learner`], item 304 re-review N3): a day, as the hold's daily start; the field is
/// then learned again from fresh evidence.
pub const UNLEARN_EXPIRY: Duration = Duration::from_secs(24 * 3600);

/// The most un-learnings within [`UNLEARN_EXPIRY`] ([`Learner`], item 304 re-review N3).
pub const UNLEARN_CAP: usize = 2;

/// How much evidence makes a field reported ([`Learner`]): the records of readings that give it a value other than 0,
/// and the least time from the first of them to the last. [`Evidence::PRODUCTION`] in the broker; the supervisor's tests
/// shrink it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    pub records: u32,
    pub span: Duration,
}

impl Evidence {
    /// [`REPORT_RECORDS`] over [`REPORT_SPAN`].
    pub const PRODUCTION: Evidence = Evidence {
        records: REPORT_RECORDS,
        span: REPORT_SPAN,
    };
}

/// The broker's knowledge of the fields its CPU reports (item 304, DEC-220), learned from the records it judges.
///
/// - **Learning** (follow-up review L2): a field is reported once [`Evidence::records`] records of readings, the first
///   and the last at least [`Evidence::span`] apart, gave it a stored value other than 0, counting only the records
///   that hold at least [`REPORT_READINGS`] stored readings other than 0. One record no longer makes a field reported:
///   a CPU that never fills a field would then lose its readings until the broker restarts. Production: 600 records
///   over 10 minutes. The development PC's records of readings hold the six readings; the records the SDK did not fill
///   that the judgement keeps held at most two (2026-11-08: a PPT and a TDC over 115 s; 2026-11-10: a PPT alone in
///   4 413 records over 74 minutes), so no garbage of that PC counts as evidence, and ten minutes add a margin against
///   a fuller one. A CPU that reports fewer than three of the six readings learns nothing: its zeros are dropped, as by
///   the judgement of version 3.
/// - **Un-learning** (follow-up review L3): a reported field whose zeros come and go among readings is one the CPU
///   reads as 0 at times, not garbage: [`UNLEARN_RUNS`] runs of records refused for its 0, each starting right after a
///   record of readings, within [`UNLEARN_WINDOW`], with more records of readings than such refusals in that time,
///   un-learn it: its zeros are dropped again. The SDK's failures come in runs (one run each, however long), and the
///   development PC's data holds no run of zeros right after a record of readings; ten an hour bound what a CPU with
///   intermittent zeros loses. Re-review N3: an un-learning lasts [`UNLEARN_EXPIRY`] (a day; the field is then
///   learned again from fresh evidence, as the hold's daily start looks again), and at most [`UNLEARN_CAP`] (two)
///   happen within it: a SDK that flickers field after field would otherwise un-learn Tctl, then the core voltage,
///   then the SoC voltage, for as long as the broker runs. A CPU that reads one or two of its readings as 0 at times
///   (the TDC and EDC currents of the same rail at deep idle are the likely pair) needs two; a third within a day is
///   more likely the SDK, so that field stays refused and the hold bounds its cost. So at most two of the six
///   readings let garbage zeros through at any time, each for at most a day before it is learned again.
/// - **Forgetting** (follow-up review L1): when the broker holds the source for a refused field, that field alone is
///   forgotten, so that the start ending the hold learns it again from its records.
///
/// Time is the caller's: any clock that counts from one origin.
#[derive(Debug, Clone)]
pub struct Learner {
    evidence: Evidence,
    reported: Reported,
    unlearned: Reported,
    /// Per field: when it was un-learned (re-review N3: it expires after [`UNLEARN_EXPIRY`]).
    unlearned_at: [Option<Duration>; COUNT],
    /// When the un-learnings of the last [`UNLEARN_EXPIRY`] happened (re-review N3: at most [`UNLEARN_CAP`]).
    unlearnings: VecDeque<Duration>,
    /// Per field: when the first record of evidence came, and how many.
    seen: [Option<(Duration, u32)>; COUNT],
    /// Records of readings judged, and refusals for a 0 per field.
    kept: u64,
    zeros: [u64; COUNT],
    /// Whether the last record judged was a record of readings.
    after_kept: bool,
    /// Per field: the last [`UNLEARN_RUNS`] starts of a run of refusals for its 0 (time, records of readings and
    /// refusals of the field so far).
    runs: [VecDeque<(Duration, u64, u64)>; COUNT],
}

impl Learner {
    /// A learner that knows `reported` and `unlearned` already (a helper started by a broker that learned them): the
    /// un-learnings count as made at the origin of its clock, for their expiry and the cap.
    pub fn new(evidence: Evidence, reported: Reported, unlearned: Reported) -> Learner {
        Learner {
            evidence,
            reported: reported.minus(unlearned),
            unlearned,
            unlearned_at: std::array::from_fn(|i| {
                FIELDS
                    .get(i)
                    .filter(|f| unlearned.contains(**f))
                    .map(|_| Duration::ZERO)
            }),
            unlearnings: unlearned.fields().map(|_| Duration::ZERO).collect(),
            seen: [None; COUNT],
            kept: 0,
            zeros: [0; COUNT],
            after_kept: false,
            runs: std::array::from_fn(|_| VecDeque::new()),
        }
    }

    /// The fields reported now: [`judge`] takes them.
    pub fn reported(&self) -> Reported {
        self.reported
    }

    /// The fields un-learned now: each for [`UNLEARN_EXPIRY`], after which it is learned again from fresh evidence.
    pub fn unlearned(&self) -> Reported {
        self.unlearned
    }

    /// Learns from a record judged `verdict` at `at`. Returns the field it un-learned now, if any.
    pub fn observe(&mut self, values: &Values, verdict: &Verdict, at: Duration) -> Option<Field> {
        self.expire(at);
        match verdict {
            Verdict::Keep(_) => {
                self.kept = self.kept.saturating_add(1);
                self.after_kept = true;
                let given = Reported::NONE.with_record(values, verdict);
                if given.fields().count() < REPORT_READINGS {
                    return None;
                }
                for field in given.minus(self.reported).minus(self.unlearned).fields() {
                    let Some(slot) = self.seen.get_mut(field.index()) else {
                        continue;
                    };
                    let (first, count) = slot.get_or_insert((at, 0));
                    *count = count.saturating_add(1);
                    if *count >= self.evidence.records
                        && at.saturating_sub(*first) >= self.evidence.span
                    {
                        self.reported = self.reported.with(field);
                    }
                }
                None
            }
            Verdict::Refuse(Refusal::Zero(field)) => {
                let field = *field;
                let started = std::mem::replace(&mut self.after_kept, false);
                let zeros = self.zeros.get_mut(field.index())?;
                *zeros = zeros.saturating_add(1);
                let zeros = *zeros;
                if !started {
                    return None;
                }
                let kept = self.kept;
                let runs = self.runs.get_mut(field.index())?;
                runs.push_back((at, kept, zeros));
                while runs.len() > UNLEARN_RUNS {
                    runs.pop_front();
                }
                let (first, kept_then, zeros_then) = *runs.front()?;
                let unlearn = runs.len() == UNLEARN_RUNS
                    && at.saturating_sub(first) <= UNLEARN_WINDOW
                    && kept.saturating_sub(kept_then) > zeros.saturating_sub(zeros_then);
                if unlearn && self.unlearn(field, at) {
                    return Some(field);
                }
                None
            }
            Verdict::Refuse(_) => {
                self.after_kept = false;
                None
            }
        }
    }

    /// Forgets `field` and its evidence (the field of a hold, follow-up review L1): learned again from new records.
    pub fn forget(&mut self, field: Field) {
        self.reported = self.reported.without(field);
        if let Some(slot) = self.seen.get_mut(field.index()) {
            *slot = None;
        }
    }

    /// Un-learns `field` at `at` for [`UNLEARN_EXPIRY`]: its zeros are dropped again (follow-up review L3; the broker's
    /// supervisor applies its helper's decision with it). Returns whether it did: not for a field that cannot be
    /// reported or is un-learned already, nor past [`UNLEARN_CAP`] un-learnings within [`UNLEARN_EXPIRY`] (re-review
    /// N3).
    pub fn unlearn(&mut self, field: Field, at: Duration) -> bool {
        self.expire(at);
        if !Reported::can_hold(field)
            || self.unlearned.contains(field)
            || self.unlearnings.len() >= UNLEARN_CAP
        {
            return false;
        }
        self.forget(field);
        self.unlearned = self.unlearned.with(field);
        if let Some(slot) = self.unlearned_at.get_mut(field.index()) {
            *slot = Some(at);
        }
        self.unlearnings.push_back(at);
        if let Some(runs) = self.runs.get_mut(field.index()) {
            runs.clear();
        }
        true
    }

    /// Ends the un-learnings made [`UNLEARN_EXPIRY`] or more before `at` (re-review N3): each field is learned again
    /// from fresh evidence; and forgets them for the cap.
    pub fn expire(&mut self, at: Duration) {
        for field in self.unlearned.fields() {
            let Some(slot) = self.unlearned_at.get_mut(field.index()) else {
                continue;
            };
            if slot.is_some_and(|since| at.saturating_sub(since) >= UNLEARN_EXPIRY) {
                *slot = None;
                self.unlearned = self.unlearned.without(field);
                if let Some(seen) = self.seen.get_mut(field.index()) {
                    *seen = None;
                }
            }
        }
        while self
            .unlearnings
            .front()
            .is_some_and(|first| at.saturating_sub(*first) >= UNLEARN_EXPIRY)
        {
            self.unlearnings.pop_front();
        }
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

/// Judges a record of a machine that reports `reported` (module documentation: the rule and the order of the checks).
/// Each check takes the value the store keeps ([`Field::as_stored`]); a refusal names the value as read.
pub fn judge(values: &Values, reported: Reported) -> Verdict {
    let read = |field: Field| values.get(field.index()).copied().flatten();
    // 0. A field the store does not hold, outside its range (0 is left to the steps below): dropped, as if absent
    // (integration security review M1).
    let unheld = FIELDS
        .into_iter()
        .filter(|f| f.metric().is_none())
        .filter(|f| read(*f).is_some_and(|v| v != 0.0 && !f.holds(v)))
        .fold(Dropped::NONE, Dropped::with);
    let present = |field: Field| read(field).filter(|_| !unheld.contains(field));
    // 1. A record of zeros (item 292), whatever its limits: judged first, so that every record of zeros is skipped
    // alike (item 292 follow-up review I-2).
    let mut readings = FIELDS
        .into_iter()
        .filter(|f| f.kind() == Kind::Reading)
        .filter_map(|f| present(f).map(|v| f.as_stored(v)))
        .peekable();
    if readings.peek().is_some() && readings.all(|v| v == 0.0) {
        return Verdict::Refuse(Refusal::Unfilled);
    }
    // 2. Limits below MIN_LIMIT (#152). A value that is not finite is left to step 3, which refuses it.
    let mut dropped = unheld;
    let mut negative = None;
    let mut low = FIELDS
        .into_iter()
        .filter(|f| f.kind() == Kind::Limit)
        .filter_map(|f| {
            present(f)
                .filter(|v| {
                    let stored = f.as_stored(*v);
                    stored.is_finite() && stored < MIN_LIMIT
                })
                .map(|v| (f, v))
        });
    if let Some((field, value)) = low.next() {
        if low.next().is_none() && field != Field::PptLimit {
            // Item 305: below 0, refused at step 4 unless step 3 refuses the record first; from 0, dropped.
            if field.as_stored(value) < 0.0 {
                negative = Some((field, value));
            } else {
                dropped = dropped.with(field);
            }
        } else {
            return Verdict::Refuse(Refusal::LowLimit(field, value));
        }
    }
    // 3. Every other value (item 301).
    let mut zero = None;
    for field in FIELDS {
        let Some(value) = present(field) else {
            continue;
        };
        if dropped.contains(field) || negative.is_some_and(|(f, _)| f == field) {
            continue;
        }
        let stored = field.as_stored(value);
        let (min, max) = field.range();
        if !stored.is_finite() {
            return Verdict::Refuse(Refusal::OutOfRange(field, value));
        }
        match field.kind() {
            // Step 2 dealt with the limits below MIN_LIMIT.
            Kind::Limit => {
                if stored > max {
                    return Verdict::Refuse(Refusal::HighLimit(field, value));
                }
            }
            Kind::Reading | Kind::Setting => {
                if stored == 0.0 {
                    // Step 5 refuses it when the machine reports the field (item 304).
                    if zero.is_none() && reported.contains(field) {
                        zero = Some(field);
                    }
                    dropped = dropped.with(field);
                } else if stored < min || stored > max {
                    return Verdict::Refuse(Refusal::OutOfRange(field, value));
                }
            }
        }
    }
    // 4. A single limit below 0 other than the PPT limit (item 305), and 5. a stored reading of 0 in a field the
    // machine reports (item 304): after every check of version 3, so that a record that version refused keeps its
    // refusal.
    if let Some((field, value)) = negative {
        return Verdict::Refuse(Refusal::NegativeLimit(field, value));
    }
    if let Some(field) = zero {
        return Verdict::Refuse(Refusal::Zero(field));
    }
    Verdict::Keep(dropped)
}

#[cfg(test)]
#[path = "rmsdk_tests.rs"]
mod tests;
