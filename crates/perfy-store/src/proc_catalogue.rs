//! Process instances and images (storage.md §4): the writer's interning of image names in `proc_image` and of
//! instances (PID, CreateTime) in `proc_instance`.
//!
//! The writer gives a new instance (and a new image name) its id in memory when its first row arrives, and
//! inserts the rows in the transaction that first commits one of its rows (a stage row or a seal), so a
//! committed process row never names an unknown instance and a crash leaves no instance without rows. The same
//! transactions raise `last_ts` to the last committed row of each instance; `first_ts` is the tick of its first
//! committed row. The parent instance is resolved as the instance of the parent PID created last at or before
//! the child (DEC-80 keeps image names only); an instance inserted later becomes the parent of the known
//! children it fits better, so the link follows the rule whatever order the instances arrive in. Instances that
//! never reached the top-N rows are not known, and their children keep only the parent PID.

use crate::damaged_key::{LeftRows, Why, change_row};
use crate::procs::{ProcTick, bounded_image};
use perfy_model::process::ProcessRow;
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap};

/// An instance known to the writer.
#[derive(Debug, Clone)]
struct Entry {
    /// Set until the instance row is committed.
    new: Option<NewInstance>,
    /// The committed `last_ts`, when known.
    committed_last: Option<Timestamp>,
    /// The last tick with a row of this instance in the open block.
    last_seen: Timestamp,
}

#[derive(Debug, Clone, Copy)]
struct NewInstance {
    pid: i64,
    create_time: i64,
    parent_pid: i64,
    image: i64,
}

/// The committed instances (`?2` their parent pid) that a new instance `?1` of that pid, created at `?3`, is the parent
/// of: created after it, and without a parent created after it.
const ADOPTED: &str = "parent_pid = ?2 AND create_time >= ?3 AND id <> ?1 \
     AND (parent IS NULL OR (SELECT p.create_time FROM proc_instance p \
     WHERE p.id = proc_instance.parent) < ?3)";

/// The adoption of one new instance (its id, pid and creation time) child by child: a child whose `parent` key differs
/// between its record and its index entry stays as it is and goes to `left` ([`crate::damaged_key`]).
fn adopt_by_row(
    conn: &Connection,
    new: (i64, i64, i64),
    left: &mut LeftRows,
) -> rusqlite::Result<()> {
    let children: Vec<i64> = conn
        .prepare(&format!("SELECT id FROM proc_instance WHERE {ADOPTED}"))?
        .query_map(new, |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut adopt = conn.prepare("UPDATE proc_instance SET parent = ?1 WHERE id = ?2")?;
    for child in children {
        if change_row(conn, &mut adopt, (new.0, child))?.is_none() {
            left.add(Why::KeyDiffers, "proc_instance", child);
        }
    }
    Ok(())
}

/// What a commit wrote, applied to the cache once the transaction committed.
#[derive(Debug, Default)]
pub struct CatalogueCommit {
    last: Vec<(i64, Timestamp)>,
    images: Vec<i64>,
    /// The instances whose damaged `parent` key kept them without their new parent (item 635).
    pub(crate) left: LeftRows,
}

/// The writer's cache of instances and images, and the inserts not yet committed.
#[derive(Debug, Default)]
pub struct ProcCatalogue {
    by_key: HashMap<(i64, i64), i64>,
    entries: HashMap<i64, Entry>,
    /// Image name → (id, committed).
    images: HashMap<String, (i64, bool)>,
    next_instance: Option<i64>,
    next_image: Option<i64>,
}

fn next_id(conn: &Connection, table: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        &format!("SELECT coalesce(max(id), 0) + 1 FROM {table}"),
        [],
        |r| r.get(0),
    )
}

impl ProcCatalogue {
    pub fn new() -> ProcCatalogue {
        ProcCatalogue::default()
    }

