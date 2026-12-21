// Fixture times are small constants, far from overflow; the random histories index their fixed pools.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use super::*;
use perfy_model::inventory::Item as InvItem;

/// 2026-10-04T12:00:00Z.
const NOW: i64 = 1_791_115_200;
const DAY: i64 = 86_400;

fn snap(pairs: &[(&str, &str)]) -> Snapshot {
    let items = pairs
        .iter()
        .map(|(k, v)| InvItem::new(k, v).expect("valid item"))
        .collect();
    Snapshot::new(Timestamp::from_secs(NOW), items).expect("snapshot")
}

fn at(days_ago: i64) -> Timestamp {
    Timestamp::from_secs(NOW - days_ago * DAY)
}

fn change(days_ago: i64, key: &str, old: Option<&str>, new: Option<&str>) -> ChangeEvent {
    ChangeEvent {
        at: at(days_ago),
        key: key.to_owned(),
        old: old.map(str::to_owned),
        new: new.map(str::to_owned),
    }
}

/// A GPU at `index` with the PCI device id `id` (no identity without one).
fn dev(index: &str, id: Option<&str>) -> Device {
    Device::of("gpu", index, |f| if f == "device" { id } else { None })
}

/// A device of `family` at `index` with `fields`.
fn device(family: &str, index: &str, fields: &[(&str, &str)]) -> Device {
    Device::of(family, index, |f| {
        fields.iter().find(|(k, _)| *k == f).map(|(_, v)| *v)
    })
}

/// The index and the identity of each device.
fn ids(devices: &[Device]) -> Vec<(String, Option<String>)> {
    devices
        .iter()
        .map(|d| (d.index.clone(), d.id.clone()))
        .collect()
}

/// The indices of each pair, `-` for a missing side.
fn indices(pairs: &[Pair<'_>]) -> Vec<(String, String)> {
    let side = |d: Option<&Device>| d.map_or_else(|| "-".to_owned(), |d| d.index.clone());
    pairs
        .iter()
        .map(|p| (side(p.before), side(p.after)))
        .collect()
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_owned(), b.to_owned())
}

/// The inventory history of 2026-10-16 (LE-03): the integrated GPU (1002:13C0) at `gpu.0` was turned off, so the
/// discrete GPU (1002:7550) moved from `gpu.1` to `gpu.0`.
fn igpu_off() -> (Snapshot, Vec<ChangeEvent>) {
    let now = snap(&[
        ("gpu.count", "1"),
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
        ("gpu.0.resizable_bar", "on"),
    ]);
    let changes = vec![
        change(2, "gpu.0.device", Some("1002:13C0"), Some("1002:7550")),
        change(2, "gpu.0.kind", Some("integrated"), Some("discrete")),
        change(
            2,
            "gpu.0.name",
            Some("AMD Radeon(TM) Graphics"),
            Some("AMD Radeon RX 9070"),
        ),
        change(2, "gpu.0.resizable_bar", Some("off"), Some("on")),
        change(2, "gpu.1.device", Some("1002:7550"), None),
        change(2, "gpu.1.kind", Some("discrete"), None),
        change(2, "gpu.1.name", Some("AMD Radeon RX 9070"), None),
        change(2, "gpu.1.resizable_bar", Some("on"), None),
        change(2, "gpu.count", Some("2"), Some("1")),
    ];
    (now, changes)
}

#[test]
fn identities_are_the_serial_free_fields_of_each_family() {
    let fields = |pairs: &'static [(&'static str, &'static str)]| {
        move |f: &str| pairs.iter().find(|(k, _)| *k == f).map(|(_, v)| *v)
    };
    let gpu = fields(&[("device", "1002:7550"), ("name", "AMD Radeon RX 9070")]);
    assert_eq!(identity("gpu", gpu).as_deref(), Some("1002:7550"));
    let named = fields(&[("name", "AMD Radeon RX 9070")]);
    assert_eq!(
        identity("gpu", named).as_deref(),
        Some("AMD Radeon RX 9070")
    );
    let slot = fields(&[("locator", "DIMMA2"), ("bank", "P0 CHANNEL A")]);
    assert_eq!(
        identity("memory", slot).as_deref(),
        Some("DIMMA2 / P0 CHANNEL A")
    );
    assert_eq!(
        identity("memory", fields(&[("locator", "DIMMA2")])).as_deref(),
        Some("DIMMA2")
    );
    // A bank names a channel, not a slot: alone it is no identity.
    assert_eq!(
        identity("memory", fields(&[("bank", "P0 CHANNEL A")])),
        None
    );
    assert_eq!(
        identity("disk", fields(&[("model", "WDC WD80EAZZ-00BKLB0")])).as_deref(),
        Some("WDC WD80EAZZ-00BKLB0")
    );
    assert_eq!(
        identity("net", fields(&[("entity", "net/{guid}")])).as_deref(),
        Some("net/{guid}")
    );
    assert_eq!(
        identity("display", fields(&[("monitor", "ABC 1234")])).as_deref(),
        Some("ABC 1234")
    );
    assert_eq!(identity("cpu", fields(&[("device", "x")])), None);
}

