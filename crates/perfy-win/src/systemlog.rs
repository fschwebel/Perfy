//! Reading the events of an event-log channel (G-01, docs/design/sensors.md section 20): `EvtQuery` with an XPath
//! filter on the local event log service, and for each event four of its System properties only, rendered through a
//! values context: the provider name, the event ID, the record ID and the time created. The message text, the user
//! SID and the computer name are never rendered; the event data is rendered by [`newest_with_text`] only, for its first
//! string. Read-only.
//!
//! A read resumes after a record ID ([`read`]'s `after`): the query's result set is moved past a bookmark built for
//! that ID (`EvtSeek` relative to the bookmark, not strict), so the event log service evaluates the filter only on the
//! records written after it. Measured on the development PC (System log of 48 MB, 89 716 records, 2026-11-22, debug
//! build): a read after the newest record took 0.7 ms, after a record 9 000 records back 18 ms, from the first record
//! 164 ms (the whole log). A bookmark past the newest record (a log cleared since) gives nothing, which the caller
//! detects by reading the record it resumes after again. [`newest`] reads the newest record in reverse order (under
//! 1 ms).
//!
//! A read is bounded: at most `max` events are looked at, each `EvtNext` waits at most until the read's deadline,
//! and a render buffer grows to [`RENDER_MAX`] bytes at most. Every rendered value is checked against the layout the
//! values context asks for ([`parse`]): four variants of the expected types, a provider name inside the buffer the
//! call filled, NUL-terminated within [`MAX_PROVIDER_UNITS`] UTF-16 units and valid UTF-16. An event that does not
//! render that way is counted as malformed and left out, never guessed.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_z;
use crate::error::{Error, Result};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_EVT_CHANNEL_NOT_FOUND, ERROR_EVT_INVALID_QUERY, ERROR_INSUFFICIENT_BUFFER,
    ERROR_INVALID_PARAMETER, ERROR_NO_MORE_ITEMS, ERROR_TIMEOUT,
};
use windows_sys::Win32::System::EventLog::{
    EVT_HANDLE, EvtClose, EvtCreateBookmark, EvtCreateRenderContext, EvtNext, EvtQuery,
    EvtQueryChannelPath, EvtQueryForwardDirection, EvtQueryReverseDirection, EvtRender,
    EvtRenderContextValues, EvtRenderEventValues, EvtSeek, EvtSeekRelativeToBookmark,
};

/// The System channel.
pub const SYSTEM: &str = "System";
/// Longest provider name read, in UTF-16 units (the names Perfy matches have at most 48).
pub const MAX_PROVIDER_UNITS: usize = 256;
/// Largest render buffer, bytes: four variants and a provider name take under 600.
pub const RENDER_MAX: usize = 65_536;

/// The values context: the four System properties, in this order ([`parse`]).
const PATHS: [&str; 4] = [
    "Event/System/Provider/@Name",
    "Event/System/EventID",
    "Event/System/EventRecordID",
    "Event/System/TimeCreated/@SystemTime",
];
/// Bytes of one `EVT_VARIANT` (winevt.h): an 8-byte value, `Count` (u32) and `Type` (u32).
const VARIANT_BYTES: usize = 16;
/// `EVT_VARIANT_TYPE` values (winevt.h) of the four properties; the array bit (0x80) is never set for them.
const TYPE_STRING: u32 = 1;
const TYPE_UINT16: u32 = 6;
const TYPE_UINT64: u32 = 10;
const TYPE_FILETIME: u32 = 17;
/// The flag of an array variant (`EVT_VARIANT_TYPE_ARRAY`): its value points to `Count` elements.
const TYPE_ARRAY: u32 = 0x80;
/// Events asked per `EvtNext` call.
const BATCH: usize = 64;
/// The shortest wait passed to `EvtNext`: a wait of 0 ms does not return at once (the call evaluates the query to its
/// end), so a remaining budget under 1 ms is a spent one.
const MIN_WAIT: Duration = Duration::from_millis(1);
/// First render buffer, bytes (64 `u64` words).
const RENDER_START_WORDS: usize = 64;
/// The event log service cannot be reached (winerror.h): `RPC_S_SERVER_UNAVAILABLE`, `RPC_S_CALL_FAILED`,
/// `RPC_S_CALL_FAILED_DNE`, `EPT_S_NOT_REGISTERED`.
const SERVICE_UNREACHABLE: [u32; 4] = [1722, 1726, 1727, 1753];

/// One event's four System properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// `Provider/@Name`, as the log holds it.
    pub provider: String,
    pub event_id: u16,
    /// `EventRecordID`: increases with every event the channel writes, and starts again at 1 when the log is cleared.
    pub record_id: u64,
    /// `TimeCreated/@SystemTime` as a FILETIME (100 ns intervals since 1601-01-01 UTC).
    pub time_created: u64,
}

/// What one bounded read gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    /// The events read, in the channel's order (record order).
    pub records: Vec<Record>,
    /// Events that did not render as the four expected values, left out.
    pub malformed: u32,
    /// The read stopped at its bound (`max` events or the deadline) with events possibly left.
    pub more: bool,
}

/// Whether `e` says that the channel does not exist.
pub fn is_channel_absent(e: &Error) -> bool {
    e.code() == Some((crate::CodeKind::Win32, ERROR_EVT_CHANNEL_NOT_FOUND))
}

/// Whether `e` is the service's refusal of the query text (`ERROR_EVT_INVALID_QUERY`).
pub fn is_query_refused(e: &Error) -> bool {
    e.code() == Some((crate::CodeKind::Win32, ERROR_EVT_INVALID_QUERY))
}