    /// The id of an image name, known or new (inserted with its first instance).
    fn image(&mut self, conn: &Connection, name: &str) -> rusqlite::Result<i64> {
        let name = bounded_image(name);
        if let Some((id, _)) = self.images.get(name) {
            return Ok(*id);
        }
        let stored: Option<i64> = conn
            .query_row("SELECT id FROM proc_image WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()?;
        let (id, committed) = match stored {
            Some(id) => (id, true),
            None => {
                let next = match self.next_image {
                    Some(n) => n,
                    None => next_id(conn, "proc_image")?,
                };
                self.next_image = Some(next + 1);
                (next, false)
            }
        };
        self.images.insert(name.to_owned(), (id, committed));
        Ok(id)
    }

    /// The instance id of `row`, seen at `tick`: known, stored, or new (inserted with its first committed row).
    /// `None` when the PID does not fit the store's range.
    pub fn intern(
        &mut self,
        conn: &Connection,
        row: &ProcessRow,
        tick: Timestamp,
    ) -> rusqlite::Result<Option<i64>> {
        let Ok(pid) = i64::try_from(row.pid) else {
            return Ok(None);
        };
        let key = (pid, row.create_time);
        if let Some(id) = self.by_key.get(&key).copied() {
            if let Some(e) = self.entries.get_mut(&id) {
                e.last_seen = e.last_seen.max(tick);
            }
            return Ok(Some(id));
        }
        // Item 635 (review intern-1, BC-3804): `last_ts` as `typed::time_of` takes it (a real at its floor; a value of
        // another type, which only a damaged file holds, as no committed time). Read with `get::<i64>`, a real there
        // failed this lookup, and with it every group-1 frame whose process section listed the instance, at every
        // tick until the raw retention deleted the instance (about a day; with no raw retention, for as long as the
        // process ran). The next commit's `UPDATE ... WHERE last_ts < ?2` writes the column as an integer again.
        let stored: Option<(i64, Option<i64>)> = conn
            .query_row(
                "SELECT id, last_ts FROM proc_instance WHERE pid = ?1 AND create_time = ?2",
                key,
                |r| Ok((r.get(0)?, crate::typed::integer_at(r, 1)?)),
            )
            .optional()?;
        let (id, entry) = match stored {
            Some((id, last)) => (
                id,
                Entry {
                    new: None,
                    committed_last: last.map(Timestamp::from_micros),
                    last_seen: tick,
                },
            ),
            None => {
                let image = self.image(conn, &row.image)?;
                let id = match self.next_instance {
                    Some(n) => n,
                    None => next_id(conn, "proc_instance")?,
                };
                self.next_instance = Some(id + 1);
                (
                    id,
                    Entry {
                        new: Some(NewInstance {
                            pid,
                            create_time: row.create_time,
                            parent_pid: i64::try_from(row.parent_pid).unwrap_or(0),
                            image,
                        }),
                        committed_last: None,
                        last_seen: tick,
                    },
                )
            }
        };
        self.by_key.insert(key, id);
        self.entries.insert(id, entry);
        Ok(Some(id))
    }

    /// Writes, inside the caller's transaction, the instances and images that `ticks` (the process rows this
    /// transaction commits) need, and raises `last_ts`. Apply the result with [`ProcCatalogue::committed`]
    /// once the transaction committed.
    pub fn write<'a>(
        &self,
        conn: &Connection,
        ticks: impl IntoIterator<Item = &'a ProcTick>,
    ) -> rusqlite::Result<CatalogueCommit> {
        let mut spans = Spans::new();
        for t in ticks {
            add_spans(&mut spans, t);
        }
        self.write_spans(conn, &spans)
    }

    /// [`ProcCatalogue::write`] from the first and the last tick of each instance's rows.
    pub fn write_spans(
        &self,
        conn: &Connection,
        spans: &Spans,
    ) -> rusqlite::Result<CatalogueCommit> {
        let mut commit = CatalogueCommit::default();
        let mut inserts: Vec<(i64, NewInstance, Timestamp, Timestamp)> = Vec::new();
        for (id, (first, last)) in spans {
            match self.entries.get(id) {
                Some(Entry { new: Some(n), .. }) => inserts.push((*id, *n, *first, *last)),
                Some(Entry {
                    committed_last: Some(known),
                    ..
                }) if known >= last => {}
                _ => {
                    conn.execute(
                        "UPDATE proc_instance SET last_ts = ?2 WHERE id = ?1 AND last_ts < ?2",
                        (id, last.micros()),
                    )?;
                    commit.last.push((*id, *last));
                }
            }
        }
        // Older instances first, so that a parent inserted in the same batch is found by its children.
        inserts.sort_by_key(|(id, n, _, _)| (n.create_time, *id));
        let mut insert_image = conn.prepare("INSERT INTO proc_image (id, name) VALUES (?1, ?2)")?;
        let mut insert = conn.prepare(
            "INSERT INTO proc_instance (id, pid, create_time, image, parent_pid, parent, first_ts, last_ts) \
             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT p.id FROM proc_instance p WHERE p.pid = ?5 \
             AND p.create_time <= ?3 ORDER BY p.create_time DESC LIMIT 1), ?6, ?7)",
        )?;
        let mut adopt = conn.prepare(&format!(
            "UPDATE proc_instance SET parent = ?1 WHERE {ADOPTED}"
        ))?;
        for (id, n, first, last) in inserts {
            if !commit.images.contains(&n.image)
                && let Some((name, _)) = self
                    .images
                    .iter()
                    .find(|(_, (image, committed))| *image == n.image && !committed)
            {
                insert_image.execute((n.image, name))?;
                commit.images.push(n.image);
            }
            insert.execute((
                id,
                n.pid,
                n.create_time,
                n.image,
                n.parent_pid,
                first.micros(),
                last.micros(),
            ))?;
            // Item 635 (review 635-robustness-1, BC-3931): the adoption updates `parent`, an indexed column, so a
            // damaged copy of that key in one child failed every stage commit and every seal that held the parent.
            // The child stays without its new parent (a link shown beside a process), the others are adopted.
            if change_row(conn, &mut adopt, (id, n.pid, n.create_time))?.is_none() {
                adopt_by_row(conn, (id, n.pid, n.create_time), &mut commit.left)?;
            }
            commit.last.push((id, last));
        }
        Ok(commit)
    }