#[test]
fn equal_identities_pair_in_index_order_and_the_rest_is_gone_or_new() {
    let before = [
        dev("0", Some("1002:13C0")),
        dev("1", Some("1002:7550")),
        dev("2", Some("1002:7550")),
    ];
    let after = [dev("0", Some("1002:7550")), dev("1", Some("1002:7550"))];
    assert_eq!(
        indices(&pairs(&before, &after)),
        [pair("0", "-"), pair("1", "0"), pair("2", "1")]
    );
    let new = [dev("0", Some("1002:7550")), dev("1", Some("10DE:2684"))];
    assert_eq!(
        indices(&pairs(&before[1..2], &new)),
        [pair("1", "0"), pair("-", "1")]
    );
}

/// GPUs whose PCI id and name reads failed (N4-AFX-08): devices without an identity on both sides pair by equal
/// index (the behaviour before #85); with a device that has one only when as many devices are left on each side
/// (pass 3, N4-ANL-01).
#[test]
fn devices_without_an_identity_pair_by_equal_index() {
    let before = [dev("0", None), dev("1", None)];
    let after = [dev("1", None), dev("0", Some("1002:7550"))];
    assert_eq!(
        indices(&pairs(&before, &after)),
        [pair("0", "0"), pair("1", "1")]
    );
    let more = [
        dev("1", None),
        dev("0", Some("1002:7550")),
        dev("2", Some("10DE:2684")),
    ];
    assert_eq!(
        indices(&pairs(&before, &more)),
        [
            pair("0", "-"),
            pair("1", "1"),
            pair("-", "0"),
            pair("-", "2")
        ]
    );
}

/// N4-ANL-01 pass 2: an identity field that one side lacks is not compared: a module by its locator when one side
/// has no bank (here in the other order, so not by index), a GPU by its name when one side has no device id. A bank
/// alone names a channel and pairs nothing, nor does a name shared by two different device ids.
#[test]
fn identity_fields_read_on_one_side_only_are_not_compared() {
    let before = [
        device("memory", "0", &[("locator", "DIMMA2")]),
        device("memory", "1", &[("locator", "DIMMB2")]),
    ];
    let after = [
        device(
            "memory",
            "0",
            &[("locator", "DIMMB2"), ("bank", "P0 CHANNEL B")],
        ),
        device(
            "memory",
            "1",
            &[("locator", "DIMMA2"), ("bank", "P0 CHANNEL A")],
        ),
    ];
    assert_eq!(
        indices(&pairs(&before, &after)),
        [pair("0", "1"), pair("1", "0")]
    );
    let gpu = |i: &str, fields: &[(&str, &str)]| device("gpu", i, fields);
    let named = [gpu(
        "0",
        &[("device", "1002:7550"), ("name", "AMD Radeon RX 9070")],
    )];
    let unread = [gpu("0", &[("name", "AMD Radeon RX 9070")])];
    assert_eq!(indices(&pairs(&named, &unread)), [pair("0", "0")]);
    let bank_only = [device("memory", "0", &[("bank", "P0 CHANNEL A")])];
    let two_on_the_channel = [
        device(
            "memory",
            "0",
            &[("locator", "DIMMA1"), ("bank", "P0 CHANNEL A")],
        ),
        device(
            "memory",
            "1",
            &[("locator", "DIMMA2"), ("bank", "P0 CHANNEL A")],
        ),
    ];
    assert_eq!(
        indices(&pairs(&bank_only, &two_on_the_channel)),
        [pair("0", "-"), pair("-", "0"), pair("-", "1")]
    );
    let igpu = [gpu("0", &[("device", "1002:13C0"), ("name", "AMD Radeon")])];
    let dgpu = [gpu("0", &[("device", "1002:7550"), ("name", "AMD Radeon")])];
    assert_eq!(
        indices(&pairs(&igpu, &dgpu)),
        [pair("0", "-"), pair("-", "0")]
    );
}

