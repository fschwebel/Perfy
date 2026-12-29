//! `FormatProfile` (docs/design/ui.md §5, conventions §7.1 and §7.3): number, date and time formatting for display,
//! and the display units of every quantity. Units are SI whatever the locale: % for ratios, °C, W, GHz (MHz in
//! the per-core table, [`FormatProfile::mhz`]), GiB and MiB
//! (IEC) for memory and VRAM, MB/s (SI) for storage throughput, bit/s with SI prefixes for network rates, µs below
//! 1 ms, ms from there, s from 1 s and minutes and seconds from 1 min for durations (UIR-24).
//!
//! Production reads the time zone of the system ([`TimeZone::system`]); the decimal and group separators and the
//! date and time patterns come from the user's choice in Settings, because no API in `perfy-win` reads the Windows
//! user locale yet (open point M5). Tests inject the profile and never read the system.

use crate::ui::tz::{Civil, TimeZone, civil};
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;

/// Bytes per MiB and GiB (IEC).
const MIB: f64 = 1_048_576.0;
const GIB: f64 = 1_073_741_824.0;

/// How numbers, dates and times are written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatProfile {
    /// Decimal separator.
    pub decimal: String,
    /// Digit-group separator (groups of three, from 1 000 up).
    pub group: String,
    /// Date pattern with the tokens `yyyy`, `yy`, `MM`, `M`, `dd`, `d`; other characters are literal.
    pub date_pattern: String,
    /// Time pattern with the tokens `HH`, `H`, `hh`, `h`, `mm`, `ss`, `tt`; other characters are literal.
    pub time_pattern: String,
    pub zone: TimeZone,
}

/// A value converted to its display unit: the scaled number, its decimals and the unit symbol.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scaled {
    pub value: f64,
    pub decimals: usize,
    pub symbol: &'static str,
}

/// The display scale of a series: a factor applied to stored values (so that plots and axes use display units),
/// with the symbol and decimals of that unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayScale {
    pub factor: f64,
    pub decimals: usize,
    pub symbol: &'static str,
}

impl FormatProfile {
    /// The reference user profile (ui.md §5): en-US base with a decimal comma, space grouping, `yyyy-MM-dd`,
    /// `HH:mm:ss`, W. Europe Standard Time.
    pub fn user_custom() -> FormatProfile {
        FormatProfile {
            decimal: ",".to_owned(),
            group: " ".to_owned(),
            date_pattern: "yyyy-MM-dd".to_owned(),
            time_pattern: "HH:mm:ss".to_owned(),
            zone: TimeZone::by_windows_name("W. Europe Standard Time"),
        }
    }

    /// A day-first European profile: decimal comma, narrow no-break space (U+202F) grouping, `dd/MM/yyyy`,
    /// `HH:mm:ss`, W. Europe Standard Time.
    pub fn day_first() -> FormatProfile {
        FormatProfile {
            decimal: ",".to_owned(),
            group: "\u{202F}".to_owned(),
            date_pattern: "dd/MM/yyyy".to_owned(),
            time_pattern: "HH:mm:ss".to_owned(),
            zone: TimeZone::by_windows_name("W. Europe Standard Time"),
        }
    }

    /// Plain en-US: decimal point, comma grouping, `M/d/yyyy`, `h:mm:ss tt`, in UTC (the zone is not part of the
    /// formatting under test).
    pub fn en_us() -> FormatProfile {
        FormatProfile {
            decimal: ".".to_owned(),
            group: ",".to_owned(),
            date_pattern: "M/d/yyyy".to_owned(),
            time_pattern: "h:mm:ss tt".to_owned(),
            zone: TimeZone::utc(),
        }
    }

    /// The production profile: the system time zone, ISO 8601 dates, 24-hour times, and the separators of the
    /// chosen [`NumberStyle`].
    pub fn production(style: NumberStyle) -> FormatProfile {
        FormatProfile::with_style(style, TimeZone::system())
    }

    /// ISO dates and 24-hour times with the separators of `style`, in `zone`.
    pub fn with_style(style: NumberStyle, zone: TimeZone) -> FormatProfile {
        let (decimal, group) = style.separators();
        FormatProfile {
            decimal: decimal.to_owned(),
            group: group.to_owned(),
            date_pattern: "yyyy-MM-dd".to_owned(),
            time_pattern: "HH:mm:ss".to_owned(),
            zone,
        }
    }

    /// A share of a list (0 to 100 %) rounded by the one rule of the share lists ([`perfy_analyze::shares`]): "62 %",
    /// "62.4 %", "under 1 %".
    pub fn share(&self, share: perfy_analyze::shares::Shown) -> String {
        share.text(|percent, decimals| with_unit(&self.number(percent, decimals), "%"))
    }