    /// Applies a committed [`ProcCatalogue::write`].
    pub fn committed(&mut self, commit: CatalogueCommit) {
        for (id, last) in commit.last {
            if let Some(e) = self.entries.get_mut(&id) {
                e.new = None;
                e.committed_last = Some(e.committed_last.map_or(last, |k| k.max(last)));
            }
        }
        for image in commit.images {
            for (id, committed) in self.images.values_mut() {
                if *id == image {
                    *committed = true;
                }
            }
        }
    }

    /// Forgets the instances without a row at or after `oldest` (the oldest process tick left in the open
    /// block; `None`: the open block holds none). No row in memory names them, and committed ones are found
    /// again in the database. Committed images are forgotten too; the cache is rebuilt from use.
    pub fn evict(&mut self, oldest: Option<Timestamp>) {
        let keep = |e: &Entry| oldest.is_some_and(|o| e.last_seen >= o);
        self.entries.retain(|_, e| keep(e));
        let entries = &self.entries;
        self.by_key.retain(|_, id| entries.contains_key(id));
        let pending: Vec<i64> = entries
            .values()
            .filter_map(|e| e.new.map(|n| n.image))
            .collect();
        self.images
            .retain(|_, (id, committed)| !*committed || pending.contains(id));
    }

    /// Forgets every committed instance and image (after retention, which may delete them); instances
    /// still waiting for their first commit are kept.
    pub fn forget_committed(&mut self) {
        self.entries.retain(|_, e| e.new.is_some());
        let entries = &self.entries;
        self.by_key.retain(|_, id| entries.contains_key(id));
        self.images.retain(|_, (_, committed)| !*committed);
    }

    /// The image ids of the instances not committed yet (their rows name these ids; the history retention keeps
    /// them, #87).
    pub fn pending_images(&self) -> std::collections::BTreeSet<i64> {
        self.entries
            .values()
            .filter_map(|e| e.new.map(|n| n.image))
            .collect()
    }

    /// Instances in the cache (for tests and status).
    pub fn cached(&self) -> usize {
        self.entries.len()
    }
}

/// The first and the last tick of each instance's rows, by instance id.
pub type Spans = BTreeMap<i64, (Timestamp, Timestamp)>;

