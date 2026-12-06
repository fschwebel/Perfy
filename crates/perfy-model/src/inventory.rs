//! Inventory snapshots (docs/design/sensors.md section 12): a flat, sorted list of key/value facts about the
//! machine, taken at start, at resume, hourly and on device changes, stored when it differs from the last
//! stored snapshot, with one change event per differing key.
//!
//! Keys are lower-case dotted words of `a-z`, `0-9` and `_`, at most [`MAX_KEY`] bytes (the `Inventory` reply
//! of docs/design/ipc.md section 6.4); values are text of at most [`MAX_VALUE`] bytes without control
//! characters. Values never hold serial numbers, UUIDs, MAC addresses, user names or user-profile paths: the
//! collecting code redacts them before building an [`Item`].
//!
//! Key families (docs/design/sensors.md section 12 lists every key and value format): `display.*`, `gpu.*`,
//! `pagefile.*`, `wsl.config`, `path.*` (M2b); `bios.*`, `board.*`, `cpu.{name,microcode}`, `memory.*`,
//! `power.plan*`, `x3d.*`, `vbs.state`, `hvci.state`, `gpu.<i>.kind` (platform facts of the day-0 advice,
//! M2b.20+); `system.*` and, on Dell, HP and Lenovo systems ([`OemVendor`]), `oemtool.*` (DEC-113). Two conventions say why a fact is missing: `<source>.error` holds the error of a source that
//! could not be read, and `not_available.<family>` marks a fact that another component reads (the agent's
//! `game_mode` and `bitlocker.*`), so that no placeholder value is ever stored under the fact's own key.

use crate::time::Timestamp;
use std::fmt;

/// Most items in a snapshot.
pub const MAX_ITEMS: usize = 4096;
/// Longest key in bytes.
pub const MAX_KEY: usize = 96;
/// Longest value in bytes.
pub const MAX_VALUE: usize = 1024;

/// Why an item or a snapshot is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidInventory {
    Key(String),
    Value(String),
    TooManyItems(usize),
    /// Keys must be strictly increasing (sorted, no duplicate).
    Order(String),
}

impl fmt::Display for InvalidInventory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(k) => write!(f, "invalid inventory key {k:?}"),
            Self::Value(k) => write!(f, "invalid inventory value of {k:?}"),
            Self::TooManyItems(n) => write!(f, "{n} inventory items (at most {MAX_ITEMS})"),
            Self::Order(k) => write!(f, "inventory key {k:?} out of order or repeated"),
        }
    }
}

impl std::error::Error for InvalidInventory {}

