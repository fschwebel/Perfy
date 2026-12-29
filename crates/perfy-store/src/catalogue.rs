//! Series catalogue: metrics, entities, sample groups and series, append-only.
//!
//! Registering is idempotent: the same series description returns the same [`SeriesId`] across restarts.
//! A description that contradicts what is stored (another unit, kind, resolution, counter width or sample
//! group for an existing series; another period for a group) is refused, because the stored samples would
//! then be read with the wrong meaning. The catalogue epoch is the number of series; it grows when a series
//! is added, so clients can refetch the catalogue only when it changed.

use crate::db::DbError;
use perfy_model::frame::GroupId;
use perfy_model::identity::{SeriesDesc, SeriesId};
use perfy_model::time::Timestamp;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug)]
pub enum CatalogueError {
    Db(DbError),
    /// The description contradicts the stored one (what differs, and the key).
    Conflict {
        what: &'static str,
        key: String,
    },
}

impl fmt::Display for CatalogueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CatalogueError::Db(e) => write!(f, "{e}"),
            CatalogueError::Conflict { what, key } => {
                write!(f, "{what} differs from the stored catalogue for {key}")
            }
        }
    }
}

impl CatalogueError {
    /// The SQLite error it wraps, at any depth (`None`: another error; BC-2987).
    pub fn sqlite(&self) -> Option<&rusqlite::Error> {
        match self {
            CatalogueError::Db(e) => e.sqlite(),
            CatalogueError::Conflict { .. } => None,
        }
    }
}

impl std::error::Error for CatalogueError {}

impl From<rusqlite::Error> for CatalogueError {
    fn from(e: rusqlite::Error) -> Self {
        CatalogueError::Db(DbError::Sqlite(e))
    }
}

/// One stored series.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesEntry {
    pub id: SeriesId,
    pub metric: String,
    pub entity: String,
    pub source: String,
    pub unit: u8,
    pub kind: u8,
    /// SI value of one LSB.
    pub scale: f64,
    pub counter_bits: Option<u8>,
    pub group: GroupId,
    /// The first committed tick at which the series has a sample that is valid or flagged (kept after
    /// retention deletes that sample).
    pub first_ts: Option<Timestamp>,
    /// The last committed tick at which the series has a sample that is valid or flagged.
    pub last_ts: Option<Timestamp>,
}

/// The `first_ts` and `last_ts` of a series: the first and the last committed tick (stage row or sealed
/// block) at which it has a sample that is valid or flagged. Ticks at which a series has no sample (it was
/// missing from the frame, or invalid without a flag) do not count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SeriesSpan {
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
}

impl SeriesSpan {
    /// The span grown to cover `[first, last]`.
    pub fn cover(self, first: Timestamp, last: Timestamp) -> SeriesSpan {
        SeriesSpan {
            first: Some(self.first.map_or(first, |f| f.min(first))),
            last: Some(self.last.map_or(last, |l| l.max(last))),
        }
    }
}

