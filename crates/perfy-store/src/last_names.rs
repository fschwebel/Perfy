//! The last names the inventory knew for devices its latest snapshot no longer lists (LE-11, DEC-173): a GPU
//! removed or an integrated GPU turned off keeps its series in the catalogue, and the window names it by the model
//! an older snapshot gave it ("AMD Radeon 780M Graphics") instead of its PCI ids.
//!
//! Devices covered: GPUs (`gpu.N.device` = PCI ids `VVVV:DDDD`, `gpu.N.name`, `gpu.N.kind`) and network adapters
//! (`net.N.entity` = `net/{guid}`, `net.N.alias`). A drive's entity key holds its model, so a gone drive keeps its
//! name without this.
//!
//! BOUND: the snapshots stored before the latest one are read newest first, at most [`MAX_SNAPSHOTS`] of them and
//! only until the caller's deadline, one row decoded at a time; at most [`MAX_DEVICES`] devices are named. A row
//! that does not decode is skipped, a blob longer than `inventory::MAX_BLOB` without being read (item 330), and
//! counted with the newest one's reason (item 519, [`LastNames::refused`]). The newest name of each device wins.

use crate::bytes::DecodeError;
use crate::capped::Refusals;
use crate::inventory::{max_blob, stored};
use perfy_model::identity::EntityKey;
use perfy_model::inventory::Snapshot;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, named_params};
use std::collections::BTreeMap;
use std::time::Instant;

/// Snapshots older than the latest one read at most.
pub const MAX_SNAPSHOTS: usize = 64;
/// Devices named at most.
pub const MAX_DEVICES: usize = 64;
/// Device instances of one family read per snapshot at most (`gpu.0` to `gpu.63`).
const MAX_INDEX: usize = 64;

/// What [`last_names`] read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LastNames {
    pub names: Vec<LastName>,
    /// The deadline stopped the read before its row bound: older rows may name more devices, so a caller that keeps
    /// the names reads again later.
    pub cut: bool,
    /// Item 519 (BC-3329): the rows read that were refused (a blob that does not decode, longer than
    /// `inventory::MAX_BLOB` or no blob): a device that only they name keeps its PCI ids or entity key.
    pub refused: u32,
    /// Why the newest of them (by row id) was refused; `None` when none was.
    pub reason: Option<DecodeError>,
}

/// The family of a device named by [`last_names`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    Gpu,
    Net,
}

/// The last name of one device the latest snapshot does not list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastName {
    pub family: Family,
    /// A GPU's PCI ids in upper case (`1002:13C0`); an adapter's entity key in its canonical form (`net/{guid}`).
    pub id: String,
    /// `gpu.N.name` or `net.N.alias`, trimmed, not empty (the store's value rules: at most 1024 bytes, no control
    /// characters; callers bound and escape it for display).
    pub name: String,
    /// `gpu.N.kind` when it is `discrete` or `integrated`; `None` otherwise and for adapters.
    pub kind: Option<String>,
    /// When the snapshot that gave the name was taken.
    pub seen: Timestamp,
}

/// `1002:13c0` → `1002:13C0`; `None` unless four hex digits, a colon and four hex digits.
fn pci_ids(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (vendor, device) = raw.split_once(':')?;
    let hex4 = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit());
    (hex4(vendor) && hex4(device)).then(|| raw.to_ascii_uppercase())
}

/// An adapter's entity key in its canonical form, `net/{guid}` in lower case ([`EntityKey::net`]); `None` for any
/// value that is not `net/` and an interface GUID.
fn net_entity(raw: &str) -> Option<String> {
    let guid = raw.trim().strip_prefix("net/")?;
    EntityKey::net(guid).ok().map(|k| k.as_str().to_owned())
}

/// The key a device is compared by: PCI ids in upper case, entity keys in lower case.
fn compared(family: Family, id: &str) -> (Family, String) {
    (family, id.to_ascii_lowercase())
}

#[derive(Default)]
struct Partial {
    id: Option<String>,
    name: Option<String>,
    kind: Option<String>,
}