/// Whether `key` is lower-case dotted words of `a-z`, `0-9` and `_`, 1 to [`MAX_KEY`] bytes.
pub fn is_valid_key(key: &str) -> bool {
    (1..=MAX_KEY).contains(&key.len())
        && key.split('.').all(|w| {
            !w.is_empty()
                && w.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

/// Whether `value` is at most [`MAX_VALUE`] bytes without control characters.
pub fn is_valid_value(value: &str) -> bool {
    value.len() <= MAX_VALUE && !value.chars().any(char::is_control)
}

/// One fact.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Item {
    pub key: String,
    pub value: String,
}

impl Item {
    pub fn new(key: &str, value: &str) -> Result<Item, InvalidInventory> {
        if !is_valid_key(key) {
            return Err(InvalidInventory::Key(key.to_owned()));
        }
        if !is_valid_value(value) {
            return Err(InvalidInventory::Value(key.to_owned()));
        }
        Ok(Item {
            key: key.to_owned(),
            value: value.to_owned(),
        })
    }
}

/// A snapshot: when it was taken and its items, sorted by key without duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub taken_at: Timestamp,
    items: Vec<Item>,
}

impl Snapshot {
    /// A snapshot of `items` in any order; a repeated key keeps its first value.
    pub fn new(taken_at: Timestamp, mut items: Vec<Item>) -> Result<Snapshot, InvalidInventory> {
        items.sort_by(|a, b| a.key.cmp(&b.key));
        items.dedup_by(|b, a| a.key == b.key);
        Snapshot::from_sorted(taken_at, items)
    }

    /// A snapshot of items already sorted by key (stored snapshots); refuses any other order.
    pub fn from_sorted(
        taken_at: Timestamp,
        items: Vec<Item>,
    ) -> Result<Snapshot, InvalidInventory> {
        if items.len() > MAX_ITEMS {
            return Err(InvalidInventory::TooManyItems(items.len()));
        }
        for item in &items {
            if !is_valid_key(&item.key) {
                return Err(InvalidInventory::Key(item.key.clone()));
            }
            if !is_valid_value(&item.value) {
                return Err(InvalidInventory::Value(item.key.clone()));
            }
        }
        for pair in items.windows(2) {
            if let [a, b] = pair
                && a.key >= b.key
            {
                return Err(InvalidInventory::Order(b.key.clone()));
            }
        }
        Ok(Snapshot { taken_at, items })
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.items
            .binary_search_by(|i| i.key.as_str().cmp(key))
            .ok()
            .and_then(|i| self.items.get(i))
            .map(|i| i.value.as_str())
    }

    /// Whether both snapshots hold the same facts (the time is ignored).
    pub fn same_facts(&self, other: &Snapshot) -> bool {
        self.items == other.items
    }

    /// This snapshot with every item whose key is in a family of `families` replaced by `fresh`, taken at
    /// `taken_at` (LC-06: the volatile facts are read again when the advice is evaluated). A fact of a family that
    /// `fresh` does not hold again is dropped, so a source that no longer answers does not keep an old value. The
    /// `not_available.<family>` placeholder of a family belongs to it (N3L-F05: the agent's Game Mode replaces
    /// `not_available.game_mode`).
    pub fn with_families_replaced(
        &self,
        families: &[&str],
        fresh: &[Item],
        taken_at: Timestamp,
    ) -> Snapshot {
        let mut items: Vec<Item> = self
            .items
            .iter()
            .filter(|i| !in_family_or_placeholder(&i.key, families))
            .cloned()
            .collect();
        items.extend(
            fresh
                .iter()
                .filter(|i| in_family_or_placeholder(&i.key, families))
                .cloned(),
        );
        Snapshot::new(taken_at, items).unwrap_or_else(|_| self.clone())
    }
}

/// Whether `key` is in one of `families` or is the `not_available.<family>` placeholder of one.
fn in_family_or_placeholder(key: &str, families: &[&str]) -> bool {
    in_any_family(key, families)
        || key
            .strip_prefix("not_available.")
            .is_some_and(|f| families.contains(&f))
}

/// The key families an item that the user fixes in Windows (and expects the Advice page to clear on Refresh) lives
/// in: the power plan, the V-Cache service and driver, the pagefile, the machine PATH, and the facts of the console
/// session's agent (Game Mode, BitLocker). A key is in a family when it equals the name or continues it with a `.`
/// or `_` (`power.plan` covers `power.plan_guid`; `x3d` covers `x3d.service`). Not `wsl` (N3L-F07): the service
/// runs without the user's profile, so `.wslconfig` is only as current as the inventory snapshot that read it.
pub const VOLATILE_FAMILIES: [&str; 6] =
    ["power", "x3d", "pagefile", "path", "game_mode", "bitlocker"];

/// The part of [`VOLATILE_FAMILIES`] that the collector reads again itself; the other two come from the agent.
pub const READ_FAMILIES: [&str; 4] = ["power", "x3d", "pagefile", "path"];

/// Whether `key` is in one of the `families` (see [`VOLATILE_FAMILIES`]).
pub fn in_any_family(key: &str, families: &[&str]) -> bool {
    families.iter().any(|f| {
        key == *f
            || key
                .strip_prefix(f)
                .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('_'))
    })
}

/// Whether the fact `key` is one of the volatile ones ([`VOLATILE_FAMILIES`]).
pub fn is_volatile(key: &str) -> bool {
    in_any_family(key, &VOLATILE_FAMILIES)
}

/// The key families whose changes are stored with the snapshot but never written as `InventoryChange` events
/// (R430-F04): what is plugged in (`usb`), the platform bridges (`platform`) and, among the network facts,
/// [`UNTIMED_KEYS`]. A device that appears or leaves, or a virtual adapter that a VPN or a virtual machine creates,
/// would otherwise give the change list, and the advice report that prints it, the time of the user's action.
pub const UNTIMED_FAMILIES: [&str; 2] = ["platform", "usb"];

/// The single keys that are untimed as [`UNTIMED_FAMILIES`] are: the count of virtual network interfaces.
pub const UNTIMED_KEYS: [&str; 1] = ["net.virtual_count"];

