//! PDH queries with English counter paths, read as binary `double` arrays.
//!
//! Counters are added with `PdhAddEnglishCounterW` (never the localized names) and read with
//! `PdhGetFormattedCounterArrayW(PDH_FMT_DOUBLE | PDH_FMT_NOCAP100)`; text output is never parsed
//! (docs/design/sensors.md section 1). Rate counters need two collections; the first read of such a
//! counter fails with `PDH_CSTATUS_INVALID_DATA` (0xC0000BBA), and every later read carries a status
//! per instance.
//!
//! [`Query::read_raw_array`] returns the raw values (`PdhGetRawCounterArrayW`) for callers that compute a rate
//! themselves: PDH marks a formatted item invalid when the rate falls outside its range (for example a nearly
//! idle processor whose idle time, accounted at timer-tick granularity, exceeds the elapsed time).
//!
//! Provider code (SG1-F15): reading a v1 Perflib object (`\Memory`, `\Paging File`, `\PhysicalDisk`, ...) loads
//! its provider DLL (`perfos.dll`, `perfdisk.dll`, ...) into the calling process, from the path registered under
//! `HKLM\SYSTEM\CurrentControlSet\Services\<service>\Performance`. v2 countersets answer through the kernel or the
//! provider's own process. A query opened with [`Query::open_without_provider_dlls`] accepts only the v2 objects of
//! [`PROVIDER_FREE_OBJECTS`]; elevated and SYSTEM Perfy processes use it (docs/design/security-architecture.md
//! section 3.1).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, f64_at, i64_at, ptr_to_offset, u32_at, u64_at, utf16z_at, wide_z};
use crate::error::{Error, Result};
use std::mem::offset_of;
use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PDH_RAW_COUNTER, PDH_RAW_COUNTER_ITEM_W,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetRawCounterArrayW, PdhOpenQueryW,
};

/// `PDH_FMT_NOCAP100` (pdh.h): do not cap percentages at 100 (utility can exceed 100 %). Not in
/// `windows-sys` 0.61.2.
pub const PDH_FMT_NOCAP100: u32 = 0x0000_8000;

/// `PDH_CSTATUS_INVALID_DATA` (pdh.h), the status of a rate counter after only one collection.
pub const PDH_CSTATUS_INVALID_DATA: u32 = 0xC000_0BBA;

/// Size of one `PDH_FMT_COUNTERVALUE_ITEM_W` on x64: name pointer, `CStatus` + padding, value union.
pub const ITEM_SIZE: usize = 24;
const _: () = assert!(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() == ITEM_SIZE);

/// Size of one `PDH_RAW_COUNTER_ITEM_W` on x64: name pointer, then `PDH_RAW_COUNTER` (status, FILETIME,
/// two 64-bit values, multi count).
pub const RAW_ITEM_SIZE: usize = 48;
const _: () = assert!(size_of::<PDH_RAW_COUNTER_ITEM_W>() == RAW_ITEM_SIZE);
const RAW_STATUS_AT: usize =
    offset_of!(PDH_RAW_COUNTER_ITEM_W, RawValue) + offset_of!(PDH_RAW_COUNTER, CStatus);
const RAW_FIRST_AT: usize =
    offset_of!(PDH_RAW_COUNTER_ITEM_W, RawValue) + offset_of!(PDH_RAW_COUNTER, FirstValue);
const RAW_SECOND_AT: usize =
    offset_of!(PDH_RAW_COUNTER_ITEM_W, RawValue) + offset_of!(PDH_RAW_COUNTER, SecondValue);
const _: () = assert!(RAW_STATUS_AT == 8 && RAW_FIRST_AT == 24 && RAW_SECOND_AT == 32);

/// Largest array buffer accepted (about 900 GPU engine instances need about 150 KiB).
const MAX_ARRAY_BYTES: usize = 16 << 20;
/// Longest instance name read, in UTF-16 code units.
const MAX_NAME_UNITS: usize = 1024;

/// One instance of a counter array.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    /// Instance name (empty for counters without instances).
    pub instance: String,
    pub value: f64,
    /// `CStatus` of this item.
    pub status: u32,
}

impl Sample {
    pub fn is_valid(&self) -> bool {
        self.status == PDH_CSTATUS_VALID_DATA || self.status == PDH_CSTATUS_NEW_DATA
    }
}

