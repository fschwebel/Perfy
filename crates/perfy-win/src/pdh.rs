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

use crate::bytes::{AlignedBuf, f64_at, i64_at, ptr_to_offset, u32_at, u64_at, wide_z};
use crate::error::{Error, Result};
use std::cell::RefCell;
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

/// The two raw values of one instance of a raw counter array (see [`RawSample`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawValue {
    pub first: i64,
    pub second: i64,
}

/// The items of one counter array, with every instance name in one string: a read into a kept `Array`
/// allocates nothing once its capacity has grown to the array's size (P-F16). [`Samples`] holds formatted
/// values, [`RawSamples`] raw ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Array<V> {
    names: String,
    items: Vec<Entry<V>>,
}

/// One item of an [`Array`]: its name is `names[start..end]`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry<V> {
    start: usize,
    end: usize,
    value: V,
    status: u32,
}

/// The formatted values of one counter array (`PdhGetFormattedCounterArrayW`).
pub type Samples = Array<f64>;
/// The raw values of one counter array (`PdhGetRawCounterArrayW`).
pub type RawSamples = Array<RawValue>;

/// One item of an [`Array`], borrowed from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item<'a, V> {
    /// Instance name (empty for counters without instances).
    pub instance: &'a str,
    pub value: V,
    /// `CStatus` of this item.
    pub status: u32,
}

impl<V> Item<'_, V> {
    pub fn is_valid(&self) -> bool {
        self.status == PDH_CSTATUS_VALID_DATA || self.status == PDH_CSTATUS_NEW_DATA
    }
}

impl<V: Copy> Default for Array<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V: Copy> Array<V> {
    pub const fn new() -> Self {
        Self {
            names: String::new(),
            items: Vec::new(),
        }
    }

    /// An empty array with room for `items` items and `name_bytes` bytes of names.
    pub fn with_capacity(items: usize, name_bytes: usize) -> Self {
        Self {
            names: String::with_capacity(name_bytes),
            items: Vec::with_capacity(items),
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Number of items and bytes of names (for [`Array::with_capacity`]).
    pub fn sizes(&self) -> (usize, usize) {
        (self.items.len(), self.names.len())
    }

    /// Removes every item and keeps the capacity.
    pub fn clear(&mut self) {
        self.names.clear();
        self.items.clear();
    }

    /// Appends one item.
    pub fn push(&mut self, instance: &str, value: V, status: u32) {
        let start = self.names.len();
        self.names.push_str(instance);
        self.push_entry(start, value, status);
    }

    fn push_entry(&mut self, start: usize, value: V, status: u32) {
        let end = self.names.len();
        self.items.push(Entry {
            start,
            end,
            value,
            status,
        });
    }

    fn item(&self, e: &Entry<V>) -> Item<'_, V> {
        Item {
            instance: self.names.get(e.start..e.end).unwrap_or_default(),
            value: e.value,
            status: e.status,
        }
    }

    pub fn get(&self, i: usize) -> Option<Item<'_, V>> {
        self.items.get(i).map(|e| self.item(e))
    }

    pub fn first(&self) -> Option<Item<'_, V>> {
        self.get(0)
    }

    pub fn iter(&self) -> Iter<'_, V> {
        Iter {
            array: self,
            entries: self.items.iter(),
        }
    }
}

/// Iterator over the items of an [`Array`].
#[derive(Clone, Debug)]
pub struct Iter<'a, V> {
    array: &'a Array<V>,
    entries: std::slice::Iter<'a, Entry<V>>,
}

impl<'a, V: Copy> Iterator for Iter<'a, V> {
    type Item = Item<'a, V>;

    fn next(&mut self) -> Option<Item<'a, V>> {
        self.entries.next().map(|e| self.array.item(e))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.entries.size_hint()
    }
}

impl<V: Copy> ExactSizeIterator for Iter<'_, V> {}

impl<'a, V: Copy> IntoIterator for &'a Array<V> {
    type Item = Item<'a, V>;
    type IntoIter = Iter<'a, V>;

    fn into_iter(self) -> Iter<'a, V> {
        self.iter()
    }
}

impl Samples {
    /// The items as owned [`Sample`]s (one string per instance).
    pub fn to_vec(&self) -> Vec<Sample> {
        self.iter()
            .map(|i| Sample {
                instance: i.instance.to_owned(),
                value: i.value,
                status: i.status,
            })
            .collect()
    }
}

