//! The PresentMon CSV parser (M8, sensors.md section 8; threat model TM-63, gate item SG4-02).
//!
//! PresentMon's output is untrusted input: the first column is the process name, which any process controls
//! (commas included, so a crafted name shifts every later column), and a replaced or misbehaving executable
//! could write anything. The parser therefore:
//!
//! - decodes the stream: PresentMon (2.5.1 and 2.6.0, the same `Console.cpp`) writes UTF-16LE with a byte-order
//!   mark when its standard output is a file (captured) and single bytes when it is a pipe, as the collector's
//!   is (measured with `--help`, whose standard error goes through the same code); a stream starting with
//!   `FF FE`, or whose second byte is 0, is read as UTF-16LE, any other as single bytes (a UTF-8 byte-order mark
//!   is skipped). Every code unit outside ASCII becomes `?`, so
//!   only ASCII reaches the fields and a comma stays a comma;
//! - splits the decoded stream into lines of at most [`MAX_LINE`] characters; a longer line is discarded up to
//!   its end and counted ([`Counters::overlong`]);
//! - takes the first line as the header and requires every column of [`Column`] in it, by name, at most
//!   [`MAX_COLUMNS`] columns, no duplicate; a stream without a valid header yields no row;
//! - drops and counts a row whose column count differs from the header's ([`Counters::columns`]: the comma
//!   shift), or whose used fields are not plain numbers in range ([`Counters::values`]);
//! - ignores the process-name column entirely (the row is attributed by its process ID, which the supervisor
//!   joins with the collector's (PID, CreateTime) snapshot), and every column it does not use;
//! - keeps nothing but the numbers of [`Row`]: no string from the stream reaches the store or a log.
//!
//! Fields: integers are ASCII digits (at most 20); times are `digits[.digits]` without sign or exponent, at
//! most 32 bytes, from 0 to [`MAX_MS`]; `NA` is accepted where PresentMon writes it for a frame that was not
//! displayed or a metric it could not measure. Format: PresentMon default metrics with `--qpc_time` (captured
//! 2.5.1 output under `tests/fixtures/`; 2.6.0 writes the same 28 columns for the collector's arguments and adds
//! three only with `--write_display_metadata`, which the collector does not pass).

/// Longest line accepted, in bytes (a 2.5.1 or 2.6.0 row is about 300 bytes).
pub const MAX_LINE: usize = 4096;
/// Most columns accepted in the header (2.5.1 and 2.6.0 write 28; 31 with 2.6.0's `--write_display_metadata`).
pub const MAX_COLUMNS: usize = 64;
/// Largest time value accepted, in milliseconds (one minute).
pub const MAX_MS: f64 = 60_000.0;
/// Longest numeric field, in bytes.
const MAX_NUMBER: usize = 32;

/// The columns the parser uses, by their PresentMon names (the same in 2.5.1 and 2.6.0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    ProcessId,
    SyncInterval,
    AllowsTearing,
    PresentMode,
    TimeInQpc,
    MsBetweenPresents,
    MsBetweenDisplayChange,
    MsUntilDisplayed,
    MsCpuBusy,
    MsCpuWait,
    MsGpuBusy,
    MsAllInputToPhotonLatency,
}