/// N4-ANL-01 pass 3: with as many devices left on each side, equal index pairs the same modules whose slot labels
/// a BIOS update rewrote, never two modules with different part numbers, and nothing when the counts differ.
#[test]
fn devices_left_pair_by_equal_index_unless_the_hardware_differs() {
    let module = |i: &str, locator: &str, part: &str| {
        device(
            "memory",
            i,
            &[
                ("locator", locator),
                ("bank", "BANK"),
                ("part_number", part),
            ],
        )
    };
    let before = [module("0", "DIMM 1", "X"), module("1", "DIMM 2", "X")];
    let relabelled = [module("0", "DIMMA2", "X"), module("1", "DIMMB2", "X")];
    assert_eq!(
        indices(&pairs(&before, &relabelled)),
        [pair("0", "0"), pair("1", "1")]
    );
    let other_kit = [module("0", "DIMMA2", "Y"), module("1", "DIMMB2", "X")];
    assert_eq!(
        indices(&pairs(&before, &other_kit)),
        [pair("0", "-"), pair("1", "1"), pair("-", "0")]
    );
    let added = [
        module("0", "DIMMA2", "X"),
        module("1", "DIMMB2", "X"),
        module("2", "DIMMB3", "X"),
    ];
    assert_eq!(
        indices(&pairs(&before, &added)),
        [
            pair("0", "-"),
            pair("1", "-"),
            pair("-", "0"),
            pair("-", "1"),
            pair("-", "2")
        ]
    );
}

/// N4-DSR-D-01 pass 3: equal index pairs two modules only on a part number read on both sides with one value, or
/// with a side that has no field naming or placing it (a module whose SMBIOS strings are empty, N4-AFX-08); a
/// manufacturer, size or type read on both sides with another value keeps two modules apart, as another part number
/// does.
#[test]
fn modules_left_pair_by_index_only_on_one_part_number_and_no_other_difference() {
    let module = |i: &str, locator: &str, extra: &[(&str, &str)]| {
        let mut fields = vec![("locator", locator), ("bank", "BANK")];
        fields.extend_from_slice(extra);
        device("memory", i, &fields)
    };
    let apart = [pair("0", "-"), pair("-", "0")];
    let without_part = [module("0", "DIMMA2", &[])];
    let other_slot = [module("0", "DIMMA1", &[])];
    assert_eq!(
        indices(&pairs(&without_part, &other_slot)),
        apart,
        "no part number on either side"
    );
    // One part number text on both sides, not one of `PLACEHOLDERS` (a placeholder names nothing and is not read).
    let part = ("part_number", "PartNum0");
    for (field, old, new) in [
        ("manufacturer", "Kingston", "Corsair"),
        ("size", "32 GiB", "16 GiB"),
        ("type", "DDR5", "DDR4"),
    ] {
        let then = [module("0", "DIMMA2", &[part, (field, old)])];
        let other = [module("0", "DIMMA1", &[part, (field, new)])];
        assert_eq!(indices(&pairs(&then, &other)), apart, "{field}");
        let same = [module("0", "DIMMA1", &[part, (field, old)])];
        assert_eq!(indices(&pairs(&then, &same)), [pair("0", "0")], "{field}");
    }
    let unnamed = [device("memory", "0", &[])];
    assert_eq!(
        indices(&pairs(&unnamed, &other_slot)),
        [pair("0", "0")],
        "a module whose SMBIOS strings are empty"
    );
}