/// Whether `e` says that the event log service could not be reached (stopped, or restarting).
pub fn is_service_unreachable(e: &Error) -> bool {
    matches!(e.code(), Some((crate::CodeKind::Win32, code)) if SERVICE_UNREACHABLE.contains(&code))
}

/// An open handle of the event log API, closed when dropped.
struct Handle(EVT_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: the handle was returned by an Evt* function and is closed once, here; the BOOL result carries
            // nothing to act on.
            unsafe { EvtClose(self.0) };
        }
    }
}

/// The values context of [`PATHS`].
fn render_context() -> Result<Handle> {
    context_of(&PATHS)
}

/// The values context of `paths`.
fn context_of(paths: &[&str]) -> Result<Handle> {
    let wide: Vec<Vec<u16>> = paths.iter().map(|p| wide_z(p)).collect();
    let pointers: Vec<*const u16> = wide.iter().map(|w| w.as_ptr()).collect();
    let count = u32::try_from(pointers.len()).unwrap_or(0);
    // SAFETY: `pointers` holds `count` pointers to NUL-terminated strings owned by `wide`, which outlives the call.
    let context =
        unsafe { EvtCreateRenderContext(count, pointers.as_ptr(), EvtRenderContextValues) };
    if context == 0 {
        return Err(Error::last("EvtCreateRenderContext"));
    }
    Ok(Handle(context))
}

/// The calling thread's last Win32 error code.
fn last_code() -> u32 {
    std::io::Error::last_os_error()
        .raw_os_error()
        .and_then(|c| u32::try_from(c).ok())
        .unwrap_or(0)
}

/// The query `query` of `channel` (forward or, with `reverse`, newest first).
fn query(channel: &str, query: &str, reverse: bool) -> Result<Handle> {
    let channel_w = wide_z(channel);
    let query_w = wide_z(query);
    let direction = if reverse {
        EvtQueryReverseDirection
    } else {
        EvtQueryForwardDirection
    };
    // SAFETY: both strings are NUL-terminated and outlive the call; the null session is the local computer.
    let raw = unsafe {
        EvtQuery(
            0,
            channel_w.as_ptr(),
            query_w.as_ptr(),
            EvtQueryChannelPath | direction,
        )
    };
    if raw == 0 {
        return Err(Error::last("EvtQuery"));
    }
    Ok(Handle(raw))
}

/// Whether `channel` can go into a bookmark's XML as it is: letters, digits, space, `-`, `_`, `.` and `/` (the
/// characters of channel names; nothing XML would read as markup).
fn bookmark_safe(channel: &str) -> bool {
    !channel.is_empty()
        && channel
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '/'))
}

/// Moves the forward result set `results` of `channel` past the record `after`: the bookmark XML of the event log
/// API (`<BookmarkList><Bookmark Channel=... RecordId=... IsCurrent='true'/></BookmarkList>`, the form `EvtRender`
/// gives a bookmark), then `EvtSeek` one event after it, not strict, so that the record need not match the query nor
/// exist any more.
fn seek_after(results: &Handle, channel: &str, after: u64) -> Result<()> {
    if !bookmark_safe(channel) {
        return Err(Error::win32("EvtCreateBookmark", ERROR_INVALID_PARAMETER));
    }
    let xml = wide_z(&format!(
        "<BookmarkList><Bookmark Channel='{channel}' RecordId='{after}' IsCurrent='true'/></BookmarkList>"
    ));
    // SAFETY: `xml` is NUL-terminated and outlives the call.
    let raw = unsafe { EvtCreateBookmark(xml.as_ptr()) };
    if raw == 0 {
        return Err(Error::last("EvtCreateBookmark"));
    }
    let bookmark = Handle(raw);
    // SAFETY: both handles are open; offset 1 is the event after the bookmark; no timeout is needed by a seek
    // relative to a bookmark (the parameter is reserved).
    let ok = unsafe { EvtSeek(results.0, 1, bookmark.0, 0, EvtSeekRelativeToBookmark) };
    if ok == 0 {
        return Err(Error::last("EvtSeek"));
    }
    Ok(())
}

/// Reads the events of `channel` that match `query` (an XPath filter, or `*`) and whose record ID is above `after`
/// (0: from the oldest), in record order, until none is left, `max` events were looked at (read or malformed) or
/// `budget` has passed.
///
/// Errors: `EvtQuery`'s (access denied, [`is_channel_absent`], [`is_query_refused`], [`is_service_unreachable`]),
/// `EvtSeek`'s, an `EvtNext` that fails, and [`Error::Timeout`] when the deadline passes before the first event was
/// read (a later one ends the read with what it has and `more` set).
pub fn read(
    channel: &str,
    query_text: &str,
    after: u64,
    max: usize,
    budget: Duration,
) -> Result<Read> {
    let deadline = Instant::now().checked_add(budget);
    let context = render_context()?;
    let results = query(channel, query_text, false)?;
    if after > 0 {
        seek_after(&results, channel, after)?;
    }
    next_events(&results, &context, deadline, max)
}

/// The newest record of `channel` (`None`: the channel holds none), read in reverse order.
pub fn newest(channel: &str, budget: Duration) -> Result<Option<Record>> {
    let deadline = Instant::now().checked_add(budget);
    let context = render_context()?;
    let results = query(channel, "*", true)?;
    let read = next_events(&results, &context, deadline, 1)?;
    if read.malformed > 0 {
        return Err(Error::Malformed {
            api: "EvtRender",
            what: "the newest record's System properties",
        });
    }
    Ok(read.records.into_iter().next())
}

