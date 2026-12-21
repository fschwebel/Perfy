//! Devices of an indexed inventory family matched by identity across time (#85 INVENTORY-BY-IDENTITY, BC-04).
//!
//! Inventory keys of devices are positions in one snapshot: `gpu.<i>` in entity order, `memory.<i>` per populated
//! module in table order, `disk.<i>`, `net.<i>` and `display.<i>` (sensors.md §12). The change events stay per key
//! (`perfy_model::inventory::diff`), a faithful record that [`super::watch::value_before`] reads. When a device is
//! removed or turned off, the devices after it move down one index: after the integrated GPU was turned off on
//! 2026-10-16, the discrete GPU moved from `gpu.1` to `gpu.0` and the post-BIOS check read `gpu.1` as "off again"
//! (LE-03). A check that compares a device with itself at two times therefore pairs the devices of the two times by
//! a serial-free identity ([`identity`]), never by index alone ([`pairs`]): first equal identities in index order
//! (two cards of one model), and devices without an identity on both sides by equal index, a guess, as before #85
//! (a module whose SMBIOS locator string is empty, a GPU whose PCI id and name reads failed), which a check that
//! compares one device with itself does not compare when a field read on both sides differs ([`index_pair_differs`],
//! N4-AFX-05); then the identity keys read on both sides, since an identity built from optional keys changes when
//! one of them appears or is not read (N4-ANL-01: a collector that adds `memory.<i>.bank`, as M7a.14 did; a
//! `gpu.<i>.device` not read in one snapshot); last, when as many devices are left on each side, equal index, only
//! when a field that names the hardware is read on both sides with one value (a slot label is a firmware string that
//! a BIOS update can rewrite; a part number or a PCI id is not) or one side has no field that names or places the
//! device (its SMBIOS strings are empty or its reads failed, N4-AFX-08), and never when a field read on both sides
//! differs, slot labels aside (N4-DSR-D-01: the modules of one index in other slots, without part numbers, may be
//! another kit). A module's part number or manufacturer that reads a firmware placeholder ("Unknown",
//! [`PLACEHOLDERS`]) is not read: it names nothing and keeps no two modules apart (N4-AFX-01, N4-AFX-02). A device
//! without a partner is gone or new: it is not compared, and never read as "off".
//!
//! Cost (N4-DSR-D-02): the checks pair the devices at many change times (the collector passes up to the store's cap
//! of 50 000 change events). [`Family::newest_first`] builds each time's device lists once, from those of the time
//! it visited before (only a device with a change in between is built again), and [`Family::changes_by_device`]
//! pairs each change time once for every device, where D3 paired the lists of every change again for each GPU.

use super::inputs::ChangeEvent;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

/// One device of a family at one time: its index segment as written, its identity, if it has one, and the fields
/// of [`pairing_fields`] that have a value then (what [`pairs`] compares).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    pub index: String,
    pub id: Option<String>,
    pub fields: Vec<(&'static str, String)>,
}

impl Device {
    /// The device at `index` of `family` from its fields (`field` gives the value of `<family>.<index>.<field>`); a
    /// module's part number or manufacturer that reads a placeholder ([`placeholder`]) is not read.
    pub(crate) fn of<'v>(
        family: &str,
        index: &str,
        field: impl Fn(&str) -> Option<&'v str>,
    ) -> Device {
        let fields: Vec<(&'static str, String)> = pairing_fields(family)
            .iter()
            .filter_map(|f| field(f).map(|v| (*f, v)))
            .filter(|(f, v)| {
                !(family == "memory" && PLACEHOLDER_FIELDS.contains(f) && placeholder(v))
            })
            .map(|(f, v)| (f, v.to_owned()))
            .collect();
        let read = |f: &str| {
            fields
                .iter()
                .find(|(k, _)| *k == f)
                .map(|(_, v)| v.as_str())
        };
        Device {
            index: index.to_owned(),
            id: identity(family, read),
            fields,
        }
    }

    /// The value of `field` at this time, when it is one of [`pairing_fields`] and has a value.
    fn field(&self, field: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| *k == field)
            .map(|(_, v)| v.as_str())
    }
}