impl FromIterator<Sample> for Samples {
    fn from_iter<T: IntoIterator<Item = Sample>>(iter: T) -> Self {
        let mut a = Self::new();
        for s in iter {
            a.push(&s.instance, s.value, s.status);
        }
        a
    }
}

impl From<Vec<Sample>> for Samples {
    fn from(v: Vec<Sample>) -> Self {
        v.into_iter().collect()
    }
}

impl RawSamples {
    /// The items as owned [`RawSample`]s (one string per instance).
    pub fn to_vec(&self) -> Vec<RawSample> {
        self.iter()
            .map(|i| RawSample {
                instance: i.instance.to_owned(),
                first: i.value.first,
                second: i.value.second,
                status: i.status,
            })
            .collect()
    }
}

impl FromIterator<RawSample> for RawSamples {
    fn from_iter<T: IntoIterator<Item = RawSample>>(iter: T) -> Self {
        let mut a = Self::new();
        for s in iter {
            let value = RawValue {
                first: s.first,
                second: s.second,
            };
            a.push(&s.instance, value, s.status);
        }
        a
    }
}

impl From<Vec<RawSample>> for RawSamples {
    fn from(v: Vec<RawSample>) -> Self {
        v.into_iter().collect()
    }
}

/// The UTF-16LE code units (as byte pairs, unaligned) of the instance name at name pointer `ptr` of an
/// array buffer whose first byte is at address `base`: at most [`MAX_NAME_UNITS`], up to the first NUL or
/// the end of the buffer. `None` when the pointer is not inside the buffer; empty for a null pointer.
fn name_units(b: &[u8], base: usize, ptr: u64) -> Option<&[[u8; 2]]> {
    if ptr == 0 {
        return Some(&[]);
    }
    let off = ptr_to_offset(ptr, base, b.len(), 2)?;
    let units = b.get(off..)?.as_chunks::<2>().0;
    let units = units
        .get(..units.len().min(MAX_NAME_UNITS))
        .unwrap_or(units);
    let end = units
        .iter()
        .position(|u| *u == [0, 0])
        .unwrap_or(units.len());
    units.get(..end)
}

/// Parses `count` items of `item_size` bytes from an array buffer whose first byte is at address `base` into
/// `out` (cleared first), with `read(item)` giving an item's status and value. Every item must lie inside `b`
/// and every name pointer must point inside it; names are decoded as `String::from_utf16_lossy` does
/// (unpaired surrogates become U+FFFD). On error `out` is left empty: a read gives every item or none.
fn parse_into<V: Copy>(
    b: &[u8],
    base: usize,
    count: usize,
    item_size: usize,
    api: &'static str,
    read: impl Fn(&[u8]) -> Option<(u32, V)>,
    out: &mut Array<V>,
) -> Result<()> {
    out.clear();
    let parsed = parse_items_into(b, base, count, item_size, read, out);
    if parsed.is_none() {
        out.clear();
        return Err(Error::Malformed {
            api,
            what: "item out of bounds",
        });
    }
    Ok(())
}