/// N4-AFX-05: two modules without an identity pair by their index alone (pass 1, which the stability watch uses as
/// it is); another part number, manufacturer, size or type read on both sides makes them two modules for a check that
/// compares one device with itself. A field read on one side only, a pair with an identity (a module replaced in the
/// same slot pairs by its slot) and GPUs without a field to compare never do.
#[test]
fn a_pair_by_index_alone_differs_only_on_a_field_read_on_both_sides() {
    let module = |fields: &[(&str, &str)]| device("memory", "0", fields);
    let old = module(&[
        ("part_number", "F5-6000J3040G32GX2-FX5"),
        ("size", "32 GiB"),
    ]);
    let other = module(&[("part_number", "KF560C36-16"), ("size", "16 GiB")]);
    let resized = module(&[
        ("part_number", "F5-6000J3040G32GX2-FX5"),
        ("size", "16 GiB"),
    ]);
    let unread = module(&[("size", "32 GiB")]);
    assert_eq!(
        indices(&pairs(
            std::slice::from_ref(&old),
            std::slice::from_ref(&other)
        )),
        [pair("0", "0")],
        "pass 1 pairs them by their index"
    );
    assert!(index_pair_differs(&old, &other), "another part number");
    assert!(index_pair_differs(&old, &resized), "another size");
    assert!(!index_pair_differs(&old, &old), "the same module");
    assert!(
        !index_pair_differs(&old, &unread),
        "a field read on one side only"
    );
    let slotted = |part: &str| {
        device(
            "memory",
            "0",
            &[("locator", "DIMMA2"), ("part_number", part)],
        )
    };
    assert!(
        !index_pair_differs(&slotted("F5-6000J3040G32GX2-FX5"), &slotted("KF560C36-16")),
        "paired by its slot"
    );
    assert!(
        !index_pair_differs(&dev("0", None), &dev("0", None)),
        "GPUs without fields"
    );
}

/// N4-AFX-01, N4-AFX-02 (BC-08): a module's part number or manufacturer that reads a placeholder ("Unknown",
/// "Undefined", "NOT AVAILABLE", in any case and padding) is not read, so it names no hardware and keeps no two
/// modules apart; a real value, another field and another family keep their text.
#[test]
fn placeholder_part_numbers_and_makers_are_not_read() {
    let placeholders = device(
        "memory",
        "0",
        &[
            ("locator", "Unknown"),
            ("part_number", " not available "),
            ("manufacturer", "UNKNOWN"),
            ("size", "32 GiB"),
        ],
    );
    assert_eq!(
        placeholders.fields,
        [
            ("locator", "Unknown".to_owned()),
            ("size", "32 GiB".to_owned())
        ]
    );
    let named = device(
        "memory",
        "0",
        &[
            ("part_number", "F5-6000J3040G32GX2-FX5"),
            ("manufacturer", "G.Skill"),
        ],
    );
    assert_eq!(
        named.fields,
        [
            ("part_number", "F5-6000J3040G32GX2-FX5".to_owned()),
            ("manufacturer", "G.Skill".to_owned())
        ]
    );
    let gpu = device("gpu", "0", &[("name", "Undefined")]);
    assert_eq!(gpu.fields, [("name", "Undefined".to_owned())]);
}

#[test]
fn the_devices_of_a_time_come_from_the_snapshot_and_the_changes() {
    let (now, changes) = igpu_off();
    let gpus = Family::new("gpu", Some(&now), &changes);
    assert_eq!(
        ids(&gpus.devices(When::Before(at(5)))),
        ids(&[dev("0", Some("1002:13C0")), dev("1", Some("1002:7550"))])
    );
    assert_eq!(
        ids(&gpus.devices(When::After(at(2)))),
        ids(&[dev("0", Some("1002:7550"))])
    );
    assert_eq!(
        ids(&gpus.devices(When::Now)),
        ids(&[dev("0", Some("1002:7550"))])
    );
    assert_eq!(
        gpus.devices(When::Before(at(5)))
            .first()
            .map(|d| d.fields.clone()),
        Some(vec![
            ("device", "1002:13C0".to_owned()),
            ("name", "AMD Radeon(TM) Graphics".to_owned())
        ])
    );
    assert_eq!(
        gpus.value("1", "resizable_bar", When::Before(at(2))),
        Some("on")
    );
    assert_eq!(gpus.value("1", "resizable_bar", When::After(at(2))), None);
}

/// The changes of `field` that the device now at `index` made at its own index ([`Family::changes_by_device`]).
fn changes_of<'a>(family: &Family<'a>, index: &str, field: &str) -> Vec<&'a ChangeEvent> {
    family
        .changes_by_device(field)
        .remove(index)
        .unwrap_or_default()
}