/// The events of the result set `results`, as [`read`] bounds them.
fn next_events(
    results: &Handle,
    context: &Handle,
    deadline: Option<Instant>,
    max: usize,
) -> Result<Read> {
    let mut out = Read::default();
    let mut buffer: Vec<u64> = vec![0; RENDER_START_WORDS];
    loop {
        let seen = out
            .records
            .len()
            .saturating_add(usize::try_from(out.malformed).unwrap_or(usize::MAX));
        let room = max.saturating_sub(seen).min(BATCH);
        if room == 0 {
            out.more = true;
            return Ok(out);
        }
        let left = deadline.map_or(Duration::ZERO, |d| {
            d.saturating_duration_since(Instant::now())
        });
        // Under 1 ms is spent: a wait of 0 ms does not return at once, `EvtNext` then scans the log to its end (R431-F02).
        if left < MIN_WAIT {
            return timed_out(out);
        }
        // Below INFINITE (u32::MAX) so that a long budget never waits forever.
        let wait_ms = u32::try_from(left.as_millis())
            .unwrap_or(u32::MAX)
            .min(u32::MAX.saturating_sub(1));
        let mut handles: [EVT_HANDLE; BATCH] = [0; BATCH];
        let mut returned = 0u32;
        let asked = u32::try_from(room).unwrap_or(0);
        // SAFETY: `handles` has room for `asked` (at most BATCH) handles and `returned` is writable; the result set
        // handle is open.
        let ok = unsafe {
            EvtNext(
                results.0,
                asked,
                handles.as_mut_ptr(),
                wait_ms,
                0,
                &mut returned,
            )
        };
        if ok == 0 {
            match last_code() {
                ERROR_NO_MORE_ITEMS => return Ok(out),
                ERROR_TIMEOUT => return timed_out(out),
                code => return Err(Error::win32("EvtNext", code)),
            }
        }
        // Own every returned handle first, so that each is closed whatever follows.
        let got = usize::try_from(returned).unwrap_or(0).min(room);
        let events: Vec<Handle> = handles
            .get(..got)
            .unwrap_or_default()
            .iter()
            .map(|&h| Handle(h))
            .collect();
        if usize::try_from(returned).unwrap_or(usize::MAX) > room {
            return Err(Error::Malformed {
                api: "EvtNext",
                what: "more events returned than asked",
            });
        }
        if events.is_empty() {
            return Ok(out);
        }
        for event in &events {
            match render(context, event, &mut buffer) {
                Some(r) => out.records.push(r),
                None => out.malformed = out.malformed.saturating_add(1),
            }
        }
    }
}

/// The end of a read whose deadline passed: what was read, with `more` set, or the timeout when nothing was.
fn timed_out(mut out: Read) -> Result<Read> {
    if out.records.is_empty() && out.malformed == 0 {
        return Err(Error::Timeout { api: "EvtNext" });
    }
    out.more = true;
    Ok(out)
}

/// The four properties of `event`, or `None` when they do not render as [`parse`] expects.
fn render(context: &Handle, event: &Handle, buffer: &mut Vec<u64>) -> Option<Record> {
    render_with(context, event, buffer, parse)
}

/// The values of `event` for `context`, read by `parse` (`bytes`, the address of the buffer's first byte, the bytes
/// used, the variant count), or `None` when the call fails or `parse` refuses them.
fn render_with<T>(
    context: &Handle,
    event: &Handle,
    buffer: &mut Vec<u64>,
    parse: fn(&[u8], usize, u32, u32) -> Option<T>,
) -> Option<T> {
    for _ in 0..2 {
        let size = u32::try_from(buffer.len().saturating_mul(8)).unwrap_or(0);
        let (mut used, mut count) = (0u32, 0u32);
        // SAFETY: `buffer` is writable for `size` bytes and 8-byte aligned (the alignment of EVT_VARIANT); both handles
        // are open; `used` and `count` are writable.
        let ok = unsafe {
            EvtRender(
                context.0,
                event.0,
                EvtRenderEventValues,
                size,
                buffer.as_mut_ptr().cast(),
                &mut used,
                &mut count,
            )
        };
        if ok != 0 {
            let bytes: Vec<u8> = buffer.iter().flat_map(|w| w.to_le_bytes()).collect();
            return parse(&bytes, buffer.as_ptr().addr(), used, count);
        }
        let needed = usize::try_from(used).unwrap_or(usize::MAX);
        if last_code() != ERROR_INSUFFICIENT_BUFFER || needed > RENDER_MAX {
            return None;
        }
        buffer.resize(needed.div_ceil(8), 0);
    }
    None
}

/// One variant of a values buffer: its 8 value bytes as a little-endian integer and its type, at index `i`.
fn variant(data: &[u8], i: usize) -> Option<(u64, u32)> {
    let at = i.checked_mul(VARIANT_BYTES)?;
    let v = data.get(at..at.checked_add(VARIANT_BYTES)?)?;
    let value = u64::from_le_bytes(v.get(0..8)?.try_into().ok()?);
    let kind = u32::from_le_bytes(v.get(12..16)?.try_into().ok()?);
    Some((value, kind))
}

/// The NUL-terminated UTF-16 string at `address`, which must lie inside `data` (whose first byte is at `base`), at an
/// even offset, with its terminator within [`MAX_PROVIDER_UNITS`] units and inside `data`.
fn string_at(data: &[u8], base: usize, address: u64) -> Option<String> {
    string_at_max(data, base, address, MAX_PROVIDER_UNITS)
}

/// [`string_at`] with a terminator within `max_units` units.
fn string_at_max(data: &[u8], base: usize, address: u64, max_units: usize) -> Option<String> {
    let offset = usize::try_from(address).ok()?.checked_sub(base)?;
    if offset % 2 != 0 {
        return None;
    }
    let mut units = Vec::new();
    for pair in data.get(offset..)?.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes(*pair);
        if unit == 0 {
            return String::from_utf16(&units).ok();
        }
        if units.len() >= max_units {
            return None;
        }
        units.push(unit);
    }
    None
}