fn parse_items_into<V: Copy>(
    b: &[u8],
    base: usize,
    count: usize,
    item_size: usize,
    read: impl Fn(&[u8]) -> Option<(u32, V)>,
    out: &mut Array<V>,
) -> Option<()> {
    let table = b.get(..count.checked_mul(item_size)?)?;
    // Names of a genuine array lie inside the buffer, apart from each other: their UTF-8 form takes at most
    // 1.5 bytes per buffer byte. Overlapping names of a hostile buffer stop here instead of growing `out`.
    let max_name_bytes = b.len().saturating_mul(2);
    out.items.reserve(count);
    for item in table.chunks_exact(item_size) {
        let name = name_units(b, base, u64_at(item, 0)?)?;
        let (status, value) = read(item)?;
        let start = out.names.len();
        let units = name.iter().map(|u| u16::from_le_bytes(*u));
        out.names
            .extend(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
        if out.names.len() > max_name_bytes {
            return None;
        }
        out.push_entry(start, value, status);
    }
    Some(())
}

/// Parses `count` items of a `PdhGetFormattedCounterArrayW` buffer whose first byte is at address `base`
/// into `out` (see [`parse_into`]).
pub fn parse_formatted(b: &[u8], base: usize, count: usize, out: &mut Samples) -> Result<()> {
    parse_into(
        b,
        base,
        count,
        ITEM_SIZE,
        "PdhGetFormattedCounterArrayW",
        |item| Some((u32_at(item, 8)?, f64_at(item, 16)?)),
        out,
    )
}

/// Parses `count` items of a `PdhGetRawCounterArrayW` buffer whose first byte is at address `base` into
/// `out` (see [`parse_into`]).
pub fn parse_raw(b: &[u8], base: usize, count: usize, out: &mut RawSamples) -> Result<()> {
    parse_into(
        b,
        base,
        count,
        RAW_ITEM_SIZE,
        "PdhGetRawCounterArrayW",
        |item| {
            let value = RawValue {
                first: i64_at(item, RAW_FIRST_AT)?,
                second: i64_at(item, RAW_SECOND_AT)?,
            };
            Some((u32_at(item, RAW_STATUS_AT)?, value))
        },
        out,
    )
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
    /// The array buffer kept across reads of every counter of this query (see [`fetch_into`]).
    scratch: RefCell<AlignedBuf>,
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
            scratch: RefCell::new(AlignedBuf::zeroed(0)),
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

    /// Every instance of `counter` from the last collection, as doubles without the 100 % cap, one string per
    /// instance. A reader called every tick uses [`Query::read_array_into`] instead.
    pub fn read_array(&self, counter: CounterId) -> Result<Vec<Sample>> {
        let mut out = Samples::new();
        self.read_array_into(counter, &mut out)?;
        Ok(out.to_vec())
    }

    /// Every instance of `counter` from the last collection, as doubles without the 100 % cap, into `out`
    /// (cleared first; left empty on error). One PDH call when the query's kept buffer is large enough; no
    /// allocation when `out` is too.
    pub fn read_array_into(&self, counter: CounterId, out: &mut Samples) -> Result<()> {
        const API: &str = "PdhGetFormattedCounterArrayW";
        out.clear();
        let handle = self.handle(counter, API)?;
        let format = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
        let mut buf = self.scratch(API)?;
        let count = fetch_into(API, &mut buf, |size, count, ptr| {
            // SAFETY: `size` and `count` are valid out pointers; `ptr` is null with `*size == 0` (size query)
            // or points to the kept buffer, writable for `*size` bytes (its capacity), 8-byte aligned (as the
            // item structure needs) and borrowed mutably for the whole call (guaranteed by `fetch_into`).
            unsafe { PdhGetFormattedCounterArrayW(handle, format, size, count, ptr.cast()) }
        })?;
        parse_formatted(buf.bytes(), buf.base(), count, out)
    }

    /// Every instance of `counter` from the last collection, as raw values (status, first and second value),
    /// one string per instance. A reader called every tick uses [`Query::read_raw_array_into`] instead.
    pub fn read_raw_array(&self, counter: CounterId) -> Result<Vec<RawSample>> {
        let mut out = RawSamples::new();
        self.read_raw_array_into(counter, &mut out)?;
        Ok(out.to_vec())
    }

    /// Every instance of `counter` from the last collection, as raw values, into `out` (as
    /// [`Query::read_array_into`]).
    pub fn read_raw_array_into(&self, counter: CounterId, out: &mut RawSamples) -> Result<()> {
        const API: &str = "PdhGetRawCounterArrayW";
        out.clear();
        let handle = self.handle(counter, API)?;
        let mut buf = self.scratch(API)?;
        let count = fetch_into(API, &mut buf, |size, count, ptr| {
            // SAFETY: as in `read_array_into`: valid out pointers, and a null pointer with a zero size or the
            // kept 8-byte aligned buffer, writable for `*size` bytes and borrowed mutably for the call.
            unsafe { PdhGetRawCounterArrayW(handle, size, count, ptr.cast()) }
        })?;
        parse_raw(buf.bytes(), buf.base(), count, out)
    }

    /// The kept array buffer. A `Query` is `!Sync` and no read calls another, so it is never borrowed twice;
    /// an error, not a panic, if it were.
    fn scratch(&self, api: &'static str) -> Result<std::cell::RefMut<'_, AlignedBuf>> {
        self.scratch.try_borrow_mut().map_err(|_| Error::Malformed {
            api,
            what: "the array buffer is in use",
        })
    }
}

/// Smallest buffer allocated when PDH asks for more without a usable size.
const MIN_ARRAY_BYTES: usize = 4 << 10;

/// Runs the PDH array protocol on a kept buffer: `call(size, count, ptr)` with the buffer's capacity (a null
/// pointer and a zero size while it has none). On `PDH_MORE_DATA` the buffer is replaced by one of the size
/// PDH reports plus an eighth (instances come and go), or twice the capacity when the report is not larger,
/// and the call is made again: at most four calls. A reported size above [`MAX_ARRAY_BYTES`] is an error
/// before anything is allocated. The buffer is zeroed only when it is allocated, never shrinks, and keeps
/// what earlier reads wrote past the current one (initialised bytes; the parser reads only inside the length
/// PDH reports). Returns the item count, 0 when there are no items; the buffer's length is the number of
/// bytes PDH reports written (clamped to the capacity), 0 on error.
fn fetch_into(
    api: &'static str,
    buf: &mut AlignedBuf,
    mut call: impl FnMut(&mut u32, &mut u32, *mut u8) -> u32,
) -> Result<usize> {
    buf.set_len(0);
    for _ in 0..4 {
        let capacity = buf.capacity_u32();
        let mut size = capacity;
        let mut count = 0u32;
        let ptr = if capacity == 0 {
            std::ptr::null_mut()
        } else {
            buf.as_mut_ptr().cast()
        };
        let status = call(&mut size, &mut count, ptr);
        if status == 0 {
            if capacity == 0 {
                return Ok(0);
            }
            buf.set_len(size as usize);
            return Ok(count as usize);
        }
        if status != PDH_MORE_DATA {
            return Err(Error::pdh(api, status));
        }
        let reported = size as usize;
        if reported > MAX_ARRAY_BYTES {
            return Err(Error::TooLarge {
                api,
                needed: reported,
            });
        }
        let next = if reported > buf.capacity() {
            reported.saturating_add(reported / 8)
        } else {
            buf.capacity().saturating_mul(2)
        }
        .clamp(MIN_ARRAY_BYTES, MAX_ARRAY_BYTES);
        if next <= buf.capacity() {
            return Err(Error::TooLarge { api, needed: next });
        }
        *buf = AlignedBuf::zeroed(next);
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
    use crate::bytes::utf16z_at;
    use perfy_testkit::prop::check;

    fn fmt_vec(b: &[u8], base: usize, count: usize) -> Result<Vec<Sample>> {
        let mut out = Samples::new();
        parse_formatted(b, base, count, &mut out)?;
        Ok(out.to_vec())
    }

    fn raw_vec(b: &[u8], base: usize, count: usize) -> Result<Vec<RawSample>> {
        let mut out = RawSamples::new();
        parse_raw(b, base, count, &mut out)?;
        Ok(out.to_vec())
    }

    /// The parser before P-F16 (one string per instance, `utf16z_at`), the reference for the one above.
    fn legacy_items(b: &[u8], base: usize, count: usize) -> Option<Vec<Sample>> {
        (0..count)
            .map(|i| {
                let at = i.checked_mul(ITEM_SIZE)?;
                let ptr = u64_at(b, at)?;
                let status = u32_at(b, at.checked_add(8)?)?;
                let value = f64_at(b, at.checked_add(16)?)?;
                let instance = if ptr == 0 {
                    String::new()
                } else {
                    utf16z_at(b, ptr_to_offset(ptr, base, b.len(), 2)?, MAX_NAME_UNITS)?
                };
                Some(Sample {
                    instance,
                    value,
                    status,
                })
            })
            .collect()
    }

    /// The read before P-F16: a size query, a zeroed buffer of that size, the read, and [`legacy_items`] on
    /// the whole buffer.
    fn legacy_read(q: &Query, c: CounterId) -> Option<Vec<Sample>> {
        let handle = q.counters[c.0];
        let format = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
        let (mut size, mut count) = (0u32, 0u32);
        // SAFETY: valid out pointers and a null buffer with a zero size (size query).
        let first = unsafe {
            PdhGetFormattedCounterArrayW(
                handle,
                format,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if first == 0 {
            return Some(Vec::new());
        }
        assert_eq!(first, PDH_MORE_DATA);
        let mut buf = AlignedBuf::zeroed(size as usize);
        let mut cap = buf.capacity_u32();
        // SAFETY: valid out pointers; the buffer is writable for `cap` bytes, 8-byte aligned and outlives the call.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                handle,
                format,
                &mut cap,
                &mut count,
                buf.as_mut_ptr().cast(),
            )
        };
        assert_eq!(status, 0);
        buf.set_len(buf.capacity());
        legacy_items(buf.bytes(), buf.base(), count as usize)
    }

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
        let s = raw_vec(&b, base, 2).unwrap();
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
        assert!(raw_vec(&b, base, 3).is_err(), "count beyond the buffer");
        assert!(
            raw_vec(&b, base + 0x1000, 1).is_err(),
            "name outside the buffer"
        );
    }

    #[test]
    fn raw_parser_never_panics_on_arbitrary_bytes() {
        check("pdh-raw-arbitrary", 5_000, |rng, _| {
            let n = rng.below(400) as usize;
            let b = rng.bytes(n);
            let count = rng.below(12) as usize;
            let _ = raw_vec(&b, 0x1_0000, count);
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
        let s = fmt_vec(&b, base, 3).unwrap();
        assert_eq!(s[0].instance, "0,0");
        assert_eq!(s[0].value, 12.5);
        assert!(!s[1].is_valid());
        assert_eq!(s[2].instance, "");
        assert!(s[2].is_valid());
    }

    #[test]
    fn a_count_beyond_the_buffer_is_rejected() {
        let b = items(&[("a", 0, 1.0)], 0x100);
        assert!(fmt_vec(&b, 0x100, 2).is_err());
        assert!(
            fmt_vec(&b, 0x9999, 1).is_err(),
            "name pointer outside the buffer"
        );
    }

    #[test]
    fn items_survive_arbitrary_bytes() {
        check("pdh-items-arbitrary", 3000, |rng, _| {
            let n = rng.below(512) as usize;
            let b = rng.bytes(n);
            let _ = fmt_vec(&b, 0x1000, rng.below(40) as usize);
            Ok(())
        });
    }

    #[test]
    fn slow_pdh_items_campaign() {
        check("pdh-items-campaign", 1_000_000, |rng, _| {
            let mut b = items(&[("0,1", 0, 3.0), ("x", 0, 4.0)], 0x1000);
            let at = rng.below(b.len() as u64) as usize;
            b[at] = rng.below(256) as u8;
            let _ = fmt_vec(&b, 0x1000, 2);
            Ok(())
        });
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    /// Item 259 (P-F16): malformed buffers give an error and an empty array, never a panic or a partial read;
    /// odd names decode as before.
    #[test]
    fn malformed_buffers_give_an_error_and_an_empty_array() {
        let base = 0x4000;
        let good = items(&[("a", 0, 1.0), ("bc", 0, 2.0)], base);
        let mut name_outside = good.clone();
        name_outside[ITEM_SIZE..ITEM_SIZE + 8].copy_from_slice(&(base as u64 + 4096).to_le_bytes());
        let mut name_below = good.clone();
        name_below[..8].copy_from_slice(&(base as u64 - 2).to_le_bytes());
        let mut name_on_last_byte = good.clone();
        let last = (base + good.len() - 1) as u64;
        name_on_last_byte[..8].copy_from_slice(&last.to_le_bytes());
        let cases: [(&str, &[u8], usize); 7] = [
            ("truncated item table", &good[..ITEM_SIZE + 10], 2),
            ("count beyond the buffer", &good, 3),
            ("count overflowing the table size", &good, usize::MAX),
            ("name pointer after the buffer", &name_outside, 2),
            ("name pointer before the buffer", &name_below, 2),
            ("name pointer on the last byte", &name_on_last_byte, 2),
            ("empty buffer with items", &[], 1),
        ];
        let mut out: Samples = vec![Sample {
            instance: "stale".into(),
            value: 9.0,
            status: 0,
        }]
        .into();
        for (what, b, count) in cases {
            assert!(parse_formatted(b, base, count, &mut out).is_err(), "{what}");
            assert!(out.is_empty(), "{what}: a failed read leaves no item");
            assert!(
                legacy_items(b, base, count).is_none(),
                "{what}: failed before too"
            );
        }
        parse_formatted(&good, base, 2, &mut out).unwrap();
        assert_eq!(out.to_vec(), legacy_items(&good, base, 2).unwrap());
        parse_formatted(&[], base, 0, &mut out).unwrap();
        assert!(out.is_empty(), "no item");
    }

    #[test]
    fn unterminated_invalid_and_long_names_decode_as_before() {
        let base = 0x8000;
        let mut b = items(&[("x", 0, 1.0), ("y", 0, 2.0), ("z", 0, 3.0)], base);
        let names_at = b.len();
        // Item 0: a lone surrogate between two letters; item 1: a name longer than MAX_NAME_UNITS; item 2: a name
        // without a terminator, up to the end of the buffer (one odd byte after it).
        let mut lone = wide("a");
        lone.extend(0xD800u16.to_le_bytes());
        lone.extend(wide("b\0"));
        let long_at = names_at + lone.len();
        let long = wide(&"L".repeat(MAX_NAME_UNITS + 10));
        let open_at = long_at + long.len();
        for (i, at) in [names_at, long_at, open_at].into_iter().enumerate() {
            b[i * ITEM_SIZE..i * ITEM_SIZE + 8]
                .copy_from_slice(&((base + at) as u64).to_le_bytes());
        }
        b.extend(lone);
        b.extend(long);
        b.extend(wide("open"));
        b.push(0x41);
        let s = fmt_vec(&b, base, 3).unwrap();
        assert_eq!(s, legacy_items(&b, base, 3).unwrap());
        assert_eq!(s[0].instance, "a\u{FFFD}b");
        assert_eq!(s[1].instance.len(), MAX_NAME_UNITS);
        assert_eq!(s[2].instance, "open");
    }

    /// Names that overlap (every item pointing at the same long name) stop at twice the buffer's size instead of
    /// growing the array without bound.
    #[test]
    fn overlapping_names_are_bounded() {
        let base = 0x1000;
        let n = 600;
        let table = n * ITEM_SIZE;
        let mut b = vec![0u8; table];
        for i in 0..n {
            b[i * ITEM_SIZE..i * ITEM_SIZE + 8]
                .copy_from_slice(&((base + table) as u64).to_le_bytes());
        }
        b.extend(wide(&"\u{20AC}".repeat(MAX_NAME_UNITS)));
        let mut out = Samples::new();
        assert!(parse_formatted(&b, base, n, &mut out).is_err());
        assert!(out.is_empty());
        assert!(
            parse_formatted(&b, base, 10, &mut out).is_ok(),
            "a few shared names are accepted"
        );
    }

    /// The parser gives what the parser before P-F16 gave on arbitrary and on mutated buffers, except the bound
    /// on overlapping names.
    #[test]
    fn parser_matches_the_one_before_on_arbitrary_buffers() {
        let base = 0x2000;
        check("pdh-items-legacy", 5_000, |rng, _| {
            let mut b = if rng.below(2) == 0 {
                items(&[("0,1", 0, 3.0), ("", 1, 4.0), ("GPU#1", 2, 5.0)], base)
            } else {
                let n = rng.below(512) as usize;
                rng.bytes(n)
            };
            for _ in 0..rng.below(4) {
                if !b.is_empty() {
                    let at = rng.below(b.len() as u64) as usize;
                    b[at] = rng.below(256) as u8;
                }
            }
            let count = rng.below(6) as usize;
            let bits = |v: Vec<Sample>| -> Vec<(String, u64, u32)> {
                v.into_iter()
                    .map(|s| (s.instance, s.value.to_bits(), s.status))
                    .collect()
            };
            let new = fmt_vec(&b, base, count).ok().map(bits);
            let old = legacy_items(&b, base, count).map(bits);
            match (&new, &old) {
                (None, Some(o)) => {
                    let bytes: usize = o.iter().map(|s| s.0.len()).sum();
                    if bytes <= 2 * b.len() {
                        return Err(format!("rejected a buffer the old parser read: {o:?}"));
                    }
                }
                _ if new != old => return Err(format!("{new:?} != {old:?}")),
                _ => {}
            }
            Ok(())
        });
    }

    /// The fetch protocol on scripted PDH answers: (status, reported size) per call.
    fn fetch(script: &[(u32, u32)], buf: &mut AlignedBuf) -> (Result<usize>, Vec<u32>) {
        let mut calls = Vec::new();
        let mut answers = script.iter();
        let r = fetch_into("test", buf, |size, count, ptr| {
            calls.push(*size);
            assert_eq!(
                ptr.is_null(),
                *size == 0,
                "a null pointer exactly with a zero size"
            );
            let &(status, reported) = answers.next().expect("more calls than scripted");
            *size = reported;
            *count = 1;
            status
        });
        (r, calls)
    }

    #[test]
    fn a_kept_buffer_large_enough_takes_one_call() {
        let mut buf = AlignedBuf::zeroed(4096);
        let (r, calls) = fetch(&[(0, 100)], &mut buf);
        assert_eq!(r.unwrap(), 1);
        assert_eq!(calls, [4096]);
        assert_eq!(buf.bytes().len(), 100, "the length PDH reports written");
    }

    #[test]
    fn a_kept_buffer_too_small_grows_and_keeps_its_size() {
        let mut buf = AlignedBuf::zeroed(0);
        let (r, calls) = fetch(&[(PDH_MORE_DATA, 8000), (0, 8000)], &mut buf);
        assert_eq!(r.unwrap(), 1);
        assert_eq!(calls, [0, 9000]);
        assert_eq!(buf.capacity(), 9000);
        let (_, calls) = fetch(&[(PDH_MORE_DATA, 9100), (0, 9100)], &mut buf);
        assert_eq!(
            calls,
            [9000, 10_240],
            "grows by the reported size and an eighth"
        );
        let (_, calls) = fetch(&[(PDH_MORE_DATA, 50), (0, 50)], &mut buf);
        assert_eq!(
            calls,
            [10_240, 20_480],
            "doubles when the report is not larger"
        );
        let (_, calls) = fetch(&[(0, 50)], &mut buf);
        assert_eq!(calls, [20_480], "never shrinks");
    }

    #[test]
    fn an_absurd_size_is_an_error_before_any_allocation() {
        for reported in [MAX_ARRAY_BYTES as u32 + 1, u32::MAX] {
            let mut buf = AlignedBuf::zeroed(64);
            let (r, calls) = fetch(&[(PDH_MORE_DATA, reported)], &mut buf);
            assert!(matches!(r, Err(Error::TooLarge { .. })), "{r:?}");
            assert_eq!((calls.len(), buf.capacity()), (1, 64));
        }
        let mut buf = AlignedBuf::zeroed(MAX_ARRAY_BYTES);
        let (r, _) = fetch(&[(PDH_MORE_DATA, 10)], &mut buf);
        assert!(
            matches!(r, Err(Error::TooLarge { .. })),
            "no room left to double"
        );
    }

    #[test]
    fn errors_and_endless_growth_end_the_read() {
        let mut buf = AlignedBuf::zeroed(64);
        let (r, calls) = fetch(&[(PDH_CSTATUS_INVALID_DATA, 0)], &mut buf);
        assert_eq!(r.unwrap_err().class(), "pdh");
        assert_eq!((calls.len(), buf.bytes().len()), (1, 0));
        let script = [(PDH_MORE_DATA, 0); 4];
        let (r, calls) = fetch(&script, &mut buf);
        assert!(matches!(r, Err(Error::Malformed { .. })), "{r:?}");
        assert_eq!(calls.len(), 4);
        let (r, _) = fetch(&[(0, 0)], &mut AlignedBuf::zeroed(0));
        assert_eq!(r.unwrap(), 0, "no item without a buffer");
    }

    #[test]
    fn arrays_convert_to_and_from_owned_samples() {
        let owned = vec![
            Sample {
                instance: "pid_4_luid_0x1".into(),
                value: 2.5,
                status: 0,
            },
            Sample {
                instance: String::new(),
                value: -1.0,
                status: PDH_CSTATUS_INVALID_DATA,
            },
        ];
        let a = Samples::from(owned.clone());
        assert_eq!(a.to_vec(), owned);
        assert_eq!((a.len(), a.sizes()), (2, (2, 14)));
        assert!(a.first().unwrap().is_valid() && !a.get(1).unwrap().is_valid());
        assert_eq!(a.iter().len(), 2);
        let raw = vec![RawSample {
            instance: "0,0".into(),
            first: 7,
            second: 9,
            status: 0,
        }];
        assert_eq!(RawSamples::from(raw.clone()).to_vec(), raw);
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
        let mut kept = Samples::new();
        q.read_array_into(c, &mut kept).unwrap();
        let item = kept.first().unwrap();
        assert_eq!((kept.len(), item.instance), (1, ""));
        assert!(item.is_valid() && item.value > 0.0);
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

    /// Median and 90th percentile of `reps` timings of `f`, in microseconds.
    fn time_us(reps: usize, mut f: impl FnMut()) -> (f64, f64) {
        let mut t: Vec<f64> = (0..reps)
            .map(|_| {
                let start = std::time::Instant::now();
                f();
                start.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        t.sort_by(f64::total_cmp);
        (t[reps / 2], t[reps * 9 / 10])
    }

    /// Item 259 (P-F16): the cost of one array read before (size query, zeroed buffer, one string per instance)
    /// and with the kept buffer and array, on the wildcard counters the fast lane reads. Prints medians and 90th
    /// percentiles; slow tier. Run with `--cargo-profile release`.
    #[test]
    fn slow_bench_array_reads() {
        for path in [
            "\\GPU Engine(*)\\Utilization Percentage",
            "\\GPU Process Memory(*)\\Local Usage",
            "\\Processor Information(*)\\% Processor Time",
        ] {
            let mut q = Query::open().unwrap();
            let c = q.add_english(path).unwrap();
            q.collect().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            q.collect().unwrap();
            let mut kept = Samples::new();
            q.read_array_into(c, &mut kept).unwrap();
            let n = kept.len();
            let (before, before90) = time_us(400, || {
                std::hint::black_box(legacy_read(&q, c).unwrap());
            });
            let (owned, owned90) = time_us(400, || {
                std::hint::black_box(q.read_array(c).unwrap());
            });
            let (into, into90) = time_us(400, || {
                q.read_array_into(c, &mut kept).unwrap();
                std::hint::black_box(&kept);
            });
            println!(
                "{path}: {n} instances; median (p90) in us: before {before:.1} ({before90:.1}), \
                 owned {owned:.1} ({owned90:.1}), kept {into:.1} ({into90:.1})"
            );
        }
    }

    fn bits(v: Vec<Sample>) -> Vec<(String, u64, u32)> {
        v.into_iter()
            .map(|s| (s.instance, s.value.to_bits(), s.status))
            .collect()
    }

    /// Item 259 (P-F16): within one collection, a read into the kept buffer gives the instances, values and
    /// statuses of the read before (size query and a fresh buffer), from a buffer without capacity, from one
    /// too small (which grows) and from one large enough; raw reads as well.
    #[test]
    fn os_kept_buffer_reads_match_the_read_before() {
        let mut q = Query::open().unwrap();
        let ids: Vec<CounterId> = [
            "\\Processor Information(*)\\% Processor Time",
            "\\GPU Engine(*)\\Utilization Percentage",
            "\\Memory\\Available Bytes",
        ]
        .iter()
        .filter_map(|p| q.add_english(p).ok())
        .collect();
        assert!(ids.len() >= 2);
        q.collect().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        q.collect().unwrap();
        let mut out = Samples::with_capacity(4, 16);
        let mut raw = RawSamples::new();
        for &c in &ids {
            let before = bits(legacy_read(&q, c).unwrap());
            assert!(!before.is_empty());
            for start in [0, 64, 1 << 20] {
                *q.scratch.borrow_mut() = AlignedBuf::zeroed(start);
                q.read_array_into(c, &mut out).unwrap();
                assert_eq!(bits(out.to_vec()), before, "from a buffer of {start} bytes");
                let capacity = q.scratch.borrow().capacity();
                assert!(
                    capacity >= start.max(ITEM_SIZE * before.len()),
                    "{capacity}"
                );
            }
            assert_eq!(bits(q.read_array(c).unwrap()), before);
            *q.scratch.borrow_mut() = AlignedBuf::zeroed(0);
            let fresh = q.read_raw_array(c).unwrap();
            q.read_raw_array_into(c, &mut raw).unwrap();
            assert_eq!(raw.to_vec(), fresh);
        }
    }

    /// The first read of a rate counter fails as before, and leaves no item.
    #[test]
    fn os_a_rate_counter_after_one_collection_is_an_error_and_no_item() {
        let mut q = Query::open().unwrap();
        let c = q
            .add_english("\\Processor Information(*)\\% Processor Time")
            .unwrap();
        q.collect().unwrap();
        let mut out: Samples = vec![Sample {
            instance: "stale".into(),
            value: 1.0,
            status: 0,
        }]
        .into();
        assert!(q.read_array_into(c, &mut out).is_err());
        assert!(out.is_empty());
        assert!(q.read_array(c).is_err());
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