impl Column {
    pub const ALL: [Column; 12] = [
        Column::ProcessId,
        Column::SyncInterval,
        Column::AllowsTearing,
        Column::PresentMode,
        Column::TimeInQpc,
        Column::MsBetweenPresents,
        Column::MsBetweenDisplayChange,
        Column::MsUntilDisplayed,
        Column::MsCpuBusy,
        Column::MsCpuWait,
        Column::MsGpuBusy,
        Column::MsAllInputToPhotonLatency,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Column::ProcessId => "ProcessID",
            Column::SyncInterval => "SyncInterval",
            Column::AllowsTearing => "AllowsTearing",
            Column::PresentMode => "PresentMode",
            Column::TimeInQpc => "TimeInQPC",
            Column::MsBetweenPresents => "MsBetweenPresents",
            Column::MsBetweenDisplayChange => "MsBetweenDisplayChange",
            Column::MsUntilDisplayed => "MsUntilDisplayed",
            Column::MsCpuBusy => "MsCPUBusy",
            Column::MsCpuWait => "MsCPUWait",
            Column::MsGpuBusy => "MsGPUBusy",
            Column::MsAllInputToPhotonLatency => "MsAllInputToPhotonLatency",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// PresentMon's presentation mode, stored as its code (`frame.present_mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PresentMode {
    /// Any other text, including `Other` and modes newer releases add.
    Unknown = 0,
    HardwareLegacyFlip = 1,
    HardwareLegacyCopy = 2,
    HardwareIndependentFlip = 3,
    ComposedFlip = 4,
    HardwareComposedIndependentFlip = 5,
    ComposedCopyGpuGdi = 6,
    ComposedCopyCpuGdi = 7,
}

impl PresentMode {
    pub const ALL: [PresentMode; 8] = [
        PresentMode::Unknown,
        PresentMode::HardwareLegacyFlip,
        PresentMode::HardwareLegacyCopy,
        PresentMode::HardwareIndependentFlip,
        PresentMode::ComposedFlip,
        PresentMode::HardwareComposedIndependentFlip,
        PresentMode::ComposedCopyGpuGdi,
        PresentMode::ComposedCopyCpuGdi,
    ];

    /// The mode for PresentMon's text (exact, case-sensitive); anything else is `Unknown`.
    pub fn from_text(text: &[u8]) -> PresentMode {
        match text {
            b"Hardware: Legacy Flip" => PresentMode::HardwareLegacyFlip,
            b"Hardware: Legacy Copy to front buffer" => PresentMode::HardwareLegacyCopy,
            b"Hardware: Independent Flip" => PresentMode::HardwareIndependentFlip,
            b"Composed: Flip" => PresentMode::ComposedFlip,
            b"Hardware Composed: Independent Flip" => PresentMode::HardwareComposedIndependentFlip,
            b"Composed: Copy with GPU GDI" => PresentMode::ComposedCopyGpuGdi,
            b"Composed: Copy with CPU GDI" => PresentMode::ComposedCopyCpuGdi,
            _ => PresentMode::Unknown,
        }
    }

    pub const fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(code: u8) -> Option<PresentMode> {
        Self::ALL.into_iter().find(|m| m.code() == code)
    }

    /// The application owns the display surface (a hardware flip or copy): frames are paced by the display
    /// and the application's own sync interval, not by DWM composition.
    pub const fn is_hardware(self) -> bool {
        matches!(
            self,
            PresentMode::HardwareLegacyFlip
                | PresentMode::HardwareLegacyCopy
                | PresentMode::HardwareIndependentFlip
                | PresentMode::HardwareComposedIndependentFlip
        )
    }
}

/// One frame of the target process, as parsed (times in milliseconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub pid: u32,
    /// The application's sync interval (-1 when PresentMon could not tell, 0 = no vsync).
    pub sync_interval: i32,
    pub allows_tearing: bool,
    pub present_mode: PresentMode,
    /// Present start, QPC ticks.
    pub qpc: u64,
    pub between_presents_ms: f64,
    pub between_display_ms: Option<f64>,
    /// From the Present() call until the frame was displayed; `None` for a frame never displayed (dropped).
    pub until_displayed_ms: Option<f64>,
    pub cpu_busy_ms: f64,
    pub cpu_wait_ms: f64,
    pub gpu_busy_ms: Option<f64>,
    pub input_latency_ms: Option<f64>,
}

impl Row {
    pub fn displayed(&self) -> bool {
        self.until_displayed_ms.is_some()
    }
}