/// The fields of `family` that [`pairs`] reads: those of the identity ([`identity`]) and, for a memory module, its
/// part number, which is no identity (two modules of one kit share it) but pairs two modules of one index in the
/// last pass, and the fields of [`KIT_FIELDS`], which only keep two modules apart there.
fn pairing_fields(family: &str) -> &'static [&'static str] {
    match family {
        "gpu" => &["device", "name"],
        "memory" => &[
            "locator",
            "bank",
            "part_number",
            "manufacturer",
            "size",
            "type",
        ],
        "disk" => &["model"],
        "net" => &["entity"],
        "display" => &["monitor"],
        _ => &[],
    }
}

/// The identity fields that [`same_identity_read`] compares.
const IDENTITY_FIELDS: [&str; 7] = [
    "device", "name", "locator", "bank", "model", "entity", "monitor",
];

/// The identity fields that name a device alone; a bank names a channel, not a slot.
const ANCHOR_FIELDS: [&str; 6] = ["device", "name", "locator", "model", "entity", "monitor"];

/// The slot labels of a memory module: SMBIOS type 17 strings that the firmware supplies and a BIOS update can
/// rewrite, so a difference in them does not prove two modules different ([`differ_in_hardware`]).
const SLOT_LABELS: [&str; 2] = ["locator", "bank"];

/// The fields that name the hardware (a PCI id, an adapter name, a module's part number, a disk model, an interface,
/// a monitor): read on both sides with one value, they pair two devices of one index in the last pass of [`pairs`]
/// ([`named_alike`]).
const HARDWARE_FIELDS: [&str; 6] = [
    "device",
    "name",
    "part_number",
    "model",
    "entity",
    "monitor",
];

/// The fields of a memory module that two different kits can share (N4-DSR-D-01): they pair nothing, but another
/// value read on both sides keeps two modules apart ([`differ_in_hardware`]). Not the speeds or the voltage, which
/// the checks compare: `speed` moved with `configured_speed` when EXPO was enabled on the reference machine (4800 to
/// 6000 MT/s, 2026-10-10), so a flash that resets the profile can change both.
const KIT_FIELDS: [&str; 3] = ["manufacturer", "size", "type"];

/// The texts that SMBIOS firmware writes in a module's part number or manufacturer string when it has no value
/// (N4-AFX-01, N4-AFX-02, BC-08): "Unknown" (the manufacturer that a firmware can report for a kit whose maker only
/// the JEDEC id names), "Undefined" and "NOT AVAILABLE". Compared without case and
/// padding ([`placeholder`]). No list holds every firmware's texts: a placeholder not listed here is read as a value,
/// and another manufacturer, size or type still keeps two kits that share it apart ([`differ_in_hardware`]).
const PLACEHOLDERS: [&str; 3] = ["Unknown", "Undefined", "NOT AVAILABLE"];

/// The fields of a memory module whose placeholder ([`PLACEHOLDERS`]) is not read: the SMBIOS strings that name the
/// module or its maker. The collector writes `size` and `type` only when it decodes them (`perfy-collect`
/// `inventory_platform.rs`), and the slot labels place a module ([`identity`]).
const PLACEHOLDER_FIELDS: [&str; 2] = ["part_number", "manufacturer"];

/// Whether `value` is a placeholder of [`PLACEHOLDERS`]: a string that states that the firmware has no value, so it
/// names no module and no maker. The stability watch reads such a part number as not read too
/// ([`super::watch`], a key that appears or disappears).
pub(crate) fn placeholder(value: &str) -> bool {
    let value = value.trim();
    PLACEHOLDERS.iter().any(|p| value.eq_ignore_ascii_case(p))
}

/// One device at two times; `None` on the side where it is not listed (gone, or new).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pair<'d> {
    pub before: Option<&'d Device>,
    pub after: Option<&'d Device>,
}

/// When a value is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    /// Just before the instant: the changes at it are undone.
    Before(Timestamp),
    /// Just after the instant: the changes at it are made.
    After(Timestamp),
    /// The current snapshot.
    Now,
}