    /// `v` with `decimals` decimals, grouped, with this profile's separators and [`MINUS`] before a negative value.
    /// Non-finite values give "–".
    pub fn number(&self, v: f64, decimals: usize) -> String {
        if !v.is_finite() {
            return "\u{2013}".to_owned();
        }
        let text = format!("{:.*}", decimals, v.abs());
        let (int, frac) = match text.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (text.as_str(), None),
        };
        let negative = v < 0.0 && text.bytes().any(|b| (b'1'..=b'9').contains(&b));
        let mut out = String::with_capacity(text.len() + 4);
        if negative {
            // U+2212 MINUS SIGN, not the hyphen-minus: "−56 dBm" (LUI-54).
            out.push(MINUS);
        }
        let digits: Vec<char> = int.chars().collect();
        let n = digits.len();
        for (i, c) in digits.iter().enumerate() {
            if i > 0 && n >= 4 && (n - i).is_multiple_of(3) {
                out.push_str(&self.group);
            }
            out.push(*c);
        }
        if let Some(f) = frac {
            out.push_str(&self.decimal);
            out.push_str(f);
        }
        out
    }

    /// A value with its display unit, for example `45,3 %` or `23,4 GiB`; the state series of the catalogue
    /// (Game Mode, vsync, present mode, the classifier's state) as words.
    pub fn quantity(&self, unit: Unit, metric: &str, v: f64) -> String {
        if let Some(text) = state_text(metric, v) {
            return text;
        }
        if is_identifier(metric) && v.is_finite() {
            // A process ID is a name, not an amount: no digit grouping (LE-14: the GPU's largest memory users read
            // "2 732" while the frame target read "2732").
            return format!("{}", v.round() as i64);
        }
        // UIR-24 (LUI-27): no "0.0 ms" for no time at all, and a minute or more as minutes and seconds, not
        // "1 810.0 s".
        if unit == Unit::Second && v == 0.0 {
            return with_unit("0", "s");
        }
        if unit == Unit::Second && v.is_finite() && v >= 60.0 {
            return self.duration(v).replace(' ', "\u{a0}");
        }
        let s = scale_value(unit, metric, v);
        if s.symbol.is_empty() {
            self.number(s.value, s.decimals)
        } else {
            with_unit(&self.number(s.value, s.decimals), s.symbol)
        }
    }

    /// "0 to 20 kbit/s": the range `lo..hi` of a chart in the display unit of its larger end, with the unit once and
    /// the fewest decimals that write the values ([`FormatProfile::quantity`] always writes the unit's own).
    pub fn range_compact(&self, unit: Unit, metric: &str, lo: f64, hi: f64) -> String {
        let s = shown_scale(unit, metric, lo.abs().max(hi.abs()));
        let decimals = scale_decimals(&s, metric);
        format!(
            "{} to {}",
            self.compact(lo * s.factor, decimals),
            unit_or_bare(&self.compact(hi * s.factor, decimals), s.symbol)
        )
    }

    /// The top of a chart's scale as a tile's corner writes it (DEC-251): the upper end of
    /// [`FormatProfile::range_compact`] from 0 ("20 kbit/s", "500 W", "283.5 MB/s", "144 Hz").
    pub fn top_compact(&self, unit: Unit, metric: &str, top: f64) -> String {
        let s = shown_scale(unit, metric, top.abs());
        unit_or_bare(
            &self.compact(top * s.factor, scale_decimals(&s, metric)),
            s.symbol,
        )
    }

    /// `v` with at most `decimals` decimals, fewer when the value is exact without them.
    fn compact(&self, v: f64, decimals: usize) -> String {
        let mut d = decimals;
        while d > 0 {
            let x = v * 10f64.powi(d as i32 - 1);
            if (x - x.round()).abs() > 1e-9 * x.abs().max(1.0) {
                break;
            }
            d -= 1;
        }
        self.number(v, d)
    }

    /// A clock in MHz without decimals (`5 450 MHz`): the resolution of the per-core table (UIR-D6); clocks
    /// elsewhere read in GHz through [`FormatProfile::quantity`].
    pub fn mhz(&self, hertz: f64) -> String {
        with_unit(&self.number(hertz / 1e6, 0), "MHz")
    }

    /// A storage size in SI units (conventions §7.1): kB, MB, GB or TB.
    pub fn storage_size(&self, bytes: u64) -> String {
        let b = bytes as f64;
        let (value, decimals, symbol) = if b >= 1e12 {
            (b / 1e12, 2, "TB")
        } else if b >= 1e9 {
            (b / 1e9, 2, "GB")
        } else if b >= 1e6 {
            (b / 1e6, 1, "MB")
        } else {
            (b / 1e3, 1, "kB")
        };
        with_unit(&self.number(value, decimals), symbol)
    }

    /// The local date and time of `t`, as `<date> <time>`.
    pub fn date_time(&self, t: Timestamp) -> String {
        let c = self.local(t);
        format!(
            "{} {}",
            apply_pattern(&self.date_pattern, &c),
            apply_pattern(&self.time_pattern, &c)
        )
    }

    /// The local time of `t`.
    pub fn time(&self, t: Timestamp) -> String {
        apply_pattern(&self.time_pattern, &self.local(t))
    }

    /// The local time of `t` without its seconds: `14:05`, `2:05 PM`.
    pub fn time_to_the_minute(&self, t: Timestamp) -> String {
        apply_pattern(&without_seconds(&self.time_pattern), &self.local(t))
    }

    /// The local date of `t`.
    pub fn date(&self, t: Timestamp) -> String {
        apply_pattern(&self.date_pattern, &self.local(t))
    }

    /// The start of the local day of `t` (local midnight, as a UTC instant). The offset at `t` is used, so on the
    /// day of a clock change the start is off by the shift, never by a day.
    pub fn local_midnight(&self, t: Timestamp) -> Timestamp {
        const DAY_US: i64 = 86_400_000_000;
        let since_midnight = self.zone.to_local_us(t.micros()).rem_euclid(DAY_US);
        Timestamp::from_micros(t.micros().saturating_sub(since_midnight))
    }

    /// The UTC offset at `t` written as `UTC+02:00`.
    pub fn offset_label(&self, t: Timestamp) -> String {
        let (min, _) = self.zone.offset_at(t.micros());
        let sign = if min < 0 { '-' } else { '+' };
        let m = min.unsigned_abs();
        format!("UTC{sign}{:02}:{:02}", m / 60, m % 60)
    }

    fn local(&self, t: Timestamp) -> Civil {
        civil(self.zone.to_local_us(t.micros()))
    }

    /// A duration in seconds as `1 h 05 min`, `3 min 20 s` or `42 s`, every space a [`UNIT_SPACE`] (BC-225).
    pub fn duration(&self, seconds: f64) -> String {
        if !seconds.is_finite() || seconds < 0.0 {
            return "\u{2013}".to_owned();
        }
        let s = seconds.round() as u64;
        // BC-225: every number and its unit, and the two parts, joined by no-break spaces.
        let sp = UNIT_SPACE;
        match s {
            0..60 => format!("{s}{sp}s"),
            60..3600 => format!("{}{sp}min{sp}{:02}{sp}s", s / 60, s % 60),
            3600..86_400 => format!("{}{sp}h{sp}{:02}{sp}min", s / 3600, s / 60 % 60),
            _ => format!("{}{sp}d{sp}{:02}{sp}h", s / 86_400, s / 3600 % 24),
        }
    }
}

/// The sign of a negative number: U+2212 MINUS SIGN, as wide as the plus sign and never a line-break point.
pub const MINUS: char = '\u{2212}';

/// `pattern` without its seconds: `HH:mm:ss` becomes `HH:mm`, `h:mm:ss tt` becomes `h:mm tt`.
pub(crate) fn without_seconds(pattern: &str) -> String {
    match pattern.find("ss") {
        Some(i) => {
            let before = pattern[..i]
                .char_indices()
                .last()
                .filter(|(_, c)| !c.is_ascii_alphabetic())
                .map_or(i, |(j, _)| j);
            format!("{}{}", &pattern[..before], &pattern[i + 2..])
        }
        None => pattern.to_owned(),
    }
}

/// The space between a number and its unit: U+00A0 NO-BREAK SPACE, so that a line never breaks between them
/// (UIR-24, BC-225). The bundled fonts have its glyph (`ui_shell` glyph test).
pub const UNIT_SPACE: char = '\u{a0}';

/// `number` and `symbol` joined by [`UNIT_SPACE`]: `45.3 %`, `5.55 GHz`. Every text that writes a unit after a
/// number goes through this function or [`FormatProfile::quantity`] (BC-225).
pub fn with_unit(number: &str, symbol: &str) -> String {
    format!("{number}{UNIT_SPACE}{symbol}")
}

/// [`with_unit`], or the bare number for a unit without a symbol (a count).
fn unit_or_bare(number: &str, symbol: &str) -> String {
    if symbol.is_empty() {
        number.to_owned()
    } else {
        with_unit(number, symbol)
    }
}

/// Decimal and group separators the user can choose in Settings until the Windows locale can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NumberStyle {
    /// `1 234.5` (decimal point, thin-space grouping, ISO 80000).
    #[default]
    Point,
    /// `1 234,5` (decimal comma, space grouping).
    Comma,
}

impl NumberStyle {
    pub const ALL: [NumberStyle; 2] = [NumberStyle::Point, NumberStyle::Comma];

    fn separators(self) -> (&'static str, &'static str) {
        match self {
            NumberStyle::Point => (".", "\u{202F}"),
            NumberStyle::Comma => (",", " "),
        }
    }