/// Why the header was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderError {
    TooManyColumns(usize),
    Missing(&'static str),
    Duplicate(&'static str),
}

impl std::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HeaderError::TooManyColumns(n) => write!(f, "the header has {n} columns"),
            HeaderError::Missing(c) => write!(f, "the header lacks column {c}"),
            HeaderError::Duplicate(c) => write!(f, "the header repeats column {c}"),
        }
    }
}

/// The positions of the used columns in the header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    columns: usize,
    at: [usize; Column::ALL.len()],
    /// For each position, the index of the used column there ([`UNUSED`] for the others): a row's fields go
    /// to their columns as they are split, without a list of every field.
    slot_of: [u8; MAX_COLUMNS],
}

/// A position of [`Header::slot_of`] whose column is not used.
const UNUSED: u8 = u8::MAX;

impl Header {
    pub fn parse(line: &[u8]) -> Result<Header, HeaderError> {
        let fields: Vec<&[u8]> = line.split(|b| *b == b',').collect();
        if fields.len() > MAX_COLUMNS {
            return Err(HeaderError::TooManyColumns(fields.len()));
        }
        let mut at = [usize::MAX; Column::ALL.len()];
        for c in Column::ALL {
            let mut found = fields
                .iter()
                .enumerate()
                .filter(|(_, f)| **f == c.name().as_bytes());
            let first = found.next().ok_or(HeaderError::Missing(c.name()))?;
            if found.next().is_some() {
                return Err(HeaderError::Duplicate(c.name()));
            }
            if let Some(slot) = at.get_mut(c.index()) {
                *slot = first.0;
            }
        }
        let mut slot_of = [UNUSED; MAX_COLUMNS];
        for c in Column::ALL {
            if let (Some(&position), Ok(index)) = (at.get(c.index()), u8::try_from(c.index()))
                && let Some(slot) = slot_of.get_mut(position)
            {
                *slot = index;
            }
        }
        Ok(Header {
            columns: fields.len(),
            at,
            slot_of,
        })
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    /// Splits `line` at its commas: the used fields by column index, and the number of fields.
    fn split<'a>(&self, line: &'a [u8]) -> ([&'a [u8]; Column::ALL.len()], usize) {
        let mut fields: [&[u8]; Column::ALL.len()] = [&[]; Column::ALL.len()];
        let mut count = 0usize;
        for field in line.split(|b| *b == b',') {
            if let Some(&slot) = self.slot_of.get(count)
                && let Some(f) = fields.get_mut(usize::from(slot))
            {
                *f = field;
            }
            count = count.saturating_add(1);
        }
        (fields, count)
    }
}

/// Why a row was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowError {
    /// The column count differs from the header's.
    Columns,
    /// A used field is not a number in range (or `NA` where none is allowed).
    Value(Column),
}

fn integer(text: &[u8]) -> Option<u64> {
    if text.is_empty() || text.len() > 20 {
        return None;
    }
    text.iter().try_fold(0u64, |value, &b| {
        let digit = b.checked_sub(b'0').filter(|d| *d <= 9)?;
        value.checked_mul(10)?.checked_add(u64::from(digit))
    })
}

/// A time in milliseconds: `digits[.digits]`, 0 to [`MAX_MS`].
fn millis(text: &[u8]) -> Option<f64> {
    if text.is_empty() || text.len() > MAX_NUMBER {
        return None;
    }
    let mut parts = text.splitn(2, |b| *b == b'.');
    let whole = parts.next().unwrap_or(&[]);
    let frac = parts.next();
    let digits = |p: &[u8]| !p.is_empty() && p.iter().all(u8::is_ascii_digit);
    if !digits(whole) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    let v: f64 = std::str::from_utf8(text).ok()?.parse().ok()?;
    (v.is_finite() && (0.0..=MAX_MS).contains(&v)).then_some(v)
}

/// `NA`, or a time.
fn optional_millis(text: &[u8]) -> Option<Option<f64>> {
    if text == b"NA" {
        Some(None)
    } else {
        millis(text).map(Some)
    }
}