/// Whether a change of the fact `key` is left out of the change events ([`UNTIMED_FAMILIES`], [`UNTIMED_KEYS`]).
pub fn is_untimed(key: &str) -> bool {
    UNTIMED_KEYS.contains(&key) || in_any_family(key, &UNTIMED_FAMILIES)
}

/// The facts that name the drives (DEC-251, item 479): their count and each drive's model, class and bus. A change of
/// one of them starts the Storage tile's record again; the letters of a drive's volumes and which drive holds Windows
/// are not the drive. In [`in_fields`]'s form: `#` is a device index.
pub const DRIVE_FIELDS: [&str; 4] = ["disk.count", "disk.#.model", "disk.#.class", "disk.#.bus"];

/// The facts that name the network adapters (DEC-251): their count and each adapter's interface, kind, hardware flag,
/// driver description and highest link speed; not the name the user gives an interface (`alias`) nor a read error.
pub const ADAPTER_FIELDS: [&str; 6] = [
    "net.count",
    "net.#.entity",
    "net.#.kind",
    "net.#.physical",
    "net.#.description",
    "net.#.speed_max",
];

/// The facts that name the processor and the graphics cards (DEC-251), whose power the Power tile adds up: the
/// processor's name, vendor, family, model and stepping, the GPU count and each GPU's device, kind and VRAM. Not the
/// microcode, a driver or a GPU read error.
pub const PROCESSOR_GPU_FIELDS: [&str; 9] = [
    "cpu.name",
    "cpu.vendor",
    "cpu.family",
    "cpu.model",
    "cpu.stepping",
    "gpu.count",
    "gpu.#.device",
    "gpu.#.kind",
    "gpu.#.vram",
];

/// Whether `key` is one of `fields`, where a `#` segment of a field stands for a device index (a segment of ASCII
/// digits): `disk.12.model` is `disk.#.model`, `disk.count` only itself.
pub fn in_fields(key: &str, fields: &[&str]) -> bool {
    fields.iter().any(|field| {
        let (mut k, mut f) = (key.split('.'), field.split('.'));
        loop {
            match (k.next(), f.next()) {
                (None, None) => return true,
                (Some(a), Some("#")) if !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit()) => {}
                (Some(a), Some(b)) if a == b && b != "#" => {}
                _ => return false,
            }
        }
    })
}

/// One difference between two snapshots: a key added (`old` empty), removed (`new` empty) or changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub key: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// The differences from `old` to `new`, in key order.
pub fn diff(old: &Snapshot, new: &Snapshot) -> Vec<Change> {
    let mut out = Vec::new();
    let (mut a, mut b) = (old.items.iter().peekable(), new.items.iter().peekable());
    loop {
        match (a.peek(), b.peek()) {
            (None, None) => break,
            (Some(x), Some(y)) if x.key == y.key => {
                if x.value != y.value {
                    out.push(Change {
                        key: x.key.clone(),
                        old: Some(x.value.clone()),
                        new: Some(y.value.clone()),
                    });
                }
                a.next();
                b.next();
            }
            (Some(x), Some(y)) if x.key < y.key => {
                out.push(Change {
                    key: x.key.clone(),
                    old: Some(x.value.clone()),
                    new: None,
                });
                a.next();
            }
            (Some(x), None) => {
                out.push(Change {
                    key: x.key.clone(),
                    old: Some(x.value.clone()),
                    new: None,
                });
                a.next();
            }
            (_, Some(y)) => {
                out.push(Change {
                    key: y.key.clone(),
                    old: None,
                    new: Some(y.value.clone()),
                });
                b.next();
            }
        }
    }
    out
}

/// The PC makers whose systems get OEM facts and the OEM update-tool keys (DEC-113): the collector reads the
/// `oemtool.<vendor>.*` keys only on such a system, and the advice matches its OEM facts by the same vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OemVendor {
    Dell,
    Hp,
    Lenovo,
}