/// One instance of a raw counter array. For `% Processor Time` (`PERF_100NSEC_TIMER_INV`) `first` is the
/// idle time and `second` the timestamp, both in 100 ns units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawSample {
    pub instance: String,
    pub first: i64,
    pub second: i64,
    /// `CStatus` of this item.
    pub status: u32,
}

impl RawSample {
    pub fn is_valid(&self) -> bool {
        self.status == PDH_CSTATUS_VALID_DATA || self.status == PDH_CSTATUS_NEW_DATA
    }
}

/// The instance name at name pointer `ptr` of an array buffer whose first byte is at address `base`.
fn name_at(b: &[u8], base: usize, ptr: u64) -> Option<String> {
    if ptr == 0 {
        return Some(String::new());
    }
    let off = ptr_to_offset(ptr, base, b.len(), 2)?;
    utf16z_at(b, off, MAX_NAME_UNITS)
}

/// Parses `count` items of a `PdhGetRawCounterArrayW` buffer whose first byte is at address `base`. Name
/// pointers must point inside the buffer.
pub fn parse_raw_items(b: &[u8], base: usize, count: usize) -> Result<Vec<RawSample>> {
    const BAD: Error = Error::Malformed {
        api: "PdhGetRawCounterArrayW",
        what: "item out of bounds",
    };
    let mut out = Vec::with_capacity(count.min(b.len() / RAW_ITEM_SIZE));
    for i in 0..count {
        let at = i.checked_mul(RAW_ITEM_SIZE).ok_or(BAD)?;
        let field = |off: usize| at.checked_add(off).ok_or(BAD);
        let name_ptr = u64_at(b, at).ok_or(BAD)?;
        out.push(RawSample {
            status: u32_at(b, field(RAW_STATUS_AT)?).ok_or(BAD)?,
            first: i64_at(b, field(RAW_FIRST_AT)?).ok_or(BAD)?,
            second: i64_at(b, field(RAW_SECOND_AT)?).ok_or(BAD)?,
            instance: name_at(b, base, name_ptr).ok_or(BAD)?,
        });
    }
    Ok(out)
}

/// Parses `count` items of a `PdhGetFormattedCounterArrayW` buffer whose first byte is at address
/// `base`. Name pointers must point inside the buffer.
pub fn parse_items(b: &[u8], base: usize, count: usize) -> Result<Vec<Sample>> {
    const BAD: Error = Error::Malformed {
        api: "PdhGetFormattedCounterArrayW",
        what: "item out of bounds",
    };
    let mut out = Vec::with_capacity(count.min(b.len() / ITEM_SIZE));
    for i in 0..count {
        let at = i.checked_mul(ITEM_SIZE).ok_or(BAD)?;
        let name_ptr = u64_at(b, at).ok_or(BAD)?;
        let status = u32_at(b, at.checked_add(8).ok_or(BAD)?).ok_or(BAD)?;
        let value = f64_at(b, at.checked_add(16).ok_or(BAD)?).ok_or(BAD)?;
        let instance = name_at(b, base, name_ptr).ok_or(BAD)?;
        out.push(Sample {
            instance,
            value,
            status,
        });
    }
    Ok(out)
}

/// The v2 countersets that a [`Query::open_without_provider_dlls`] query accepts: registered under
/// `Perflib\_V2Providers` and measured on this machine (2026-10-04) to load no provider DLL into the reading
/// process. Every other object, v1 Perflib objects included, is refused there.
pub const PROVIDER_FREE_OBJECTS: [&str; 7] = [
    "Processor Information",
    "Energy Meter",
    "GPU Engine",
    "GPU Adapter Memory",
    "GPU Local Adapter Memory",
    "GPU Non Local Adapter Memory",
    "GPU Process Memory",
];

/// The object name of a local English counter path (`\Object(instance)\Counter` or `\Object\Counter`);
/// `None` for a machine-qualified path (`\\machine\...`) or a path without a counter part.
pub fn object_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('\\')?;
    if rest.starts_with('\\') {
        return None;
    }
    let end = rest.find(['(', '\\'])?;
    let object = rest.get(..end)?;
    let tail = rest.get(end..)?;
    let counter_follows = if tail.starts_with('(') {
        tail.find(")\\").is_some()
    } else {
        tail.len() > 1
    };
    (!object.is_empty() && counter_follows).then_some(object)
}