/// The identity of a device of `family` from its fields (`field` gives the value of `<family>.<i>.<field>`),
/// serial-free (inventory keys never hold serial numbers, `perfy_model::inventory`): a GPU by its PCI ids
/// `VVVV:DDDD`, else by its name; a memory module by its slot (`locator` and `bank`); a disk by its model; a network
/// interface by its entity key (`net/{guid}`); a display by its monitor (PNP manufacturer and product code). `None`
/// without those fields, and for any other family.
pub(crate) fn identity<'v>(
    family: &str,
    field: impl Fn(&str) -> Option<&'v str>,
) -> Option<String> {
    let owned = |f: &str| field(f).map(str::to_owned);
    match family {
        "gpu" => owned("device").or_else(|| owned("name")),
        "memory" => match (field("locator"), field("bank")) {
            (Some(l), Some(b)) => Some(format!("{l} / {b}")),
            (l, _) => l.map(str::to_owned),
        },
        "disk" => owned("model"),
        "net" => owned("entity"),
        "display" => owned("monitor"),
        _ => None,
    }
}

/// Pairs the devices of two times ([`Family::devices`] lists, each in index order), in three passes, each device
/// taking the first device of the other side not taken yet that the pass accepts:
///
/// 1. equal identities, in index order (two cards of one model), and devices without an identity on both sides by
///    equal index, a guess ([`index_pair_differs`] says when their fields tell two devices);
/// 2. the identity fields read on both sides ([`same_identity_read`]): a GPU by its name when one side has no device
///    id, a module by its locator when one side has no bank (N4-ANL-01, BC-04);
/// 3. when as many devices are left on each side, equal index, when a field that names the hardware is read on both
///    sides with one value ([`named_alike`]: the same modules whose slot labels a BIOS update rewrote) or one side
///    has no field that names or places the device ([`unnamed`]), and unless a field read on both sides differs
///    ([`differ_in_hardware`]). Without a part number on both sides, two modules of one index in other slots are not
///    paired: they may be two kits (N4-DSR-D-01, BC-04).
///
/// The pairs follow `before`'s order; the devices new in `after` come last, in its order. Either list holds devices
/// or references to them ([`Family::newest_first`] gives references).
pub(crate) fn pairs<'d, B: Borrow<Device>, A: Borrow<Device>>(
    before: &'d [B],
    after: &'d [A],
) -> Vec<Pair<'d>> {
    let before: Vec<&'d Device> = before.iter().map(Borrow::borrow).collect();
    let after: Vec<&'d Device> = after.iter().map(Borrow::borrow).collect();
    let mut partner: Vec<Option<&'d Device>> = vec![None; before.len()];
    let mut taken = vec![false; after.len()];
    let same_identity = |b: &Device, a: &Device| match (&b.id, &a.id) {
        (Some(x), Some(y)) => x == y,
        (None, None) => a.index == b.index,
        _ => false,
    };
    pass(&before, &after, &mut partner, &mut taken, same_identity);
    pass(
        &before,
        &after,
        &mut partner,
        &mut taken,
        same_identity_read,
    );
    let left = partner.iter().filter(|p| p.is_none()).count();
    if left > 0 && left == taken.iter().filter(|t| !**t).count() {
        pass(&before, &after, &mut partner, &mut taken, |b, a| {
            a.index == b.index
                && (named_alike(b, a) || unnamed(b) || unnamed(a))
                && !differ_in_hardware(b, a)
        });
    }
    let mut out: Vec<Pair<'d>> = before
        .iter()
        .zip(&partner)
        .map(|(b, a)| Pair {
            before: Some(*b),
            after: *a,
        })
        .collect();
    out.extend(
        after
            .iter()
            .zip(&taken)
            .filter(|(_, t)| !**t)
            .map(|(a, _)| Pair {
                before: None,
                after: Some(*a),
            }),
    );
    out
}