    /// The label in Settings.
    pub fn label(self) -> &'static str {
        match self {
            NumberStyle::Point => "Decimal point (1 234.5)",
            NumberStyle::Comma => "Decimal comma (1 234,5)",
        }
    }

    /// The key in the preferences file.
    pub fn key(self) -> &'static str {
        match self {
            NumberStyle::Point => "point",
            NumberStyle::Comma => "comma",
        }
    }

    pub fn from_key(key: &str) -> Option<NumberStyle> {
        NumberStyle::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// Names of PresentMon's presentation modes (`frame.present_mode`, docs/design/metrics.md).
const PRESENT_MODES: [&str; 8] = [
    "other",
    "hardware legacy flip",
    "hardware legacy copy",
    "hardware independent flip",
    "composed flip",
    "hardware composed independent flip",
    "composed copy (GPU GDI)",
    "composed copy (CPU GDI)",
];

/// Windows' effective power modes by code (`EFFECTIVE_POWER_MODE`, powersetting.h): 0 to 6.
const EFFECTIVE_POWER_MODES: [&str; 7] = [
    "Battery saver",
    "Better battery",
    "Balanced",
    "High performance",
    "Maximum performance",
    "Game mode",
    "Mixed reality",
];

/// Whether a series' values are identifiers, not amounts: the process ids (`frame.pid`, `gpu.proc.first.pid`), which
/// read without digit grouping and have no minimum, maximum or mean (LE-14, LV-09).
pub fn is_identifier(metric: &str) -> bool {
    metric.ends_with(".pid")
}

/// Whether the value `v` of `metric` has a range (a minimum, a maximum, a mean): not a state code (Game Mode, a
/// mask of clock reasons) and not an identifier ([`is_identifier`], BC-2853).
pub fn has_range(metric: &str, v: f64) -> bool {
    state_text(metric, v).is_none() && !is_identifier(metric)
}

/// The words of a state series' value (`None`: not a state series, or a code without a name).
pub fn state_text(metric: &str, v: f64) -> Option<String> {
    if !v.is_finite() {
        return None;
    }
    let code = v.round() as i64;
    let word = |w: &str| Some(w.to_owned());
    match (metric, code) {
        // LAP-06: the power source, Energy saver and Windows' effective power mode (EFFECTIVE_POWER_MODE names).
        ("power.ac", 1) => word("Plugged in"),
        ("power.ac", 0) => word("On battery"),
        ("power.saver", 1) => word("On"),
        ("power.saver", 0) => word("Off"),
        ("power.effective_mode", n) => usize::try_from(n)
            .ok()
            .and_then(|i| EFFECTIVE_POWER_MODES.get(i))
            .map(|m| (*m).to_owned()),
        ("session.game_mode", 1) => word("On"),
        ("session.game_mode", 0) => word("Off"),
        ("session.game_listed", 1) => word("Yes"),
        ("session.game_listed", 0) => word("No"),
        // Item 466: the inventory's display index, named as the Sensors page names `display.<n>` ("Display 1").
        ("session.display.index", n @ 0..=15) => Some(format!("Display {}", n.saturating_add(1))),
        ("session.interactive", 1) => word("Input in the last 60\u{a0}s"),
        ("session.interactive", 0) => word("No input for 60 s"),
        ("frame.sync_interval", -1) => word("unknown"),
        ("frame.sync_interval", 0) => word("off"),
        ("frame.sync_interval", 1) => word("on (every refresh)"),
        ("frame.sync_interval", n) if n > 1 => Some(format!("on (every {n} refreshes)")),
        ("frame.present_mode", n) => usize::try_from(n)
            .ok()
            .and_then(|i| PRESENT_MODES.get(i))
            .map(|m| (*m).to_owned()),
        ("label.state", n) => u8::try_from(n)
            .ok()
            .and_then(perfy_analyze::label::State::from_code)
            .map(|s| s.name().to_owned()),
        ("label.reason", n) => u8::try_from(n)
            .ok()
            .and_then(perfy_analyze::label::LabelReason::from_code)
            .map(|r| r.name().to_owned()),
        // NVML (CP.1): the performance state P0 (highest) to P15, and the active clock-event reasons in words.
        ("gpu.pstate", n) if (0..=15).contains(&n) => Some(format!("P{n}")),
        ("gpu.clock.reasons", n) if n >= 0 => Some(clock_reasons_text(n.unsigned_abs())),
        ("label.workload", n) => u8::try_from(n)
            .ok()
            .and_then(perfy_analyze::workload::Workload::from_code)
            .map(|w| w.name().to_owned()),
        (m, n) if m.starts_with("label.role.") => u8::try_from(n)
            .ok()
            .and_then(perfy_analyze::record::Role::from_code)
            .map(|r| {
                match r {
                    // Item 318 (review m3): the one word of that state, as Bottlenecks names it.
                    perfy_analyze::record::Role::Off => {
                        crate::ui::pages::timeline::scores::NOT_SATURATED_WORD
                    }
                    perfy_analyze::record::Role::On => "on",
                    perfy_analyze::record::Role::Excluded => "on, behind another resource",
                    perfy_analyze::record::Role::Dominant => "dominant",
                }
                .to_owned()
            }),
        // The NVMe critical-warning byte in words, not as a bit mask (H2-01).
        ("disk.critical_warning", n) if (0..=255).contains(&n) => {
            Some(nvme_warning_text(n.unsigned_abs() as u32))
        }
        _ => None,
    }
}

/// The clock-event reason bits NVML documents (`nvmlClocksEventReason*`), in words; the same bits as
/// `perfy-gpu-nvidia` names (the window does not link that crate).
const CLOCK_REASONS: [(u64, &str); 9] = [
    (0x001, "GPU idle"),
    (0x002, "application clocks setting"),
    (0x004, "software power cap"),
    (0x008, "hardware slowdown"),
    (0x010, "sync boost"),
    (0x020, "software thermal limit"),
    (0x040, "hardware thermal limit"),
    (0x080, "power brake"),
    (0x100, "display clock setting"),
];

/// The words of a clock-event reason mask: "none" for 0, the documented reasons set, "other" for any other bit.
pub fn clock_reasons_text(mask: u64) -> String {
    if mask == 0 {
        return "none".to_owned();
    }
    let mut words: Vec<&str> = CLOCK_REASONS
        .iter()
        .filter(|(bit, _)| mask & bit != 0)
        .map(|(_, word)| *word)
        .collect();
    let known = CLOCK_REASONS.iter().fold(0u64, |m, (bit, _)| m | bit);
    if mask & !known != 0 {
        words.push("other");
    }
    words.join(", ")
}

/// The NVMe critical-warning bits (SMART / Health Information log, byte 0), in words.
const NVME_WARNINGS: [(u32, &str); 5] = [
    (1 << 0, "spare capacity below its threshold"),
    (1 << 1, "temperature out of range"),
    (1 << 2, "reliability degraded"),
    (1 << 3, "read-only"),
    (1 << 4, "volatile memory backup failed"),
];

/// The words of an NVMe critical-warning mask: "none" for 0, the documented warnings set, "other" for any other bit
/// (H2-01).
pub fn nvme_warning_text(mask: u32) -> String {
    if mask == 0 {
        return "none".to_owned();
    }
    let mut words: Vec<&str> = NVME_WARNINGS
        .iter()
        .filter(|(bit, _)| mask & bit != 0)
        .map(|(_, word)| *word)
        .collect();
    let known = NVME_WARNINGS.iter().fold(0u32, |m, (bit, _)| m | bit);
    if mask & !known != 0 {
        words.push("other");
    }
    words.join(", ")
}

/// The decimals the finest catalogue resolution of `metric` supports once multiplied by the display `factor`
/// (resolution 1 gives 0 decimals, 0.1 and 0.125 give 1, 0.01 gives 2); `None` for a metric the catalogue does not
/// list. The store keeps values at that resolution, so Now, History and the export agree (BC-337).
pub fn resolution_decimals(metric: &str, factor: f64) -> Option<usize> {
    thread_local! {
        static FINEST: std::cell::RefCell<std::collections::HashMap<String, Option<f64>>> =
            std::cell::RefCell::default();
    }
    let lsb = FINEST.with(|cache| {
        *cache
            .borrow_mut()
            .entry(metric.to_owned())
            .or_insert_with(|| {
                perfy_model::metrics::rows(metric)
                    .map(|m| m.resolution)
                    .filter(|r| r.is_finite() && *r > 0.0)
                    .reduce(f64::min)
            })
    })?;
    let step = lsb * factor.abs();
    if !step.is_finite() || step <= 0.0 {
        return None;
    }
    // A small margin keeps 1 at 0 decimals and 0.1 at 1 despite the binary representation.
    Some((-step.log10() - 1e-9).ceil().max(0.0) as usize)
}

/// Whether a byte-rate metric is a network rate (shown in bit/s) rather than a storage rate (MB/s).
fn is_network(metric: &str) -> bool {
    metric.starts_with("net.")
}

/// The display unit of a stored value (conventions §7.1), with no decimal finer than the metric's resolution: a 1 K
/// NVMe temperature reads 48 °C, as the store keeps it (BC-337).
pub fn scale_value(unit: Unit, metric: &str, v: f64) -> Scaled {
    let s = shown_scale(unit, metric, v.abs());
    let decimals = resolution_decimals(metric, s.factor).map_or(s.decimals, |d| d.min(s.decimals));
    Scaled {
        value: v * s.factor,
        decimals,
        symbol: s.symbol,
    }
}

/// BC-3161 (item 408): the hertz series that are no clocks: a display's refresh rate (`session.display.refresh`,
/// stored at 0.01 Hz). They read in Hz with two decimals ("143.98 Hz"), whatever the magnitude; in the clocks' units a
/// refresh of 144 Hz read "0 MHz" or "0.00 GHz". Every hertz row of the catalogue finer than 1 Hz is listed
/// (`every_hertz_series_finer_than_a_hertz_reads_in_hertz`).
pub const LOW_HERTZ: [&str; 1] = ["session.display.refresh"];

/// Whether a hertz quantity reads in Hz rather than in a clock's MHz or GHz (BC-3161): a series of [`LOW_HERTZ`], or a
/// value of any hertz series above 0 and below 1 kHz (a magnitude of 0 is a unit hint, and an idle clock's 0 reads
/// "0 MHz").
fn in_hertz(unit: Unit, metric: &str, typical: f64) -> bool {
    unit == Unit::Hertz && (LOW_HERTZ.contains(&metric) || (typical > 0.0 && typical < 1e3))
}

/// [`display_scale`] with the rule of [`scale_value`] for clocks: under 1 GHz they read in whole MHz; a quantity of
/// [`in_hertz`] reads in Hz.
pub fn shown_scale(unit: Unit, metric: &str, typical: f64) -> DisplayScale {
    if in_hertz(unit, metric, typical) {
        return display_scale(unit, metric, typical);
    }
    if unit == Unit::Hertz && typical < 1e9 {
        // A clock under 1 GHz (an idle GPU) reads in whole MHz, not "0.04 GHz".
        return DisplayScale {
            factor: 1e-6,
            decimals: 0,
            symbol: "MHz",
        };
    }
    display_scale(unit, metric, typical)
}

/// The decimals the ends of a chart's scale take in display scale `s` for `metric` ([`FormatProfile::range_compact`],
/// [`FormatProfile::top_compact`]): the scale's, at most those of the metric's resolution.
fn scale_decimals(s: &DisplayScale, metric: &str) -> usize {
    resolution_decimals(metric, s.factor).map_or(s.decimals, |d| d.min(s.decimals))
}

/// One unit of the last decimal of 0 to 3 decimals.
const LAST_DECIMAL: [f64; 4] = [1.0, 0.1, 0.01, 0.001];

/// The least top of a chart's scale of `metric` in `unit` around magnitude `typical` (stored units), in display units
/// (item 314, BC-2957): one unit of the last decimal its ends are written with ([`FormatProfile::top_compact`]), 0.1
/// MB/s for a drive's rate, 1 bit/s for a network rate under 1 kbit/s, 0.1 W. A top below it is written rounded:
/// before, an idle drive's 0.005 MB/s read "0 to 0.0 MB/s" and 0.05 MB/s read "0.1 MB/s".
pub fn least_top(unit: Unit, metric: &str, typical: f64) -> f64 {
    let s = shown_scale(unit, metric, typical);
    LAST_DECIMAL
        .get(scale_decimals(&s, metric))
        .copied()
        .unwrap_or(0.001)
}

/// Whether `metric` is one of the classifier's saturation scores (`label.score.*`): a score from 0 to 1, not a
/// utilisation, which the window writes as Bottlenecks does (D3).
pub fn is_score(metric: &str) -> bool {
    metric.starts_with("label.score.")
}

/// The display scale for values of magnitude around `typical` (stored units). Memory switches between MiB and GiB,
/// network rates between bit/s, kbit/s, Mbit/s and Gbit/s. Its decimals suit axis ticks; a value written as text
/// goes through [`scale_value`], which also caps them at the metric's resolution.
pub fn display_scale(unit: Unit, metric: &str, typical: f64) -> DisplayScale {
    let ds = |factor, decimals, symbol| DisplayScale {
        factor,
        decimals,
        symbol,
    };
    match unit {
        // D3 (BC-2961): a saturation score reads from 0 to 1 with two decimals and no unit, as Bottlenecks' Explain
        // panel and score lanes write it; in percent it read as a utilisation.
        Unit::Ratio if is_score(metric) => ds(1.0, 2, ""),
        // A duty is set in whole percent steps (or 1/255): "Duty 100 %", not "100.0 %" (LUI-27).
        Unit::Ratio if metric.ends_with(".duty") => ds(100.0, 0, "%"),
        Unit::Ratio => ds(100.0, 1, "%"),
        Unit::Celsius => ds(1.0, 1, "°C"),
        Unit::Watt => ds(1.0, 1, "W"),
        // LAP-06: battery energies and capacities in Wh, as laptops label them.
        Unit::Joule if metric.starts_with("battery.") => ds(1.0 / 3_600.0, 1, "Wh"),
        Unit::Joule => ds(1.0, 1, "J"),
        Unit::Volt => ds(1.0, 3, "V"),
        Unit::Ampere => ds(1.0, 1, "A"),
        // BC-3161 (item 408): a display's refresh rate and any hertz quantity below 1 kHz in Hz with 2 decimals.
        Unit::Hertz if in_hertz(unit, metric, typical) => ds(1.0, 2, "Hz"),
        // UIR-24 (UIR-D6): GHz with 2 decimals, as Task Manager and Ryzen Master; MHz only in the per-core table.
        Unit::Hertz => ds(1e-9, 2, "GHz"),
        // PA-18: storage amounts in SI units, as storage rates (MB/s) and drive sizes; memory and VRAM in GiB.
        Unit::Byte if metric.starts_with("disk.") && typical >= 1e9 => ds(1e-9, 1, "GB"),
        Unit::Byte if metric.starts_with("disk.") => ds(1e-6, 0, "MB"),
        Unit::Byte if typical >= GIB => ds(1.0 / GIB, 1, "GiB"),
        Unit::Byte => ds(1.0 / MIB, 0, "MiB"),
        Unit::BytePerSecond if is_network(metric) => {
            let bits = typical * 8.0;
            if bits >= 1e9 {
                ds(8e-9, 2, "Gbit/s")
            } else if bits >= 1e6 {
                ds(8e-6, 1, "Mbit/s")
            } else if bits >= 1e3 {
                ds(8e-3, 1, "kbit/s")
            } else {
                ds(8.0, 0, "bit/s")
            }
        }
        Unit::BytePerSecond => ds(1e-6, 1, "MB/s"),
        // UIR-24: below 1 ms in µs (a value that rounds to 1 000 µs reads 1.0 ms); from 1 s in seconds, so that a
        // cache lifetime does not read in millions of ms. Zero, also the nominal magnitude callers pass for a unit
        // hint, stays in ms.
        Unit::Second if typical > 0.0 && typical < 0.9995e-3 => ds(1e6, 0, "µs"),
        Unit::Second if typical >= 1.0 => ds(1.0, 1, "s"),
        Unit::Second => ds(1e3, 1, "ms"),
        Unit::Count => ds(1.0, 0, ""),
        Unit::PerSecond if metric == "frame.fps" => ds(1.0, 1, "fps"),
        // Event rates of 100/s or more without decimals: "1 079 569 /s", not "1 079 568.8 /s" (LUI-27).
        Unit::PerSecond if typical >= 100.0 => ds(1.0, 0, "/s"),
        Unit::PerSecond => ds(1.0, 1, "/s"),
        Unit::RevolutionsPerMinute => ds(1.0, 0, "rpm"),
        Unit::DecibelMilliwatt => ds(1.0, 0, "dBm"),
    }
}

/// Writes `c` through a date or time pattern.
fn apply_pattern(pattern: &str, c: &Civil) -> String {
    let tokens: [(&str, String); 13] = [
        ("yyyy", format!("{:04}", c.year)),
        ("yy", format!("{:02}", c.year.rem_euclid(100))),
        ("MM", format!("{:02}", c.month)),
        ("M", c.month.to_string()),
        ("dd", format!("{:02}", c.day)),
        ("d", c.day.to_string()),
        ("HH", format!("{:02}", c.hour)),
        ("H", c.hour.to_string()),
        ("hh", format!("{:02}", hour12(c.hour))),
        ("h", hour12(c.hour).to_string()),
        ("mm", format!("{:02}", c.minute)),
        ("ss", format!("{:02}", c.second)),
        ("tt", if c.hour < 12 { "AM" } else { "PM" }.to_owned()),
    ];
    let mut out = String::new();
    let mut rest = pattern;
    'outer: while !rest.is_empty() {
        for (tok, val) in &tokens {
            if let Some(r) = rest.strip_prefix(tok) {
                out.push_str(val);
                rest = r;
                continue 'outer;
            }
        }
        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            out.push(ch);
        }
        rest = chars.as_str();
    }
    out
}