/// Parses one data row against `header`.
pub fn parse_row(header: &Header, line: &[u8]) -> Result<Row, RowError> {
    let (fields, count) = header.split(line);
    if count != header.columns {
        return Err(RowError::Columns);
    }
    let f = |c: Column| fields.get(c.index()).copied().unwrap_or(&[]);
    let bad = RowError::Value;
    let pid = integer(f(Column::ProcessId))
        .and_then(|v| u32::try_from(v).ok())
        .filter(|p| *p != 0)
        .ok_or(bad(Column::ProcessId))?;
    let sync_interval = match f(Column::SyncInterval) {
        b"-1" => -1,
        t => integer(t)
            .and_then(|v| i32::try_from(v).ok())
            .filter(|v| *v <= 4)
            .ok_or(bad(Column::SyncInterval))?,
    };
    let allows_tearing = match f(Column::AllowsTearing) {
        b"0" => false,
        b"1" => true,
        _ => return Err(bad(Column::AllowsTearing)),
    };
    let mode_text = f(Column::PresentMode);
    if mode_text.len() > 64 {
        return Err(bad(Column::PresentMode));
    }
    let need = |c: Column| millis(f(c)).ok_or(bad(c));
    let maybe = |c: Column| optional_millis(f(c)).ok_or(bad(c));
    Ok(Row {
        pid,
        sync_interval,
        allows_tearing,
        present_mode: PresentMode::from_text(mode_text),
        qpc: integer(f(Column::TimeInQpc)).ok_or(bad(Column::TimeInQpc))?,
        between_presents_ms: need(Column::MsBetweenPresents)?,
        between_display_ms: maybe(Column::MsBetweenDisplayChange)?,
        until_displayed_ms: maybe(Column::MsUntilDisplayed)?,
        cpu_busy_ms: need(Column::MsCpuBusy)?,
        cpu_wait_ms: need(Column::MsCpuWait)?,
        gpu_busy_ms: maybe(Column::MsGpuBusy)?,
        input_latency_ms: maybe(Column::MsAllInputToPhotonLatency)?,
    })
}

/// What the parser saw, for diagnostics and the dropped-row series.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Rows parsed.
    pub rows: u64,
    /// Rows dropped for a wrong column count.
    pub columns: u64,
    /// Rows dropped for a field that is not a number in range.
    pub values: u64,
    /// Lines longer than [`MAX_LINE`], discarded.
    pub overlong: u64,
    /// Header lines refused (the stream then yields no row).
    pub headers_refused: u64,
    /// Bytes received.
    pub bytes: u64,
}

impl Counters {
    /// Rows dropped for any reason.
    pub fn dropped(&self) -> u64 {
        self.columns.saturating_add(self.values)
    }
}

/// How the stream is encoded, decided from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-16 little endian (PresentMon's output to a file).
    Utf16Le,
    /// Single bytes (ASCII or UTF-8).
    Bytes,
}

/// Replacement for every decoded character outside ASCII.
const NON_ASCII: u8 = b'?';

/// The stream state: the decoder, the line splitter, the header, the counters.
#[derive(Debug, Default)]
pub struct Stream {
    /// `None` until the first two bytes arrived.
    encoding: Option<Encoding>,
    /// Bytes held back: the first bytes before the encoding is known, or the odd byte of a UTF-16 unit.
    held: Vec<u8>,
    line: Vec<u8>,
    /// The decoded bytes of the current push (kept for its capacity).
    decoded: Vec<u8>,
    /// The current line exceeded [`MAX_LINE`]: discard until its end.
    skipping: bool,
    header: Option<Header>,
    /// The header was refused: every later line is ignored.
    refused: bool,
    pub counters: Counters,
}

impl Stream {
    pub fn new() -> Stream {
        Stream::default()
    }

    pub fn header(&self) -> Option<&Header> {
        self.header.as_ref()
    }

    pub fn encoding(&self) -> Option<Encoding> {
        self.encoding
    }

