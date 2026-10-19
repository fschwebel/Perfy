//! The PresentMon parser as it was before V5.19 (`frametiming/csv.rs` up to V5.18): one `Vec` of fields
//! per row, one decoded `Vec` per read and a byte-at-a-time line splitter. The campaign of `presentmon_csv.rs`
//! compares the current parser with it on arbitrary input (V5.19 keeps every row and counter identical).

#![allow(dead_code)]

use perfy_collect::frametiming::csv::{
    Column, Counters, Encoding, HeaderError, MAX_COLUMNS, MAX_LINE, MAX_MS, PresentMode, Row,
};

/// Longest numeric field, in bytes.
const MAX_NUMBER: usize = 32;

/// The positions of the used columns in the header.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Header {
    columns: usize,
    at: [usize; Column::ALL.len()],
}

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
            if let Some(slot) = at.get_mut(c as usize) {
                *slot = first.0;
            }
        }
        Ok(Header {
            columns: fields.len(),
            at,
        })
    }

    fn field<'a>(&self, fields: &[&'a [u8]], c: Column) -> &'a [u8] {
        self.at
            .get(c as usize)
            .and_then(|i| fields.get(*i))
            .copied()
            .unwrap_or(&[])
    }
}

/// Why a row was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowError {
    /// The column count differs from the header's.
    Columns,
    /// A used field is not a number in range (or `NA` where none is allowed).
    Value(Column),
}

fn integer(text: &[u8]) -> Option<u64> {
    if text.is_empty() || text.len() > 20 || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(text).ok()?.parse().ok()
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
fn parse_row(header: &Header, line: &[u8]) -> Result<Row, RowError> {
    let fields: Vec<&[u8]> = line.split(|b| *b == b',').collect();
    if fields.len() != header.columns {
        return Err(RowError::Columns);
    }
    let f = |c: Column| header.field(&fields, c);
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

    pub fn encoding(&self) -> Option<Encoding> {
        self.encoding
    }

    /// Feeds bytes as they arrive; calls `row` for every accepted row. Never panics, whatever the bytes.
    pub fn push(&mut self, bytes: &[u8], mut row: impl FnMut(Row)) {
        self.counters.bytes = self
            .counters
            .bytes
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let decoded = self.decode(bytes);
        self.push_decoded(&decoded, &mut row);
    }

    /// Decodes `bytes` into ASCII (every other character becomes `?`), keeping an incomplete unit for the
    /// next call.
    fn decode(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut input = std::mem::take(&mut self.held);
        input.extend_from_slice(bytes);
        let mut rest: &[u8] = &input;
        if self.encoding.is_none() {
            if rest.len() < 3 && !rest.starts_with(&[0xFF, 0xFE]) {
                self.held = input;
                return Vec::new();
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
        }
        let ascii = |c: u16| {
            u8::try_from(c)
                .ok()
                .filter(u8::is_ascii)
                .unwrap_or(NON_ASCII)
        };
        match self.encoding {
            Some(Encoding::Utf16Le) => {
                let (units, remainder) = rest.as_chunks::<2>();
                self.held = remainder.to_vec();
                units
                    .iter()
                    .map(|u| ascii(u16::from_le_bytes(*u)))
                    .collect()
            }
            _ => rest.iter().map(|b| ascii(u16::from(*b))).collect(),
        }
    }

    /// Feeds decoded ASCII bytes to the line splitter.
    fn push_decoded(&mut self, bytes: &[u8], mut row: impl FnMut(Row)) {
        for &b in bytes {
            if b == b'\n' {
                if self.skipping {
                    self.skipping = false;
                } else {
                    let line = std::mem::take(&mut self.line);
                    self.line_done(&line, &mut row);
                    self.line = line;
                }
                self.line.clear();
            } else if !self.skipping {
                if self.line.len() >= MAX_LINE {
                    self.skipping = true;
                    self.line.clear();
                    self.counters.overlong = self.counters.overlong.saturating_add(1);
                } else {
                    self.line.push(b);
                }
            }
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