/// D3 evidence (#85): the swap at `gpu.0` (the integrated GPU's "off" replaced by the discrete GPU's "on") is not a
/// change of the discrete GPU; its own earlier change at `gpu.1` is.
#[test]
fn a_device_s_own_changes_follow_it_across_indices() {
    let (now, mut changes) = igpu_off();
    let gpus = Family::new("gpu", Some(&now), &changes);
    assert!(changes_of(&gpus, "0", "resizable_bar").is_empty());
    changes.push(change(9, "gpu.1.resizable_bar", Some("off"), Some("on")));
    let gpus = Family::new("gpu", Some(&now), &changes);
    let own: Vec<(&str, Timestamp)> = changes_of(&gpus, "0", "resizable_bar")
        .iter()
        .map(|c| (c.key.as_str(), c.at))
        .collect();
    assert_eq!(own, [("gpu.1.resizable_bar", at(9))]);
    assert!(
        changes_of(&gpus, "1", "resizable_bar").is_empty(),
        "not listed now"
    );
}

/// AGENTS.md §15: garbage histories (both values absent, an index that is not a number, one identity at two indices
/// at once, events after now, repeated events) give a result, the same for any order of the events.
#[test]
fn garbage_histories_give_one_result_whatever_the_order() {
    let now = snap(&[
        ("gpu.0.device", "1002:7550"),
        ("gpu.1.device", "1002:7550"),
        ("gpu.x.device", "1002:13C0"),
    ]);
    let changes = vec![
        change(1, "gpu.0.resizable_bar", None, None),
        change(1, "gpu.x.resizable_bar", Some("on"), Some("off")),
        change(-3, "gpu.1.device", Some("10DE:2684"), Some("1002:7550")),
        change(2, "gpu.0.device", Some("a"), Some("b")),
        change(2, "gpu.0.device", Some("c"), Some("d")),
        change(2, "gpu..device", Some("e"), Some("f")),
        change(2, "gpu.01.", Some("e"), Some("f")),
    ];
    let mut reversed = changes.clone();
    reversed.reverse();
    for when in [
        When::Before(at(3)),
        When::Before(at(2)),
        When::After(at(2)),
        When::After(at(-3)),
        When::Now,
    ] {
        let a = Family::new("gpu", Some(&now), &changes);
        let b = Family::new("gpu", Some(&now), &reversed);
        assert_eq!(a.devices(when), b.devices(when), "{when:?}");
        assert!(a.devices(when).iter().all(|d| d.index != "x"));
        let (then, now) = (a.devices(when), a.devices(When::Now));
        let p = pairs(&then, &now);
        assert!(p.iter().all(|p| p.before.is_some() || p.after.is_some()));
        assert_eq!(
            changes_of(&a, "0", "device").len(),
            changes_of(&b, "0", "device").len()
        );
    }
    let none = Family::new("gpu", None, &[]);
    assert!(none.devices(When::Now).is_empty());
    assert!(none.changes_by_device("resizable_bar").is_empty());
    assert_eq!(
        none.newest_first(&[at(1)], |_, before, after| ControlFlow::Break((
            before.len(),
            after.len()
        ))),
        Some((0, 0))
    );
    assert_eq!(and_list(&[]), "");
    assert_eq!(
        and_list(&["a".to_owned(), "b".to_owned(), "c".to_owned()]),
        "a, b and c"
    );
}

/// Item 100: a key whose index is not a number (`gpu.x.device`), or that has no index or no field, is no key of the
/// family: it has no value at any time, also where the snapshot or a change event holds it. The family read the
/// snapshot's value of such a key before item 100; every caller asks for the index of a listed device.
#[test]
fn a_key_that_is_not_of_the_family_has_no_value() {
    let now = snap(&[("gpu.0.device", "1002:7550"), ("gpu.x.device", "1002:13C0")]);
    let changes = vec![
        change(1, "gpu.x.resizable_bar", Some("on"), Some("off")),
        change(1, "gpu..device", Some("a"), Some("b")),
        change(1, "gpu.0.", Some("a"), Some("b")),
    ];
    let gpus = Family::new("gpu", Some(&now), &changes);
    assert_eq!(
        [
            gpus.value("0", "device", When::Now),
            gpus.value("x", "device", When::Now),
            gpus.value("x", "resizable_bar", When::Before(at(1))),
            gpus.value("x", "resizable_bar", When::After(at(1))),
            gpus.value("", "device", When::Before(at(1))),
            gpus.value("0", "", When::After(at(1))),
        ],
        [Some("1002:7550"), None, None, None, None, None]
    );
}

// --- Item 100 (N4-DSR-D-02): the family against the reading it replaced, on random histories ---