impl OemVendor {
    /// The vendor of an SMBIOS system manufacturer (type 1): starts with `Dell`; `HP`, or starts with `HP ` or
    /// `Hewlett-Packard`; `LENOVO`. Case-insensitive; `None` for any other maker.
    pub fn of_manufacturer(manufacturer: &str) -> Option<OemVendor> {
        let m = manufacturer.trim().to_ascii_uppercase();
        if m.starts_with("DELL") {
            Some(OemVendor::Dell)
        } else if m == "HP" || m.starts_with("HP ") || m.starts_with("HEWLETT-PACKARD") {
            Some(OemVendor::Hp)
        } else if m == "LENOVO" {
            Some(OemVendor::Lenovo)
        } else {
            None
        }
    }

    /// The vendor's word in inventory keys (`oemtool.dell.dcu`).
    pub fn key(self) -> &'static str {
        match self {
            OemVendor::Dell => "dell",
            OemVendor::Hp => "hp",
            OemVendor::Lenovo => "lenovo",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(k: &str, v: &str) -> Item {
        Item::new(k, v).expect("valid item")
    }

    /// LC-06: the families are replaced as a whole (a fact the new reading lacks is dropped), the others stay, and a
    /// key is in a family only at a `.` or `_` boundary.
    #[test]
    fn families_are_replaced_as_a_whole_and_the_other_facts_stay() {
        let old = Snapshot::new(
            Timestamp::from_secs(1),
            vec![
                item("power.plan", "Balanced"),
                item("power.plan_guid", "x"),
                item("powerline.x", "kept"),
                item("x3d.service", "stopped"),
                item("x3d.driver_state", "running"),
                item("cpu.name", "kept"),
            ],
        )
        .expect("snapshot");
        let fresh = [item("x3d.service", "running"), item("cpu.name", "ignored")];
        let new = old.with_families_replaced(&["power", "x3d"], &fresh, Timestamp::from_secs(9));
        assert_eq!(new.taken_at, Timestamp::from_secs(9));
        assert_eq!(new.get("x3d.service"), Some("running"));
        assert_eq!(new.get("x3d.driver_state"), None);
        assert_eq!(new.get("power.plan"), None);
        assert_eq!(new.get("power.plan_guid"), None);
        assert_eq!(new.get("powerline.x"), Some("kept"));
        assert_eq!(new.get("cpu.name"), Some("kept"), "outside the families");
        assert!(is_volatile("pagefile.mode") && is_volatile("game_mode"));
        assert!(
            !is_volatile("cpu.name") && !is_volatile("gpu.0.bar_max") && !is_volatile("wsl.config")
        );
    }

    /// N3L-F05: a family's `not_available.<family>` placeholder is replaced with the family; another family's
    /// placeholder stays.
    #[test]
    fn a_family_replaces_its_own_placeholder_only() {
        let old = Snapshot::new(
            Timestamp::from_secs(1),
            vec![
                item("not_available.bitlocker", "the agent reads it"),
                item("not_available.game_mode", "the agent reads it"),
            ],
        )
        .expect("snapshot");
        let new = old.with_families_replaced(
            &["game_mode"],
            &[item("game_mode", "on")],
            Timestamp::from_secs(9),
        );
        let keys: Vec<&str> = new.items().iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["game_mode", "not_available.bitlocker"]);
    }

    /// DEC-251: a component's fields match its keys at any device index, and nothing else: not another field of the
    /// same device, not a key that only starts like one, not an index that is not a number.
    #[test]
    fn a_component_field_matches_its_keys_at_every_index() {
        for key in ["disk.count", "disk.0.model", "disk.12.class", "disk.3.bus"] {
            assert!(in_fields(key, &DRIVE_FIELDS), "{key}");
        }
        for key in [
            "disk.0.volumes",
            "disk.0.system",
            "disk.x.model",
            "disk..model",
            "disk.0.model.extra",
            "disk.0",
            "disk",
            "disks.0.model",
            "net.0.entity",
            "",
        ] {
            assert!(!in_fields(key, &DRIVE_FIELDS), "{key}");
        }
        assert!(in_fields("net.1.speed_max", &ADAPTER_FIELDS));
        assert!(!in_fields("net.1.alias", &ADAPTER_FIELDS));
        assert!(!in_fields("net.virtual_count", &ADAPTER_FIELDS));
        assert!(in_fields("gpu.0.device", &PROCESSOR_GPU_FIELDS));
        assert!(in_fields("cpu.name", &PROCESSOR_GPU_FIELDS));
        assert!(!in_fields("cpu.microcode", &PROCESSOR_GPU_FIELDS));
        assert!(!in_fields("gpu.error", &PROCESSOR_GPU_FIELDS));
        // A literal `#` in a key is no index.
        assert!(!in_fields("disk.#.model", &DRIVE_FIELDS));
    }

