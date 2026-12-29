//! The last-known names of the `Inventory` reply (LE-11, DEC-173): after the latest snapshot's items, the reply
//! appends `gone.gpu.N.device`, `gone.gpu.N.name`, `gone.gpu.N.kind`, `gone.net.N.entity` and `gone.net.N.alias`
//! for the GPUs and network adapters that older snapshots name and the latest one no longer lists
//! ([`perfy_store::last_names`]), so that the window names a removed GPU by its model instead of its PCI ids. The
//! wire layout is unchanged (keys are lower-case dotted words); a window that does not know the `gone.` family
//! ignores it, and one that gets none keeps its PCI-id names.
//!
//! BOUND: the store read stops after [`READ_MAX`] and at most [`perfy_store::last_names::MAX_SNAPSHOTS`] rows; at
//! most [`perfy_store::last_names::MAX_DEVICES`] devices; each name escaped and cut to [`MAX_NAME`] bytes; the items
//! never take the reply past [`MAX_INVENTORY_ITEMS`]. The names change only with the latest snapshot, so they are
//! read once per latest snapshot and kept ([`LastNames`]). A read cut by [`READ_MAX`] is used but not final, and a
//! store error leaves them out; either is read again at a request [`RETRY_AFTER`] later, and never fails the reply.

use perfy_model::inventory::Snapshot;
use perfy_model::sanitize;
use perfy_store::last_names::{Family, LastName};
use perfy_store::view::{StoreView, ViewError};
use perfy_wire::ui::{InventoryItem, InventoryKey, MAX_INVENTORY_ITEMS};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long one read of the older snapshots may take [P]: a bound for a slow disk or a large store, well within the
/// 5 s query time-out; the read stops there with the names found so far, which are used and read again later.
pub const READ_MAX: Duration = Duration::from_millis(250);

/// Longest name sent, bytes (the window shows at most 120).
pub const MAX_NAME: usize = 120;

/// How long after a read that failed or was cut by [`READ_MAX`] no other read starts [P]: the window asks for the
/// inventory every 5 s, so a store that fails or is slow is read about once a minute, not at every request of every
/// window.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The latest snapshot the kept names belong to: its time and item count.
type Of = (i64, usize);

/// The items read for one latest snapshot.
#[derive(Debug)]
struct Kept {
    of: Of,
    items: Vec<InventoryItem>,
    /// The read ended at its row or device bound: final for this snapshot. A read cut by the deadline is used and
    /// read again after [`RETRY_AFTER`].
    complete: bool,
}

#[derive(Debug, Default)]
struct State {
    kept: Option<Kept>,
    /// No read before this time, after a read that failed or was cut.
    retry_at: Option<Instant>,
}

impl State {
    /// The kept items of the snapshot `of`; none for another snapshot.
    fn items_of(&self, of: Of) -> Vec<InventoryItem> {
        self.kept
            .as_ref()
            .filter(|k| k.of == of)
            .map(|k| k.items.clone())
            .unwrap_or_default()
    }
}

/// The last-known names, kept for the latest snapshot they were read for (shared by the connections). The lock is
/// held only to read or replace them, never during the store read.
#[derive(Debug, Default)]
pub struct LastNames {
    state: Mutex<State>,
}