/// One pass of [`pairs`]: each device of `before` without a partner takes the first device of `after` not taken yet
/// that `same` accepts.
fn pass<'d>(
    before: &[&'d Device],
    after: &[&'d Device],
    partner: &mut [Option<&'d Device>],
    taken: &mut [bool],
    same: impl Fn(&Device, &Device) -> bool,
) {
    for (b, p) in before.iter().zip(partner.iter_mut()) {
        if p.is_some() {
            continue;
        }
        for (a, t) in after.iter().zip(taken.iter_mut()) {
            if !*t && same(b, a) {
                *t = true;
                *p = Some(*a);
                break;
            }
        }
    }
}

/// Pass 2 of [`pairs`]: every identity field read on both sides has the same value, and one of them names a device
/// alone ([`ANCHOR_FIELDS`]); an identity field that one side lacks is not compared.
fn same_identity_read(b: &Device, a: &Device) -> bool {
    let mut anchored = false;
    for (f, v) in &b.fields {
        if !IDENTITY_FIELDS.contains(f) {
            continue;
        }
        match a.field(f) {
            Some(w) if w != v => return false,
            Some(_) => anchored |= ANCHOR_FIELDS.contains(f),
            None => {}
        }
    }
    anchored
}

/// Pass 3 of [`pairs`]: a field read on both sides with different values, other than a module's slot labels
/// ([`SLOT_LABELS`]): another PCI id, another adapter name, another part number, another disk model, interface or
/// monitor is another device, whatever its index, and so is a module of another manufacturer, size or type
/// ([`KIT_FIELDS`]).
fn differ_in_hardware(b: &Device, a: &Device) -> bool {
    b.fields
        .iter()
        .any(|(f, v)| !SLOT_LABELS.contains(f) && a.field(f).is_some_and(|w| w != v))
}

/// Pass 3 of [`pairs`]: a field that names the hardware ([`HARDWARE_FIELDS`]) is read on both sides with one value.
/// A part number that reads a placeholder is not read ([`PLACEHOLDERS`], N4-AFX-02); two kits that share another text
/// that names no model pass it, and another manufacturer, size or type still keeps them apart ([`differ_in_hardware`]).
fn named_alike(b: &Device, a: &Device) -> bool {
    b.fields
        .iter()
        .any(|(f, v)| HARDWARE_FIELDS.contains(f) && a.field(f) == Some(v.as_str()))
}

/// Pass 3 of [`pairs`]: the device has no field that names or places it (no identity field, no field of
/// [`HARDWARE_FIELDS`]), so only its index can pair it, a guess (N4-AFX-08). The collector stores a module's slot
/// labels and part number with its first keys (M2b.20) and a GPU's PCI id with its first keys (M2b.11), so this is
/// not a snapshot of an older collector: such a module is one whose locator, bank and part number strings are empty
/// (the collector writes no key for an empty string) or whose part number is a placeholder ([`PLACEHOLDERS`]), and
/// such a GPU one whose PCI id and name reads failed.
fn unnamed(d: &Device) -> bool {
    d.fields.iter().all(|(f, _)| KIT_FIELDS.contains(f))
}

/// Whether two paired devices are two devices that only their index paired: neither has an identity (pass 1 of
/// [`pairs`] pairs such devices by equal index, a guess) and a field read on both sides differs
/// ([`differ_in_hardware`]), such as another part number, manufacturer, size or type (N4-AFX-05, BC-04). The
/// post-BIOS check compares one module with itself, so it does not compare such a pair; the stability watch keeps
/// it, since a module replaced at its index is a memory change. A pair with an identity is never one: a module
/// replaced in the same slot pairs by its slot.
pub(crate) fn index_pair_differs(b: &Device, a: &Device) -> bool {
    b.id.is_none() && a.id.is_none() && differ_in_hardware(b, a)
}

/// The index segment and field of `key` when it is `<family>.<digits>.<field>`.
fn split<'k>(family: &str, key: &'k str) -> Option<(&'k str, &'k str)> {
    let rest = key.strip_prefix(family)?.strip_prefix('.')?;
    let (index, field) = rest.split_once('.')?;
    (!index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) && !field.is_empty())
        .then_some((index, field))
}

/// Numeric order of index segments (digits only): shorter first, then by text.
fn index_order(index: &str) -> (usize, &str) {
    (index.len(), index)
}