/// `true` when a [`Query::open_without_provider_dlls`] query accepts `path`.
pub fn is_provider_free(path: &str) -> bool {
    object_of(path).is_some_and(|o| {
        PROVIDER_FREE_OBJECTS
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(o))
    })
}

/// Handle of one counter inside a [`Query`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterId(usize);

/// A PDH query; closed on drop.
pub struct Query {
    handle: PDH_HQUERY,
    counters: Vec<PDH_HCOUNTER>,
    /// Only [`PROVIDER_FREE_OBJECTS`] are accepted.
    provider_free: bool,
}

impl Query {
    /// A query for any object. Reading a v1 Perflib object loads its provider DLL into this process: for
    /// processes that run without administrator rights only (the collector, the probe as the user or
    /// the service account).
    pub fn open() -> Result<Self> {
        Self::open_with(false)
    }

    /// A query that accepts only the v2 objects of [`PROVIDER_FREE_OBJECTS`], so that no Perflib provider
    /// DLL is loaded into this process: for every elevated or SYSTEM Perfy process (SG1-F15).
    pub fn open_without_provider_dlls() -> Result<Self> {
        Self::open_with(true)
    }

    fn open_with(provider_free: bool) -> Result<Self> {
        let mut handle: PDH_HQUERY = std::ptr::null_mut();
        // SAFETY: a null data source means the live system; `handle` is a valid out pointer.
        let status = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut handle) };
        if status != 0 {
            return Err(Error::pdh("PdhOpenQueryW", status));
        }
        Ok(Self {
            handle,
            counters: Vec::new(),
            provider_free,
        })
    }

    /// Adds an English counter path such as `\Processor Information(*)\% Processor Time`. A query from
    /// [`Query::open_without_provider_dlls`] refuses any other object than [`PROVIDER_FREE_OBJECTS`]
    /// before PDH sees the path.
    pub fn add_english(&mut self, path: &str) -> Result<CounterId> {
        if self.provider_free && !is_provider_free(path) {
            return Err(Error::Unsupported {
                api: "PdhAddEnglishCounterW",
                what: "an object outside PROVIDER_FREE_OBJECTS in a provider-free query",
            });
        }
        let wide = wide_z(path);
        let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
        // SAFETY: the query handle is open, `wide` is NUL-terminated and outlives the call, and
        // `counter` is a valid out pointer.
        let status = unsafe { PdhAddEnglishCounterW(self.handle, wide.as_ptr(), 0, &mut counter) };
        if status != 0 {
            return Err(Error::pdh("PdhAddEnglishCounterW", status));
        }
        self.counters.push(counter);
        Ok(CounterId(self.counters.len().saturating_sub(1)))
    }

    pub fn collect(&mut self) -> Result<()> {
        // SAFETY: the query handle is open (closed only in Drop).
        let status = unsafe { PdhCollectQueryData(self.handle) };
        if status != 0 {
            return Err(Error::pdh("PdhCollectQueryData", status));
        }
        Ok(())
    }

    fn handle(&self, counter: CounterId, api: &'static str) -> Result<PDH_HCOUNTER> {
        self.counters
            .get(counter.0)
            .copied()
            .ok_or(Error::Malformed {
                api,
                what: "unknown counter id",
            })
    }

    /// Every instance of `counter` from the last collection, as doubles without the 100 % cap.
    pub fn read_array(&self, counter: CounterId) -> Result<Vec<Sample>> {
        const API: &str = "PdhGetFormattedCounterArrayW";
        let handle = self.handle(counter, API)?;
        let format = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
        let fetched = fetch_array(API, |size, count, buf| {
            // SAFETY: `size` and `count` are valid out pointers; `buf` is null with a zero size (size query)
            // or writable for `*size` bytes, 8-byte aligned (as the item structure needs) and alive for the
            // call (guaranteed by `fetch_array`).
            unsafe { PdhGetFormattedCounterArrayW(handle, format, size, count, buf.cast()) }
        })?;
        match fetched {
            Some((buf, count)) => parse_items(buf.bytes(), buf.base(), count),
            None => Ok(Vec::new()),
        }
    }

    /// Every instance of `counter` from the last collection, as raw values (status, first and second value).
    pub fn read_raw_array(&self, counter: CounterId) -> Result<Vec<RawSample>> {
        const API: &str = "PdhGetRawCounterArrayW";
        let handle = self.handle(counter, API)?;
        let fetched = fetch_array(API, |size, count, buf| {
            // SAFETY: as in `read_array`: valid out pointers, and a null buffer with a zero size or an 8-byte
            // aligned buffer writable for `*size` bytes that outlives the call.
            unsafe { PdhGetRawCounterArrayW(handle, size, count, buf.cast()) }
        })?;
        match fetched {
            Some((buf, count)) => parse_raw_items(buf.bytes(), buf.base(), count),
            None => Ok(Vec::new()),
        }
    }
}