    /// Feeds bytes as they arrive; calls `row` for every accepted row. Never panics, whatever the bytes.
    pub fn push(&mut self, bytes: &[u8], mut row: impl FnMut(Row)) {
        self.counters.bytes = self
            .counters
            .bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let mut decoded = std::mem::take(&mut self.decoded);
        decoded.clear();
        if self.encoding.is_none() {
            // The first bytes: held until the encoding is known (at most three bytes are needed).
            let mut first = std::mem::take(&mut self.held);
            first.extend_from_slice(bytes);
            self.decode_first(&first, &mut decoded);
        } else {
            self.decode(bytes, &mut decoded);
        }
        self.push_decoded(&decoded, &mut row);
        self.decoded = decoded;
    }

    /// Decides the encoding from the first bytes (held until there are enough), then decodes them.
    fn decode_first(&mut self, input: &[u8], out: &mut Vec<u8>) {
        let mut rest = input;
        if rest.len() < 3 && !rest.starts_with(&[0xFF, 0xFE]) {
            self.held = input.to_vec();
            return;
        }
        if let Some(after) = rest.strip_prefix(&[0xFF, 0xFE]) {
            self.encoding = Some(Encoding::Utf16Le);
            rest = after;
        } else if rest.get(1) == Some(&0) {
            self.encoding = Some(Encoding::Utf16Le);
        } else {
            self.encoding = Some(Encoding::Bytes);
            rest = rest.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(rest);
        }
        self.decode(rest, out);
    }

    /// Decodes `bytes` into ASCII (every other character becomes `?`) after the odd byte held from the previous
    /// call, keeping an incomplete unit for the next call.
    fn decode(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        let ascii = |c: u16| {
            u8::try_from(c)
                .ok()
                .filter(u8::is_ascii)
                .unwrap_or(NON_ASCII)
        };
        match self.encoding {
            Some(Encoding::Utf16Le) => {
                let mut rest = bytes;
                if let (Some(&low), Some((&high, after))) = (self.held.first(), rest.split_first())
                {
                    out.push(ascii(u16::from_le_bytes([low, high])));
                    self.held.clear();
                    rest = after;
                }
                if !self.held.is_empty() {
                    return;
                }
                let (units, remainder) = rest.as_chunks::<2>();
                out.extend(units.iter().map(|u| ascii(u16::from_le_bytes(*u))));
                self.held.extend_from_slice(remainder);
            }
            _ => out.extend(bytes.iter().map(|b| ascii(u16::from(*b)))),
        }
    }

    /// Feeds decoded ASCII bytes to the line splitter, the run of bytes up to each line end at a time.
    fn push_decoded(&mut self, bytes: &[u8], mut row: impl FnMut(Row)) {
        let mut rest = bytes;
        loop {
            let end = rest.iter().position(|b| *b == b'\n');
            let part = rest.get(..end.unwrap_or(rest.len())).unwrap_or(&[]);
            if !self.skipping {
                if self.line.len().saturating_add(part.len()) > MAX_LINE {
                    self.skipping = true;
                    self.line.clear();
                    self.counters.overlong = self.counters.overlong.saturating_add(1);
                } else {
                    self.line.extend_from_slice(part);
                }
            }
            let Some(end) = end else {
                return;
            };
            if self.skipping {
                self.skipping = false;
            } else {
                let line = std::mem::take(&mut self.line);
                self.line_done(&line, &mut row);
                self.line = line;
            }
            self.line.clear();
            rest = rest.get(end.saturating_add(1)..).unwrap_or(&[]);
        }
    }