/// One key of a family: its change events, by time, then old value, then new value (N4-ANL-05: a value is found by a
/// binary search among its own key's events, not by a scan of every event of the family), and its value in the
/// current snapshot.
#[derive(Default)]
struct Track<'a> {
    events: Vec<&'a ChangeEvent>,
    now: Option<&'a str>,
}

impl<'a> Track<'a> {
    /// The events at `t`, by old value, then new value.
    fn at(&self, t: Timestamp) -> &[&'a ChangeEvent] {
        let (start, end) = (
            self.events.partition_point(|c| c.at < t),
            self.events.partition_point(|c| c.at <= t),
        );
        self.events.get(start..end).unwrap_or_default()
    }

    /// The value at `when` ([`Family::value`]).
    fn value(&self, when: When) -> Option<&'a str> {
        // The old value of the earliest event from position `i` on (by time, then old value); none: the value now.
        let old_from = |i: usize| {
            self.events
                .get(i)
                .copied()
                .map_or(self.now, |c| c.old.as_deref())
        };
        match when {
            When::Now => self.now,
            When::Before(t) => old_from(self.events.partition_point(|c| c.at < t)),
            When::After(t) => match self.at(t).iter().copied().min_by(|a, b| a.new.cmp(&b.new)) {
                Some(c) => c.new.as_deref(),
                None => old_from(self.events.partition_point(|c| c.at <= t)),
            },
        }
    }
}

/// One index of a family, with its keys by field.
struct Slot<'a> {
    index: &'a str,
    tracks: BTreeMap<&'a str, Track<'a>>,
}

/// The history of one family: the current snapshot and the family's change events, with the values of its keys at
/// any time.
pub(crate) struct Family<'a> {
    family: &'static str,
    /// The family's change events, in the order given.
    changes: Vec<&'a ChangeEvent>,
    /// Every index with a key of the family in the snapshot or in a change event, in numeric index order.
    slots: Vec<Slot<'a>>,
    /// Each change time of the family with each slot that has a change then, newest first, once.
    touched: Vec<(Timestamp, usize)>,
}

impl<'a> Family<'a> {
    pub(crate) fn new(
        family: &'static str,
        current: Option<&'a Snapshot>,
        changes: &'a [ChangeEvent],
    ) -> Family<'a> {
        let changes: Vec<&'a ChangeEvent> = changes
            .iter()
            .filter(|c| split(family, &c.key).is_some())
            .collect();
        let mut keys: BTreeMap<(usize, &'a str), BTreeMap<&'a str, Track<'a>>> = BTreeMap::new();
        for item in current.map_or(&[][..], Snapshot::items) {
            if let Some((index, field)) = split(family, &item.key) {
                keys.entry(index_order(index))
                    .or_default()
                    .entry(field)
                    .or_default()
                    .now = Some(item.value.as_str());
            }
        }
        for &c in &changes {
            if let Some((index, field)) = split(family, &c.key) {
                keys.entry(index_order(index))
                    .or_default()
                    .entry(field)
                    .or_default()
                    .events
                    .push(c);
            }
        }
        let slots: Vec<Slot<'a>> = keys
            .into_iter()
            .map(|((_, index), mut tracks)| {
                for track in tracks.values_mut() {
                    track.events.sort_by(|a, b| {
                        a.at.cmp(&b.at)
                            .then_with(|| a.old.cmp(&b.old))
                            .then_with(|| a.new.cmp(&b.new))
                    });
                }
                Slot { index, tracks }
            })
            .collect();
        let mut touched: Vec<(Timestamp, usize)> = changes
            .iter()
            .filter_map(|c| {
                let (index, _) = split(family, &c.key)?;
                Some((c.at, slot_of(&slots, index)?))
            })
            .collect();
        touched.sort_unstable_by(|a, b| b.cmp(a));
        touched.dedup();
        Family {
            family,
            changes,
            slots,
            touched,
        }
    }

    /// The key of `field` of the device at `index`.
    pub(crate) fn key(&self, index: &str, field: &str) -> String {
        format!("{}.{index}.{field}", self.family)
    }