    #[test]
    fn keys_are_lower_case_dotted_words() {
        for good in [
            "bios.version",
            "display.0.mode",
            "path.07.acl",
            "gpu.0.bar_max",
        ] {
            assert!(is_valid_key(good), "{good}");
        }
        for bad in [
            "",
            "Bios.version",
            "a..b",
            ".a",
            "a.",
            "a b",
            "a-b",
            &"x".repeat(97),
        ] {
            assert!(!is_valid_key(bad), "{bad:?}");
        }
    }

    #[test]
    fn values_refuse_control_characters_and_length() {
        assert!(is_valid_value("C:\\Windows\\System32 (admin-only)"));
        assert!(!is_valid_value("a\nb"));
        assert!(!is_valid_value(&"x".repeat(MAX_VALUE + 1)));
        assert!(Item::new("a.b", "x\u{8}").is_err());
    }

    #[test]
    fn oem_vendors_are_recognised_by_their_smbios_manufacturer() {
        let cases = [
            ("Dell Inc.", Some(OemVendor::Dell)),
            ("  dell inc. ", Some(OemVendor::Dell)),
            ("HP", Some(OemVendor::Hp)),
            ("HP Inc.", Some(OemVendor::Hp)),
            ("Hewlett-Packard", Some(OemVendor::Hp)),
            ("LENOVO", Some(OemVendor::Lenovo)),
            ("Lenovo", Some(OemVendor::Lenovo)),
            ("HPE", None),
            ("Lenovo Group Limited", None),
            ("Micro-Star International Co., Ltd.", None),
            ("", None),
        ];
        for (m, want) in cases {
            assert_eq!(OemVendor::of_manufacturer(m), want, "{m:?}");
        }
        assert_eq!(OemVendor::Hp.key(), "hp");
    }

    #[test]
    fn snapshots_are_sorted_and_deduplicated() {
        let s = Snapshot::new(
            Timestamp::from_secs(1),
            vec![item("b.x", "2"), item("a.x", "1"), item("b.x", "3")],
        )
        .expect("snapshot");
        let keys: Vec<&str> = s.items().iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["a.x", "b.x"]);
        assert_eq!(s.get("b.x"), Some("2"), "the first value of a repeated key");
        assert_eq!(s.get("c"), None);
        assert!(matches!(
            Snapshot::from_sorted(
                Timestamp::from_secs(1),
                vec![item("b", "1"), item("a", "1")]
            ),
            Err(InvalidInventory::Order(_))
        ));
    }

    #[test]
    fn diff_lists_added_removed_and_changed_keys_in_order() {
        let t = Timestamp::from_secs(1);
        let old =
            Snapshot::new(t, vec![item("a", "1"), item("b", "1"), item("d", "1")]).expect("old");
        let new =
            Snapshot::new(t, vec![item("b", "2"), item("c", "1"), item("d", "1")]).expect("new");
        let d = diff(&old, &new);
        let summary: Vec<(&str, Option<&str>, Option<&str>)> = d
            .iter()
            .map(|c| (c.key.as_str(), c.old.as_deref(), c.new.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                ("a", Some("1"), None),
                ("b", Some("1"), Some("2")),
                ("c", None, Some("1")),
            ]
        );
        assert!(diff(&new, &new).is_empty());
        assert!(old.same_facts(
            &Snapshot::new(Timestamp::from_secs(9), old.items().to_vec()).expect("copy")
        ));
    }

    /// R430-F04: the families whose changes write no event, by exact family, never by prefix of another name.
    #[test]
    fn the_untimed_keys_are_the_device_families_and_the_virtual_count() {
        for key in [
            "usb.count",
            "usb.0.id",
            "usb.0.name",
            "usb.error",
            "usb.more",
            "platform.count",
            "platform.3.rev",
            "platform.error",
            "net.virtual_count",
        ] {
            assert!(is_untimed(key), "{key}");
        }
        for key in [
            "net.count",
            "net.0.alias",
            "net.0.physical",
            "net.0.description",
            "usbx.count",
            "platforms",
            "pagefile.mode",
            "gpu.0.name",
            "",
        ] {
            assert!(!is_untimed(key), "{key}");
        }
    }
}