/// Registers a sample group, or checks that the stored one has the same name and period.
pub fn register_group(
    conn: &Connection,
    id: GroupId,
    name: &str,
    period_us: i64,
) -> Result<(), CatalogueError> {
    let stored: Option<(String, i64)> = conn
        .query_row(
            "SELECT name, period_us FROM sample_group WHERE id = ?1",
            [i64::from(id.0)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match stored {
        None => {
            conn.execute(
                "INSERT INTO sample_group (id, name, period_us) VALUES (?1, ?2, ?3)",
                (i64::from(id.0), name, period_us),
            )?;
            Ok(())
        }
        Some((n, p)) if n == name && p == period_us => Ok(()),
        Some(_) => Err(CatalogueError::Conflict {
            what: "name or period",
            key: format!("sample group {}", id.0),
        }),
    }
}

/// A revision of the catalogue's series descriptions as the writer of this process changes them (item 258, P-F12
/// of the 0.2.4 audit): [`crate::writer::Writer`] advances it after each registration that added a series row,
/// and after one that failed. The rows a series description is read from (`series` with its `metric` and
/// `entity`) are otherwise never deleted or changed in a field of the description: the only other writes to them
/// are the stored span of a series ([`extend_spans`]), the last-seen time of an entity and the rollup parameters
/// of a metric ([`set_rollup_params`]); retention, compaction and the relabel delete and rewrite chunk, rollup
/// and label rows only. Within one writer (one per data directory, held by the host's lock), an unchanged value
/// of the same revision therefore means unchanged descriptions; the value starts at 0 for each writer, so a
/// holder compares the revision itself ([`Revision::is`]) as well. Code that ever changes or deletes those rows
/// calls [`Revision::advance`] after its commit.
#[derive(Debug, Clone, Default)]
pub struct Revision(Arc<AtomicU64>);

impl Revision {
    /// The current value; read it before the read of the catalogue it identifies.
    pub fn value(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    /// Whether `other` is this revision (the same writer's), not only an equal value.
    pub fn is(&self, other: &Revision) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Records a change of the catalogue, after the transaction that made it has committed (or failed).
    pub fn advance(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
}

/// Registers a series (and its metric and entity if new) and returns its id; `now` updates the entity's
/// last-seen time.
pub fn register_series(
    conn: &Connection,
    desc: &SeriesDesc,
    group: GroupId,
    now: Timestamp,
) -> Result<SeriesId, CatalogueError> {
    register(conn, desc, group, now).map(|(id, _)| id)
}

/// [`register_series`], and whether it added the series row.
pub(crate) fn register(
    conn: &Connection,
    desc: &SeriesDesc,
    group: GroupId,
    now: Timestamp,
) -> Result<(SeriesId, bool), CatalogueError> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let metric_name = desc.key.metric.as_str();
    let key_text = format!(
        "{metric_name} / {} / {}",
        desc.key.entity.as_str(),
        desc.key.source.as_str()
    );
    let unit = i64::from(desc.unit.code());
    let kind = desc.kind as i64;

    let metric: Option<(i64, i64, i64)> = tx
        .query_row(
            "SELECT id, unit, kind FROM metric WHERE name = ?1",
            [metric_name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let metric_id = match metric {
        Some((id, u, k)) if u == unit && k == kind => id,
        Some(_) => {
            return Err(CatalogueError::Conflict {
                what: "unit or kind of the metric",
                key: key_text,
            });
        }
        None => {
            tx.execute(
                "INSERT INTO metric (name, unit, kind) VALUES (?1, ?2, ?3)",
                (metric_name, unit, kind),
            )?;
            tx.last_insert_rowid()
        }
    };

    let entity_key = desc.key.entity.as_str();
    // Item 635 (BC-3804): a stored `last_seen` that is not an integer is replaced, where `max` kept a text (SQLite
    // orders it after every number) or a larger real, which the STRICT column refused, so the registration of the
    // series failed at every start.
    tx.execute(
        "INSERT INTO entity (stable_key, first_seen, last_seen) VALUES (?1, ?2, ?2) \
         ON CONFLICT (stable_key) DO UPDATE SET last_seen = CASE WHEN typeof(last_seen) = 'integer' \
         THEN max(last_seen, excluded.last_seen) ELSE excluded.last_seen END",
        (entity_key, now.micros()),
    )?;
    let entity_id: i64 = tx.query_row(
        "SELECT id FROM entity WHERE stable_key = ?1",
        [entity_key],
        |r| r.get(0),
    )?;

    let scale = desc.resolution.lsb();
    let bits = desc.counter_bits.map(i64::from);
    let source = desc.key.source.as_str();
    let stored: Option<(i64, f64, Option<i64>, i64)> = tx
        .query_row(
            "SELECT id, scale, counter_bits, sample_group FROM series \
             WHERE metric = ?1 AND entity = ?2 AND source = ?3",
            (metric_id, entity_id, source),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (id, added) =
        match stored {
            Some((id, s, b, g)) => {
                if s != scale || b != bits || g != i64::from(group.0) {
                    return Err(CatalogueError::Conflict {
                        what: "resolution, counter width or sample group of the series",
                        key: key_text,
                    });
                }
                (id, false)
            }
            None => {
                tx.execute(
                "INSERT INTO series (metric, entity, source, sample_group, scale, counter_bits) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (metric_id, entity_id, source, i64::from(group.0), scale, bits),
            )?;
                (tx.last_insert_rowid(), true)
            }
        };
    tx.commit()?;
    let id = u32::try_from(id).map_err(|_| CatalogueError::Conflict {
        what: "series id range",
        key: key_text,
    })?;
    Ok((SeriesId(id), added))
}

/// Every stored series, by id.
pub fn load(conn: &Connection) -> Result<Vec<SeriesEntry>, CatalogueError> {
    let mut statement = conn.prepare(
        "SELECT s.id, m.name, e.stable_key, s.source, m.unit, m.kind, s.scale, s.counter_bits, \
         s.sample_group, s.first_ts, s.last_ts FROM series s JOIN metric m ON m.id = s.metric \
         JOIN entity e ON e.id = s.entity ORDER BY s.id",
    )?;
    let rows = statement
        .query_map([], |r| {
            Ok((
                SeriesEntry {
                    id: SeriesId(r.get(0)?),
                    metric: r.get(1)?,
                    entity: r.get(2)?,
                    source: r.get(3)?,
                    unit: r.get(4)?,
                    kind: r.get(5)?,
                    scale: r.get(6)?,
                    counter_bits: r.get(7)?,
                    group: GroupId(r.get(8)?),
                    first_ts: None,
                    last_ts: None,
                },
                StoredTime::of(r.get_ref(9)?),
                StoredTime::of(r.get_ref(10)?),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(mut entry, first, last)| {
            let span = resolved_span(conn, entry.id, first, last)?;
            entry.first_ts = span.first;
            entry.last_ts = span.last;
            Ok(entry)
        })
        .collect()
}

/// The stored span of a series (both `None` for an unknown series; each time read as `catalogue::load` reads it).
pub fn series_span(conn: &Connection, id: SeriesId) -> Result<SeriesSpan, CatalogueError> {
    let span = conn
        .query_row(
            "SELECT first_ts, last_ts FROM series WHERE id = ?1",
            [i64::from(id.0)],
            |r| Ok((StoredTime::of(r.get_ref(0)?), StoredTime::of(r.get_ref(1)?))),
        )
        .optional()?;
    let Some((first, last)) = span else {
        return Ok(SeriesSpan::default());
    };
    Ok(resolved_span(conn, id, first, last)?)
}

/// A stored `series.first_ts` or `last_ts`: an integer, NULL (no sample committed yet), or a value of another type,
/// which only a damaged file holds (a real after one flipped bit of the serial type, a text, a blob).
#[derive(Debug, Clone, Copy)]
enum StoredTime {
    Known(Option<i64>),
    Damaged,
}

impl StoredTime {
    fn of(v: rusqlite::types::ValueRef<'_>) -> StoredTime {
        use rusqlite::types::ValueRef;
        match v {
            ValueRef::Integer(t) => StoredTime::Known(Some(t)),
            ValueRef::Null => StoredTime::Known(None),
            ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => StoredTime::Damaged,
        }
    }
}

/// The span of series `id` from its stored times, a time that is not an integer derived from the series' stored rows
/// ([`derived_span`]).
///
/// Item 635 (BC-3804, review 635-correctness-1): such a time is not taken at the floor of a real. One flipped
/// serial-type bit (6 to 7) turns a time of about 1.79e15 µs into a real of about 8.8e-309, whose floor is 0: the
/// writer's spans then held 1970-01-01 as the series' first time, `extend_spans` wrote it back as an integer, and
/// `min` kept it for good (the label rebuilds and the advice then read the series from 1970).
fn resolved_span(
    conn: &Connection,
    id: SeriesId,
    first: StoredTime,
    last: StoredTime,
) -> rusqlite::Result<SeriesSpan> {
    let derived = match (first, last) {
        (StoredTime::Known(_), StoredTime::Known(_)) => (None, None),
        _ => derived_span(conn, id)?,
    };
    let pick = |stored: StoredTime, derived: Option<i64>| match stored {
        StoredTime::Known(t) => t,
        StoredTime::Damaged => derived,
    };
    Ok(SeriesSpan {
        first: pick(first, derived.0).map(Timestamp::from_micros),
        last: pick(last, derived.1).map(Timestamp::from_micros),
    })
}

/// The first and last times of series `id` as its stored rows give them, in place of stored times that are not
/// integers: the starts of its earliest and of its latest raw chunk or rollup day (starts that are integers; `None`
/// when it has none). Each is at or before the true time by less than a day (the first while the series' first stored
/// data is still kept), and the writer's next commit of the series raises the last to its tick (`extend_spans`
/// replaces a stored time that is not an integer with the writer's span, which starts from these). Read only for a
/// damaged row; `level IN (60, 3600)` lets the rollup search use its index.
fn derived_span(conn: &Connection, id: SeriesId) -> rusqlite::Result<(Option<i64>, Option<i64>)> {
    conn.query_row(
        "SELECT min(t), max(t) FROM (\
         SELECT block_start AS t FROM raw_chunk WHERE series = ?1 AND typeof(block_start) = 'integer' \
         UNION ALL SELECT day FROM rollup WHERE level IN (60, 3600) AND series = ?1 \
         AND typeof(day) = 'integer')",
        [i64::from(id.0)],
        |r| {
            Ok((
                crate::typed::integer_at(r, 0)?,
                crate::typed::integer_at(r, 1)?,
            ))
        },
    )
}

/// Grows the stored spans of series to cover the given spans (the earlier first and the later last win),
/// with one prepared statement, in the caller's transaction.
pub(crate) fn extend_spans(
    conn: &Connection,
    spans: &[(SeriesId, SeriesSpan)],
) -> rusqlite::Result<()> {
    if spans.is_empty() {
        return Ok(());
    }
    // Item 635 (BC-3804): a stored time that is not an integer (NULL included) is replaced, where `min` and `max`
    // could keep a real or a text, which the STRICT column refused, so every later stage commit and seal failed. The
    // spans given grow the writer's spans, which hold such a time as `catalogue::load` derived it (`derived_span`).
    let mut update = conn.prepare(
        "UPDATE series SET \
         first_ts = CASE WHEN typeof(first_ts) = 'integer' THEN min(first_ts, ?2) ELSE ?2 END, \
         last_ts = CASE WHEN typeof(last_ts) = 'integer' THEN max(last_ts, ?3) ELSE ?3 END WHERE id = ?1",
    )?;
    for (id, span) in spans {
        if let (Some(first), Some(last)) = (span.first, span.last) {
            update.execute((i64::from(id.0), first.micros(), last.micros()))?;
        }
    }
    Ok(())
}

/// One stored sample group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEntry {
    pub id: GroupId,
    pub name: String,
    pub period_us: i64,
}

/// Every stored sample group, by id.
pub fn load_groups(conn: &Connection) -> Result<Vec<GroupEntry>, CatalogueError> {
    let mut statement = conn.prepare("SELECT id, name, period_us FROM sample_group ORDER BY id")?;
    let entries = statement
        .query_map([], |r| {
            Ok(GroupEntry {
                id: GroupId(r.get(0)?),
                name: r.get(1)?,
                period_us: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(entries)
}

/// Sets a metric's rollup parameters (hot threshold and histogram edges, SI values). They apply to the
/// rollups computed from then on; each rollup blob records the parameters it was computed with.
pub fn set_rollup_params(
    conn: &Connection,
    metric: &str,
    params: &crate::rollup::RollupParams,
) -> Result<(), CatalogueError> {
    params.validate().map_err(|what| CatalogueError::Conflict {
        what,
        key: metric.to_owned(),
    })?;
    let edges = (!params.edges.is_empty()).then(|| crate::rollup::edges_to_blob(&params.edges));
    let changed = conn.execute(
        "UPDATE metric SET hot_threshold = ?1, histogram_edges = ?2 WHERE name = ?3",
        (params.hot_threshold, edges, metric),
    )?;
    if changed == 0 {
        return Err(CatalogueError::Conflict {
            what: "unknown metric",
            key: metric.to_owned(),
        });
    }
    Ok(())
}

/// The catalogue epoch: the number of series (the catalogue is append-only).
pub fn epoch(conn: &Connection) -> Result<u64, CatalogueError> {
    let n: i64 = conn.query_row("SELECT count(*) FROM series", [], |r| r.get(0))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Access, open};
    use perfy_model::identity::{EntityKey, MetricName, SeriesKey, SeriesKind, SourceName};
    use perfy_model::units::{Resolution, Unit};
    use perfy_testkit::TestDir;

    fn desc(metric: &str, entity: EntityKey, source: &str, lsb: f64) -> SeriesDesc {
        SeriesDesc {
            key: SeriesKey {
                metric: MetricName::new(metric).expect("metric"),
                entity,
                source: SourceName::new(source).expect("source"),
            },
            unit: Unit::Celsius,
            kind: SeriesKind::Gauge,
            resolution: Resolution::new(lsb).expect("resolution"),
            counter_bits: None,
        }
    }

    fn t(us: i64) -> Timestamp {
        Timestamp::from_micros(us)
    }

    #[test]
    fn registering_is_idempotent_across_restarts() {
        let dir = TestDir::new("catalogue-idempotent");
        let path = dir.join("perfy.db");
        let a = desc("cpu.temperature", EntityKey::cpu_package(0), "rmsdk", 0.1);
        let b = desc("cpu.temperature", EntityKey::cpu_ccd(0, 1), "rmsdk", 0.1);
        let (id_a, id_b) = {
            let conn = open(&path, Access::ReadWrite).expect("open");
            register_group(&conn, GroupId(1), "1 Hz", 1_000_000).expect("group");
            let id_a = register_series(&conn, &a, GroupId(1), t(10)).expect("a");
            let id_b = register_series(&conn, &b, GroupId(1), t(10)).expect("b");
            assert_ne!(id_a, id_b);
            assert_eq!(
                register_series(&conn, &a, GroupId(1), t(20)).expect("a again"),
                id_a
            );
            assert_eq!(epoch(&conn).expect("epoch"), 2);
            (id_a, id_b)
        };
        let conn = open(&path, Access::ReadWrite).expect("reopen");
        register_group(&conn, GroupId(1), "1 Hz", 1_000_000).expect("same group");
        assert_eq!(
            register_series(&conn, &b, GroupId(1), t(30)).expect("b after restart"),
            id_b
        );
        assert_eq!(epoch(&conn).expect("epoch"), 2);
        let entries = load(&conn).expect("load");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, id_a);
        assert_eq!(entries[0].entity, "cpu/pkg0");
        assert_eq!(entries[0].scale, 0.1);
        let last_seen: i64 = conn
            .query_row(
                "SELECT last_seen FROM entity WHERE stable_key = 'cpu/pkg0/ccd1'",
                [],
                |r| r.get(0),
            )
            .expect("last seen");
        assert_eq!(last_seen, 30);
    }

    /// Item 258: the writer's catalogue revision advances for a series it adds and for a registration that fails,
    /// never for a series the catalogue holds; a writer opened again has a revision of its own.
    #[test]
    fn the_writers_catalogue_revision_advances_when_a_series_is_added() {
        let dir = TestDir::new("catalogue-revision");
        let path = dir.join("perfy.db");
        let a = desc("cpu.temperature", EntityKey::cpu_package(0), "rmsdk", 0.1);
        let b = desc("cpu.temperature", EntityKey::cpu_ccd(0, 1), "rmsdk", 0.1);
        let mut w = crate::writer::Writer::new(
            open(&path, Access::ReadWrite).expect("open"),
            crate::writer::StagePolicy::default(),
        );
        crate::testutil::no_flush(&w);
        w.register_group(GroupId(1), "1 Hz", 1_000_000)
            .expect("group");
        let revision = w.catalogue_revision();
        let mut values = vec![revision.value()];
        w.register_series(&a, GroupId(1), t(1)).expect("a");
        values.push(revision.value());
        w.register_series(&a, GroupId(1), t(2)).expect("a again");
        values.push(revision.value());
        w.register_series(&b, GroupId(1), t(3)).expect("b");
        values.push(revision.value());
        let mut conflict = b.clone();
        conflict.resolution = Resolution::new(1.0).expect("resolution");
        assert!(w.register_series(&conflict, GroupId(1), t(4)).is_err());
        values.push(revision.value());
        drop(w);
        let again = crate::writer::Writer::new(
            open(&path, Access::ReadWrite).expect("reopen"),
            crate::writer::StagePolicy::default(),
        );
        crate::testutil::no_flush(&again);
        assert_eq!(
            (values, revision.is(&again.catalogue_revision())),
            (vec![0, 1, 1, 2, 3], false)
        );
    }

    #[test]
    fn contradicting_descriptions_are_refused() {
        let dir = TestDir::new("catalogue-conflict");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        register_group(&conn, GroupId(1), "1 Hz", 1_000_000).expect("group");
        register_group(&conn, GroupId(2), "10 Hz", 100_000).expect("group 2");
        assert!(
            register_group(&conn, GroupId(1), "1 Hz", 500_000).is_err(),
            "period changed"
        );
        let base = desc(
            "gpu.temperature",
            EntityKey::chip("kraken").expect("chip"),
            "hid",
            0.1,
        );
        register_series(&conn, &base, GroupId(1), t(1)).expect("base");

        let mut other_unit = base.clone();
        other_unit.unit = Unit::Watt;
        let mut other_resolution = base.clone();
        other_resolution.resolution = Resolution::new(1.0).expect("resolution");
        let mut other_bits = base.clone();
        other_bits.counter_bits = Some(32);
        for (name, d, g) in [
            ("unit", &other_unit, GroupId(1)),
            ("resolution", &other_resolution, GroupId(1)),
            ("counter bits", &other_bits, GroupId(1)),
            ("group", &base, GroupId(2)),
        ] {
            assert!(
                matches!(
                    register_series(&conn, d, g, t(2)),
                    Err(CatalogueError::Conflict { .. })
                ),
                "{name}"
            );
        }
        assert_eq!(epoch(&conn).expect("epoch"), 1, "nothing was added");
    }

    #[test]
    fn a_series_needs_a_registered_group() {
        let dir = TestDir::new("catalogue-group");
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let d = desc("mem.used", EntityKey::memory(), "ntqsi", 1_048_576.0);
        assert!(register_series(&conn, &d, GroupId(9), t(1)).is_err());
        assert_eq!(
            epoch(&conn).expect("epoch"),
            0,
            "the transaction was rolled back"
        );
    }
}