    /// The field of `key` when it is a key of this family (`<family>.<digits>.<field>`).
    pub(crate) fn field_of<'k>(&self, key: &'k str) -> Option<&'k str> {
        split(self.family, key).map(|(_, field)| field)
    }

    /// The track of the key `<family>.<index>.<field>`, when the family has that key.
    fn track(&self, index: &str, field: &str) -> Option<&Track<'a>> {
        slot_of(&self.slots, index)
            .and_then(|i| self.slots.get(i))
            .and_then(|s| s.tracks.get(field))
    }

    /// The change events of `key` at `t`, by old value, then new value.
    pub(crate) fn changes_at(&self, key: &str, t: Timestamp) -> &[&'a ChangeEvent] {
        split(self.family, key)
            .and_then(|(index, field)| self.track(index, field))
            .map_or(&[], |track| track.at(t))
    }

    /// The value of `field` of the device at `index` at `when`: just before an instant, the `old` value of the
    /// earliest change at or after it; just after, the `new` value of a change at it, else the value just before
    /// the next change; otherwise the current value. Ties between changes of one key at one time (not written by
    /// the collector) are broken by value, so the result never depends on the input order. `None` for a key that is
    /// not of the family (an index that is not a number).
    pub(crate) fn value(&self, index: &str, field: &str, when: When) -> Option<&'a str> {
        self.track(index, field).and_then(|t| t.value(when))
    }

    /// The device of `slot` at `when`, when one of its keys has a value then.
    fn device(&self, slot: &Slot<'a>, when: When) -> Option<Device> {
        slot.tracks
            .values()
            .any(|t| t.value(when).is_some())
            .then(|| {
                Device::of(self.family, slot.index, |f| {
                    slot.tracks.get(f).and_then(|t| t.value(when))
                })
            })
    }

    /// The devices listed at `when`: every index with a key of the family in the snapshot or in a change event,
    /// listed when one of its keys has a value then, in numeric index order.
    pub(crate) fn devices(&self, when: When) -> Vec<Device> {
        self.slots
            .iter()
            .filter_map(|s| self.device(s, when))
            .collect()
    }

    /// The devices listed just before and just after each of `times` ([`When::Before`], [`When::After`], each list as
    /// [`Family::devices`] gives it), given to `visit` newest time first, until `visit` breaks; returns what it broke
    /// with. Each time's lists are built once, from those of the time visited before it: a device is built again only
    /// when one of its keys has a change at that time or in between (N4-DSR-D-02), so that visiting `n` times of a
    /// history of `e` change events of `d` devices builds at most `d + 2 e` devices and `2 n` lists of at most `d`
    /// references (the lists before and after each time), where building each time's lists anew built `2 d` devices
    /// per time. Holds one device per index and the times asked.
    pub(crate) fn newest_first<R>(
        &self,
        times: &[Timestamp],
        mut visit: impl FnMut(Timestamp, &[&Device], &[&Device]) -> ControlFlow<R>,
    ) -> Option<R> {
        let mut times = times.to_vec();
        times.sort_unstable_by(|a, b| b.cmp(a));
        times.dedup();
        // The device of each slot just before the time visited last (first: now), the slots with a change since then
        // to build again, and the change times not reached yet.
        let mut state: Vec<Option<Device>> = self
            .slots
            .iter()
            .map(|s| self.device(s, When::Now))
            .collect();
        let mut stale = vec![false; self.slots.len()];
        let mut rebuild: Vec<usize> = Vec::new();
        let mut touched = self.touched.iter().peekable();
        for t in times {
            // A key without a change from `t` up to the time visited last has one value just before and just after
            // `t`, its value just before that time (or now): only a slot with a change at `t` or after it, before that
            // time, can differ from `state`.
            let mut at_t: Vec<usize> = Vec::new();
            while let Some(&&(at, slot)) = touched.peek() {
                if at < t {
                    break;
                }
                touched.next();
                if at == t {
                    at_t.push(slot);
                }
                if let Some(s) = stale.get_mut(slot)
                    && !*s
                {
                    *s = true;
                    rebuild.push(slot);
                }
            }
            for slot in rebuild.drain(..) {
                if let (Some(s), Some(d), Some(flag)) = (
                    self.slots.get(slot),
                    state.get_mut(slot),
                    stale.get_mut(slot),
                ) {
                    *d = self.device(s, When::After(t));
                    *flag = false;
                }
            }
            at_t.sort_unstable();
            let just_before: Vec<Option<Device>> = at_t
                .iter()
                .map(|&slot| {
                    self.slots
                        .get(slot)
                        .and_then(|s| self.device(s, When::Before(t)))
                })
                .collect();
            let after: Vec<&Device> = state.iter().flatten().collect();
            let before: Vec<&Device> = state
                .iter()
                .enumerate()
                .filter_map(|(slot, d)| match at_t.binary_search(&slot) {
                    Ok(i) => just_before.get(i).and_then(Option::as_ref),
                    Err(_) => d.as_ref(),
                })
                .collect();
            if let ControlFlow::Break(r) = visit(t, &before, &after) {
                return Some(r);
            }
            // `state` becomes the devices just before `t`.
            for (slot, d) in at_t.into_iter().zip(just_before) {
                if let Some(s) = state.get_mut(slot) {
                    *s = d;
                }
            }
        }
        None
    }

    /// The changes of `field` that each device listed now made while it sat at the changed key's index, by its index
    /// now: the device at that index just before and just after the change is the same ([`pairs`]), and it is that
    /// device now. A change made when the devices moved (an index that another device took over) is left out. Each
    /// time of a change of `field` is paired once for every device ([`Family::newest_first`], N4-DSR-D-02); each
    /// device's changes keep the order given. Holds a few words per change of `field`.
    pub(crate) fn changes_by_device(&self, field: &str) -> BTreeMap<String, Vec<&'a ChangeEvent>> {
        let now = self.devices(When::Now);
        // The changes of `field`, newest first: time, position in the history, index.
        let mut of_field: Vec<(Timestamp, usize, &'a str)> = self
            .changes
            .iter()
            .enumerate()
            .filter_map(|(position, c)| {
                let (index, f) = split(self.family, &c.key)?;
                (f == field).then_some((c.at, position, index))
            })
            .collect();
        of_field.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let times: Vec<Timestamp> = of_field.iter().map(|(t, ..)| *t).collect();
        let mut next = of_field.iter().peekable();
        // Each change kept, by its position, with the device's index now.
        let mut kept: Vec<(usize, String)> = Vec::new();
        self.newest_first(&times, |t, before, after| {
            let stayed: BTreeSet<&str> = pairs(before, after)
                .iter()
                .filter_map(|p| match (p.before, p.after) {
                    (Some(b), Some(a)) if b.index == a.index => Some(a.index.as_str()),
                    _ => None,
                })
                .collect();
            let to_now: BTreeMap<&str, &str> = pairs(after, &now)
                .iter()
                .filter_map(|p| Some((p.before?.index.as_str(), p.after?.index.as_str())))
                .collect();
            while let Some(&&(at, position, index)) = next.peek() {
                if at != t {
                    break;
                }
                next.next();
                if stayed.contains(index)
                    && let Some(n) = to_now.get(index)
                {
                    kept.push((position, (*n).to_owned()));
                }
            }
            ControlFlow::<()>::Continue(())
        });
        kept.sort_unstable_by_key(|(position, _)| *position);
        let mut out: BTreeMap<String, Vec<&'a ChangeEvent>> = BTreeMap::new();
        for (position, index) in kept {
            if let Some(&c) = self.changes.get(position) {
                out.entry(index).or_default().push(c);
            }
        }
        out
    }
}

/// The position of `index` among `slots` (in numeric index order).
fn slot_of(slots: &[Slot<'_>], index: &str) -> Option<usize> {
    slots
        .binary_search_by(|s| index_order(s.index).cmp(&index_order(index)))
        .ok()
}

/// "A", "A and B", "A, B and C".
pub(crate) fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

// The stability watch's differential test draws its histories from the family's (item 100).
#[cfg(test)]
#[path = "devices_tests.rs"]
pub(super) mod tests;