    fn line_done(&mut self, line: &[u8], row: &mut impl FnMut(Row)) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || self.refused {
            return;
        }
        let Some(header) = &self.header else {
            match Header::parse(line) {
                Ok(h) => self.header = Some(h),
                Err(_) => {
                    self.refused = true;
                    self.counters.headers_refused = self.counters.headers_refused.saturating_add(1);
                }
            }
            return;
        };
        match parse_row(header, line) {
            Ok(r) => {
                self.counters.rows = self.counters.rows.saturating_add(1);
                row(r);
            }
            Err(RowError::Columns) => {
                self.counters.columns = self.counters.columns.saturating_add(1);
            }
            Err(RowError::Value(_)) => {
                self.counters.values = self.counters.values.saturating_add(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,PresentMode,TimeInQPC,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartQPC,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,MsClickToPhotonLatency";
    const ROW: &str = "game.exe,31692,0x24B43E1EC38,D3D9,1,0,0,Composed: Copy with GPU GDI,422891787520,NA,16.62800000000000,16.48120000000000,0.38270000000000,0.38540000000000,31.9039,422891625449,16.5898,16.2071,0.3827,0.0000,16.6410,0.4081,16.2329,NA,27.7210,NA,NA,NA";

    fn rows(input: &str) -> (Vec<Row>, Counters) {
        let mut s = Stream::new();
        let mut out = Vec::new();
        s.push(input.as_bytes(), |r| out.push(r));
        (out, s.counters)
    }

    /// The stream as PresentMon writes it: a byte-order mark and UTF-16LE.
    fn utf16(text: &str) -> Vec<u8> {
        let mut out = vec![0xFF, 0xFE];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    #[test]
    fn utf16_with_and_without_a_byte_order_mark_decodes_in_any_split() {
        let text = format!("{HEADER}\r\n{ROW}\r\n{ROW}\r\n");
        for bytes in [utf16(&text), utf16(&text)[2..].to_vec()] {
            for chunk in [1, 2, 3, 7, 4096] {
                let mut s = Stream::new();
                let mut n = 0;
                for c in bytes.chunks(chunk) {
                    s.push(c, |_| n += 1);
                }
                assert_eq!(n, 2, "chunk {chunk}");
                assert_eq!(s.encoding(), Some(Encoding::Utf16Le));
                assert_eq!(s.counters.dropped(), 0);
            }
        }
    }

    #[test]
    fn non_ascii_characters_become_question_marks_and_a_utf8_bom_is_skipped() {
        let odd = ROW.replacen("game.exe", "j\u{e9}u\u{1F3AE}.exe", 1);
        let mut s = Stream::new();
        let mut n = 0;
        s.push(&utf16(&format!("{HEADER}\n{odd}\n")), |_| n += 1);
        assert_eq!(n, 1);
        let mut s = Stream::new();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend(format!("{HEADER}\n{odd}\n").bytes());
        s.push(&bytes, |_| n += 1);
        assert_eq!(n, 2);
        assert_eq!(s.encoding(), Some(Encoding::Bytes));
    }

    #[test]
    fn a_captured_row_parses_by_column_name() {
        let (r, c) = rows(&format!("{HEADER}\r\n{ROW}\r\n"));
        assert_eq!(c.rows, 1, "{c:?}");
        let r = r[0];
        assert_eq!(r.pid, 31692);
        assert_eq!(r.sync_interval, 1);
        assert!(!r.allows_tearing);
        assert_eq!(r.present_mode, PresentMode::ComposedCopyGpuGdi);
        assert_eq!(r.qpc, 422_891_787_520);
        assert_eq!(r.between_presents_ms, 16.628);
        assert_eq!(r.between_display_ms, Some(16.4812));
        assert_eq!(r.until_displayed_ms, Some(31.9039));
        assert_eq!(r.cpu_busy_ms, 16.2071);
        assert_eq!(r.cpu_wait_ms, 0.3827);
        assert_eq!(r.gpu_busy_ms, Some(0.4081));
        assert_eq!(r.input_latency_ms, None);
    }

    #[test]
    fn a_comma_in_the_process_name_drops_the_row() {
        let shifted = ROW.replacen("game.exe", "evil,1,2.exe", 1);
        let (r, c) = rows(&format!("{HEADER}\n{shifted}\n{ROW}\n"));
        assert_eq!(r.len(), 1);
        assert_eq!(c.columns, 1);
        assert_eq!(c.dropped(), 1);
    }

    #[test]
    fn the_process_name_is_never_read() {
        let odd = ROW.replacen("game.exe", "<unknown>\u{202e}\u{1b}[31m", 1);
        let (r, _) = rows(&format!("{HEADER}\n{odd}\n"));
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn non_numeric_or_out_of_range_fields_drop_the_row() {
        for (from, to) in [
            (",16.62800000000000,", ",-16.6,"),
            (",16.62800000000000,", ",1e3,"),
            (",16.62800000000000,", ",NaN,"),
            (",16.62800000000000,", ",inf,"),
            (",16.62800000000000,", ",NA,"),
            (",16.62800000000000,", ",60000.5,"),
            (",16.62800000000000,", ",16.,"),
            (",16.62800000000000,", ",.5,"),
            (",16.62800000000000,", ",+16.6,"),
            ("game.exe,31692,", "game.exe,0,"),
            ("game.exe,31692,", "game.exe,4294967296,"),
            (",D3D9,1,0,0,", ",D3D9,-2,0,0,"),
            (",D3D9,1,0,0,", ",D3D9,5,0,0,"),
            (",D3D9,1,0,0,", ",D3D9,1,0,2,"),
            (",422891787520,", ",42289178752x,"),
        ] {
            let bad = ROW.replacen(from, to, 1);
            assert_ne!(bad, ROW, "{from} not found");
            let (r, c) = rows(&format!("{HEADER}\n{bad}\n"));
            assert!(r.is_empty(), "{to}");
            assert_eq!(c.values, 1, "{to}");
        }
    }

    #[test]
    fn na_is_accepted_only_where_presentmon_writes_it() {
        let dropped = ROW.replacen(",31.9039,", ",NA,", 1);
        let (r, _) = rows(&format!("{HEADER}\n{dropped}\n"));
        assert_eq!(r[0].until_displayed_ms, None);
        assert!(!r[0].displayed());
        let sync = ROW.replacen(",D3D9,1,", ",D3D9,-1,", 1);
        assert_eq!(rows(&format!("{HEADER}\n{sync}\n")).0[0].sync_interval, -1);
    }

    #[test]
    fn a_header_without_a_used_column_or_with_a_duplicate_yields_no_row() {
        for header in [
            HEADER.replacen("MsGPUBusy", "MsGPUBusyX", 1),
            HEADER.replacen("MsGPUWait", "MsGPUBusy", 1),
            format!("{HEADER}{}", ",x".repeat(MAX_COLUMNS)),
            "garbage".to_owned(),
        ] {
            let (r, c) = rows(&format!("{header}\n{ROW}\n{ROW}\n"));
            assert!(r.is_empty());
            assert_eq!(c.headers_refused, 1);
            assert_eq!(c.rows + c.dropped(), 0);
        }
    }

    #[test]
    fn overlong_lines_are_discarded_and_the_stream_resynchronises() {
        let long = "x".repeat(MAX_LINE + 10);
        let (r, c) = rows(&format!("{HEADER}\n{long}\n{ROW}\n"));
        assert_eq!(r.len(), 1);
        assert_eq!(c.overlong, 1);
    }

    #[test]
    fn rows_split_across_reads_are_joined() {
        let all = format!("{HEADER}\n{ROW}\n{ROW}\n");
        let mut s = Stream::new();
        let mut n = 0;
        for chunk in all.as_bytes().chunks(7) {
            s.push(chunk, |_| n += 1);
        }
        assert_eq!(n, 2);
        assert_eq!(s.counters.bytes, all.len() as u64);
    }

    #[test]
    fn every_present_mode_round_trips_through_its_code() {
        for m in PresentMode::ALL {
            assert_eq!(PresentMode::from_code(m.code()), Some(m));
        }
        assert_eq!(PresentMode::from_text(b"Other"), PresentMode::Unknown);
        assert_eq!(PresentMode::from_code(99), None);
    }
}