fn hour12(h: i64) -> i64 {
    match h % 12 {
        0 => 12,
        x => x,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seconds_leave_the_time_pattern() {
        assert_eq!(without_seconds("HH:mm:ss"), "HH:mm");
        assert_eq!(without_seconds("h:mm:ss tt"), "h:mm tt");
        assert_eq!(without_seconds("HH:mm"), "HH:mm");
    }

    /// LAP-06: the battery's values and states in words: a discharge rate is negative watts, energies in Wh,
    /// the power source and the effective mode by name, an unknown mode code and NaN without words.
    #[test]
    fn battery_values_and_power_states_are_worded() {
        let wh = display_scale(Unit::Joule, "battery.energy", 188_280.0);
        assert_eq!(wh.symbol, "Wh");
        assert!((188_280.0 * wh.factor - 52.3).abs() < 1e-9);
        assert_eq!(display_scale(Unit::Joule, "cpu.energy", 1.0).symbol, "J");
        assert_eq!(display_scale(Unit::Watt, "battery.rate", -23.4).symbol, "W");
        assert_eq!(state_text("power.ac", 1.0).as_deref(), Some("Plugged in"));
        assert_eq!(state_text("power.ac", 0.0).as_deref(), Some("On battery"));
        assert_eq!(state_text("power.saver", 1.0).as_deref(), Some("On"));
        assert_eq!(
            state_text("power.effective_mode", 2.0).as_deref(),
            Some("Balanced")
        );
        assert_eq!(
            state_text("power.effective_mode", 5.0).as_deref(),
            Some("Game mode")
        );
        assert_eq!(state_text("power.effective_mode", 9.0), None);
        assert_eq!(state_text("power.effective_mode", -1.0), None);
        assert_eq!(state_text("power.ac", f64::NAN), None);
    }
    use crate::ui::tz::days_from_civil;

    fn ts(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Timestamp {
        Timestamp::from_secs(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
    }

    #[test]
    fn the_nvme_critical_warning_reads_as_words_not_a_bit_mask() {
        let us = FormatProfile::en_us();
        let text = |bits: f64| us.quantity(Unit::Count, "disk.critical_warning", bits);
        assert_eq!(text(0.0), "none");
        assert_eq!(text(4.0), "reliability degraded");
        assert_eq!(text(9.0), "spare capacity below its threshold, read-only");
        assert_eq!(text(32.0), "other");
        assert_eq!(text(f64::NAN), "\u{2013}");
    }

    #[test]
    fn the_classifier_codes_of_the_label_series_read_as_words() {
        assert_eq!(
            state_text("label.role.gpu", 3.0).as_deref(),
            Some("dominant")
        );
        // Item 318 (review m3): the role "off" by the one word of the state; it read "off".
        assert_eq!(
            state_text("label.role.mem", 0.0).as_deref(),
            Some("not saturated")
        );
        assert_eq!(state_text("label.role.mem", 9.0), None);
        let build = perfy_analyze::workload::Workload::Build;
        assert_eq!(
            state_text("label.workload", f64::from(build.code())).as_deref(),
            Some(build.name())
        );
    }

    #[test]
    fn numbers_use_the_profile_separators() {
        let user = FormatProfile::user_custom();
        let fr = FormatProfile::day_first();
        let us = FormatProfile::en_us();
        assert_eq!(user.number(1234567.891, 2), "1 234 567,89");
        assert_eq!(fr.number(1234567.891, 2), "1\u{202F}234\u{202F}567,89");
        assert_eq!(us.number(1234567.891, 2), "1,234,567.89");
        assert_eq!(us.number(999.0, 0), "999");
        assert_eq!(us.number(-1234.5, 1), "\u{2212}1,234.5");
        assert_eq!(
            us.quantity(Unit::DecibelMilliwatt, "net.wifi.rssi", -56.0),
            "\u{2212}56\u{a0}dBm"
        );
        assert_eq!(us.number(-0.04, 1), "0.0", "no negative zero");
        assert_eq!(us.number(f64::NAN, 1), "\u{2013}");
    }

    #[test]
    fn quantities_use_si_display_units_in_every_profile() {
        for (p, pct, temp, watt, ghz, gib, mib) in [
            (
                FormatProfile::user_custom(),
                "45,3\u{a0}%",
                "71,5\u{a0}°C",
                "88,2\u{a0}W",
                "5,45\u{a0}GHz",
                "23,4\u{a0}GiB",
                "512\u{a0}MiB",
            ),
            (
                FormatProfile::day_first(),
                "45,3\u{a0}%",
                "71,5\u{a0}°C",
                "88,2\u{a0}W",
                "5,45\u{a0}GHz",
                "23,4\u{a0}GiB",
                "512\u{a0}MiB",
            ),
            (
                FormatProfile::en_us(),
                "45.3\u{a0}%",
                "71.5\u{a0}°C",
                "88.2\u{a0}W",
                "5.45\u{a0}GHz",
                "23.4\u{a0}GiB",
                "512\u{a0}MiB",
            ),
        ] {
            assert_eq!(p.quantity(Unit::Ratio, "cpu.busy", 0.453), pct);
            assert_eq!(p.quantity(Unit::Celsius, "cpu.temp", 71.5), temp);
            assert_eq!(p.quantity(Unit::Watt, "cpu.power.package", 88.2), watt);
            assert_eq!(p.quantity(Unit::Hertz, "cpu.clock", 5.45e9), ghz);
            assert_eq!(p.quantity(Unit::Byte, "mem.used", 23.4 * GIB), gib);
            assert_eq!(
                p.quantity(Unit::Byte, "gpu.vram.dedicated", 512.0 * MIB),
                mib
            );
        }
    }

    #[test]
    fn storage_rates_are_mb_per_second_and_network_rates_bits_per_second() {
        let p = FormatProfile::en_us();
        assert_eq!(
            p.quantity(Unit::BytePerSecond, "disk.read.bytes", 1.5e9),
            "1,500.0\u{a0}MB/s"
        );
        assert_eq!(
            p.quantity(Unit::BytePerSecond, "net.rx", 125e6),
            "1.00\u{a0}Gbit/s"
        );
        assert_eq!(
            p.quantity(Unit::BytePerSecond, "net.tx", 2.5e6),
            "20.0\u{a0}Mbit/s"
        );
        assert_eq!(
            p.quantity(Unit::BytePerSecond, "net.tx", 1000.0),
            "8\u{a0}kbit/s"
        );
        assert_eq!(
            p.quantity(Unit::BytePerSecond, "net.tx", 10.0),
            "80\u{a0}bit/s"
        );
        assert_eq!(p.quantity(Unit::Count, "proc.count", 1234.0), "1,234");
    }

    #[test]
    fn dates_and_times_follow_the_patterns_in_local_time() {
        let t = ts(2026, 10, 4, 8, 27, 22);
        assert_eq!(
            FormatProfile::user_custom().date_time(t),
            "2026-10-04 10:27:22"
        );
        assert_eq!(
            FormatProfile::day_first().date_time(t),
            "04/10/2026 10:27:22"
        );
        assert_eq!(FormatProfile::en_us().date_time(t), "10/4/2026 8:27:22 AM");
        assert_eq!(FormatProfile::user_custom().offset_label(t), "UTC+02:00");
    }

    /// The local day starts at local midnight: 22:00 UTC the evening before at UTC+02:00, and 00:00 UTC at UTC.
    #[test]
    fn the_local_day_starts_at_local_midnight() {
        let t = ts(2026, 10, 4, 8, 27, 22);
        assert_eq!(
            FormatProfile::day_first().local_midnight(t),
            ts(2026, 10, 3, 22, 0, 0)
        );
        assert_eq!(
            FormatProfile::en_us().local_midnight(t),
            ts(2026, 10, 4, 0, 0, 0)
        );
        // Just after local midnight and just before it.
        assert_eq!(
            FormatProfile::day_first().local_midnight(ts(2026, 10, 3, 22, 0, 0)),
            ts(2026, 10, 3, 22, 0, 0)
        );
        assert_eq!(
            FormatProfile::day_first().local_midnight(ts(2026, 10, 3, 21, 59, 59)),
            ts(2026, 10, 2, 22, 0, 0)
        );
    }

    /// 2026-10-25 00:00-04:00 Europe/Berlin: UTC instants stay distinct and increasing while the local hour 02:00 is
    /// shown twice, once with each offset.
    #[test]
    fn the_repeated_local_hour_of_the_dst_end_is_visible() {
        let p = FormatProfile::user_custom();
        let instants: Vec<Timestamp> = (0..=4)
            .map(|h| {
                ts(2026, 10, 24, 22, 0, 0)
                    .checked_add_micros(h * 3_600_000_000)
                    .expect("in range")
            })
            .collect();
        let shown: Vec<String> = instants
            .iter()
            .map(|t| format!("{} {}", p.time(*t), p.offset_label(*t)))
            .collect();
        assert_eq!(
            shown,
            [
                "00:00:00 UTC+02:00",
                "01:00:00 UTC+02:00",
                "02:00:00 UTC+02:00",
                "02:00:00 UTC+01:00",
                "03:00:00 UTC+01:00",
            ]
        );
        assert!(instants.windows(2).all(|w| w[0] < w[1]));
    }

    /// The description of a chart's scale (TILE-SCALE): the display unit, the fewest decimals that write the values.
    #[test]
    fn scale_ranges_write_the_values_with_the_fewest_decimals() {
        let p = FormatProfile::en_us();
        let r = |unit, metric, hi| p.range_compact(unit, metric, 0.0, hi);
        assert_eq!(r(Unit::Watt, "power.wall", 500.0), "0 to 500\u{a0}W");
        assert_eq!(r(Unit::Watt, "power.wall", 0.5), "0 to 0.5\u{a0}W");
        assert_eq!(r(Unit::Ratio, "cpu.busy", 1.0), "0 to 100\u{a0}%");
        assert_eq!(
            r(Unit::BytePerSecond, "net.rx", 2500.0),
            "0 to 20\u{a0}kbit/s"
        );
        assert_eq!(
            r(Unit::BytePerSecond, "net.rx", 625_000.0),
            "0 to 5\u{a0}Mbit/s"
        );
        assert_eq!(
            r(Unit::BytePerSecond, "disk.read.bytes", 5e6),
            "0 to 5\u{a0}MB/s"
        );
        assert_eq!(r(Unit::PerSecond, "frame.fps", 100.0), "0 to 100\u{a0}fps");
        assert_eq!(
            p.range_compact(Unit::Celsius, "cpu.temp", 40.0, 70.0),
            "40 to 70\u{a0}\u{b0}C"
        );
        assert_eq!(
            p.range_compact(Unit::Watt, "power.wall", -50.0, 50.0),
            "\u{2212}50 to 50\u{a0}W"
        );
        assert_eq!(
            r(Unit::Watt, "power.wall", f64::NAN),
            "0 to \u{2013}\u{a0}W"
        );
    }

    #[test]
    fn vendor_quantities_show_their_units() {
        let p = FormatProfile::en_us();
        assert_eq!(p.quantity(Unit::Ampere, "cpu.tdc", 68.04), "68.0\u{a0}A");
        assert_eq!(
            p.quantity(Unit::Volt, "cpu.voltage.core", 1.236),
            "1.236\u{a0}V"
        );
        assert_eq!(
            p.quantity(Unit::RevolutionsPerMinute, "cooler.pump.speed", 2410.4),
            "2,410\u{a0}rpm"
        );
        assert_eq!(
            p.quantity(Unit::Ratio, "cooler.pump.duty", 0.7),
            "70\u{a0}%"
        );
        assert_eq!(
            p.quantity(Unit::Byte, "gpu.vram.used", 11.6e9),
            "10.8\u{a0}GiB"
        );
        assert_eq!(
            p.quantity(Unit::Byte, "gpu.vram.used", 300.0 * MIB),
            "300\u{a0}MiB"
        );
        assert_eq!(
            p.quantity(Unit::PerSecond, "frame.fps", 59.96),
            "60.0\u{a0}fps"
        );
        assert_eq!(
            p.quantity(Unit::Second, "frame.time.p99", 0.0189),
            "18.9\u{a0}ms"
        );
        assert_eq!(p.quantity(Unit::Count, "frame.pid", 12345.0), "12345");
        // LE-14: every process id, not only the frame target's.
        for metric in ["gpu.proc.first.pid", "gpu.proc.second.pid"] {
            assert_eq!(
                p.quantity(Unit::Count, metric, 19188.0),
                "19188",
                "{metric}"
            );
        }
        assert_ne!(p.quantity(Unit::Count, "proc.count", 19188.0), "19188");
    }

    /// BC-2853 (LV-09): process ids and state codes have no minimum, maximum or mean; amounts do.
    #[test]
    fn identifiers_and_state_codes_have_no_range() {
        assert!(!has_range("gpu.proc.second.pid", 2892.0));
        assert!(!has_range("frame.pid", 4242.0));
        assert!(!has_range("power.ac", 1.0));
        assert!(has_range("proc.count", 312.0));
        assert!(has_range("cpu.load", f64::NAN));
    }

    /// PA-18: a drive's bytes written read in GB or MB (SI, as storage rates); memory keeps GiB.
    #[test]
    fn storage_amounts_are_in_si_units() {
        let p = FormatProfile::en_us();
        assert_eq!(p.quantity(Unit::Byte, "disk.written", 2.1e9), "2.1\u{a0}GB");
        assert_eq!(p.quantity(Unit::Byte, "disk.written", 3.5e8), "350\u{a0}MB");
        assert_eq!(
            p.quantity(Unit::Byte, "mem.used", 2.0 * GIB),
            "2.0\u{a0}GiB"
        );
    }

    /// UIR-24: durations below 1 ms in µs without decimals, from 1 ms in ms with 1 decimal, from 1 s in seconds.
    /// BC-337 (LUI-23): no decimal finer than the metric's catalogue resolution, so Now shows what the store keeps.
    #[test]
    fn quantities_show_no_decimal_finer_than_the_resolution() {
        let p = FormatProfile::en_us();
        // NVMe composite temperature: whole kelvin, 321 K = 47.85 °C, stored as 48 °C.
        assert_eq!(p.quantity(Unit::Celsius, "disk.temp", 47.85), "48\u{a0}°C");
        // ADLX fan duty: whole percent.
        assert_eq!(p.quantity(Unit::Ratio, "gpu.fan.duty", 1.0), "100\u{a0}%");
        // Tctl at 0.125 °C keeps one decimal; an unknown metric keeps its unit's decimals.
        assert_eq!(
            p.quantity(Unit::Celsius, "cpu.tctl", 71.375),
            "71.4\u{a0}°C"
        );
        assert_eq!(
            p.quantity(Unit::Celsius, "no.such.metric", 47.85),
            "47.9\u{a0}°C"
        );
        assert_eq!(resolution_decimals("disk.temp", 1.0), Some(0));
        assert_eq!(resolution_decimals("cpu.busy", 100.0), Some(1));
        assert_eq!(resolution_decimals("no.such.metric", 1.0), None);
    }

    #[test]
    fn durations_follow_their_magnitude() {
        let p = FormatProfile::en_us();
        let d = |v: f64| p.quantity(Unit::Second, "disk.read.latency", v);
        assert_eq!(d(45e-6), "45\u{a0}µs");
        assert_eq!(d(0.9e-3), "900\u{a0}µs");
        assert_eq!(d(1.2e-3), "1.2\u{a0}ms");
        assert_eq!(d(0.9996e-3), "1.0\u{a0}ms", "no 1000 µs");
        assert_eq!(d(0.0), "0\u{a0}s", "no time at all");
        assert_eq!(
            display_scale(Unit::Second, "frame.time.p99", 0.0).symbol,
            "ms"
        );
        assert_eq!(d(18.94e-3), "18.9\u{a0}ms");
        assert_eq!(d(59.4), "59.4\u{a0}s");
        assert_eq!(d(1810.0), "30\u{a0}min\u{a0}10\u{a0}s", "a minute or more");
        assert_eq!(d(3600.0), "1\u{a0}h\u{a0}00\u{a0}min");
    }

    /// LUI-27: event rates of 100/s or more and duties are whole numbers.
    #[test]
    fn large_rates_and_duties_have_no_decimals() {
        let p = FormatProfile::en_us();
        let rate = |v: f64| p.quantity(Unit::PerSecond, "mem.page_faults.x", v);
        assert_eq!(rate(1_079_568.8), "1,079,569\u{a0}/s");
        assert_eq!(rate(99.94), "99.9\u{a0}/s");
        assert_eq!(
            p.quantity(Unit::PerSecond, "frame.fps", 144.26),
            "144.3\u{a0}fps"
        );
        assert_eq!(
            p.quantity(Unit::Ratio, "board.fan.duty", 0.996),
            "100\u{a0}%"
        );
        assert_eq!(p.quantity(Unit::Ratio, "cpu.busy", 0.996), "99.6\u{a0}%");
    }

    /// D3 (BC-2961): a saturation score reads from 0 to 1 with two decimals and no percent sign, as Bottlenecks writes
    /// it; the other ratios that are not utilisations (confidence, frame headroom) stay in percent, as Bottlenecks
    /// writes them too.
    #[test]
    fn saturation_scores_read_from_0_to_1_and_other_ratios_in_percent() {
        let p = FormatProfile::en_us();
        assert_eq!(p.quantity(Unit::Ratio, "label.score.gpu", 0.62), "0.62");
        assert_eq!(p.quantity(Unit::Ratio, "label.score.cpu_all", 1.0), "1.00");
        assert_eq!(p.quantity(Unit::Ratio, "label.score.mem", 0.0004), "0.00");
        let comma = FormatProfile::with_style(NumberStyle::Comma, TimeZone::utc());
        assert_eq!(
            comma.quantity(Unit::Ratio, "label.score.disk", 0.25),
            "0,25"
        );
        assert_eq!(
            display_scale(Unit::Ratio, "label.score.net", 0.5),
            DisplayScale {
                factor: 1.0,
                decimals: 2,
                symbol: ""
            }
        );
        assert_eq!(
            p.quantity(Unit::Ratio, "label.confidence", 0.86),
            "86.0\u{a0}%"
        );
        assert_eq!(
            p.quantity(Unit::Ratio, "label.headroom", 0.45),
            "45.0\u{a0}%"
        );
        assert!(is_score("label.score.vram") && !is_score("label.scores") && !is_score("cpu.busy"));
    }

    /// UIR-24 (UIR-D6): clocks in GHz with 2 decimals; MHz without decimals where the per-core table asks.
    #[test]
    fn clocks_read_in_ghz_and_mhz_on_request() {
        let p = FormatProfile::en_us();
        assert_eq!(
            p.quantity(Unit::Hertz, "gpu.clock.memory", 1.25e9),
            "1.25\u{a0}GHz"
        );
        assert_eq!(
            p.quantity(Unit::Hertz, "cpu.freq.effective", 5.551e9),
            "5.55\u{a0}GHz"
        );
        assert_eq!(
            p.quantity(Unit::Hertz, "gpu.clock.core", 4.2e7),
            "42\u{a0}MHz"
        );
        assert_eq!(p.quantity(Unit::Hertz, "gpu.clock.core", 0.0), "0\u{a0}MHz");
        assert_eq!(p.mhz(5.4504e9), "5,450\u{a0}MHz");
        assert_eq!(FormatProfile::user_custom().mhz(5.4504e9), "5 450\u{a0}MHz");
    }

    /// BC-3161 (item 408): a display's refresh rate reads in Hz with two decimals, as stored, whatever its magnitude;
    /// it read "0 MHz" (a value) and "GHz" (the History picker's unit hint). A clock keeps its units.
    #[test]
    fn a_refresh_rate_reads_in_hertz_with_two_decimals() {
        let p = FormatProfile::en_us();
        let r = "session.display.refresh";
        assert_eq!(p.quantity(Unit::Hertz, r, 143.98), "143.98\u{a0}Hz");
        assert_eq!(p.quantity(Unit::Hertz, r, 59.94), "59.94\u{a0}Hz");
        assert_eq!(p.quantity(Unit::Hertz, r, 1_000.0), "1,000.00\u{a0}Hz");
        assert_eq!(
            display_scale(Unit::Hertz, r, 0.0).symbol,
            "Hz",
            "the unit hint"
        );
        let axis = display_scale(Unit::Hertz, r, 144.0);
        assert_eq!((axis.factor, axis.decimals), (1.0, 2));
        // Any hertz value below 1 kHz reads in Hz; a clock's 0 and its MHz and GHz stay.
        assert_eq!(p.quantity(Unit::Hertz, "gpu.clock", 500.0), "500\u{a0}Hz");
        assert_eq!(
            display_scale(Unit::Hertz, "cpu.freq.actual", 0.0).symbol,
            "GHz"
        );
        assert_eq!(
            p.quantity(Unit::Hertz, "cpu.freq.actual", 4.2e9),
            "4.20\u{a0}GHz"
        );
    }

    /// BC-3161: every hertz series the catalogue stores finer than 1 Hz is no clock and is in [`LOW_HERTZ`].
    #[test]
    fn every_hertz_series_finer_than_a_hertz_reads_in_hertz() {
        for m in perfy_model::metrics::METRICS {
            if m.unit == Unit::Hertz && m.resolution < 1.0 {
                assert!(LOW_HERTZ.contains(&m.metric), "{}", m.metric);
            }
        }
    }

    #[test]
    fn state_series_read_as_words() {
        let p = FormatProfile::en_us();
        assert_eq!(p.quantity(Unit::Count, "session.game_mode", 1.0), "On");
        assert_eq!(p.quantity(Unit::Count, "session.game_mode", 0.0), "Off");
        assert_eq!(p.quantity(Unit::Count, "session.game_listed", 1.0), "Yes");
        assert_eq!(p.quantity(Unit::Count, "session.game_listed", 0.0), "No");
        // Item 466: display.0 is the Sensors page's "Display 1"; an index outside the list is no display name.
        assert_eq!(
            p.quantity(Unit::Count, "session.display.index", 0.0),
            "Display 1"
        );
        assert_eq!(
            p.quantity(Unit::Count, "session.display.index", 15.0),
            "Display 16"
        );
        assert_eq!(state_text("session.display.index", 16.0), None);
        assert_eq!(state_text("session.display.index", -1.0), None);
        assert_eq!(p.quantity(Unit::Count, "frame.sync_interval", 0.0), "off");
        assert_eq!(
            p.quantity(Unit::Count, "frame.sync_interval", 2.0),
            "on (every 2 refreshes)"
        );
        assert_eq!(
            p.quantity(Unit::Count, "frame.present_mode", 3.0),
            "hardware independent flip"
        );
        assert_eq!(p.quantity(Unit::Count, "label.state", 4.0), "CAPPED");
        assert_eq!(p.quantity(Unit::Count, "label.reason", 4.0), "CAPPED_VSYNC");
        // A code without a name stays a number.
        assert_eq!(p.quantity(Unit::Count, "frame.present_mode", 42.0), "42");
    }

    #[test]
    fn storage_sizes_use_si_prefixes() {
        let p = FormatProfile::en_us();
        assert_eq!(p.storage_size(116_121), "116.1\u{a0}kB");
        assert_eq!(p.storage_size(25_400_000), "25.4\u{a0}MB");
        assert_eq!(p.storage_size(4_000_787_030_016), "4.00\u{a0}TB");
    }

    #[test]
    fn durations_are_compact() {
        let p = FormatProfile::en_us();
        assert_eq!(p.duration(42.0), "42\u{a0}s");
        assert_eq!(p.duration(200.0), "3\u{a0}min\u{a0}20\u{a0}s");
        assert_eq!(p.duration(3900.0), "1\u{a0}h\u{a0}05\u{a0}min");
        assert_eq!(p.duration(90_000.0), "1\u{a0}d\u{a0}01\u{a0}h");
    }

    #[test]
    fn number_styles_round_trip_through_their_keys() {
        for s in NumberStyle::ALL {
            assert_eq!(NumberStyle::from_key(s.key()), Some(s));
        }
        assert_eq!(
            FormatProfile::with_style(NumberStyle::Comma, TimeZone::utc()).number(1234.5, 1),
            "1 234,5"
        );
    }
    /// NVML-UI (CP.1): the performance state reads P0 to P15 and the clock-event reasons in words; a value out of
    /// range, NaN, an infinity or a huge mask never panics and falls back to a plain number or "other".
    #[test]
    fn nvidia_states_read_in_words_and_garbage_does_not_panic() {
        let p = FormatProfile::en_us();
        let q = |metric: &str, v: f64| p.quantity(Unit::Count, metric, v);
        assert_eq!(q("gpu.pstate", 0.0), "P0");
        assert_eq!(q("gpu.pstate", 15.0), "P15");
        assert_eq!(q("gpu.pstate", 16.0), "16");
        assert_eq!(q("gpu.pstate", -1.0), "\u{2212}1");
        assert_eq!(q("gpu.clock.reasons", 0.0), "none");
        assert_eq!(q("gpu.clock.reasons", 4.0), "software power cap");
        assert_eq!(
            q("gpu.clock.reasons", f64::from(0x44)),
            "software power cap, hardware thermal limit"
        );
        assert_eq!(q("gpu.clock.reasons", 1.0), "GPU idle");
        assert_eq!(q("gpu.clock.reasons", f64::from(0x1_0000)), "other");
        for v in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -1e300,
            1e300,
            9_007_199_254_740_992.0,
        ] {
            for metric in ["gpu.pstate", "gpu.clock.reasons"] {
                assert!(!q(metric, v).is_empty(), "{metric} {v}");
            }
        }
    }
}