/// The four properties of a values buffer that `EvtRender` filled: `bytes` is the buffer (its first byte at address
/// `base`), `used` the bytes the call wrote and `count` the variants it reports. `None` unless there are exactly four
/// variants of the types of [`PATHS`] (a string, an unsigned 16-bit integer, an unsigned 64-bit integer, a FILETIME),
/// the string inside the written bytes ([`string_at`]).
pub(crate) fn parse(bytes: &[u8], base: usize, used: u32, count: u32) -> Option<Record> {
    if usize::try_from(count).ok()? != PATHS.len() {
        return None;
    }
    four_properties(bytes.get(..usize::try_from(used).ok()?)?, base)
}

/// The first four variants of `data` (the bytes `EvtRender` wrote, the first at address `base`) as [`PATHS`] names
/// them.
fn four_properties(data: &[u8], base: usize) -> Option<Record> {
    let (name, name_type) = variant(data, 0)?;
    let (id, id_type) = variant(data, 1)?;
    let (record, record_type) = variant(data, 2)?;
    let (time, time_type) = variant(data, 3)?;
    if (name_type, id_type, record_type, time_type)
        != (TYPE_STRING, TYPE_UINT16, TYPE_UINT64, TYPE_FILETIME)
    {
        return None;
    }
    Some(Record {
        provider: string_at(data, base, name)?,
        // The value's low 16 bits; the union's other bytes are not written for a 16-bit value.
        event_id: u16::try_from(id & 0xFFFF).ok()?,
        record_id: record,
        time_created: time,
    })
}

/// The values context of [`newest_with_text`]: [`PATHS`] and the event's data string. An event with several data
/// strings renders an array variant, which [`parse_text`] refuses.
const TEXT_PATHS: [&str; 5] = [
    PATHS[0],
    PATHS[1],
    PATHS[2],
    PATHS[3],
    "Event/EventData/Data",
];
/// Longest event text read, in UTF-16 units (a text that Perfy writes has at most 64).
pub const MAX_TEXT_UNITS: usize = 256;

/// One event's four System properties and its first data string (the insertion string a `ReportEvent` call gave).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRecord {
    pub record: Record,
    pub text: String,
}

/// [`parse`] for [`TEXT_PATHS`]: the five variants, the fifth the array of the event's data strings (the log service
/// renders the `Data` nodes as an array of strings whatever their number) with exactly one string of at most
/// [`MAX_TEXT_UNITS`] units, the array and the string inside the written bytes. An event without data renders its
/// fifth variant as null and one with several strings as a longer array: both `None`.
pub(crate) fn parse_text(bytes: &[u8], base: usize, used: u32, count: u32) -> Option<TextRecord> {
    if usize::try_from(count).ok()? != TEXT_PATHS.len() {
        return None;
    }
    let data = bytes.get(..usize::try_from(used).ok()?)?;
    let (array, array_type) = variant(data, 4)?;
    let at = 4usize.checked_mul(VARIANT_BYTES)?.checked_add(8)?;
    let elements = u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?);
    if array_type != TYPE_STRING | TYPE_ARRAY || elements != 1 {
        return None;
    }
    // The array holds one pointer, to the string.
    let at = usize::try_from(array).ok()?.checked_sub(base)?;
    let pointer = u64::from_le_bytes(data.get(at..at.checked_add(8)?)?.try_into().ok()?);
    Some(TextRecord {
        record: four_properties(data, base)?,
        text: string_at_max(data, base, pointer, MAX_TEXT_UNITS)?,
    })
}