impl LastNames {
    fn of(latest: &Snapshot) -> Of {
        (latest.taken_at.micros(), latest.items().len())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `gone.*` items for `latest` at `now`: the kept ones when a complete read was made for it; else, unless
    /// a read failed or was cut less than [`RETRY_AFTER`] ago (then the items kept for it, if any), read with `read`.
    /// A complete read is kept as final; a cut one is kept and used, and read again after [`RETRY_AFTER`] (the larger
    /// of two cut reads is kept); a failed one keeps what was kept and waits [`RETRY_AFTER`].
    #[cfg(test)]
    pub fn items(
        &self,
        latest: &Snapshot,
        now: Instant,
        read: impl FnOnce() -> Result<perfy_store::last_names::LastNames, ViewError>,
    ) -> Vec<InventoryItem> {
        self.items_and_final(latest, now, read).0
    }

    /// [`LastNames::items`] with whether the items are final for `latest` (they come from a complete read), told
    /// in the same step, so that a caller that keeps what it builds from them keeps final items only.
    pub fn items_and_final(
        &self,
        latest: &Snapshot,
        now: Instant,
        read: impl FnOnce() -> Result<perfy_store::last_names::LastNames, ViewError>,
    ) -> (Vec<InventoryItem>, bool) {
        let of = Self::of(latest);
        {
            let state = self.lock();
            if let Some(k) = state.kept.as_ref().filter(|k| k.of == of && k.complete) {
                return (k.items.clone(), true);
            }
            if state.retry_at.is_some_and(|t| now < t) {
                return (state.items_of(of), false);
            }
        }
        let retry_at = now.checked_add(RETRY_AFTER);
        let Ok(read) = read() else {
            let mut state = self.lock();
            state.retry_at = retry_at;
            return (state.items_of(of), false);
        };
        // Item 519: the rows the read refused (`read.refused`) leave their devices with PCI ids or entity keys; the
        // reply has no place for the count, and `perfy-collector doctor` reports every refused inventory row.
        let items = gone_items(&read.names);
        let mut state = self.lock();
        let earlier = state.items_of(of);
        let items = if read.cut && earlier.len() > items.len() {
            earlier
        } else {
            items
        };
        state.kept = Some(Kept {
            of,
            items: items.clone(),
            complete: !read.cut,
        });
        state.retry_at = if read.cut { retry_at } else { None };
        (items, !read.cut)
    }

    /// [`LastNames::items_and_final`] read from `view` within [`READ_MAX`].
    pub fn items_from(&self, view: &StoreView, latest: &Snapshot) -> (Vec<InventoryItem>, bool) {
        let now = Instant::now();
        self.items_and_final(latest, now, || {
            view.last_names(latest, now.checked_add(READ_MAX).unwrap_or(now))
        })
    }
}

/// The `gone.*` items of `names`: per family, instance numbers from 0 in the order given; a name escaped and cut
/// to [`MAX_NAME`] bytes, left out with its device when nothing visible remains.
pub fn gone_items(names: &[LastName]) -> Vec<InventoryItem> {
    let mut out = Vec::new();
    let (mut gpus, mut nets) = (0usize, 0usize);
    for n in names.iter().take(perfy_store::last_names::MAX_DEVICES) {
        if !n.name.chars().any(sanitize::is_visible) {
            continue;
        }
        let name = sanitize::text(n.name.trim(), MAX_NAME);
        let (family, index, id_field, name_field) = match n.family {
            Family::Gpu => ("gpu", &mut gpus, "device", "name"),
            Family::Net => ("net", &mut nets, "entity", "alias"),
        };
        let at = *index;
        *index = at.saturating_add(1);
        let mut fields = vec![(id_field, n.id.clone()), (name_field, name)];
        if let Some(kind) = &n.kind {
            fields.push(("kind", kind.clone()));
        }
        for (field, value) in fields {
            if let Ok(key) = InventoryKey::new(&format!("gone.{family}.{at}.{field}")) {
                out.push(InventoryItem { key, value });
            }
        }
    }
    out
}

/// The reply's items: `latest`'s, then `gone` as long as they fit within [`MAX_INVENTORY_ITEMS`].
pub fn with_gone(mut items: Vec<InventoryItem>, gone: Vec<InventoryItem>) -> Vec<InventoryItem> {
    items.truncate(MAX_INVENTORY_ITEMS);
    let room = MAX_INVENTORY_ITEMS.saturating_sub(items.len());
    items.extend(gone.into_iter().take(room));
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::inventory::Item;
    use perfy_model::time::Timestamp;

    fn gpu(id: &str, name: &str, kind: Option<&str>) -> LastName {
        LastName {
            family: Family::Gpu,
            id: id.to_owned(),
            name: name.to_owned(),
            kind: kind.map(str::to_owned),
            seen: Timestamp::from_secs(1),
        }
    }

    fn pairs(items: &[InventoryItem]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|i| (i.key.as_str().to_owned(), i.value.clone()))
            .collect()
    }

    fn latest(secs: i64) -> Snapshot {
        Snapshot::new(
            Timestamp::from_secs(secs),
            vec![Item::new("gpu.0.device", "1002:7550").expect("item")],
        )
        .expect("snapshot")
    }