/// The named GPUs and adapters of `snapshot`, in instance order (GPUs first).
fn devices(snapshot: &Snapshot) -> Vec<LastName> {
    let mut parts: BTreeMap<(Family, usize), Partial> = BTreeMap::new();
    for item in snapshot.items() {
        let mut words = item.key.splitn(3, '.');
        let (Some(family), Some(n), Some(field)) = (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let family = match family {
            "gpu" => Family::Gpu,
            "net" => Family::Net,
            _ => continue,
        };
        let Some(n) = n.parse::<usize>().ok().filter(|n| *n < MAX_INDEX) else {
            continue;
        };
        let value = item.value.trim();
        let part = parts.entry((family, n)).or_default();
        match (family, field) {
            (Family::Gpu, "device") => part.id = pci_ids(value),
            (Family::Gpu, "name") | (Family::Net, "alias") => {
                part.name = Some(value.to_owned()).filter(|v| !v.is_empty());
            }
            (Family::Gpu, "kind") => {
                part.kind = ["discrete", "integrated"]
                    .contains(&value)
                    .then(|| value.to_owned());
            }
            (Family::Net, "entity") => part.id = net_entity(value),
            _ => {}
        }
    }
    parts
        .into_iter()
        .filter_map(|((family, _), p)| {
            Some(LastName {
                family,
                id: p.id?,
                name: p.name?,
                kind: p.kind.filter(|_| family == Family::Gpu),
                seen: snapshot.taken_at,
            })
        })
        .collect()
}

/// The ids `latest` lists, named or not, for [`compared`].
fn listed(latest: &Snapshot) -> Vec<(Family, String)> {
    let mut out = Vec::new();
    for item in latest.items() {
        let mut words = item.key.splitn(3, '.');
        let id = match (words.next(), words.nth(1)) {
            (Some("gpu"), Some("device")) => {
                pci_ids(&item.value).map(|i| compared(Family::Gpu, &i))
            }
            (Some("net"), Some("entity")) => {
                net_entity(&item.value).map(|i| compared(Family::Net, &i))
            }
            _ => None,
        };
        out.extend(id);
    }
    out
}

/// The last names of the GPUs and network adapters that older snapshots name and `latest` does not list, newest
/// name first per device, at most [`MAX_DEVICES`]; see the module documentation for the bounds. The read stops at
/// `deadline` with what it found so far, marked [`LastNames::cut`]. An error of the query is returned; a row that
/// does not decode is skipped and counted ([`LastNames::refused`]).
pub fn last_names(
    conn: &Connection,
    latest: &Snapshot,
    deadline: Instant,
) -> rusqlite::Result<LastNames> {
    let mut seen = listed(latest);
    let mut names: Vec<LastName> = Vec::new();
    let mut refused = Refusals::new();
    // The latest row comes first and adds nothing (its devices are listed): one row more than the bound. Item 330: a
    // blob longer than the largest snapshot is refused by its length, unread (`inventory::stored_data!`).
    let mut st = conn.prepare(concat!(
        "SELECT id, ts, ",
        crate::inventory::stored_data!(),
        " FROM inventory_snapshot ORDER BY id DESC LIMIT :limit"
    ))?;
    let limit = i64::try_from(MAX_SNAPSHOTS.saturating_add(1)).unwrap_or(i64::MAX);
    let mut rows = st.query(named_params! { ":limit": limit, ":max_blob": max_blob() })?;
    let cut = loop {
        let Some(row) = rows.next()? else {
            break false;
        };
        if Instant::now() >= deadline {
            break true;
        }
        let snapshot = match stored(row.get(1)?, row.get_ref(2)?) {
            Ok(snapshot) => snapshot,
            Err(why) => {
                refused.note(row.get::<_, i64>(0)?, why);
                continue;
            }
        };
        if name_new_devices(&snapshot, &mut seen, &mut names) {
            break false;
        }
    };
    let (refused, reason) = refused.into_parts();
    Ok(LastNames {
        names,
        cut,
        refused,
        reason,
    })
}

/// Adds to `names` the devices of `snapshot` whose ids are not in `seen`, and their ids to `seen`; true once `names`
/// holds [`MAX_DEVICES`].
fn name_new_devices(
    snapshot: &Snapshot,
    seen: &mut Vec<(Family, String)>,
    names: &mut Vec<LastName>,
) -> bool {
    for device in devices(snapshot) {
        let key = compared(device.family, &device.id);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        names.push(device);
        if names.len() >= MAX_DEVICES {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Access, open};
    use perfy_model::inventory::Item;
    use perfy_testkit::TestDir;
    use std::time::Duration;

    fn snap(secs: i64, items: &[(&str, &str)]) -> Snapshot {
        Snapshot::new(
            Timestamp::from_secs(secs),
            items
                .iter()
                .map(|(k, v)| Item::new(k, v).expect("item"))
                .collect(),
        )
        .expect("snapshot")
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    const DGPU: [(&str, &str); 3] = [
        ("gpu.0.device", "1002:7550"),
        ("gpu.0.kind", "discrete"),
        ("gpu.0.name", "AMD Radeon RX 9070"),
    ];

    /// LE-11: the integrated GPU of an older snapshot, turned off since, gets its name and kind; the GPU the latest
    /// snapshot lists gets none.
    #[test]
    fn a_gpu_of_an_older_snapshot_that_the_latest_does_not_list_gets_its_name() {
        let dir = TestDir::new("store-last-names-gpu");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut both = DGPU.to_vec();
        both.extend([
            ("gpu.1.device", "1002:13c0"),
            ("gpu.1.kind", "integrated"),
            ("gpu.1.name", "AMD Radeon(TM) 780M Graphics"),
        ]);
        crate::inventory::record(&mut conn, &snap(10, &both)).expect("older");
        let latest = snap(20, &DGPU);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let names = last_names(&conn, &latest, later()).expect("names").names;
        assert_eq!(
            names,
            [LastName {
                family: Family::Gpu,
                id: "1002:13C0".to_owned(),
                name: "AMD Radeon(TM) 780M Graphics".to_owned(),
                kind: Some("integrated".to_owned()),
                seen: Timestamp::from_secs(10),
            }]
        );
    }

    /// The newest name of a gone device wins; an adapter the latest snapshot lists in another case is listed.
    #[test]
    fn the_newest_name_of_a_gone_adapter_wins() {
        let dir = TestDir::new("store-last-names-net");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let usb = "net/{0000000a-0000-0000-0000-000000000000}";
        let wifi = "net/{0000000b-0000-0000-0000-000000000000}";
        for (secs, alias) in [(10, "Ethernet 3"), (20, "USB Ethernet")] {
            let s = snap(
                secs,
                &[
                    ("net.0.alias", "Wi-Fi"),
                    ("net.0.entity", wifi),
                    ("net.1.alias", alias),
                    ("net.1.entity", usb),
                ],
            );
            crate::inventory::record(&mut conn, &s).expect("older");
        }
        let upper = wifi.to_ascii_uppercase().replace("NET/", "net/");
        let latest = snap(30, &[("net.0.alias", "Wi-Fi"), ("net.0.entity", &upper)]);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let names = last_names(&conn, &latest, later()).expect("names").names;
        let got: Vec<(&str, &str)> = names
            .iter()
            .map(|n| (n.id.as_str(), n.name.as_str()))
            .collect();
        assert_eq!(got, [(usb, "USB Ethernet")]);
    }

    /// BOUND: only the [`MAX_SNAPSHOTS`] snapshots before the latest are read (a GPU named only by older ones gets
    /// no name), and a passed deadline reads none.
    #[test]
    fn the_read_is_bounded_in_rows_and_time() {
        let dir = TestDir::new("store-last-names-rows");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let total = MAX_SNAPSHOTS + 3;
        for i in 0..total {
            let bios = format!("{i}");
            let mut items = vec![("bios.version", bios.as_str())];
            // The three oldest snapshots, and the newest older one, name a GPU each.
            if i < 3 {
                items.extend([("gpu.0.device", "10de:0001"), ("gpu.0.name", "Too old")]);
            } else if i + 1 == total {
                items.extend([("gpu.0.device", "10de:0002"), ("gpu.0.name", "Read")]);
            }
            let s = snap(i64::try_from(i).expect("small") + 1, &items);
            crate::inventory::record(&mut conn, &s).expect("older");
        }
        let latest = snap(10_000, &DGPU);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let read = last_names(&conn, &latest, later()).expect("names");
        assert!(!read.cut, "the row bound ends the read");
        let names = read.names;
        assert_eq!(
            names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["Read"]
        );
        let past = last_names(&conn, &latest, Instant::now()).expect("names");
        assert_eq!(
            past,
            LastNames {
                names: Vec::new(),
                cut: true,
                ..LastNames::default()
            },
            "a deadline already past reads no row and says so"
        );
    }

    /// BOUND: one snapshot of many devices names at most [`MAX_DEVICES`]; ids of the wrong shape, empty names and
    /// unknown kinds are left out.
    #[test]
    fn devices_are_bounded_and_odd_values_left_out() {
        let dir = TestDir::new("store-last-names-many");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut items: Vec<(String, String)> = Vec::new();
        for i in 0..MAX_INDEX + 4 {
            items.push((format!("net.{i}.alias"), format!("Adapter {i}")));
            items.push((
                format!("net.{i}.entity"),
                format!("net/{{{i:08x}-0000-0000-0000-000000000000}}"),
            ));
        }
        for (k, v) in [
            ("gpu.0.device", "PCI\\VEN_1002"),
            ("gpu.0.name", "Bad id"),
            ("gpu.1.device", "1002:1111"),
            ("gpu.1.name", "   "),
            ("gpu.2.device", "1002:2222"),
            ("gpu.2.kind", "<b>external</b>"),
            ("gpu.2.name", "Odd kind"),
        ] {
            items.push((k.to_owned(), v.to_owned()));
        }
        items.sort();
        let pairs: Vec<(&str, &str)> = items
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        crate::inventory::record(&mut conn, &snap(10, &pairs)).expect("older");
        let latest = snap(20, &DGPU);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let names = last_names(&conn, &latest, later()).expect("names").names;
        assert_eq!(names.len(), MAX_DEVICES);
        let gpus: Vec<(&str, Option<&str>)> = names
            .iter()
            .filter(|n| n.family == Family::Gpu)
            .map(|n| (n.name.as_str(), n.kind.as_deref()))
            .collect();
        assert_eq!(gpus, [("Odd kind", None)]);
        assert!(
            names
                .iter()
                .all(|n| n.family == Family::Gpu || n.name.starts_with("Adapter "))
        );
    }

    /// A row that does not decode is skipped; a store without the table is an error for the caller.
    #[test]
    fn a_bad_row_is_skipped_and_a_missing_table_is_an_error() {
        let dir = TestDir::new("store-last-names-bad");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut both = DGPU.to_vec();
        both.extend([
            ("gpu.1.device", "1002:13C0"),
            ("gpu.1.name", "AMD Radeon 780M Graphics"),
        ]);
        crate::inventory::record(&mut conn, &snap(10, &both)).expect("older");
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, ?2)",
            (15_000_000_i64, vec![9_u8, 9, 9]),
        )
        .expect("bad row");
        let latest = snap(20, &DGPU);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let names = last_names(&conn, &latest, later()).expect("names").names;
        assert_eq!(
            names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["AMD Radeon 780M Graphics"]
        );
        let bare = Connection::open_in_memory().expect("memory");
        assert!(last_names(&bare, &latest, later()).is_err());
    }

    /// Item 519 (BC-3329): the read counts the rows it refused, a blob that does not decode and a newer one over the
    /// cap, with the reason of the newest (the first it reads), and still names the GPU of the older snapshot.
    #[test]
    fn the_rows_refused_are_counted_with_the_newest_reason() {
        let dir = TestDir::new("store-last-names-refused");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut both = DGPU.to_vec();
        both.extend([
            ("gpu.1.device", "1002:13C0"),
            ("gpu.1.name", "AMD Radeon 780M Graphics"),
        ]);
        crate::inventory::record(&mut conn, &snap(10, &both)).expect("older");
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, x'00')",
            [12_000_000_i64],
        )
        .expect("undecodable row");
        conn.execute(
            "INSERT INTO inventory_snapshot (ts, data) VALUES (?1, zeroblob(?2))",
            (14_000_000_i64, crate::inventory::max_blob() + 1),
        )
        .expect("row over the cap");
        let latest = snap(20, &DGPU);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let read = last_names(&conn, &latest, later()).expect("names");
        assert_eq!(
            (
                read.names
                    .iter()
                    .map(|n| n.name.as_str())
                    .collect::<Vec<_>>(),
                read.refused,
                read.reason
            ),
            (
                vec!["AMD Radeon 780M Graphics"],
                2,
                Some(DecodeError::TooLarge {
                    what: "inventory snapshot size in bytes",
                    max: crate::inventory::MAX_BLOB as u64,
                })
            )
        );
    }

    /// An adapter is named only by an entity key of its canonical form, `net/` and an interface GUID (in lower
    /// case); any other `net.N.entity` value is left out with its alias.
    #[test]
    fn an_adapter_key_that_is_not_net_and_a_guid_is_rejected() {
        let guid = "{0000000A-0000-0000-0000-000000000000}";
        assert_eq!(
            net_entity(&format!("net/{guid}")).as_deref(),
            Some("net/{0000000a-0000-0000-0000-000000000000}")
        );
        for bad in [
            "net/../../etc",
            "net/{0000000a-0000-0000-0000-00000000000}",
            "net/<b>x</b>",
            "net/",
            "{0000000a-0000-0000-0000-000000000000}",
            "disk/{0000000a-0000-0000-0000-000000000000}",
        ] {
            assert_eq!(net_entity(bad), None, "{bad}");
        }
        let dir = TestDir::new("store-last-names-bad-net");
        let mut conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let older = [
            ("net.0.alias", "Spoofed"),
            ("net.0.entity", "net/not-a-guid"),
            ("net.1.alias", "USB Ethernet"),
            ("net.1.entity", "net/{0000000a-0000-0000-0000-000000000000}"),
        ];
        crate::inventory::record(&mut conn, &snap(10, &older)).expect("older");
        let latest = snap(20, &DGPU);
        crate::inventory::record(&mut conn, &latest).expect("latest");
        let names = last_names(&conn, &latest, later()).expect("names").names;
        assert_eq!(
            names.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["USB Ethernet"]
        );
    }
}