/// The family as it was read before item 100 (N4-ANL-05's binary search among each key's events; the device lists
/// built anew at each time asked, and paired again at each change of a field for each device): the reference of the
/// differential tests below, kept as it was.
struct Reference<'a> {
    family: &'static str,
    current: Option<&'a Snapshot>,
    changes: Vec<&'a ChangeEvent>,
    by_key: BTreeMap<&'a str, Vec<&'a ChangeEvent>>,
    fields: BTreeMap<(usize, String), BTreeSet<String>>,
}

impl<'a> Reference<'a> {
    fn new(
        family: &'static str,
        current: Option<&'a Snapshot>,
        changes: &'a [ChangeEvent],
    ) -> Reference<'a> {
        let changes: Vec<&ChangeEvent> = changes
            .iter()
            .filter(|c| split(family, &c.key).is_some())
            .collect();
        let mut by_key: BTreeMap<&'a str, Vec<&'a ChangeEvent>> = BTreeMap::new();
        for c in &changes {
            by_key.entry(c.key.as_str()).or_default().push(*c);
        }
        for events in by_key.values_mut() {
            events.sort_by(|a, b| {
                a.at.cmp(&b.at)
                    .then_with(|| a.old.cmp(&b.old))
                    .then_with(|| a.new.cmp(&b.new))
            });
        }
        let mut fields: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
        let keys = current
            .map(|s| s.items().iter().map(|i| i.key.as_str()).collect::<Vec<_>>())
            .unwrap_or_default();
        for key in keys
            .into_iter()
            .chain(changes.iter().map(|c| c.key.as_str()))
        {
            if let Some((index, field)) = split(family, key) {
                let (len, text) = index_order(index);
                fields
                    .entry((len, text.to_owned()))
                    .or_default()
                    .insert(field.to_owned());
            }
        }
        Reference {
            family,
            current,
            changes,
            by_key,
            fields,
        }
    }

    fn key(&self, index: &str, field: &str) -> String {
        format!("{}.{index}.{field}", self.family)
    }

    fn events(&self, key: &str) -> &[&'a ChangeEvent] {
        self.by_key.get(key).map_or(&[], Vec::as_slice)
    }

    fn changes_at(&self, key: &str, t: Timestamp) -> &[&'a ChangeEvent] {
        let events = self.events(key);
        let (start, end) = (
            events.partition_point(|c| c.at < t),
            events.partition_point(|c| c.at <= t),
        );
        events.get(start..end).unwrap_or_default()
    }

    fn value(&self, index: &str, field: &str, when: When) -> Option<&'a str> {
        let key = self.key(index, field);
        let events = self.events(&key);
        let now = || self.current.and_then(|s| s.get(&key));
        let old_from = |i: usize| {
            events
                .get(i)
                .copied()
                .map_or_else(now, |c| c.old.as_deref())
        };
        match when {
            When::Now => now(),
            When::Before(t) => old_from(events.partition_point(|c| c.at < t)),
            When::After(t) => match self
                .changes_at(&key, t)
                .iter()
                .copied()
                .min_by(|a, b| a.new.cmp(&b.new))
            {
                Some(c) => c.new.as_deref(),
                None => old_from(events.partition_point(|c| c.at <= t)),
            },
        }
    }

    fn devices(&self, when: When) -> Vec<Device> {
        self.fields
            .iter()
            .filter(|((_, index), fields)| {
                fields.iter().any(|f| self.value(index, f, when).is_some())
            })
            .map(|((_, index), _)| Device::of(self.family, index, |f| self.value(index, f, when)))
            .collect()
    }

    fn changes_of(&self, index: &str, field: &str) -> Vec<&'a ChangeEvent> {
        let now = self.devices(When::Now);
        let Some(me) = now.iter().find(|d| d.index == index) else {
            return Vec::new();
        };
        self.changes
            .iter()
            .copied()
            .filter(|c| {
                let Some((j, f)) = split(self.family, &c.key) else {
                    return false;
                };
                if f != field {
                    return false;
                }
                let before = self.devices(When::Before(c.at));
                let after = self.devices(When::After(c.at));
                let stayed = pairs(&before, &after).iter().any(|p| {
                    p.before.is_some_and(|b| b.index == j) && p.after.is_some_and(|a| a.index == j)
                });
                stayed
                    && pairs(&after, &now).iter().any(|p| {
                        p.before.is_some_and(|a| a.index == j)
                            && p.after.is_some_and(|n| n.index == me.index)
                    })
            })
            .collect()
    }
}