    /// The items name each device by instance; a huge name is cut, control and format characters escaped, and a
    /// name with nothing visible left out with its device.
    #[test]
    fn names_become_bounded_escaped_items() {
        let net = LastName {
            family: Family::Net,
            id: "net/{0000000a-0000-0000-0000-000000000000}".to_owned(),
            name: "USB\u{202e}LAN".to_owned(),
            kind: None,
            seen: Timestamp::from_secs(1),
        };
        let huge = "X".repeat(5000);
        let items = gone_items(&[
            gpu("1002:13C0", "AMD Radeon 780M Graphics", Some("integrated")),
            gpu("10DE:2684", "\u{200b}", None),
            net,
            gpu("8086:56A0", &huge, None),
        ]);
        let got = pairs(&items);
        let expected: Vec<(String, String)> = [
            ("gone.gpu.0.device", "1002:13C0"),
            ("gone.gpu.0.name", "AMD Radeon 780M Graphics"),
            ("gone.gpu.0.kind", "integrated"),
            (
                "gone.net.0.entity",
                "net/{0000000a-0000-0000-0000-000000000000}",
            ),
            ("gone.net.0.alias", "USB\\u{202e}LAN"),
            ("gone.gpu.1.device", "8086:56A0"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        assert_eq!(got.get(..6), Some(expected.as_slice()));
        let name = got.get(6).map(|(k, v)| (k.as_str(), v.len()));
        assert!(
            matches!(name, Some(("gone.gpu.1.name", n)) if n <= MAX_NAME),
            "{name:?}"
        );
        assert_eq!(got.len(), 7);
    }

    /// BOUND: the appended items never take the reply past the wire's item limit.
    #[test]
    fn appended_items_fit_the_wire_limit() {
        let key = |k: &str| InventoryKey::new(k).expect("key");
        let full: Vec<InventoryItem> = (0..MAX_INVENTORY_ITEMS + 5)
            .map(|i| InventoryItem {
                key: key(&format!("x.{i}")),
                value: String::new(),
            })
            .collect();
        let gone = gone_items(&[gpu("1002:13C0", "AMD Radeon 780M Graphics", None)]);
        assert_eq!(with_gone(full, gone.clone()).len(), MAX_INVENTORY_ITEMS);
        let one = vec![InventoryItem {
            key: key("gpu.0.device"),
            value: "1002:7550".to_owned(),
        }];
        assert_eq!(with_gone(one, gone).len(), 3);
    }

    type Read = Result<perfy_store::last_names::LastNames, ViewError>;

    fn read_of(names: Vec<LastName>, cut: bool) -> Read {
        Ok(perfy_store::last_names::LastNames {
            names,
            cut,
            ..perfy_store::last_names::LastNames::default()
        })
    }

    fn igpu() -> LastName {
        gpu("1002:13C0", "AMD Radeon 780M Graphics", None)
    }

    /// The names are read once per latest snapshot: a complete read is final until the latest snapshot changes.
    #[test]
    fn a_complete_read_is_kept_per_latest_snapshot() {
        let kept = LastNames::default();
        let t0 = Instant::now();
        let reads = std::cell::Cell::new(0);
        let read_ok = || {
            reads.set(reads.get() + 1);
            read_of(vec![igpu()], false)
        };
        assert_eq!(kept.items(&latest(1), t0, read_ok).len(), 2);
        assert_eq!(kept.items(&latest(1), t0, read_ok).len(), 2);
        assert_eq!(reads.get(), 1, "kept for the same snapshot");
        assert_eq!(kept.items(&latest(2), t0, read_ok).len(), 2);
        assert_eq!(reads.get(), 2, "read again for a new latest snapshot");
    }

    /// BC-3413 (item 598): the item count of the latest snapshot is part of what the names are kept for, with a
    /// change of its own: a snapshot taken at the same time with another item count reads the names again.
    #[test]
    fn a_snapshot_at_the_same_time_with_another_item_count_reads_the_names_again() {
        let kept = LastNames::default();
        let t0 = Instant::now();
        let reads = std::cell::Cell::new(0);
        let read_ok = || {
            reads.set(reads.get() + 1);
            read_of(vec![igpu()], false)
        };
        let more = Snapshot::new(
            Timestamp::from_secs(1),
            vec![
                Item::new("gpu.0.device", "1002:7550").expect("item"),
                Item::new("gpu.1.device", "1002:13C0").expect("item"),
            ],
        )
        .expect("snapshot");
        kept.items(&latest(1), t0, read_ok);
        kept.items(&more, t0, read_ok);
        assert_eq!(reads.get(), 2);
    }

    /// Security review of a352cf1b: a read cut by the deadline is used for the reply but not kept as final, and a
    /// failed read is not retried at every request: either waits [`RETRY_AFTER`] (the clock is the caller's `now`).
    #[test]
    fn a_cut_or_failed_read_is_retried_after_the_back_off() {
        let kept = LastNames::default();
        let t0 = Instant::now();
        let later = |d: Duration| t0.checked_add(d).expect("instant");
        let reads = std::cell::Cell::new(0);
        let counted = |read: Read| {
            reads.set(reads.get() + 1);
            read
        };
        let failed = || counted(Err(ViewError::Interrupted));
        // A failed read: no names, and no other read for RETRY_AFTER.
        assert!(kept.items(&latest(1), t0, failed).is_empty());
        let before = later(RETRY_AFTER - Duration::from_secs(1));
        assert!(kept.items(&latest(1), before, failed).is_empty());
        assert_eq!(reads.get(), 1, "within the back-off");
        // After it, a read cut by its deadline: used at once, not final.
        let t1 = later(RETRY_AFTER);
        assert_eq!(
            kept.items(&latest(1), t1, || counted(read_of(vec![igpu()], true)))
                .len(),
            2
        );
        let t2 = t1.checked_add(Duration::from_secs(5)).expect("instant");
        assert_eq!(
            kept.items(&latest(1), t2, || counted(read_of(Vec::new(), false)))
                .len(),
            2,
            "the cut read's names until the back-off ends"
        );
        assert_eq!(reads.get(), 2);
        // After the back-off a complete read replaces it and is final.
        let t3 = t1.checked_add(RETRY_AFTER).expect("instant");
        let both = vec![igpu(), gpu("10DE:2684", "NVIDIA GeForce RTX 4090", None)];
        assert_eq!(
            kept.items(&latest(1), t3, || counted(read_of(both, false)))
                .len(),
            4
        );
        let t4 = t3.checked_add(RETRY_AFTER).expect("instant");
        assert_eq!(kept.items(&latest(1), t4, failed).len(), 4);
        assert_eq!(reads.get(), 3, "a complete read is final");
    }

    /// A read with a deadline already past reads no row, says it was cut, and the names are read again after the
    /// back-off (with the real store).
    #[test]
    fn a_read_with_a_passed_deadline_is_cut_and_read_again() {
        let dir = perfy_testkit::TestDir::new("collector-last-names-cut");
        let db = dir.join("perfy.db");
        let mut conn =
            perfy_store::db::open(&db, perfy_store::db::Access::ReadWrite).expect("open");
        let older = Snapshot::new(
            Timestamp::from_secs(1),
            vec![
                Item::new("gpu.0.device", "1002:7550").expect("item"),
                Item::new("gpu.1.device", "1002:13C0").expect("item"),
                Item::new("gpu.1.name", "AMD Radeon 780M Graphics").expect("item"),
            ],
        )
        .expect("snapshot");
        perfy_store::inventory::record(&mut conn, &older).expect("older");
        let latest = latest(2);
        perfy_store::inventory::record(&mut conn, &latest).expect("latest");
        let view = StoreView::open(&db).expect("view");
        let kept = LastNames::default();
        let t0 = Instant::now();
        let past = || view.last_names(&latest, t0);
        let cut = past().expect("read");
        assert!(cut.cut && cut.names.is_empty(), "{cut:?}");
        assert!(kept.items(&latest, t0, past).is_empty());
        let after = t0.checked_add(RETRY_AFTER).expect("instant");
        let deadline = Instant::now() + Duration::from_secs(60);
        let names = kept.items(&latest, after, || view.last_names(&latest, deadline));
        assert_eq!(
            pairs(&names).get(1).map(|(_, v)| v.as_str()),
            Some("AMD Radeon 780M Graphics")
        );
    }
}