/// Runs the two-call PDH array protocol: `call(size, count, buffer)` first with a null buffer and a zero
/// size to learn the size, then with an 8-byte aligned buffer of that size (bounded by [`MAX_ARRAY_BYTES`],
/// at most three attempts while the size grows). `None` when there are no items.
fn fetch_array(
    api: &'static str,
    mut call: impl FnMut(&mut u32, &mut u32, *mut u8) -> u32,
) -> Result<Option<(AlignedBuf, usize)>> {
    let mut size = 0u32;
    let mut count = 0u32;
    let first = call(&mut size, &mut count, std::ptr::null_mut());
    if first != PDH_MORE_DATA {
        if first == 0 {
            return Ok(None);
        }
        return Err(Error::pdh(api, first));
    }
    for _ in 0..3 {
        if size as usize > MAX_ARRAY_BYTES {
            return Err(Error::TooLarge {
                api,
                needed: size as usize,
            });
        }
        let mut buf = AlignedBuf::zeroed(size as usize);
        let mut cap = buf.capacity_u32();
        let status = call(&mut cap, &mut count, buf.as_mut_ptr().cast());
        if status == PDH_MORE_DATA {
            size = cap.max(size.saturating_mul(2));
            continue;
        }
        if status != 0 {
            return Err(Error::pdh(api, status));
        }
        buf.set_len(buf.capacity());
        return Ok(Some((buf, count as usize)));
    }
    Err(Error::Malformed {
        api,
        what: "the required size kept growing",
    })
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: the handle came from PdhOpenQueryW and is closed exactly once; counters are closed
        // with their query.
        unsafe { PdhCloseQuery(self.handle) };
    }
}