/// Adds the rows of `t` to `spans`.
pub fn add_spans(spans: &mut Spans, t: &ProcTick) {
    for r in &t.rows {
        spans
            .entry(r.instance)
            .and_modify(|(first, last)| {
                *first = (*first).min(t.tick);
                *last = (*last).max(t.tick);
            })
            .or_insert((t.tick, t.tick));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Access, open};
    use crate::procs::{ProcOther, ProcRow};
    use perfy_testkit::TestDir;
    use std::sync::Arc;

    fn row(pid: u64, create_time: i64, parent_pid: u64, image: &str) -> ProcessRow {
        ProcessRow {
            pid,
            create_time,
            parent_pid,
            image: Arc::from(image),
            cpu_time: Some(1),
            working_set: 0,
            private_bytes: 0,
            io_read_bytes: None,
            io_write_bytes: None,
            threads: 1,
            max_thread_busy: None,
            busiest_thread_id: None,
            saturated_threads: 0,
            gpu: None,
            session: None,
            in_run: false,
            run_render: false,
        }
    }

    fn tick(t: i64, ids: &[i64]) -> ProcTick {
        ProcTick {
            tick: Timestamp::from_micros(t),
            other: ProcOther::default(),
            rows: ids
                .iter()
                .map(|&instance| ProcRow {
                    instance,
                    cpu_time: None,
                    working_set: 0,
                    private_bytes: 0,
                    io_read: None,
                    io_write: None,
                    gpu: None,
                    in_run: false,
                    run_render: false,
                })
                .collect(),
            foreground: None,
        }
    }

    fn commit(c: &mut ProcCatalogue, conn: &Connection, ticks: &[ProcTick]) {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
                .expect("tx");
        let done = c.write(&tx, ticks).expect("write");
        tx.commit().expect("commit");
        c.committed(done);
    }

    /// (pid, parent pid, parent's pid, image, first, last) of every stored instance.
    fn instances(conn: &Connection) -> Vec<(i64, i64, Option<i64>, String, i64, i64)> {
        let mut st = conn
            .prepare(
                "SELECT i.pid, i.parent_pid, p.pid, g.name, i.first_ts, i.last_ts FROM proc_instance i \
                 JOIN proc_image g ON g.id = i.image LEFT JOIN proc_instance p ON p.id = i.parent ORDER BY i.id",
            )
            .expect("prepare");
        st.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows")
    }

    #[test]
    fn instances_and_images_are_interned_and_committed_with_their_rows() {
        let dir = TestDir::new("proc-catalogue-intern");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut c = ProcCatalogue::new();
        let t = Timestamp::from_micros;
        let a = c
            .intern(&conn, &row(100, 5, 4, "cargo.exe"), t(1))
            .expect("a");
        let b = c
            .intern(&conn, &row(200, 6, 100, "rustc.exe"), t(1))
            .expect("b");
        let again = c
            .intern(&conn, &row(100, 5, 4, "cargo.exe"), t(2))
            .expect("again");
        assert_eq!(a, again);
        let reused = c
            .intern(&conn, &row(100, 9, 4, "cargo.exe"), t(2))
            .expect("reused PID");
        assert_ne!(a, reused, "a reused PID is a new instance");
        let (a, b, reused) = (a.expect("id"), b.expect("id"), reused.expect("id"));
        assert!(instances(&conn).is_empty(), "nothing before a commit");
        commit(&mut c, &conn, &[tick(1, &[a, b]), tick(2, &[a, reused])]);
        assert_eq!(
            instances(&conn),
            [
                (100, 4, None, "cargo.exe".to_owned(), 1, 2),
                (200, 100, Some(100), "rustc.exe".to_owned(), 1, 1),
                (100, 4, None, "cargo.exe".to_owned(), 2, 2),
            ]
        );
        let images: i64 = conn
            .query_row("SELECT count(*) FROM proc_image", [], |r| r.get(0))
            .expect("images");
        assert_eq!(images, 2, "one row per image name");
        // A later commit raises last_ts only.
        c.intern(&conn, &row(200, 6, 100, "rustc.exe"), t(9))
            .expect("b");
        commit(&mut c, &conn, &[tick(9, &[b])]);
        assert_eq!(instances(&conn)[1].5, 9);
        // After eviction the instance is found in the database again, with the same id.
        c.evict(None);
        assert_eq!(c.cached(), 0);
        assert_eq!(
            c.intern(&conn, &row(200, 6, 100, "rustc.exe"), t(10))
                .expect("b"),
            Some(b)
        );
        assert_eq!(
            c.intern(&conn, &row(u64::MAX, 6, 100, "x.exe"), t(10))
                .expect("out of range"),
            None
        );
    }

    /// The parent is the parent PID's instance created last at or before the child, whichever arrives first.
    #[test]
    fn parents_follow_the_creation_rule_in_any_arrival_order() {
        let dir = TestDir::new("proc-catalogue-parents");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut c = ProcCatalogue::new();
        let t = Timestamp::from_micros;
        // The child (created at 50) arrives first; its parent PID 10 has two instances: created at 20 (the
        // parent) and at 60 (a reuse after the child was created).
        let child = c
            .intern(&conn, &row(30, 50, 10, "rustc.exe"), t(1))
            .expect("child")
            .expect("id");
        commit(&mut c, &conn, &[tick(1, &[child])]);
        let reuse = c
            .intern(&conn, &row(10, 60, 4, "svchost.exe"), t(2))
            .expect("reuse")
            .expect("id");
        commit(&mut c, &conn, &[tick(2, &[reuse])]);
        assert_eq!(instances(&conn)[0].2, None, "the reuse is not the parent");
        let old = c
            .intern(&conn, &row(10, 20, 4, "cargo.exe"), t(3))
            .expect("old")
            .expect("id");
        let older = c
            .intern(&conn, &row(10, 1, 4, "cmd.exe"), t(3))
            .expect("older")
            .expect("id");
        commit(&mut c, &conn, &[tick(3, &[old, older])]);
        let parent: Option<i64> = conn
            .query_row(
                "SELECT p.create_time FROM proc_instance i JOIN proc_instance p ON p.id = i.parent WHERE i.id = ?1",
                [child],
                |r| r.get(0),
            )
            .expect("parent");
        assert_eq!(parent, Some(20));
    }
}