/// The indices of the random histories: "00" is one no collector writes.
const RANDOM_INDICES: [&str; 5] = ["0", "1", "2", "10", "00"];

/// The fields of the random histories of each family, with the values they take: those that pair the devices and
/// those the checks read, two or three values each, so that devices of one model, a slot label read again, a part
/// number or a maker that reads a placeholder, and the values that start the stability watch come up.
pub(crate) fn random_fields(family: &str) -> &'static [(&'static str, &'static [&'static str])] {
    match family {
        "gpu" => &[
            ("device", &["1002:7550", "1002:13C0"]),
            ("name", &["AMD Radeon RX 9070", "AMD Radeon(TM) Graphics"]),
            ("kind", &["discrete", "integrated"]),
            ("resizable_bar", &["on", "off", "unknown"]),
        ],
        _ => &[
            ("locator", &["DIMMA2", "DIMMB2", "DIMMA1"]),
            ("bank", &["P0 CHANNEL A", "P0 CHANNEL B"]),
            (
                "part_number",
                &["KF560C36-16", "F5-6000J3040G32GX2-FX5", "Unknown"],
            ),
            ("manufacturer", &["Kingston", "Unknown"]),
            ("size", &["16 GiB", "32 GiB"]),
            ("type", &["DDR5", "DDR4"]),
            ("configured_speed", &["4800 MT/s", "6000 MT/s", "6400 MT/s"]),
            ("configured_voltage", &["1.10 V", "1.35 V"]),
        ],
    }
}

/// One of `pool`'s values, drawn by `rng`.
fn pick<'p>(rng: &mut perfy_testkit::Rng, pool: &[&'p str]) -> &'p str {
    pool[rng.below(pool.len() as u64) as usize]
}