// SAFETY: a PDH query handle is a process-wide handle, not bound to the thread that opened it (PDH locks
// each query internally). `Query` owns its handle and counters exclusively, so moving it to another
// thread (a provider moved onto its lane) cannot create shared access; it stays `!Sync`.
unsafe impl Send for Query {}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_testkit::prop::check;

    fn items(entries: &[(&str, u32, f64)], base: usize) -> Vec<u8> {
        let names_at = entries.len() * ITEM_SIZE;
        let mut b = vec![0u8; names_at];
        let mut off = names_at;
        for (i, (name, status, value)) in entries.iter().enumerate() {
            let at = i * ITEM_SIZE;
            let ptr = if name.is_empty() {
                0
            } else {
                (base + off) as u64
            };
            b[at..at + 8].copy_from_slice(&ptr.to_le_bytes());
            b[at + 8..at + 12].copy_from_slice(&status.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&value.to_le_bytes());
            if !name.is_empty() {
                let mut wide = Vec::new();
                for u in name.encode_utf16().chain([0]) {
                    wide.extend_from_slice(&u.to_le_bytes());
                }
                off += wide.len();
                b.extend(wide);
            }
        }
        b
    }

    fn raw_items(entries: &[(&str, u32, i64, i64)], base: usize) -> Vec<u8> {
        let names_at = entries.len() * RAW_ITEM_SIZE;
        let mut b = vec![0u8; names_at];
        for (i, (name, status, first, second)) in entries.iter().enumerate() {
            let at = i * RAW_ITEM_SIZE;
            let ptr = (base + b.len()) as u64;
            b[at..at + 8].copy_from_slice(&ptr.to_le_bytes());
            b[at + 8..at + 12].copy_from_slice(&status.to_le_bytes());
            b[at + 24..at + 32].copy_from_slice(&first.to_le_bytes());
            b[at + 32..at + 40].copy_from_slice(&second.to_le_bytes());
            for u in name.encode_utf16().chain([0]) {
                b.extend_from_slice(&u.to_le_bytes());
            }
        }
        b
    }

    #[test]
    fn raw_items_carry_names_statuses_and_both_values() {
        let base = 0x9000;
        let b = raw_items(
            &[
                ("0,1", 0, 123_456_789, 987_654_321),
                ("_Total", PDH_CSTATUS_INVALID_DATA, -1, 0),
            ],
            base,
        );
        let s = parse_raw_items(&b, base, 2).unwrap();
        assert_eq!(
            s[0],
            RawSample {
                instance: "0,1".into(),
                first: 123_456_789,
                second: 987_654_321,
                status: 0
            }
        );
        assert!(!s[1].is_valid());
        assert!(
            parse_raw_items(&b, base, 3).is_err(),
            "count beyond the buffer"
        );
        assert!(
            parse_raw_items(&b, base + 0x1000, 1).is_err(),
            "name outside the buffer"
        );
    }

    #[test]
    fn raw_parser_never_panics_on_arbitrary_bytes() {
        check("pdh-raw-arbitrary", 5_000, |rng, _| {
            let n = rng.below(400) as usize;
            let b = rng.bytes(n);
            let count = rng.below(12) as usize;
            let _ = parse_raw_items(&b, 0x1_0000, count);
            Ok(())
        });
    }

    /// `% Processor Time` raw data: the second value advances like a 100 ns clock and idle never exceeds it
    /// by more than a timer tick.
    #[test]
    fn os_processor_time_raw_values_are_idle_and_timestamp() {
        let mut q = Query::open().unwrap();
        let c = q
            .add_english(r"\Processor Information(*)\% Processor Time")
            .unwrap();
        q.collect().unwrap();
        let a = q.read_raw_array(c).unwrap();
        let t = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_millis(300));
        q.collect().unwrap();
        let elapsed_100ns = t.elapsed().as_nanos() as i64 / 100;
        let b = q.read_raw_array(c).unwrap();
        assert!(!a.is_empty() && a.len() == b.len());
        let (x, y) = (&a[0], &b[0]);
        assert!(x.is_valid() && y.is_valid());
        let d_time = y.second - x.second;
        assert!(
            (d_time - elapsed_100ns).abs() < 1_000_000,
            "{d_time} vs {elapsed_100ns}"
        );
        assert!(y.first >= x.first && y.first - x.first <= d_time + 160_000);
    }

    #[test]
    fn items_carry_names_values_and_statuses() {
        let base = 0x7000;
        let b = items(
            &[
                ("0,0", 0, 12.5),
                ("_Total", PDH_CSTATUS_INVALID_DATA, 0.0),
                ("", 1, 101.5),
            ],
            base,
        );
        let s = parse_items(&b, base, 3).unwrap();
        assert_eq!(s[0].instance, "0,0");
        assert_eq!(s[0].value, 12.5);
        assert!(!s[1].is_valid());
        assert_eq!(s[2].instance, "");
        assert!(s[2].is_valid());
    }

    #[test]
    fn a_count_beyond_the_buffer_is_rejected() {
        let b = items(&[("a", 0, 1.0)], 0x100);
        assert!(parse_items(&b, 0x100, 2).is_err());
        assert!(
            parse_items(&b, 0x9999, 1).is_err(),
            "name pointer outside the buffer"
        );
    }

    #[test]
    fn items_survive_arbitrary_bytes() {
        check("pdh-items-arbitrary", 3000, |rng, _| {
            let n = rng.below(512) as usize;
            let b = rng.bytes(n);
            let _ = parse_items(&b, 0x1000, rng.below(40) as usize);
            Ok(())
        });
    }

    #[test]
    fn slow_pdh_items_campaign() {
        check("pdh-items-campaign", 1_000_000, |rng, _| {
            let mut b = items(&[("0,1", 0, 3.0), ("x", 0, 4.0)], 0x1000);
            let at = rng.below(b.len() as u64) as usize;
            b[at] = rng.below(256) as u8;
            let _ = parse_items(&b, 0x1000, 2);
            Ok(())
        });
    }

    #[test]
    fn object_names_are_taken_from_local_paths_only() {
        assert_eq!(
            object_of("\\Processor Information(*)\\% Processor Time"),
            Some("Processor Information")
        );
        assert_eq!(object_of("\\Memory\\Available Bytes"), Some("Memory"));
        assert_eq!(
            object_of("\\GPU Engine(pid_1_luid_0x0(x))\\Running Time"),
            Some("GPU Engine")
        );
        assert_eq!(object_of("\\\\host\\Energy Meter(*)\\Power"), None);
        assert_eq!(object_of("Energy Meter(*)\\Power"), None);
        assert_eq!(object_of("\\Energy Meter(*)"), None);
        assert_eq!(object_of("\\Memory"), None);
        assert_eq!(object_of("\\(x)\\y"), None);
    }

    /// Regression (SG1-F15, BC-28): v1 Perflib objects, unknown objects and remote paths are refused
    /// by a provider-free query; the v2 objects the elevated runs read are accepted.
    #[test]
    fn provider_free_paths_are_the_listed_v2_objects_only() {
        for path in [
            "\\Energy Meter(*)\\Power",
            "\\energy meter(*)\\Power",
            "\\Processor Information(*)\\% Processor Time",
            "\\GPU Process Memory(*)\\Local Usage",
        ] {
            assert!(is_provider_free(path), "{path}");
        }
        for path in [
            "\\Memory\\Available Bytes",
            "\\Paging File(*)\\% Usage",
            "\\PhysicalDisk(*)\\Disk Reads/sec",
            "\\Processor(*)\\% Processor Time",
            "\\Process(*)\\Working Set",
            "\\Energy Meter Extra(*)\\Power",
            "\\\\host\\Energy Meter(*)\\Power",
        ] {
            assert!(!is_provider_free(path), "{path}");
        }
    }

    // --- os tests ---------------------------------------------------------------------------------

    /// Regression (SG1-F15, BC-28): a provider-free query refuses a v1 object before PDH sees it, reads
    /// v2 objects, and loads no Perflib provider DLL (run in a process of its own, `crate::fresh`, SG1S-F09).
    #[test]
    fn os_provider_free_query_loads_no_provider_dll() {
        const NAME: &str = "pdh::tests::os_provider_free_query_loads_no_provider_dll";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        let mut q = Query::open_without_provider_dlls().unwrap();
        let e = q.add_english("\\Memory\\Available Bytes").unwrap_err();
        assert_eq!(e.class(), "unsupported");
        let c = q
            .add_english("\\Processor Information(_Total)\\% Processor Time")
            .unwrap();
        q.add_english("\\Energy Meter(*)\\Power").unwrap();
        q.add_english("\\GPU Engine(*)\\Running Time").unwrap();
        q.collect().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        q.collect().unwrap();
        assert_eq!(q.read_array(c).unwrap().len(), 1);
        for dll in ["perfos.dll", "perfdisk.dll", "perfproc.dll", "perfnet.dll"] {
            assert!(!crate::dll::is_loaded(dll), "{dll} was loaded");
        }
    }

    /// The check above is not vacuous: a v1 object loads its provider DLL into the reading process (run in
    /// a process of its own).
    #[test]
    fn os_a_v1_object_loads_its_provider_dll() {
        const NAME: &str = "pdh::tests::os_a_v1_object_loads_its_provider_dll";
        if !crate::fresh::is_child(NAME) {
            return crate::fresh::run(NAME);
        }
        assert!(!crate::dll::is_loaded("perfos.dll"));
        let mut q = Query::open().unwrap();
        q.add_english("\\Memory\\Available Bytes").unwrap();
        q.collect().unwrap();
        assert!(crate::dll::is_loaded("perfos.dll"));
    }

    #[test]
    fn os_memory_counter_reads_without_instances() {
        let mut q = Query::open().unwrap();
        let c = q.add_english("\\Memory\\Available Bytes").unwrap();
        q.collect().unwrap();
        let s = q.read_array(c).unwrap();
        assert_eq!(s.len(), 1);
        assert!(s[0].is_valid() && s[0].value > 0.0);
    }

    #[test]
    fn os_processor_time_needs_two_collections() {
        let mut q = Query::open().unwrap();
        let c = q
            .add_english("\\Processor Information(*)\\% Processor Time")
            .unwrap();
        q.collect().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        q.collect().unwrap();
        let s = q.read_array(c).unwrap();
        assert!(s.iter().any(|x| x.instance == "_Total"));
        assert!(
            s.iter()
                .filter(|x| x.is_valid())
                .all(|x| (0.0..=100.5).contains(&x.value))
        );
    }

    #[test]
    fn os_unknown_object_is_an_error_not_a_panic() {
        let mut q = Query::open().unwrap();
        let e = q
            .add_english("\\No Such Perfy Object\\Nothing")
            .unwrap_err();
        assert_eq!(e.class(), "pdh");
    }
}