/// The newest event of `channel` that matches `query_text` (an XPath filter; the caller writes it, with the
/// provider, the event ID and the `Execution/@ProcessID` of the writer's process), with its data string; `None` when
/// there is none. One event is read, in reverse order, within `budget`.
///
/// Errors: as [`read`]'s; [`Error::Timeout`] when `budget` passes before the event arrives; [`Error::Malformed`] when
/// the event does not render as [`parse_text`] expects (no data string, a string of more than [`MAX_TEXT_UNITS`]
/// units, not UTF-16).
pub fn newest_with_text(
    channel: &str,
    query_text: &str,
    budget: Duration,
) -> Result<Option<TextRecord>> {
    let deadline = Instant::now().checked_add(budget);
    // A budget under 1 ms reads nothing: no query is made (R431-F02).
    if budget < MIN_WAIT {
        return Err(Error::Timeout { api: "EvtQuery" });
    }
    let context = context_of(&TEXT_PATHS)?;
    let results = query(channel, query_text, true)?;
    let left = deadline.map_or(Duration::ZERO, |d| {
        d.saturating_duration_since(Instant::now())
    });
    // The query used the budget: no scan of the log follows it.
    if left < MIN_WAIT {
        return Err(Error::Timeout { api: "EvtNext" });
    }
    // Below INFINITE (u32::MAX) so that a long budget never waits forever.
    let wait_ms = u32::try_from(left.as_millis())
        .unwrap_or(u32::MAX)
        .min(u32::MAX.saturating_sub(1));
    let mut handles: [EVT_HANDLE; 1] = [0];
    let mut returned = 0u32;
    // SAFETY: `handles` has room for the one handle asked for and `returned` is writable; the result set handle is
    // open.
    let ok = unsafe {
        EvtNext(
            results.0,
            1,
            handles.as_mut_ptr(),
            wait_ms,
            0,
            &mut returned,
        )
    };
    if ok == 0 {
        return match last_code() {
            ERROR_NO_MORE_ITEMS => Ok(None),
            ERROR_TIMEOUT => Err(Error::Timeout { api: "EvtNext" }),
            code => Err(Error::win32("EvtNext", code)),
        };
    }
    // Own the handle first, so that it is closed whatever follows.
    let event = handles.first().map(|&h| Handle(h));
    if returned != 1 {
        return Err(Error::Malformed {
            api: "EvtNext",
            what: "not one event returned for one asked",
        });
    }
    let Some(event) = event else {
        return Ok(None);
    };
    let mut buffer: Vec<u64> = vec![0; RENDER_START_WORDS];
    match render_with(&context, &event, &mut buffer, parse_text) {
        Some(found) => Ok(Some(found)),
        None => Err(Error::Malformed {
            api: "EvtRender",
            what: "the newest matching event's properties and data string",
        }),
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    /// A values buffer as `EvtRender` writes it: the four variants, then the provider name, at `base`.
    fn buffer(
        base: usize,
        name: &[u16],
        types: [u32; 4],
        id: u64,
        record: u64,
        time: u64,
    ) -> Vec<u8> {
        let name_at = (base + 4 * VARIANT_BYTES) as u64;
        let mut out = Vec::new();
        for (value, kind) in [
            (name_at, types[0]),
            (id, types[1]),
            (record, types[2]),
            (time, types[3]),
        ] {
            out.extend(value.to_le_bytes());
            out.extend(1u32.to_le_bytes());
            out.extend(kind.to_le_bytes());
        }
        for u in name {
            out.extend(u.to_le_bytes());
        }
        out
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    const TYPES: [u32; 4] = [TYPE_STRING, TYPE_UINT16, TYPE_UINT64, TYPE_FILETIME];
    const BASE: usize = 0x1000;

    #[test]
    fn a_well_formed_buffer_gives_the_four_properties() {
        let b = buffer(
            BASE,
            &wide("Microsoft-Windows-Kernel-Power"),
            TYPES,
            41,
            7,
            9,
        );
        let used = u32::try_from(b.len()).unwrap();
        assert_eq!(
            parse(&b, BASE, used, 4),
            Some(Record {
                provider: "Microsoft-Windows-Kernel-Power".into(),
                event_id: 41,
                record_id: 7,
                time_created: 9,
            })
        );
        // Bytes the union does not use for a 16-bit value are ignored.
        let b = buffer(BASE, &wide("Display"), TYPES, 0xDEAD_0000_0000_1005, 1, 2);
        let used = u32::try_from(b.len()).unwrap();
        assert_eq!(parse(&b, BASE, used, 4).map(|r| r.event_id), Some(4101));
    }

    /// Malformed or absurd renders are refused, never read past: another variant count or type (a property the
    /// event lacks renders as `EvtVarTypeNull`), a string pointer outside the written bytes, odd or before the
    /// buffer, a name without its terminator, too long or not UTF-16, a `used` beyond the buffer.
    #[test]
    fn malformed_buffers_are_refused() {
        let good = buffer(BASE, &wide("Display"), TYPES, 4101, 1, 2);
        let used = u32::try_from(good.len()).unwrap();
        assert!(parse(&good, BASE, used, 4).is_some());
        for count in [0, 3, 5, u32::MAX] {
            assert_eq!(parse(&good, BASE, used, count), None, "count {count}");
        }
        for i in 0..4 {
            for t in [0, 2, 8, TYPE_STRING | 0x80, u32::MAX] {
                let mut types = TYPES;
                types[i] = t;
                let b = buffer(BASE, &wide("Display"), types, 4101, 1, 2);
                assert_eq!(parse(&b, BASE, used, 4), None, "variant {i} type {t}");
            }
        }
        // The string is outside the written bytes, at an odd offset, or before the buffer.
        assert_eq!(parse(&good, BASE, 4 * VARIANT_BYTES as u32, 4), None);
        assert_eq!(parse(&good, BASE + 1, used, 4), None);
        assert_eq!(parse(&good, BASE + 0x100, used, 4), None);
        assert_eq!(parse(&good, BASE, used + 1, 4), None);
        // No terminator, too long, unpaired surrogate.
        let unterminated = buffer(
            BASE,
            &"Display".encode_utf16().collect::<Vec<_>>(),
            TYPES,
            1,
            1,
            1,
        );
        let used_u = u32::try_from(unterminated.len()).unwrap();
        assert_eq!(parse(&unterminated, BASE, used_u, 4), None);
        let long = wide(&"x".repeat(MAX_PROVIDER_UNITS + 1));
        let b = buffer(BASE, &long, TYPES, 1, 1, 1);
        assert_eq!(parse(&b, BASE, u32::try_from(b.len()).unwrap(), 4), None);
        let b = buffer(BASE, &[0xD800, 0], TYPES, 1, 1, 1);
        assert_eq!(parse(&b, BASE, u32::try_from(b.len()).unwrap(), 4), None);
        // The longest name accepted.
        let longest = wide(&"x".repeat(MAX_PROVIDER_UNITS));
        let b = buffer(BASE, &longest, TYPES, 1, 1, 1);
        assert!(parse(&b, BASE, u32::try_from(b.len()).unwrap(), 4).is_some());
    }

    /// Arbitrary bytes never panic, and a name is read only within `used` (a seeded campaign).
    #[test]
    fn arbitrary_buffers_never_panic() {
        perfy_testkit::check("systemlog-parse", 20_000, |rng, _| {
            let len = rng.below(160) as usize;
            let mut bytes = rng.bytes(len);
            // Half the cases with well-formed types, so that the string path is reached.
            if len >= 64 && rng.chance(0.5) {
                for (i, t) in TYPES.iter().enumerate() {
                    bytes[i * 16 + 12..i * 16 + 16].copy_from_slice(&t.to_le_bytes());
                }
                let name_at = (BASE + rng.below(len as u64 + 8) as usize) as u64;
                bytes[0..8].copy_from_slice(&name_at.to_le_bytes());
            }
            let used = rng.below(200) as u32;
            match parse(&bytes, BASE, used, rng.below(6) as u32) {
                Some(r) if r.provider.encode_utf16().count() > MAX_PROVIDER_UNITS => {
                    Err(format!("name too long: {r:?}"))
                }
                Some(_) if used as usize > bytes.len() => Err("read beyond the buffer".into()),
                _ => Ok(()),
            }
        });
    }

    const BUDGET: Duration = Duration::from_secs(30);

    /// The live System log of any Windows 11 PC: a filter that matches nothing reads nothing; a read of any event is
    /// bounded by `max` and gives plausible properties (a record ID, a time after 2000) in record order.
    #[test]
    fn os_the_system_log_reads_within_its_bounds() {
        let none = read(
            SYSTEM,
            "*[System[Provider[@Name='perfy-test-none'] and EventID=65535]]",
            0,
            16,
            BUDGET,
        )
        .expect("an empty read");
        assert_eq!(none.records.len(), 0);
        assert_eq!((none.malformed, none.more), (0, false));
        let some = read(SYSTEM, "*", 0, 3, BUDGET).expect("a read");
        assert_eq!(some.records.len(), 3, "{some:?}");
        assert!(some.more);
        assert_eq!(some.malformed, 0);
        // 2000-01-01 as a FILETIME.
        let y2000: u64 = 125_911_584_000_000_000;
        for r in &some.records {
            assert!(r.record_id > 0 && r.time_created > y2000, "{r:?}");
            assert!(!r.provider.is_empty());
        }
        assert!(
            some.records
                .windows(2)
                .all(|w| w[0].record_id < w[1].record_id)
        );
    }

    /// A read after a record starts at the next record, whether the record matches the query or not; after the
    /// newest record it reads nothing, as after a record ID the log does not hold (a log cleared since).
    #[test]
    fn os_a_read_resumes_after_a_record() {
        let first = read(SYSTEM, "*", 0, 3, BUDGET).expect("a read");
        let [a, b, c] = first.records.as_slice() else {
            panic!("three records: {first:?}");
        };
        let after_a = read(SYSTEM, "*", a.record_id, 2, BUDGET).expect("after a");
        assert_eq!(after_a.records, [b.clone(), c.clone()]);
        // The provider of `b` only: the read after `a` finds `b` first, not a record of another provider.
        let only_b = format!(
            "*[System[Provider[@Name='{}'] and EventID={}]]",
            b.provider, b.event_id
        );
        let after = read(SYSTEM, &only_b, a.record_id, 1, BUDGET).expect("filtered");
        assert_eq!(after.records.first(), Some(b));
        let newest = newest(SYSTEM, BUDGET)
            .expect("newest")
            .expect("a System log holds records");
        assert!(newest.record_id >= c.record_id);
        let past = read(
            SYSTEM,
            "*",
            newest.record_id.saturating_add(1_000_000),
            5,
            BUDGET,
        )
        .expect("past the end");
        assert_eq!(past.records.len(), 0, "{past:?}");
    }

    /// A channel that does not exist and a query the service refuses are told apart; a channel name a bookmark cannot
    /// hold is refused before any call.
    #[test]
    fn os_an_absent_channel_and_a_refused_query_are_named() {
        let absent =
            read("perfy-test-5d0c2f3e-absent", "*", 0, 1, BUDGET).expect_err("no such channel");
        assert!(is_channel_absent(&absent), "{absent}");
        let absent_newest =
            newest("perfy-test-5d0c2f3e-absent", BUDGET).expect_err("no such channel");
        assert!(is_channel_absent(&absent_newest), "{absent_newest}");
        let refused = read(SYSTEM, "*[System[EventID=", 0, 1, BUDGET).expect_err("not a query");
        assert!(is_query_refused(&refused), "{refused}");
        assert!(!bookmark_safe("Sys'tem") && !bookmark_safe("a<b") && !bookmark_safe(""));
        assert!(bookmark_safe(
            "Microsoft-Windows-Kernel-Power/Thermal-Operational"
        ));
    }

    #[test]
    fn service_errors_are_classified() {
        assert!(is_service_unreachable(&Error::win32("EvtQuery", 1722)));
        assert!(is_service_unreachable(&Error::win32("EvtNext", 1753)));
        assert!(!is_service_unreachable(&Error::win32("EvtQuery", 5)));
        assert!(Error::win32("EvtQuery", 5).is_access_denied());
        assert!(!is_channel_absent(&Error::win32("EvtQuery", 2)));
    }

    /// A values buffer of [`TEXT_PATHS`] as `EvtRender` writes it: five variants, the fifth the array of `texts`
    /// (`kind` its type, `elements` its count when that is not `texts.len()`), then the provider name, the array of
    /// pointers and the strings, at `base`.
    fn text_buffer(
        base: usize,
        provider: &str,
        texts: &[Vec<u16>],
        kind: u32,
        elements: Option<u32>,
    ) -> Vec<u8> {
        let provider = wide(provider);
        let provider_at = (base + 5 * VARIANT_BYTES) as u64;
        let array_at = provider_at + 2 * provider.len() as u64;
        let mut text_at = array_at + 8 * texts.len() as u64;
        let mut pointers = Vec::new();
        for t in texts {
            pointers.push(text_at);
            text_at += 2 * t.len() as u64;
        }
        let mut out = Vec::new();
        for (value, count, kind) in [
            (provider_at, 1, TYPE_STRING),
            (4, 1, TYPE_UINT16),
            (7, 1, TYPE_UINT64),
            (9, 1, TYPE_FILETIME),
            (array_at, elements.unwrap_or(texts.len() as u32), kind),
        ] {
            out.extend(value.to_le_bytes());
            out.extend(count.to_le_bytes());
            out.extend(kind.to_le_bytes());
        }
        for u in &provider {
            out.extend(u.to_le_bytes());
        }
        for p in pointers {
            out.extend(p.to_le_bytes());
        }
        for t in texts {
            for u in t {
                out.extend(u.to_le_bytes());
            }
        }
        out
    }

    const ARRAY: u32 = TYPE_STRING | TYPE_ARRAY;

    fn one(text: &str) -> Vec<Vec<u16>> {
        vec![wide(text)]
    }

    fn parsed(b: &[u8]) -> Option<TextRecord> {
        parse_text(b, BASE, u32::try_from(b.len()).unwrap(), 5)
    }

    #[test]
    fn a_well_formed_text_buffer_gives_the_properties_and_the_text() {
        let b = text_buffer(BASE, "PerfyBroker", &one("pawnio: text"), ARRAY, None);
        assert_eq!(
            parsed(&b),
            Some(TextRecord {
                record: Record {
                    provider: "PerfyBroker".into(),
                    event_id: 4,
                    record_id: 7,
                    time_created: 9,
                },
                text: "pawnio: text".into(),
            })
        );
        // The longest text accepted, and one unit more.
        let longest = one(&"x".repeat(MAX_TEXT_UNITS));
        let b = text_buffer(BASE, "PerfyBroker", &longest, ARRAY, None);
        assert!(parsed(&b).is_some());
        let long = one(&"x".repeat(MAX_TEXT_UNITS + 1));
        let b = text_buffer(BASE, "PerfyBroker", &long, ARRAY, None);
        assert_eq!(parsed(&b), None);
    }

    /// An event without data (its fifth variant is null), with a plain string or another type there, with several
    /// strings or none, with a text that is not UTF-16 or has no terminator, and a wrong variant count, an array
    /// outside the written bytes or a `used` beyond the buffer, are refused, never read past.
    #[test]
    fn malformed_text_buffers_are_refused() {
        let good = text_buffer(BASE, "PerfyBroker", &one("pawnio: text"), ARRAY, None);
        let used = u32::try_from(good.len()).unwrap();
        assert!(parse_text(&good, BASE, used, 5).is_some());
        for count in [0, 4, 6, u32::MAX] {
            assert_eq!(parse_text(&good, BASE, used, count), None, "count {count}");
        }
        for kind in [0, 1, 2, 8, ARRAY | 0x100, TYPE_ARRAY, u32::MAX] {
            let b = text_buffer(BASE, "PerfyBroker", &one("pawnio: text"), kind, None);
            assert_eq!(parsed(&b), None, "type {kind}");
        }
        let two = vec![wide("a"), wide("b")];
        assert_eq!(
            parsed(&text_buffer(BASE, "PerfyBroker", &two, ARRAY, None)),
            None
        );
        assert_eq!(
            parsed(&text_buffer(BASE, "PerfyBroker", &[], ARRAY, None)),
            None
        );
        for elements in [0, 2, u32::MAX] {
            let b = text_buffer(BASE, "PerfyBroker", &one("a"), ARRAY, Some(elements));
            assert_eq!(parsed(&b), None, "{elements} elements");
        }
        assert_eq!(parse_text(&good, BASE, used + 1, 5), None);
        assert_eq!(parse_text(&good, BASE + 1, used, 5), None);
        assert_eq!(parse_text(&good, BASE + 0x1000, used, 5), None);
        let unterminated = vec!["pawnio".encode_utf16().collect::<Vec<u16>>()];
        let b = text_buffer(BASE, "PerfyBroker", &unterminated, ARRAY, None);
        assert_eq!(parsed(&b), None);
        let b = text_buffer(BASE, "PerfyBroker", &[vec![0xD800, 0]], ARRAY, None);
        assert_eq!(parsed(&b), None);
    }

    /// Arbitrary bytes never panic in the text parser (a seeded campaign).
    #[test]
    fn arbitrary_text_buffers_never_panic() {
        perfy_testkit::check("systemlog-parse-text", 20_000, |rng, _| {
            let len = rng.below(220) as usize;
            let mut bytes = rng.bytes(len);
            if len >= 96 && rng.chance(0.5) {
                let types = [TYPE_STRING, TYPE_UINT16, TYPE_UINT64, TYPE_FILETIME, ARRAY];
                for (i, t) in types.iter().enumerate() {
                    bytes[i * 16 + 12..i * 16 + 16].copy_from_slice(&t.to_le_bytes());
                }
                bytes[72..76].copy_from_slice(&1u32.to_le_bytes());
                for slot in [0usize, 4] {
                    let at = (BASE + rng.below(len as u64 + 8) as usize) as u64;
                    bytes[slot * 16..slot * 16 + 8].copy_from_slice(&at.to_le_bytes());
                }
                let at = BASE + rng.below(len as u64) as usize;
                if let Some(pointer) = bytes.get_mut(80..88) {
                    pointer.copy_from_slice(&(at as u64).to_le_bytes());
                }
            }
            let used = rng.below(260) as u32;
            match parse_text(&bytes, BASE, used, 5) {
                Some(r) if r.text.encode_utf16().count() > MAX_TEXT_UNITS => {
                    Err(format!("text too long: {r:?}"))
                }
                Some(_) if used as usize > bytes.len() => Err("read beyond the buffer".into()),
                _ => Ok(()),
            }
        });
    }

    /// Writes one Application-log event as the current user: `source` (any name: the Application log takes an event
    /// from an unregistered source), `event_id`, `text` as its only insertion string.
    fn write_event(source: &str, event_id: u32, text: &str) {
        use windows_sys::Win32::System::EventLog::{
            DeregisterEventSource, EVENTLOG_INFORMATION_TYPE, RegisterEventSourceW, ReportEventW,
        };
        let name = wide_z(source);
        let message = wide_z(text);
        // SAFETY: a null server name is the local machine; `name` is NUL-terminated and outlives the call.
        let handle = unsafe { RegisterEventSourceW(std::ptr::null(), name.as_ptr()) };
        assert!(!handle.is_null(), "RegisterEventSourceW");
        let strings = [message.as_ptr()];
        // SAFETY: the handle is open; `strings` holds one pointer to a NUL-terminated string that outlives the call;
        // no SID and no raw data.
        let ok = unsafe {
            ReportEventW(
                handle,
                EVENTLOG_INFORMATION_TYPE,
                0,
                event_id,
                std::ptr::null_mut(),
                1,
                0,
                strings.as_ptr(),
                std::ptr::null(),
            )
        };
        // SAFETY: the handle came from RegisterEventSourceW and is closed once.
        unsafe { DeregisterEventSource(handle) };
        assert_ne!(ok, 0, "ReportEventW");
    }

    /// The newest event matching a query, with its data string, by the log service's own XPath filter. The log
    /// service stamps each event with the process ID of the process that wrote it (`Execution/@ProcessID`; the writer
    /// cannot choose it, and the events carry no user SID when their writer gives none, as Perfy's do), so a filter on
    /// the ID of the writer's process finds this process's events and not another process's: another process's event
    /// cannot pass for this one's. The newest of two events is the one returned.
    #[test]
    fn os_the_newest_event_is_read_with_its_text_and_its_writer_is_filtered() {
        let source = format!(
            "perfy-test-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let me = std::process::id();
        let filter = |pid: u32| {
            format!(
                "*[System[Provider[@Name='{source}'] and (EventID=4) and Execution[@ProcessID={pid}]]]"
            )
        };
        write_event(&source, 4, "first text");
        write_event(&source, 4, "second text");
        write_event(&source, 5, "another id");
        // The Application log takes a moment to show a written event.
        let deadline = Instant::now() + Duration::from_secs(20);
        let found = loop {
            let found = newest_with_text("Application", &filter(me), BUDGET).expect("a read");
            if found.is_some() || Instant::now() > deadline {
                break found;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        let found = found.expect("the event written by this user");
        assert_eq!(found.record.provider, source);
        assert_eq!(found.record.event_id, 4);
        assert!(found.record.time_created > 125_911_584_000_000_000);
        assert!(
            found.text == "second text" || found.text == "first text",
            "{found:?}"
        );
        // Both events are in the log by now (the second after the first), the newest comes first.
        std::thread::sleep(Duration::from_secs(1));
        let newest_text = newest_with_text("Application", &filter(me), BUDGET)
            .expect("a read")
            .expect("an event")
            .text;
        assert_eq!(newest_text, "second text");
        // The same events for another writer's process ID: nothing.
        assert_eq!(
            newest_with_text("Application", &filter(me.wrapping_add(4)), BUDGET).expect("a read"),
            None
        );
        // Another provider, another channel and a refused query are errors or nothing, never a panic.
        assert_eq!(
            newest_with_text(
                "Application",
                "*[System[Provider[@Name='perfy-test-none'] and (EventID=4)]]",
                BUDGET
            )
            .expect("a read"),
            None
        );
        let absent = newest_with_text("perfy-test-5d0c2f3e-absent", "*", BUDGET)
            .expect_err("no such channel");
        assert!(is_channel_absent(&absent), "{absent}");
        let refused =
            newest_with_text("Application", "*[System[EventID=", BUDGET).expect_err("not a query");
        assert!(is_query_refused(&refused), "{refused}");
    }

    /// R431-F02: a budget that is spent, or under 1 ms, reads nothing: `EvtNext` with a wait of 0 does not return at
    /// once, it scans the log to its end (measured: 126-130 ms on a log that holds nothing of the query), so the
    /// reads end with a timeout instead. A 2 s budget still reads.
    #[test]
    fn os_a_spent_budget_reads_nothing() {
        let any = "*[System[Provider[@Name='perfy-test-none'] and (EventID=4)]]";
        for budget in [Duration::ZERO, Duration::from_micros(500)] {
            let started = Instant::now();
            let e = newest_with_text("Application", any, budget).expect_err("timed out");
            assert!(matches!(e, Error::Timeout { .. }), "{e}");
            let e = read("Application", any, 0, 1, budget).expect_err("timed out");
            assert!(matches!(e, Error::Timeout { .. }), "{e}");
            assert!(
                started.elapsed() < Duration::from_millis(100),
                "{:?}",
                started.elapsed()
            );
        }
        assert_eq!(
            newest_with_text("Application", any, Duration::from_secs(5)).expect("a read"),
            None
        );
    }

    /// R431-F01 and F02: the XPath filter on `TimeCreated/@SystemTime` bounds a read to the events after a time (the
    /// broker process's creation): an event written now is found from a time before it, and not from a time after it.
    #[test]
    fn os_a_time_filter_leaves_out_the_events_before_it() {
        let source = format!(
            "perfy-test-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        write_event(&source, 4, "written now");
        let from = |time: &str| {
            format!(
                "*[System[Provider[@Name='{source}'] and (EventID=4) and TimeCreated[@SystemTime>='{time}']]]"
            )
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let found = loop {
            let found = newest_with_text("Application", &from("2000-01-01T00:00:00.000Z"), BUDGET)
                .expect("a read");
            if found.is_some() || Instant::now() > deadline {
                break found;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        assert_eq!(found.map(|f| f.text), Some("written now".to_owned()));
        assert_eq!(
            newest_with_text("Application", &from("2999-01-01T00:00:00.000Z"), BUDGET)
                .expect("a read"),
            None
        );
    }
}