/// Item 100: a random history of `family` (a snapshot at [`NOW`] and its change events) for the differential tests:
/// up to five indices, the fields of [`random_fields`], absent values, several changes of one key at one time,
/// repeated events, events after now, and keys of other shapes and of another family.
pub(crate) fn random_history(
    rng: &mut perfy_testkit::Rng,
    family: &str,
) -> (Snapshot, Vec<ChangeEvent>) {
    let fields = random_fields(family);
    let indices = &RANDOM_INDICES[..1 + rng.below(RANDOM_INDICES.len() as u64) as usize];
    let mut items: Vec<(String, String)> = Vec::new();
    for i in indices {
        for (field, pool) in fields {
            if rng.chance(0.6) {
                items.push((format!("{family}.{i}.{field}"), pick(rng, pool).to_owned()));
            }
        }
    }
    if rng.chance(0.1) {
        items.push((
            format!("{family}.x.{}", fields[0].0),
            pick(rng, fields[0].1).to_owned(),
        ));
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut changes: Vec<ChangeEvent> = Vec::new();
    for _ in 0..rng.below(30) {
        let (field, pool) = fields[rng.below(fields.len() as u64) as usize];
        let key = match rng.below(20) {
            0 => format!("{family}..{field}"),
            1 => format!("{family}.x.{field}"),
            2 => format!("{family}.0."),
            3 => format!("cpu.0.{field}"),
            _ => format!("{family}.{}.{field}", pick(rng, indices)),
        };
        let value =
            |rng: &mut perfy_testkit::Rng| (!rng.chance(0.3)).then(|| pick(rng, pool).to_owned());
        let (old, new) = (value(rng), value(rng));
        changes.push(ChangeEvent {
            at: at(rng.range_i64(-1, 6)),
            key,
            old,
            new,
        });
        if rng.chance(0.1)
            && let Some(last) = changes.last().cloned()
        {
            changes.push(last);
        }
    }
    (snap(&pairs), changes)
}

/// The change times of `changes` and times around and between them, in order.
fn times_of(changes: &[ChangeEvent]) -> Vec<Timestamp> {
    let mut times: Vec<Timestamp> = changes.iter().map(|c| c.at).collect();
    times.extend([at(-2), at(3), at(7)]);
    times.sort_unstable();
    times.dedup();
    times
}

/// Item 100 (N4-DSR-D-02): on random histories of both families, the family read with one track per key gives what
/// the reference gives: the devices listed at each time asked, the value of each field of each index and each key's
/// changes at each time, and the lists [`Family::newest_first`] visits (the newest time first, each time once, none
/// after `visit` breaks). An index that is not a number is no device: its keys are not compared.
#[test]
fn the_family_reads_what_the_reference_reads_on_random_histories() {
    perfy_testkit::check("devices-family-differential", 1_000, |rng, _| {
        let family = if rng.chance(0.5) { "gpu" } else { "memory" };
        let (now, changes) = random_history(rng, family);
        let new = Family::new(family, Some(&now), &changes);
        let old = Reference::new(family, Some(&now), &changes);
        let times = times_of(&changes);
        let whens: Vec<When> = times
            .iter()
            .flat_map(|t| [When::Before(*t), When::After(*t)])
            .chain([When::Now])
            .collect();
        for when in &whens {
            let (got, want) = (new.devices(*when), old.devices(*when));
            if got != want {
                return Err(format!("{family} at {when:?}: {got:?}, expected {want:?}"));
            }
        }
        for index in RANDOM_INDICES {
            for (field, _) in random_fields(family) {
                for when in &whens {
                    let (got, want) = (
                        new.value(index, field, *when),
                        old.value(index, field, *when),
                    );
                    if got != want {
                        return Err(format!(
                            "{family}.{index}.{field} at {when:?}: {got:?}, expected {want:?}"
                        ));
                    }
                }
                let key = old.key(index, field);
                for t in &times {
                    let (got, want) = (new.changes_at(&key, *t), old.changes_at(&key, *t));
                    if got != want {
                        return Err(format!("{key} at {t:?}: {got:?}, expected {want:?}"));
                    }
                }
            }
        }
        let wanted: Vec<Timestamp> = times.iter().copied().filter(|_| rng.chance(0.6)).collect();
        let mut visited: Vec<Timestamp> = Vec::new();
        let mut wrong: Option<String> = None;
        let none: Option<()> = new.newest_first(&wanted, |t, before, after| {
            visited.push(t);
            let (b, a) = (old.devices(When::Before(t)), old.devices(When::After(t)));
            if wrong.is_none()
                && (!before.iter().copied().eq(b.iter()) || !after.iter().copied().eq(a.iter()))
            {
                wrong = Some(format!(
                    "{family} at {t:?}: {before:?} -> {after:?}, expected {b:?} -> {a:?}"
                ));
            }
            ControlFlow::Continue(())
        });
        if let Some(wrong) = wrong {
            return Err(wrong);
        }
        let mut newest_first = wanted.clone();
        newest_first.sort_unstable_by(|a, b| b.cmp(a));
        newest_first.dedup();
        if (none, &visited) != (None, &newest_first) {
            return Err(format!(
                "{family}: visited {visited:?}, expected {newest_first:?}"
            ));
        }
        if let Some(stop) = newest_first.get(rng.below(newest_first.len().max(1) as u64) as usize) {
            let mut seen = 0;
            let broke = new.newest_first(&wanted, |t, _, _| {
                seen += 1;
                if t == *stop {
                    ControlFlow::Break(t)
                } else {
                    ControlFlow::Continue(())
                }
            });
            let expected = newest_first.iter().position(|t| t == stop).map(|i| i + 1);
            if (broke, Some(seen)) != (Some(*stop), expected) {
                return Err(format!(
                    "{family}: broke {broke:?} after {seen} visits, expected {stop:?} after {expected:?}"
                ));
            }
        }
        Ok(())
    });
}

/// Item 100 (N4-DSR-D-02): on random histories of both families, each device's own changes of each field
/// ([`Family::changes_by_device`], each change time paired once for every device) are those the reference finds
/// device by device, in the order given.
#[test]
fn each_device_s_own_changes_are_the_reference_s_on_random_histories() {
    perfy_testkit::check("devices-own-changes-differential", 1_000, |rng, _| {
        let family = if rng.chance(0.5) { "gpu" } else { "memory" };
        let (now, changes) = random_history(rng, family);
        let new = Family::new(family, Some(&now), &changes);
        let old = Reference::new(family, Some(&now), &changes);
        let listed = old.devices(When::Now);
        for (field, _) in random_fields(family) {
            let got = new.changes_by_device(field);
            let want: BTreeMap<String, Vec<&ChangeEvent>> = listed
                .iter()
                .map(|d| (d.index.clone(), old.changes_of(&d.index, field)))
                .filter(|(_, own)| !own.is_empty())
                .collect();
            if got != want {
                return Err(format!("{family} {field}: {got:?}, expected {want:?}"));
            }
        }
        Ok(())
    });
}
