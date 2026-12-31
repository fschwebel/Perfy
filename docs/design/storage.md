# Storage: SQLite store, codecs, rollups and retention

Perfy keeps its samples in one SQLite database that only the collector reads and writes: quantised integer values in
per-series chunks compressed with the in-house FOR64 codec, sealed every 4 h, compacted daily, rolled up to 1-min and
1-h tiers and pruned by the history size chosen in Settings (§10). This document fixes the SQLite build and settings,
write path, blob and codec formats, compression targets, rollups, retention, queries, robustness, exports and the M2c
capture and format freeze.

Status: v1, format frozen at M2c, schema version 3; checked against the code 2026-12-31 (0.3.485)

Sources: approved plan §3, §4.4; detailed plan §3.3; storage research and critic (`wf_79bd1fb9-077`); design review A4,
A9, VR-07, VR-08, PA-10 (`wf_e72bb429-52a`); security review DEP-1, DEP-3 (`wf_e7219b8e-765`). Where they differ, the
approved plan wins: the in-house FOR64 codec replaces pco, and the collector is the only database reader (the storage
research's read-only file access by users is not used). Related documents: [architecture.md](architecture.md)
(folders and DACLs), [sensors.md](sensors.md) (sources, time base, identity), [ipc.md](ipc.md) (queries and exports
over the UI pipe), [analytics.md](analytics.md) (per-second records, label rollups),
[../security/dependencies.md](../security/dependencies.md).

## 1. Overview

- File: `C:\ProgramData\Perfy\data\perfy.db` (with `-wal` and `-shm`) since the M2c format freeze (the development
  store was `perfy.v0.db`; a host or `migrate` that finds only that file moves it, §13). It lives on C: (the system drive): the
  service's data folder is the fixed path `C:\ProgramData\Perfy\data` (`perfy-collector` `layout.rs`), never
  configured. The console host's `--data-dir` must be an absolute path on a local drive that is not a reparse point
  (`datadir::prepare`); no check reads the drive's medium, so an HDD data directory is accepted (HDD-DOCS, code
  searched 2026-11-03). Keep a console host's data off an SMR disk.
- Next to it, `settings.toml` holds the history size chosen in Settings, a shortening's grace and whether recording
  is stopped (#87, #88); the collector writes it atomically and falls back to Keep summaries with recording on
  when it is rejected ([architecture.md](architecture.md) §4, "Service settings").
- Crate `perfy-store` (dependencies: `perfy-model`, `rusqlite`).
- One writer: the collector's writer thread owns the only write connection. The collector's query pool reads. Clients
  never open the file: users have no access to `C:\ProgramData\Perfy`, and every read goes through the UI pipe
  ([ipc.md](ipc.md) §6). The collector's own commands `query`, `doctor` and `diagnostics` open the file read-only, and
  `migrate` writes it while no host runs on it (§13). Data newer than the last stage commit reaches clients from the
  live ring only.
- One database file: in WAL mode, ATTACHed databases are atomic per file only.
- Console host: `--data-dir <dir>` with an owner-only DACL ([architecture.md](architecture.md) §5).
- A single file means a logic bug can damage everything; mitigations: a CRC32C per blob, quarantine of the rows that do
  not decode (§14) and the daily check of the keys of the block tables (§10). `PRAGMA quick_check` runs only in
  `perfy-collector doctor`, and on the quarantine table in the step to schema v3 (§13); no copy of the store is made.

## 2. SQLite build and connection settings

- `rusqlite` 0.41.1 with `default-features = false, features = ["bundled"]` → `libsqlite3-sys` 0.39.1, bundled SQLite
  3.54.1 (since item 351, 2026-11-19; 0.40.2, 0.38.2 and 3.53.2 before). No statement cache: the 1 Hz writer
  prepares its statements per use. Not used: the default features (`cache`, `ffi-sqlite-wasm-rs`, which add
  hashlink, hashbrown, foldhash and an 18-crate wasm subtree to Cargo.lock) and the `session` / `preupdate_hook`
  features (they need build-time bindgen and libclang). The collector's shipped tree is 13 crates with no proc-macro.
- Settings on every connection (`db.rs`), each read back: `SQLITE_DBCONFIG_DEFENSIVE` on; the trusted schema, writable
  schema, triggers, views, double-quoted string literals and the creation or writing of attached databases off; foreign
  keys on; `cell_size_check=ON`, `temp_store=MEMORY`, `mmap_size=0` and a busy timeout of 1 s (`db::BUSY_TIMEOUT`). A
  writing connection also sets `journal_mode=WAL` and `synchronous=FULL` and refuses the database when they read back
  otherwise (tested); a reading one sets `query_only=ON`.
- Planner statistics (item 632, BC-3800, DEC-261). The store never runs `ANALYZE` or `PRAGMA optimize`, and the costs
  stated for its statements (analytics.md §11.3, §11 here, the threat model) assume the plans SQLite makes without
  statistics: each statement on its index, in its order. Another program can write them into the file (an
  administrator's `ANALYZE`, or an SQLite tool that runs `PRAGMA optimize` when it closes). SQLite then loads
  `sqlite_stat1` and `sqlite_stat4` with the schema on every connection, and a statement may take another index, a scan
  or a sort: with a `sqlite_stat1` row that marked `episode_end` unordered, the relabel's delete of 2,000 rows in batches
  of 64 ran 16,608 full-scan steps and 64 sorts, none without it. Perfy leaves them where they are: every open, read and
  write goes on. The writer thread looks for them in its first maintenance pass of each UTC day (`db::planner_statistics`,
  one search of the schema) and the host logs one Warn line that names the tables and says that reads may take longer.
  They are not removed, since a sound removal needs a check of the whole file first (`PRAGMA quick_check`, about 2 ms per
  MiB with the file in the OS cache) on the thread that records: a damaged or planted row of `sqlite_schema` can give
  such a table a root page of another table, whose pages the `DROP TABLE` would free.
- The schema check (`db::schema_objects`) compares the type, the name and the SQL text of every object but SQLite's own
  (names that start with `sqlite_`), and refuses an index with an SQL text under such a name, which SQLite never creates
  and which would serve the store's reads (item 632, BC-3801). It reads nothing else of SQLite's own rows, so no
  damaged bit in the type or the table name of an automatic index's row fails an open
  (`db::tests::a_damaged_bit_in_the_schema_row_of_an_automatic_index_fails_no_open`).
- Sizes: `page_size` 4096 and `wal_autocheckpoint` 1000 (pages) are the bundled build's defaults
  (`tests/golden/sqlite-build.txt`); `journal_size_limit` is set to 64 MiB on every writing connection and read back
  (`db::JOURNAL_SIZE_LIMIT`, R476-B6, 2026-12-06; before, no code set it, and the `-wal` file kept the largest size it
  ever reached, the build's default being -1); SQLite truncates the log to it when the log restarts after a checkpoint,
  so readers that hold a snapshot long enough to starve the checkpoints still let it grow until they let go
  (`writing_connections_limit_the_log_they_keep`). The page cache is 2,000 KiB on a writing connection
  (`db::WRITER_CACHE_KIB`) and 512 KiB on a reading one (`db::READER_CACHE_KIB`).
- `auto_vacuum=INCREMENTAL`, set before the first table is created, because the daily job runs an incremental vacuum
  (§10). The research had proposed `auto_vacuum=NONE` with VACUUM only on request.
- A request of the query pool holds one read transaction while its view is open (§11), and its statements are
  interrupted when it times out. Readers that never finish would starve checkpoints and grow the WAL.
- Why `synchronous=FULL`: the WAL is synced at every commit. With NORMAL only checkpoints sync, and a BSOD or power loss
  could roll back everything since the last checkpoint (about 1000 pages, tens of minutes): exactly the data a monitor
  needs after a crash.
- Commits never run on the sampling thread (about 17,000 flushes per day). Estimated logical writes: 0.35-0.45 GB/day at
  a 5 s stage interval, negligible against the 2,400 TBW rating of the development PC's NVMe drive.
- Defender or Search may scan the constantly modified file; antivirus exclusions are left to the user.

## 3. SQLite pinning and provenance

- Test `sqlite_build_is_pinned`: `sqlite_version()`, the default `trusted_schema` and the full `PRAGMA compile_options`
  list must equal a golden file (`crates/perfy-store/tests/golden/sqlite-build.txt`).
- `.cargo/config.toml` `[env]` forces `CFLAGS_x86_64_pc_windows_msvc = "/guard:cf"` (the SQLite C objects get Control
  Flow Guard), `LIBSQLITE3_SYS_USE_PKG_CONFIG = "0"` (always the bundled source) and `LIBSQLITE3_FLAGS`, which compiles
  out extension loading, URI filenames, double-quoted string literals, shared cache, FTS3, FTS5, RTREE, DBSTAT, SOUNDEX
  and column metadata, and makes `trusted_schema` default to off ([../security/dependencies.md](../security/dependencies.md)
  §7 and §8; the golden test shows each takes effect).
- The environment check fails on any other value of these and on every other compiler, flag, wrapper or toolchain
  variable (`xtask/src/envpins.rs`).
- `clippy.toml` bans `rusqlite::Connection::column_metadata` (use-after-free from safe code, found by the M1a.12 audit),
  `busy_handler`, `expanded_sql` and the process-wide auto-extension functions; since item 351 also `file_control`
  (it could turn memory-mapped I/O back on below the `mmap_size=0` setting), `set_clientdata` and `get_clientdata`.
- Provenance: at every dependency update and at every gate, the bundled `sqlite3.c` and `sqlite3.h` are compared byte
  for byte with sqlite.org's amalgamation of the same version (SHA3-256 published by sqlite.org). The gap to the newest
  SQLite release is recorded with the reason it matters or not: Perfy opens no foreign database and runs no foreign
  SQL. At research time 3.53.3 (2026-06-26) and 3.53.4 (2026-07-24) were newer than the bundled 3.53.2. Item 351
  (2026-11-19): the bundled 3.54.1 is byte-identical to sqlite.org's amalgamation and is the newest release.
- Audits: full safe-to-deploy cargo-vet audits of `rusqlite` 0.40.2 and `libsqlite3-sys` 0.38.2 (Rust code, build
  script, bindings; `sqlite3.c` by provenance), and delta audits to 0.41.1 and 0.39.1 (item 351), recorded in
  [../security/dependencies.md](../security/dependencies.md). SG6 repeats the provenance check.

## 4. Schema

The store has schema version 3: v0 (M1a to M2c), frozen as v1 at M2c, then the `system_event` table (v2) and three
columns of `quarantine` (v3). [../dev/storage-format.md](../dev/storage-format.md) states the complete format, with
every column. Timestamps are INTEGER microseconds UTC; blobs live only in rowid tables.

| Table | Content |
|---|---|
| `unit` | id (unit code), symbol (UNIQUE; `1`, `°C`, `W`, `J`, `V`, `A`, `Hz`, `B`, `B/s`, `s`, `count`, `1/s`, `rpm`, `dBm`) |
| `metric` | id, name (UNIQUE, append-only; catalogue in [metrics.md](metrics.md)), unit, kind (gauge, delta, state), hot threshold, histogram edges (SI) |
| `entity` | id, stable key (UNIQUE; [sensors.md](sensors.md) §15), first and last seen |
| `sample_group` | id, name (UNIQUE), period (µs), which gives the block span (`seal::block_span_us`, §6) |
| `series` | id, metric, entity, source, group, scale (SI value of one LSB), counter bits, first and last timestamp; UNIQUE(metric, entity, source) |
| `stage` | id (primary key; replay order), t0, t1, stage blob (§7) |
| `raw_ticks` | group, block start, n, ticks blob; UNIQUE(group, block start) |
| `raw_chunk` | series, block start, number of valid samples, min, max, chunk blob; UNIQUE(series, block start) |
| `rollup` | level (60 or 3600), series, day (UTC midnight, µs), rollup blob; UNIQUE(level, series, day); a row whose day is not a midnight (a damaged store) is left unread by `rollup::load` and deleted with its UTC day by the retention (item 643) |
| `proc_image` | interned image name (UNIQUE; name only, DEC-80) |
| `proc_instance` | PID, CreateTime (UNIQUE with PID), image, parent PID, parent instance (ON DELETE SET NULL), first and last timestamp |
| `proc_block` | sample group, block start (UNIQUE together), tick count, row count, process blob (§7) |
| `proc_day` | daily aggregates per UTC day and image (WITHOUT ROWID) |
| `session` | boot id, start, end, clean shutdown: reserved and never written, so the store holds no start or stop of the service (item 552); only the retention and the statistics read it |
| `event` | timestamp, kind, entity, data: clock steps, disk-full episodes, quarantined rows, suspends and resumes, inventory changes, annotations, marks, and changes of the recording and of the history size (`event::EventKind`); neither a source's status transitions nor the gaps, which are inferred from the ticks (§5), are stored (item 552) |
| `inventory_snapshot` | id, timestamp, snapshot blob: inventory snapshots ([sensors.md](sensors.md) §12), stored only when their facts change (M2b.10) |
| `job_state` | job name, done-until timestamp (also each group's sealed-until mark, `seal/<group id>`) |
| `quarantine` | rows moved aside because they failed to decode: timestamp, origin table and row id, reason, blob (M1a.20); since schema v3 (item 529), for a row of `raw_chunk` or `raw_ticks`, its sample group, its series (a chunk) and its block's end at the move, NULL in the rows of the other origins and in those moved before v3 |
| `episode` | M6b: resource kind, entity key (text), start, end, sustained, tags, confidence, workload, classifier version, top images blob; committed with the next stage row |
| `workload_session` | M6b: workload, start, end, seconds, classifier version, summary blob; committed with the next stage row |
| `label_rollup` | M6b: level (60 or 3600), UTC day, label rollup blob (§10); UNIQUE(level, day) |
| `system_event` | G-01 (item 409, schema v2): the System-log events the collector's `eventlog` source read ([sensors.md](sensors.md) §20), one row each: time created, kind (WHEA-Logger 18, 19, 47, Kernel-Power 41, BugCheck 1001, Display 4101, Resource-Exhaustion-Detector 2004), record ID; UNIQUE(time, kind, record); at most 100 of one kind per UTC day; the reader's coverage and position in `job_state` (`system_log/...`) |

- The series catalogue has an epoch that increases when series are added; clients fetch it with `Catalog{epoch}`.
  The writer also keeps a catalogue revision in memory (`catalogue::Revision`, item 258): it advances after each
  registration that added a series row or failed, never for a series already held. The rows a description is read
  from (`series`, `metric`, `entity`) are never deleted and never change in a field of the description (the other
  writes are a series' stored span, an entity's last-seen time and a metric's rollup parameters; retention,
  compaction and the relabel touch chunk, rollup and label rows only), so the collector keeps its `Catalog` reply
  while the revision does not advance ([ipc.md](ipc.md) §6.5). Code that ever changes or deletes those rows
  advances the revision after its commit.
- `user_version` was 0 for v0, 1 from the freeze, 2 with the `system_event` table (G-01, item 409): the first
  schema step after the freeze, which a host runs at its start ([../dev/storage-format.md](../dev/storage-format.md)
  §11); a store of v1 keeps every row. It is 3 since the quarantine keeps a raw row's place (item 529): the step from
  v2 to v3 adds the `quarantine` columns `sample_group`, `series` and `block_end` (`db::V3_COLUMNS`, the same
  statements as in a new database, so that SQLite writes the same table text), in one transaction with
  `user_version` 3; ALTER TABLE ADD COLUMN writes no row, and the rows moved before keep NULL there. A damaged
  quarantine table does not stop the step (BC-3976, §13): a store can then also hold the table `quarantine_damaged`.
  The move
  (`quarantine::move_row`) fills them from the row it moves, in the transaction of the move: the group of the ticks
  row or of the chunk's series, the chunk's series, and `relabel::block_end` of the row's block (the next block's
  start, the end of its UTC day or the group's sealed-until mark), read while the row is still stored, since a later
  compaction merges the blocks around it into one day block. `quarantine::raw_blocks_of` lists the quarantined raw
  rows of a series (its chunks and its group's ticks rows, told apart by `QuarantinedBlock::chunk`, item 581) whose
  block meets a range, for the readers that take them as blocks that do not decode ([advisor.md](advisor.md) §12.5a),
  and `quarantine::raw_rows_of_groups` those of some groups, at most a
  given number, every row met counted against it (the recompute, item 528: the relabel's replay reads the analysed
  and label groups' rows twice per slice and Explain twice per second explained, and the slower groups' rows in a
  third read, [analytics.md](analytics.md) §11.3; the label rollups, at most 4,096 rows of the label groups a day,
  the seconds past the last row read then left out, item 633). The two cut a stored block end past the end of the block's UTC
  day there and skip a row whose end is not after its start, which only a damaged file holds. A raw row moved before
  v3 keeps no series and is not among them: the
  readers of a raw series read its block as samples without a value, and no reader names it
  (`quarantine::rows_in` lists every row by its start, at most a given number, item 633, and only the readers of
  process blocks use it; `quarantine::starts_in` tells only whether a row of an origin starts in a range, an `EXISTS`
  that holds no row and reads the start and the origin through a type and length test from the row's header, for the
  timeline's test of a moved label ticks row, item 646). Each reader reads a row's reason through a length test
  (`quarantine::reason_data!`): a reason longer than 3,840 bytes is not read and reads as "reason of N bytes, not
  read" (item 633), and every other column through a type and length test (`quarantine::column_data!`): a text or
  blob longer than 16 bytes, which only a damaged or tampered file holds in these columns, reads as an empty one
  (review 633-robustness-1); the sealed-rows test and the history retention pass read the quarantine's origin and
  time the same way, and the totals' sums and day counts read an INTEGER column only where `typeof` says integer,
  summed with `total()` and capped, as `sum()` failed past `i64` (item 633). The history span (`stats::tier_span`)
  reads every time as the retention lists its days (`typed::time_data!`, review 633-correctness-1): an integer as it
  is, and a real, a text or a blob, which only a damaged or tampered file holds there and which no retention pass
  lists, not at all; a column no index orders (the session end, the quarantine time, the
  raw block starts, the rollup days of a level) is read through that expression, unread when it holds a text, and a
  column an index orders keeps the index walk with the same test as its condition. The history pass reads the
  session end the same way. The span's history tier takes every table the history pass deletes by time, the
  System-log events among them (review span-1). The statements over `job_state` that test a name by its
  prefix (`migrate::clear_position`, the relabel's delete of the kept marks) leave a name longer than 128 bytes
  unread, and the kept-mark key of a ticks row is built only from an integer start and tick count (the pending blocks
  leave such a row out). Not covered: a key column that an index search, an index walk or a delete compares
  (`rollup.day`, `event.ts`, a `job_state.name` next to the row a delete removes) is loaded whole by SQLite's b-tree,
  and the event readers read `event.kind` as stored.
  A table with a damaged page (SQLITE_CORRUPT) stops none of its readers
  (`quarantine_events.rs`, security review quarantine-readers-1, BC-3980): the table is empty in an ordinary
  store, and one damaged page failed the label rollup of every daily job, with it the raw retention, and every request
  of Timeline, Advice, Compare and Explain. What was moved is then told by the `Quarantine` event that each move writes
  in its transaction, at the time of the row. A range without such an event had no row moved and reads as before.
  Around one, the ticks row of each group's block, else each series' chunk of it, counts as moved when it is no longer
  stored; a block that a compaction merged into its day since counts as moved whole. The event names neither group,
  series nor origin, so more can stay unknown than was moved, and none of it reads as good. The daily job reports the
  table (`LabelJobReport::quarantine_unread`, a Warn line of the service once per UTC day). The reads that a write
  transaction depends on are made before it, since SQLite refuses every later write of a transaction in which a read
  met a damaged page. An I/O error can be gone at the next read, so only the reads of a request, whose answer is not
  stored, take it as a damaged page (`quarantine::raw_blocks_of`, `starts_in`): in the daily job, which writes a day's
  label rollups once and for good, it fails the label step, and the next pass reads the table again (security review
  quarantine-events-1). An interrupt, a busy database and any other error still end the read. Not covered: the moves
  themselves and a bounded history tier's pass, which write the table, fail as before while it is damaged. Tests:
  `migrate_tests.rs` `a_v2_store_moves_to_v3_and_keeps_its_quarantine_rows` (a crash inside the step leaves version 2 unchanged),
  `quarantine::tests::a_quarantined_raw_row_keeps_its_group_series_and_block_end`,
  `quarantine::tests::a_damaged_block_end_is_cut_at_the_end_of_its_day`.
- Golden: `crates/perfy-store/tests/golden/schema-v3.sql` holds the schema objects of a new database, and
  `schema-v0.sql`, `schema-v1.sql` and `schema-v2.sql` those a file of an older version must have (test
  `the_schema_matches_its_golden`). Schema v0 changed without migration until the freeze: M1b.20 added the `proc_*`
  tables, their indexes and the `proc_block` origin of `quarantine`, M2b.10 `inventory_snapshot`, and M6b `episode`,
  `workload_session` and `label_rollup` (and the `labels` sample group, id 10, created by the collector); a database
  created before one of them refuses to open with `SchemaMismatch`. The classifier's per-second records are series of
  the `labels` group ([analytics.md](analytics.md) §11.1).
- Inventory (M2b.10, `inventory.rs`): a snapshot is a sorted key/value list (`perfy_model::inventory`; keys of
  lower-case dotted words ≤ 96 B, values ≤ 1024 B without control characters, ≤ 4096 items, the limits of the
  `Inventory` reply). The writer stores it only when its facts differ from the last stored snapshot (one that differs
  only in flapping facts waits for its pace, §10), and in the same
  transaction writes one event of kind 6 `InventoryChange` per added, removed or changed key (payload: a varint with
  bit 0 "old value follows" and bit 1 "new value follows", then the key and the values as length-prefixed UTF-8);
  the first snapshot has no change event. Keys that record no change of the machine write no event (BC-248): an
  indexed key added while no stored snapshot had its field (a device that comes back after the previous snapshot
  lacked its field is an event, item 447, BC-3251), a key without an index that no stored snapshot had, a `*.count`
  included (DEC-171), a `*.error` excepted (R18-F04: the first query error of a family is an event; the writer reads the
  stored keys once and keeps them in memory, so a new key does not
  decode the whole table again; R18-F01), the `not_available.*` placeholders, and the untimed keys
  (`perfy_model::inventory::is_untimed`, R430-F04: the `usb` and `platform` families and `net.virtual_count`, which
  are stored with the snapshot but never as events, because a device plugged in, or a VPN or virtual machine
  started, would give the change list, and the advice report that prints it, the time of the user's action). Blob: version byte 1, item count, then each key and value
  length-prefixed; decoding re-checks the grammar and the key order, and `latest` skips a row that fails to decode.
  A reading of some families only (the Advice refresh, LC-06) is sent as a `FamiliesReading` and merged onto the
  latest stored snapshot inside the writer's transaction (`record_families_with`, N3L-F05): the other facts come
  from that snapshot, the row carries the reading's time, and nothing is stored without a stored snapshot or when
  the latest one is newer than the reading. Last-known names (LE-11, DEC-173, `last_names.rs`): the GPUs
  (`gpu.N.device`, `gpu.N.name`, `gpu.N.kind`) and network adapters (`net.N.entity`, `net.N.alias`) that older
  snapshots name and the latest one does not list, the newest name per device; the read takes at most the 64
  snapshots before the latest, newest first, one row decoded at a time, until the caller's deadline (a read the
  deadline stops is marked cut), and names at most 64 devices (a row that does not decode is skipped; PCI ids must
  be `VVVV:DDDD` hex, an adapter key `net/` and an interface GUID, kept in its canonical lower-case form). The
  `Inventory` reply ([ipc.md](ipc.md) §6.4) and the Explain trace use it.
  Reads (R476-B2): the table has no index on `ts` (one needs a further schema step, §13).
  A history read (`inventory::history_with`, `history_with_left_out`, `history_newest_with`: Compare, Explain and the
  relabel replay, the Advice game displays) chooses its rows by `id` and `ts` only and then reads the blob of each
  chosen row by id, so the scan of the table and its sort carry no snapshot; they carried every blob, overflow pages
  included. It gives
  each snapshot to its caller as it is decoded and keeps only what the caller maps it to (item 517): no read holds
  the decoded snapshots of a range, up to 1 001 of about 4.8 MB each at the item limits, which Explain and the relabel
  replay held before they mapped them (`recompute::InputStream::open`, about 4.8 GB), and their machine facts take at
  most about 54 KB per snapshot (`MachineFacts::from_items`, [threat-model.md](../security/threat-model.md) TM-91).
  The `Inventory` request's
  identity of the stored snapshots is the id and time of the newest row (`inventory::identity`, through the primary
  key), where it counted every row every 5 s. Measured (release build, 2026-12-06,
  `slow_bench_inventory_history_on_two_weeks_of_flapping_facts`: 2 000 snapshots of 22.7 KB): a history read of 100
  rows and the one before them 13.5 ms (37.5 ms with the former statements); the identity 0.003 ms (the count
  3.9 ms). The scan still visits every row's `ts`; a time bound needs the index.
  Blob size (item 330): every read of the table selects a row's blob through a test of its byte length
  (`octet_length`), which SQLite answers from the row's header without reading the value (`inventory::stored_data!`,
  `capped::capped_blob!`), so a blob longer than
  the largest snapshot (4 599 811 bytes, `inventory::MAX_BLOB`) or a value that is no blob is refused unread and
  skipped like a row that does not decode; the readers hold one blob at a time, and `latest` reads the 16 newest rows
  one by one until one decodes instead of reading the 16 blobs first. Same bench (release build, 2026-12-20, three
  runs under the load of other builds, the former reads in the same build): the latest snapshot 0.049 ms (0.23 ms
  before), the history read unchanged (12.7 ms, against 12.7 to 12.9 ms before). `inventory::latest_read` counts the
  newer rows it refused with the newest one's reason, which `perfy-collector doctor` reports as a store problem. The
  event payloads are read the same way (`event::event_data!`, at most 2 150 bytes, `event::MAX_PAYLOAD`), each
  decoded as it is read, and `record::last_changes` reads only the inventory changes' payloads. Measured the same
  way (`slow_bench_event_range_read_at_its_cap`, `slow_bench_last_changes_on_two_years_of_events`): a range read at
  its cap of 50 000 marks 41.1 to 42.8 ms against 39.0 to 48.8 ms before (the length test costs 0.4 ms of the
  statement's 15.2 ms of steps over those rows), and `last_changes` over 100 000 rows 15.2 to 15.5 ms (15.7 to
  16.1 ms before). Item 518 caps the store's other blob reads the same way (§7, "Blob size caps"), except those of
  the stage rows and the process blocks: a residual of [threat-model.md](../security/threat-model.md) TM-91 (the
  writer's start reads the stage rows one at a time since item 541, §6 step 5).
  Refused rows (item 519, BC-3329): every read of the inventory and event tables counts the rows it refuses (a blob
  over the cap, one that does not decode, a value that is no blob) and keeps the reason of the newest of them
  (`capped::Refusals`: by the row's time and id, or its id, whatever order the read takes the rows in, so that a
  history read, which takes the rows before its range newest first and those within it oldest first, gives the
  newest one's): the history reads (`HistoryRead::skipped` and `reason`; the Inputs of the Advice game displays name
  both), the last names (`LastNames::refused`), the range reads of the events (`EventRead::refused` for the rows of
  the range, `refused_before` apart for the disk-full rows before it that the read looks up for an episode reaching
  into it), the newest recording change and history change (`event::LastEvent`) and the history choices
  (`event::RetentionCodes`), which the host logs at its start with what is read without them, and the last changes of
  Now's records (`record::last_changes_read`). The replies name the event rows their reads refused: a note of the
  Sessions and Timeline replies and an input line of the Advice reply beside the events listed, a not-checked line
  of Compare for a side's read of its run marks, and the Inputs line of the Advice's inventory changes for their 400
  days (the cool-start clock reads the newest of those rows again). The writer's read of the stored keys, the
  window's last names and gap causes and the Now tiles have no place to show a count: `doctor` reads every row of
  both tables (`inventory::refused_rows`, the read the writer's key check makes, and `event::refused_rows`; one blob
  at a time) and reports the rows refused, one problem line per table counted by that read, beside the newer
  inventory rows the latest read refused, the event rows of its last 24 hours and, apart, the disk-full rows before
  them that its read looked up. The retention's read of the recording change in force counts none: the rows it
  passes over lie in the days its pass deletes. The inventory history that Explain and the relabel replay read
  (`recompute::InputStream::open`) is named the same way since item 517: a note of the Explain trace and a log line
  of the relabel worker for the first blocks of a pass, counted in the pass's totals ([analytics.md](analytics.md)
  §11.3, §12). That read (`inventory::history_with_left_out`) also gives each row it left out with its time, at most
  1 016, and the time of the first row it did not read, so that a relabel counts only the rows taken before the last
  second its replay stepped, and Explain names only those taken before the second that settled its trace (item 564).
  Measured with
  the benches above (release build, 2026-12-21, three
  runs while other builds ran): the read of every event row 10.5 to 10.7 ms over 60 000 marks, of every inventory
  row 105.4 to 106.6 ms over 2 000 snapshots of 22.7 KB; the range read of 50 000 marks 41.9 to 42.4 ms and the
  history read 12.8 to 13.1 ms, as before.
- Annotations and marks (M7b.3, `event.rs`, from the pipe requests of [ipc.md](ipc.md) §6.3 v2): kind 7
  `Annotation` (`ts` = its start; payload: end as a zigzag varint, kind code, text ≤ 480 B and the caller's SID
  ≤ 184 B, both length-prefixed) and kind 8 `Mark` (`ts` = arrival; payload: a varint with bit 0 "stop", bit 1 "run
  result follows", bit 2 "CPU time follows", bit 3 "root follows" (DEC-99 item 4), the label ≤ 64 B and the SID,
  then wall time, exit code and CPU time as varints, then the root of the `perfy run` process tree: PID (varint)
  and CreateTime (zigzag varint)). Decoding refuses an end before the start, a run on a start mark, a CPU time without a run and
  over-long texts. The SID identifies the account that wrote the row; reports and exports redact it.
- Recording and history changes (#88, #87, `event.rs`, DEC-183, DEC-184): kind 9 `RecordingChange` (`ts` = when the
  collector applied it; payload: a varint, 1 started or 0 stopped, then the caller's SID ≤ 184 B, length-prefixed)
  and kind 10 `RetentionChange` (payload: the old and the new history choice as varints, the codes 1-7 of the
  Settings choices, then the SID). Decoding refuses another state, a choice of 0 or above 255 and an over-long SID.
  A change the collector records on its own at start, to bring the store in line with the settings file, carries the
  file's last changer, or the null SID `S-1-0-0` when the file has none (rejected or missing: the defaults apply);
  no pipe caller has that SID, so Sessions words such a change apart from a reader's (items 189, 192). A stop
  recorded this way is never dated before the stored last change: it is stored just after it, so that it becomes
  the last change and the next start does not store it again.
  Gap labels (§5): the part of a gap from a stop to the next start, or from the gap's start when the last change
  before it is a stop, is "recording stopped" (`GapCause::RecordingStopped`), before any other cause;
  `StoreView::gap_parts` reads the last recording change at or before the first gap's window
  (`event::last_recording_change_within`, among the 10 000 newest rows before it, R476-B3, §11) with the events of the
  range. Both kinds belong to the history tier (§10): a bounded history deletes them like the other events, except
  the recording change in force at its cutoff (the latest one before it that decodes), so a stop older than the
  history still labels the gaps of the ongoing stop and is still the host's record of the recording state at start;
  the changes it supersedes go, so at most one older row is kept.
  Writers (`perfy-collector` `settings_control.rs`, [ipc.md](ipc.md) §6.2): an accepted `SetRecording` or
  `SetRetention` stores one event with the caller's SID after the settings file is written, queued without waiting
  for room in the writer's queue and sent again from the host loop while the queue is full (S6-M1, S6-INFO I1; at
  most 256 kept, the oldest dropped and logged); a stop's event is committed by the flush of the runtime's hold. At
  each host start, when the store's last `RecordingChange` disagrees with the settings file, the host stores the
  missing record (`host::recording_record`): a stop the file holds and the store lacks, at the file's
  `stopped_since_us`, with the file's last SID; or a start, at the start time, with the file's last changer or the null SID,
  when the store's last record is a stop and the file says recording is on (a rejected or removed file, RS-4), so
  that later gaps are not labelled "recording stopped". The UI pipe's `Sessions` reply carries both kinds as wire
  event kinds 10 and 11, with a text that names the change and never the SID ([ipc.md](ipc.md) §6.3).

## 5. Values, quantisation and flags

- Every value is stored as an i64 count of LSBs at the series resolution (§9); the SI value of one LSB is stored per
  series (`scale`).
- Quantisation error is at most LSB/2. NaN and ±infinity become invalid samples flagged IMPLAUSIBLE; values outside the
  representable range are clamped and flagged CLAMPED.
- The collector turns cumulative counters into per-tick deltas. Wrap-around uses the series' counter bits; a decrease or
  an instance change sets RESET and makes that delta invalid.
- Each sample has a validity bit and flags: RESET (1), CLAMPED (2), STALE (4), LATE (8), ESTIMATED (16),
  SOURCE_ERROR (32) and IMPLAUSIBLE (64, DEC-125: a value outside its metric's physical range, kept as read, or a
  non-finite one).
- Gaps are inferred where the tick interval exceeds 1.5 × the group period, and labelled from the `event` table
  (recording stopped, sleep, disk full, clock step). A stop or a crash of the service leaves no event, so its gap
  reads as no data (item 552). Implementation (M1b.24, `event.rs`): event kinds 4 `Suspend`
  (no payload; `ts` = when the collector handled the Suspend) and 5 `Resume` (payload: a varint with bit 0
  "assumed after the suspend timeout" and bit 1 "a Suspend time follows", then that time as a zigzag varint;
  `ts` = when the Resume was handled), written by the collector's sink through `FrameSender::event` and
  committed with the next stage row or flush (the Suspend therefore with the flush that acknowledges it).
  Clock steps reported by the runtime use kind 1 without a group. Gap parts (item 311, `event::GapCauses::parts`):
  a gap (the last tick before it to the first tick after it, or empty buckets of a rollup tier) is cut where the
  time an event explains begins or ends, and each part takes the cause that explains it, in this order: a stop of
  recording (#88, §4: from the stop to the next start), a sleep (from a Suspend, the first of several in a row, or
  the Suspend time a Resume carries, to the Resume; without a Resume, to the gap's end; a Resume with neither, from
  the start of the gap that holds it or the Resume before it), a disk-full episode (its first failure to its end
  tick), a forward clock step (its time less the step to its time); a part that nothing explains is no data (the
  collector was not running, or a source had no data; which one is not stored). Before, the whole gap took the cause
  of any event inside it, so a hole of one series of 3 h around a sleep of 10 s was a sleep of 3 h, and a gap of
  minute buckets whose Suspend and Resume lay in the partly filled minutes beside it was no data. Two margins
  (`QueryResult::gap_slack`, `event::GapSlack`): the join, 2.5 times the series' period and at least a minute, is the
  longest part that nothing explains and that still joins an explained neighbour, so the time from a series' last
  sample to a Suspend and from a Resume to its first sample leaves no part of its own (a counter's first valid sample
  after a resume is its second tick; the half period allows for a lane that wakes late); the window, the join and at
  least a bucket on a rollup tier, bounds the events of a gap (the gap and the window on each side: a part depends on
  nothing else, so a wider read changes no part), as the Suspend and Resume of a sleep lie in the partly filled
  buckets beside the empty ones, up to an hour away on the hour tier. The bucket stays out of the join: with one
  margin of an hour, a series' own two hours without data around a sleep of 10 s would read as a sleep of 2 hours on
  the hour tier. Measured over the 21 resumes the development PC stored in the 60 days to
  2026-12-20 (`query::MIN_GAP_SLACK_US`): the gaps of the 1 s series ended at most 3.5 s after the stored Resume
  (22 s for a disk latency on the minute tier), those of an NVMe counter (period 30 s, join 75 s) up to 59.6 s after
  it on the minute tier; once the slow lane's first tick came 109.4 s after a Resume, which its NVMe series keep as
  no data. The frame timing, the classifier's label series, the agent's game list and the disk latencies start 1 to
  9 minutes after some resumes: time without data of their own, which keeps its part. A gap without
  extent has no part. `StoreView::events` and `StoreView::gap_parts` expose them; the UI pipe sends each part as a gap
  with its cause since protocol 7 ([ipc.md](ipc.md) §6.5), and the window keeps touching parts of different causes
  apart ([ui.md](ui.md), UIR-28).
- Timestamps are stored once per sample group, not per series.
- Process data: the per-second union of the top 8 processes per resource while ACTIVE, every 10 s while IDLE; instances
  keyed by (PID, CreateTime); image names interned (DEC-80: names, not paths). M2a.8: the process provider builds
  the rows (at most 32 per second for four resources since M8.12, plus an "other" bucket); M2a.30 carries them to
  the sink as
  the `ProcessSection` of the frame of their tick ([sensors.md](sensors.md) §4.2).
- Stored process rows (M1b.20, `procs.rs`): instance id, CPU time delta exact in 100 ns units, working set and
  private bytes in MiB, I/O read and write deltas in KiB (the resolution table, round half up, saturating); a
  delta the provider could not compute (RESET) is absent. The "other" bucket per tick: process count, CPU time,
  private MiB, I/O KiB. Per-thread values (busiest thread, saturated threads) are not stored: analytics reads
  them live. M8.13 (before the format freeze) adds two fields: per row the GPU engine use, 3D, Compute and Video
  Codec at 0.1 % (the utilisation resolution; the process's busiest engine of each class over the hardware
  adapters, sensors.md §4.2; absent without GPU data), and per tick the foreground row's instance id (absent
  when the foreground is not one of the stored rows). Cost on generated data (`process_rows_are_counted_with_their_bytes`,
  24 rows per second, three processes with GPU use, one of them the foreground): 2.44 B per row before, 2.52 B
  per row after (+3 %), 5.1 to 5.2 MB per day at 24 rows every second.
- IDLE thinning (M1b.22, `procs::keeps`): a section whose keep hint (`ProcessSection::activity`, the analytics idle
  gate's verdict, analytics.md §8 a) is IDLE is stored only when its tick is on the 10 s UTC grid; ACTIVE and
  `Unknown` sections every second; thinned sections are counted (`ProcStats::thinned_sections`), and the frame is
  stored either way. Since M6b the collector's online classifier runs the idle gate on each second of the 1 s
  group before its section reaches the writer (`perfy_analyze::pipeline::is_active`, the gate the classifier
  itself uses) and sets the hint to ACTIVE or IDLE; the classifier then gets the rows the store keeps, so a
  recompute from stored data sees the same input ([analytics.md](analytics.md) §3.1). A host without the online
  classifier (`--source synthetic`) sends `Unknown` and every second is stored (at most 32 rows,
  `process::MAX_ROWS`; about 5 MB per day measured on generated data of 24 rows per second, §9).

## 6. Write path

1. **Open block** (memory): one column buffer per series, delta-varint encoded (about 1-2 B per sample; ≤ 30 MB for
   1,000 series × 4 h). Queries over the open window read the open block.
2. **Stage**: one self-contained stage row is committed every 5 s of tick time, or earlier when 32,768 samples (about
   64 KiB) are pending (`writer::StagePolicy`; no setting changes them). The writer also flushes on stop and
   preshutdown and on suspend (with acknowledgement). Stage rows serve crash recovery and the readers' copy of the open
   block (§11).
3. **Seal**: every 4 h UTC block, per series (14,400 samples at 1 Hz; groups slower than 1.4 s seal daily). One
   transaction inserts ticks, chunks and process blocks with `ON CONFLICT DO NOTHING` and deletes the covered stage
   rows in the same commit; re-running a seal changes nothing. Implementation (M1a.16): a group is sealed when one
   of its ticks enters a new block (and by `seal_due(now)` for idle groups), out of the open block. The same
   transaction raises the group's sealed-until mark (`job_state` row `seal/<group id>`); ticks before the mark are
   refused from then on. A stage row is deleted once every group in it is sealed past its last tick in that row;
   a row that still holds unsealed ticks of a slower group stays, and replay skips each group's ticks before its
   mark, so a sealed sample is never restored. Series whose samples in the block are all invalid and unflagged
   get no chunk (a missing chunk reads as invalid samples). Cost (P-F19 of the 0.2.4 audit): a seal decodes each
   column once (the span of a series is read off the samples decoded for the encoder), and the FOR64 encoder
   divides the residuals only when they have a common divisor; before, a column that goes on after the sealed
   part, which is every column at a block's first tick, was decoded a second time for its span, and every
   residual was divided, by 1 for most series. Measured (release build, 300 series at 1 Hz staged every 5 s,
   commits without a flush, `slow_bench_seal`, 2026-11-15): 140 to 169 ms per 4 h seal against 241 to 256 ms;
   chunk encode of 4 h 0.46 to 0.49 ms against 0.63 to 0.66 ms, of a day 2.8 ms against 3.3 to 3.5 ms
   (`slow_bench_chunk_codec`).
4. **Day compaction**: every night, each completed UTC day is re-encoded into one chunk per series, with the codec
   chosen again. Implementation (M1b.4, `compact.rs`, part of the daily job after the rollups): per group sealed in
   4 h blocks and per completed day within the raw retention window, the blocks of the day are decoded and
   re-encoded as one block starting at midnight (one ticks row, one chunk per series; a missing chunk reads as
   invalid samples, as before), in one transaction that deletes the 4 h rows and inserts the day rows. A day block
   is written only if it costs fewer bytes, counting its blobs plus 48 B of SQLite overhead per row (measured with the
   bundled SQLite: 53 B per `raw_chunk` row with its index) against the same for the 4 h rows: FOR64 frames make a day's blobs
   about as large as its blocks', so the saved rows decide, and long gaps inside a day can make the day's ticks
   larger. Never above 2^20 ticks; a group-day with a row that fails to decode is left as it is and reported, and no day
   is compacted while the daily check finds a damaged key in the raw tables (item 635, §10).
   A group-day already held in one midnight block is recognised, so compaction is idempotent even without its
   mark (`compact`). Failpoint `compact.before_commit`. The raw reader looks up blocks from the UTC day of the
   range start, so day blocks and 4 h blocks read alike.
5. **Startup**: stage rows are replayed into the open block, then any overdue block is sealed. Every committed sample is
   present exactly once. The replay reads one stage row at a time (`Writer::replay_stage`), so the start holds the
   largest stage blob and not their sum (item 541); a row that does not replay is moved to quarantine once every row
   was read, at most 4 096 rows a start. The rows are read by one walk of the table, in stored order
   (`stage_rows::for_each`), never by a search for the next id: with one flipped bit in one row number, such a search
   skipped sound rows (the next seal then raised the mark past their samples), quarantined rows it had already
   replayed, or did not end (security review stage-1, BC-3746). `stage_rows::tests` flips every bit of row numbers and
   runs a start, a crash, a second start, a seal and the readers over each: no other row is lost.
   - A number whose varint becomes a byte longer or shorter also shifts the row's own columns. The row then does not
     decode, or its columns do not read at all (SQLITE_CORRUPT); the walk passes it by its place, at most 64 such rows.
   - In the first row written on a page, which lies at its end, a longer number makes the row's cell pass the end of the
     page, and `cell_size_check` refuses the page each time SQLite loads it. From the first damage on, the walk goes on
     with that check off, and turns it on again at its end (security review stagewalk-1: the page was read only while
     it was in the page cache, so with more than about 480 pages of stage rows every start still failed). SQLite still
     checks each page's type and cell pointers and the bounds of what it reads.
   - Such a row stays in the table, as does a refused row whose number a replayed row also has: the delete of a cell of
     a wrong size overwrites a byte of the cell beside it, and a move by number could take the sound row. A refused row
     is moved only when its number fits between its neighbours' or has 9 bytes, which no flipped bit gives one of the
     writer's numbers (`stage_rows::number_fits`). The start logs the rows it leaves (`Writer::stage_rows_left`), the
     readers count them as skipped, and the next start tries again.
   - A seal whose delete of the covered stage rows meets a damaged page stores its block without the deletes: those
     rows lie before the marks, so they restore nothing at the next start. Before, every later seal failed. The daily
     job's line on the rows left in place names them (§10, `Writer::rows_left`).
   - A last row numbered past 2^62 gets the number after the row before it, since SQLite numbers the rows inserted after
     a row numbered 2^63 - 1 at random, in no order of time. One that does not replay goes to quarantine, or is deleted
     when the quarantine does not take it (security review stagewalk-2).
   - The readers' shared open block replays a table with such a number whole once, then keeps it until a seal
     (`shared_open::Version::out_of_order`, security review stagewalk-3).
   - Not covered: a page of the `stage` tree that does not read. The walk cannot pass it, and the start fails.

- Process sections (M1b.20, `Writer::accept_with_processes`): the writer thread keeps a section queued with
  `FrameSender::send_processes` until the next frame, which must have the same group and tick. Its rows are bounded
  again (32 rows, repeated instances dropped), their instances interned (`proc_catalogue.rs`): an instance and its
  image get their ids in memory and are inserted by the transaction that first commits one of their rows (stage
  commit or seal), `last_ts` is raised in the transactions that commit later rows, so `first_ts` and `last_ts` are
  always the first and last committed row (checked by the kill harness). The parent instance is the parent PID's
  instance created last at or before the child among the known instances; an instance inserted later adopts the
  known children it fits better. A row whose PID does not fit an i64 is folded into "other". The tick's rows join
  the open block with their tick: staged in the same stage row, replayed at resume, sealed as one `proc_block` row
  per group and block in the seal transaction (`ON CONFLICT DO NOTHING`). A section is dropped and counted
  (`ProcStats`) when its frame is dropped, when it names another group or tick, when a second section arrives
  before the frame, and while commits fail once the pending rows reach half the stage-blob limit. The cache of
  instances keeps those with rows in the open block; the others are looked up again by (PID, CreateTime).
- Timestamps are strictly increasing per group; after a backward clock step, ticks are dropped until UTC passes the
  last stored timestamp, and a `TimeStep` event is written ([sensors.md](sensors.md) §15). Implementation (M1a.17):
  the writer drops a tick that is not after the group's last tick in the open block or that lies before the group's
  sealed-until mark, and writes one `TimeStep` event per group and step (kind 1; `ts` = the group's last tick in the
  open block, else its latest tick of this run, else the mark; data = group id + 1 and the signed step in µs, both
  varints). A tick after the group's latest one of this run that lies inside a sealed block came late (a lane's tick
  taken just before a sleep) and is dropped without an event (item 447, BC-3250). Steps reported by the runtime
  (TIMECHANGE, step detector) are recorded without a group. Events are
  committed in the same transaction as the next stage row. A seal stores ticks that may not be staged yet, so when
  it has something to seal and events or labels are pending, the writer stages everything pending first: no tick is
  stored without the events and labels queued with it (FLAKY-LOAD, BC-2500).
- Series spans (M1b.10): `series.first_ts` and `last_ts` hold the first and the last committed tick at which the
  series has a sample that is valid or flagged (a tick where it was missing from the frame, or invalid without a
  flag, does not count). The stage commit and the seal update them in their own transaction, one prepared
  `UPDATE` per series whose span grows (the writer keeps the spans in memory, loaded at resume), so a crash never
  leaves a span ahead of or behind the committed samples (checked by the kill harness). `first_ts` stays after
  retention deletes that sample. Databases written before M1b.10 get their spans from their next commits on.
  Measured cost with the bundled SQLite (release, 900 series x 5 s, machine busy with other builds): stage commit
  median 1.5-4.0 ms with the spans against 2.2-3.4 ms without, within the noise of the run.
- The writer thread is the only owner of the write connection; its channel accepts `Frame`, `Flush{ack}` and
  `Shutdown`. Implementation (M1b.8, `writer_thread.rs`): the bounded channel also carries process sections, events,
  episodes, sessions, inventory snapshots and family readings, series registrations, the retention policy
  (`SetPolicy`, §10), the relabel's rewrites, the System-log batches, `Status` (frames
  accepted and rejected, series, pending samples, blocks sealed since the writer was opened by any path, the day
  of the last daily job, the disk-full episode, the last error) and `Maintain`. Maintenance runs once at start
  and then at a fixed interval (default 60 s on the monotonic clock; UTC from an injected `Clock`): `seal_due(now)`,
  then `run_daily(now)` when `jobs::is_due(now)`. A timed pass gives the daily job a time budget
  (`DEFAULT_DAILY_PASS_BUDGET`, 200 ms; `JobPolicy::pass_budget`; P-F19 of the 0.2.4 audit, 2026-11-15): the steps share
  it, and before each unit of work (a committed transaction, or a day of a step) the pass stops once the budget
  is spent and it did one unit, so every pass makes progress and overruns its budget by one unit at most. Each
  step goes on from its own `job_state` mark, so a pass that stopped, or a kill between two units, leaves what a
  crash at that point always left. The `daily` mark is set by the pass that ends the job (with the vacuum), and
  the next pass follows at once, after the commands that wait in the queue. Before a timed pass the thread handles
  at most the queue's capacity of waiting commands (1024 by default; BC-2981, 2026-11-17: draining until the queue
  was empty never ended while frames arrived at least as fast as the writer handled them, and no pass ran, so idle
  groups were not sealed and the daily job and retention never ran). A pass on request runs the whole job. A pass
  then continues the rewrite of older blobs (§13, `JobPolicy::rewrite_budget`), or, in a pass that ran neither the
  daily job nor the rewrite, the one-time repair of the Ryzen Master records (§10, 200 ms), so that a pass spends at
  most the daily job's budget and the rewrite's. Before, the job held
  the queue for its whole run (322 ms for 50 series, about 2.6 s at 400; frames waited, up to the queue
  capacity, then the senders blocked).
- Loss bound: ≤ 5 s on a process crash (tested). On a BSOD or power loss, the loss is bounded by the last fsynced stage
  commit, given `synchronous=FULL` and a drive that honours flushes; this cannot be tested here.
- Disk full: sampling continues in memory, an event is recorded, frames past the memory bound are lost as a gap, and
  writing resumes when space returns.
  Implementation (M1a.20): a commit that fails with SQLITE_FULL is rolled back and its samples stay pending in the
  open block; commits (completed seals, then the stage row) are retried once per stage interval of tick time. While
  the disk is full, a frame is dropped once the pending samples would exceed `max_pending_while_full` (default half
  the stage-blob limit, 2^19 samples) or a group's pending ticks reach the stage-blob limit (65 536); dropped frames
  are the gap. The stage commit that ends the episode records one `DiskFull` event (kind 2; `ts` = latest tick at the first
  failure, data = end tick and dropped-frame count). A flush answers with an error while the disk is full, so an
  acknowledgement always means committed.
- Other commit failures (S-F06 of the 0.2.4 audit, 2026-11-15; before, only SQLITE_FULL was tolerated: any other
  error, such as an I/O error, a damaged page or a file made read-only, was retried at every frame with no bound on
  the pending samples): every failed seal or stage commit starts or continues the same episode as a full disk
  (`Writer::commit_failure`: since, dropped frames, reason, failures in a row). The samples stay pending under the
  same memory bound, and frames past it are dropped and counted (the writer thread counts them as rejected
  frames). After an error other than SQLITE_FULL, the next attempt waits a back-off in tick time that doubles from
  one stage interval up to `COMMIT_RETRY_MAX_US` (60 s; BC-91); SQLITE_FULL keeps its retry once per stage
  interval. Each wait counts from the latest frame, also one dropped at the bound (before, a full disk at its
  bound retried at every frame). The first stage commit that succeeds while no seal is owed ends the episode, and
  the back-off restarts from one interval. The writer thread reports the start, a change of reason and
  the end of an episode (with its dropped frames) in `last_error`, which the collector logs; a full disk keeps
  its own status field. Only an episode with SQLITE_FULL records an event. The daily job does not run while a
  seal fails (its days are not final).
- What the memory bound of an episode bounds (BC-790, 2026-11-17): everything the writer takes in from the start
  of the episode (the latest tick when its first commit failed, or the first tick not staged if earlier) until
  it ends, staged or not: at most `max_pending_while_full` samples (2^19), 65 536 ticks per group and half the
  stage-blob limit of process rows (131 072); frames past the first two are dropped and counted, process sections
  past the third are dropped and counted. On top of it the writer keeps what the open block held when the episode
  began (at most the block whose seal fails and the current one, as in normal operation). At 400 series of one
  1 s group the bound is 1 310 ticks (about 22 minutes): 0.5 to 5.5 MiB of samples in the packed columns (1 to 11
  bytes each, about 1 in practice) and 10 KiB of ticks, plus up to 131 072 process rows (about 10 to 15 bytes each
  once staged, about 104 while not). Before, the bound counted only the samples not staged and the episode ended
  at the first stage commit that succeeded, so a seal that kept failing while the small stage rows still
  committed (a nearly full disk) let the open block grow by every staged tick until the stage commits failed too.
- A failed COMMIT never leaves a transaction open (BC-2980, 2026-11-17): SQLite keeps the transaction open after a
  COMMIT that fails at a busy snapshot or a deferred foreign key (tested with the bundled SQLite), and may or may not
  roll it back after SQLITE_FULL or an I/O error. Every COMMIT the crate issues by hand (`db::commit_or_roll_back`:
  the blob rewrite's batches and saved position, the schema steps, the creation of a file) rolls back when it fails;
  the `rusqlite::Transaction` commits roll back when the transaction is dropped. Before each stage and seal commit,
  the writer rolls back a transaction still open on its connection and counts it
  (`Writer::transactions_rolled_back`, reported in `last_error`); before, one left open made every later commit fail
  ("cannot start a transaction within a transaction") until the service restarted.

## 7. Blob formats

- Envelope of every blob (`perfy-store/src/envelope.rs`, M1a.7): magic `PF`, blob kind (1 stage, 2 chunk, 3 ticks,
  4 rollup, 5 processes), format version, codec byte, payload, CRC32C (little-endian) of all previous bytes; the
  payload length is implied by the blob length. The CRC32C implementation is in-house and tested against the RFC 3720
  B.4 vectors and the check value 0xE3069283. A bit flip or a truncation returns an error; arbitrary bytes never
  cause a panic. Golden: `crates/perfy-store/tests/golden/envelope-v0.hex`.
- **Stage blob** (self-contained per flush; `stage.rs`, M1a.11): codec byte 0; group count, then per group in
  increasing id: id, tick count, the ticks (first absolute, then zigzag-varint deltas of deltas; strictly increasing),
  series count, and per series in increasing id: id, validity, the valid values (first absolute, then zigzag-varint
  deltas), flag exceptions. Limits checked before allocation: 1 024 groups, 65 536 ticks, 8 192 series per group and
  2^20 samples per blob. Format version 1 (M1b.20) appends the process section: per group in the same order, the
  count of its process ticks (each one of the group's ticks in the blob), then per tick the tick (absolute, then
  deltas), the "other" bucket (four zigzag varints), the row count (at most 32) and per row the instance id (delta
  in the tick, strictly increasing), a presence byte (CPU, read, write) and the values; at most 2^18 rows per blob.
  Format version 2 (M8.13) adds per tick the foreground (a zigzag varint after the "other" bucket: 0 or the
  instance id of one of the tick's rows) and per row presence bit 8, followed by the 3D, Compute and Video Codec
  values. Format version 3 (DEC-99 item 4) adds presence bit 16: the row's process is in a `perfy run` tree (no
  value follows). Format version 4 (DEC-172) adds presence bit 32, only with bit 16: that run is a RENDER run; the
  encoder writes version 4 only for a blob with such a row, version 3 otherwise. Stage rows are transient, so the decoder keeps versions 0 to 2 until no such row can remain.
  Goldens: `stage-v0.hex`, `stage-v1.hex`, `stage-v2.hex` (decoded), `stage-v3.hex` (encoder output).
- **Process blob** (`procs.rs`, M1b.20; envelope kind 5, version 1 since M8.13, 2 since DEC-99 item 4, 3 since
  PROC-CODEC, codec byte 0), one per sample
  group and block: tick count T; the tick column; the "other" bucket as four columns of T values; version 1: the
  foreground column (T values, 0 or the instance id of one of the tick's rows); the instance count and the
  instance-id column (strictly increasing); then per instance its row count, the column of its tick indexes
  (strictly increasing, below T), CPU time (validity, then the column of present values), working set and private
  bytes (columns), I/O read and write (validity, then values), version 1: the GPU engine use (one validity, then
  the 3D, Compute and Video Codec columns of the present values, each 0-1000), version 2: the `perfy run` column
  (one value per row, 0 or 1; a CONST column of 2 bytes for an instance outside runs). Version 0 blocks still
  decode, without foreground and GPU values, version 1 blocks without processes in a run. A column is a codec byte and values encoded by the
  FOR64 encoder (EMPTY, CONST, RLE or FOR64), as rollup columns; the per-instance layout keeps each process's values
  together, so slowly moving memory and idle I/O compress to a few bytes per block. Caps before allocation: 2^20
  ticks and instances, 2^22 rows, 32 rows per tick (`MAX_ROWS`; 24 before M8.12); trailing bytes rejected.
  Version 3 (PROC-CODEC, 2026-10-12) keeps that content and changes the layout: the columns use the process
  column codecs of `pcol.rs` (the four FOR64 codecs plus PFOR, a patched frame of reference of the values or
  their differences, and SPARSE, the mask of non-zero values and those values), and the instances follow in
  segments (the instances of one encoder walk, `ENCODE_BATCH_ROWS`): their row counts, then each field as one
  column over the rows of every instance of the segment, instance after instance, with the tick indexes as
  gaps. On the M2c capture most instance entries of a block have one to three rows (79 004 of 178 573 have
  one), so the per-instance columns of version 2 cost more in codec bytes and frame headers than in values;
  re-encoding the capture's 28 blocks (3 016 885 rows) gives 10 427 583 B instead of 15 290 922 B stored
  (5.07 to 3.46 B per row, -31.8 %; lzma at its strongest setting reaches 8 899 484 B on the stored blobs).
  Encoding takes about 2.7 times as long as version 2 (2.70 s against 1.20 s for the week, about 0.1 s per
  4 h block at the seal), decoding 0.35 s against 0.49 s. Goldens: `proc-block-v0.hex`, `proc-block-v1.hex`,
  `proc-block-v2.hex`, `proc-block-v2-batches.hex` (decoded), `proc-block-v3.hex` and
  `proc-block-v3-segments.hex` (encoder output). Version 4 (DEC-172) is version 3 whose `perfy run` column may hold 2,
  a row in a RENDER run (`perfy run --workload render`); the encoder writes it only for a block with such a row,
  so blocks without one keep version 3 and its bytes, and the migration (§13) treats both as current: version 4 is
  the newest a build of this format accepts (`migrate::Blob::newest`).
- **Raw chunk**: codec byte in the envelope (EMPTY, CONST, RLE or FOR64); payload: n (varint); validity (ALL, NONE,
  RUNS or BITMAP, whichever is smallest; `validity.rs`, M1a.9); the valid values; flag exceptions as a count and
  (index gap, u8) pairs with strictly increasing indices. Every count is capped before allocation (at most 2^20
  samples per chunk: a day at 1 Hz is 86 400) and trailing bytes are rejected. Decoders accept equivalent
  non-minimal encodings; nothing compares re-encoded bytes, and goldens pin the encoder output.
- **Ticks** (`ticks.rs`, M1a.16): the timestamps of one group over one sealed block; codec byte = the value codec
  chosen by FOR64's encoder over the tick microseconds; payload: n (varint, at most 2^20), then the n ticks. Regular
  ticks become FOR64 of order 2 (delta of delta) with zero residuals: 249 B for a 4 h block at 1 Hz. The decoder
  requires strictly increasing ticks. Sample i of every chunk of the block belongs to tick i.
- **Rollup**: a column directory, then columns count, min, max, sum, p95, n_hot and, on L2, the histogram buckets. Rows
  are dense; count = 0 marks a gap. Implementation (M1b.2, `rollup.rs`): one blob per series, UTC day and level;
  envelope kind 4, format version 0, codec byte 0. Payload: level (varint, 60 or 3600); directory: flags (u8; bit 0
  n_hot, bit 1 histogram, L2 only), the hot threshold (f64 LE) and the edges (count 1-64 as a varint, then f64 LE,
  finite, strictly increasing) that were used; the count column with one value per row (1440 or 24 rows); then, for
  the non-empty rows only, the columns min, max, sum (low and high 64 bits of the exact i128 sum), p95, n_hot and one
  column per histogram bucket. Each column is a codec byte and values encoded by the FOR64 encoder (EMPTY, CONST,
  RLE or FOR64). Values are quantized LSBs. The decoder caps every count, rejects trailing bytes and refuses a row
  unless min ≤ p95 ≤ max, count·min ≤ sum ≤ count·max, n_hot ≤ count and the histogram total equals count. Goldens:
  `tests/golden/rollup-l1-v0.hex`, `rollup-l2-v0.hex`.
- **Blob size caps** (item 518, BC-3327; the inventory snapshots and event payloads since item 330, §4): every read of
  a stored blob selects it through a test of its byte length (`capped::capped_blob!`, `octet_length`, which SQLite
  answers from the row's header without reading the value), so that a value longer than its kind's cap is refused
  unread, with the cap as its reason, where reading it took up to SQLite's limit of 10^9 bytes into memory before the
  decoder's caps applied. Each cap is an upper bound of the longest blob of its kind, computed in the code from the
  encoder's limits (raw ticks and chunks, rollups, edges) or, where the encoder leaves its counts to its callers, from
  the decoder's (label rollups, episode top images, session summaries, which also holds the rows earlier builds
  wrote), so that no blob the writer writes is refused; each statement states it as a number, which a test ties to the
  constant:

  | Kind | Cap (bytes) | How it is derived |
  |---|---|---|
  | raw ticks (`ticks::MAX_BLOB`) | 8 478 744 | 2^20 ticks: the envelope (9), the count (3) and the FOR64 encoding of order 1 at its widest (`for64::max_len`: 64-bit residuals, a base and a width per frame of 128); strictly increasing ticks, whose gaps sum to less than 2^64, keep the residuals of their 8 192 frames to about 53 bits, about 7 MB |
  | raw chunk (`chunk::MAX_BLOB`) | 10 706 972 | 2^20 samples: the envelope, the count, a validity bitmap (1 + 2^17), the values as above and two bytes of flag exceptions per sample; every sample valid takes a one-byte validity, so the largest chunk takes more than 98 % of it |
  | rollup (`rollup::MAX_BLOB`) | 81 674 | an L1 rollup: seven columns of 1 440 64-bit values (count, minimum, maximum, the two halves of the sum, p95, hot count); L2 with its 65 histogram columns takes at most 16 085 |
  | histogram edges (`rollup::MAX_EDGES_BLOB`) | 512 | 64 edges of 8 bytes |
  | label rollup (`label_rollup::max_blob`) | 65 185 958 (L1), 2 121 542 (L2) | the decoder's caps, the encoder leaving the counts to the rollup: 1 024 resources of two 512-byte texts, then per bucket of the level 16 versions, 4 096 combinations, 1 024 ON counts, 64 tags and the 2 overlaps, every value at its widest varint; the longest blob the decoder accepts at L2, and 1 440 bytes more at L1 (each bucket's index gap counted at two bytes, where a full day's 1 440 buckets take one); the read binds the cap of the level it asks for |
  | episode top images (`labels::MAX_TOP_BLOB`) | 66 306 | 64 images of 1 024-byte names with a share at its widest varint (as earlier builds could write; a share above 1 is left out on read) |
  | session summary (`labels::MAX_SUMMARY_BLOB`) | 266 860 | version 4, every list at 64 items of 1 024-byte texts, every share, score and rate at its widest varint |

  Tests encode a blob at or near the largest of each kind and check that it fits: the chunk's takes more than 98 % of
  its cap, the L2 label rollup, the top images and the summary take theirs exactly, the L1 label rollup its cap less
  1 440 bytes, and the ticks test encodes 2^20 ticks of random gaps below 2^43 µs (about 5.8 MB). The episode's
  entity, a text, is read the same way (`labels::entity_data!`, item 628, BC-3745): NULL past `labels::MAX_TEXT`
  (1 024 bytes), the most the writer writes; the episodes read leaves such a row out, as one whose entity is not
  UTF-8, and the relabel's delete and its restart rule's row read take it as a key that no replayed row holds; the
  history profile sums its byte length with `octet_length`, also from the record header, as does every other size
  sum of the store (the efficiency, the history profile, the format statistics and the process blocks' lengths:
  item 634; `length()` reads a TEXT stored in a blob column of a crafted file whole). A
  refused row goes
  the read's way for a row that does not decode: the raw reader, the compaction, the label rollups and the daily job
  report it and the writer moves it to quarantine; the format statistics count it as undecodable; the Ryzen Master
  repair skips its day (counted); the relabel takes it as a row of its label block that does not decode
  (`relabel::RelabelError::Corrupt`), so its worker records the block as kept for the version (a refused
  `label.version` chunk is known to the record's check by its row id and length, `relabel::ChunkRead`), except a block
  whose ticks row is refused, which no kept record can name: that block is skipped until the service restarts; the
  rollup and label rollup reads report the day (a gap, or the day computed again from raw data); the rollup parameters
  leave the edges out, as edges that do not decode; the episode and session reads leave the row out
  (`labels::Read::corrupt`); the migration's plan counts it as of no version, and its blob rewrite moves it to
  quarantine (raw rows, rollups) or leaves it (summaries, which have no quarantine origin). The version of a refused
  blob is not read: a blob that a later build wrote longer than this build's cap is taken as one that does not decode,
  not as a newer blob that stops the migration (`MigrateError::NewerBlob`), as the readers take any newer row. The
  copy into quarantine (`quarantine::move_row`) copies a blob only up to its origin's cap, and no value that is no
  blob (NULL, or a value of another type in a damaged file), which the quarantine's `data BLOB NOT NULL` refuses: the
  quarantine row keeps an empty blob in their place, and the reason. The rollup reads decode each blob as they read
  it, one at a time. The caps bound each blob, not a read, so the reads of raw rows decode each block as they read it
  (item 543, BC-3496): the raw reader (`reader::read_sealed`) holds one block's ticks row and chunk at a time (at
  most 19.2 MB) besides the samples it returns, where it held every block row of its range before decoding them
  (about 115 MB for a day of 4 h blocks of one series at the caps); the label rollups computed from raw data
  (`label_rollup::records`) read the ticks rows of their range one at a time, then each input's chunks one at a time,
  so they hold one row (at most 10.7 MB) besides the decoded ticks and records, where they held every ticks row and
  input chunk of the range, again at each request for today (about 0.95 GB for six 4 h blocks with the 14 inputs of a
  PC with one GPU, one disk and one network interface). A read through the readers' kept days
  ([§11](#11-queries)) also copies the rows it computes from, to keep them with its result, at most the kept
  days' bound of 8 MiB, counted as the kept days count rows: the blobs, the list of blocks and the chunk slot of
  every input of each block, each counted before it is allocated, so that a day of many small blocks cannot hold
  more (BC-3497; the copy is dropped beyond it, or at a row that does not decode, and the result is then not
  kept), and compares a kept day's rows with the snapshot's one row at a time, stopping at the first difference. The
  compaction (`compact::compact_group_day`) decodes each ticks row of a group-day as it reads it (it held the day's
  ticks rows, about 51 MB at the cap) and its chunks one at a time, as before. Measured on 2026-12-22
  (`slow_bench_sealed_reads_of_a_day`; the test binaries before and after the change run in turn, 20 rounds,
  release profile, other builds running; after the change against before, medians of the rounds): a day of six
  4 h blocks of one 1 Hz series read in 3.12 ms against 3.06 (paired ratio +2.7 %, from -10 % to +34 % across
  rounds), today's label rollups computed in 17.1 ms against 17.1 (paired -1.0 %) and taken from the kept days in
  3.33 ms against 3.54 (paired -6.0 %). Stage rows and process blocks have no cap: their encoders' limits bound no
  blob usefully below SQLite's limit (a stage blob may hold 1 024 groups of 65 536 ticks with their process ticks,
  more than 10^9 bytes; a process block of 2^20 ticks and 2^22 rows of 64-bit values reaches about 0.41 GB at version
  3, and more in the per-instance columns of version 2). Both are residuals of
  [threat-model.md](../security/threat-model.md) TM-91. The writer's start and the readers' open blocks
  (`reader::open_block_from_stage`, `shared_open::extend`) read the stage rows one at a time (item 541), so they hold
  the largest row and not the sum of the rows; they and the migration still read each row whole.

  Cost, measured on 2026-12-21 (release build; in-process A/B of the raw reader's statement against the bare columns,
  12 alternated rounds a run, three runs a measurement, each started once the processor load was below 20 % between
  other builds; the 200 series of a 1 Hz group read in the 48 half-hour slices of a day): the length test adds at most
  0.9 µs to the execution of the statement (one row, two blobs; within the spread of runs) and 1.1 to 2.9 µs to its
  compilation (+16 to +35 %), which every read does. A read of kept blocks (`read_series_kept`: the relabel's and
  Advice's reads), which decodes nothing, took 4 to 11 µs more, +5 to +9 % (52 to 114 µs before; significant in four
  of six measurements); a read that decodes a 4 h block 1 to 5 µs more, +1 to +4 % (148 to 165 µs before; within the
  spread of runs). With the binaries before and after the change run in turn, reads that decode a day block (about
  0.8 ms each) took 0.8 % more (`slow_bench_relabel_reads_of_a_day`, three runs), and the queries as long as before
  (`slow_bench_queries`, medians of five runs: 4 h 1.09 ms against 1.16, a day 2.27 against 2.32, 30 days of L1 2.84
  against 2.86), as do the label rollups (`slow_bench_label_rollups_of_a_timeline_per_minute`) and 20 reads of a
  day's label rows (+1 to +2 %), within the spread of runs. So the kept reads are the one path that the cap slows by
  more than 3 %. A statement prepared once and reused for the reads of a view would take the compilation out of each
  read, the cap's included, and leave the cap its execution cost; the compilation is 6 to 10 µs of each read without
  the cap.
- The codec byte keeps the format open: a later codec can be added without rewriting existing chunks.
- Tests: golden fixtures for every format version; property tests over constant, monotone, random-walk and bursty
  sequences, i64 extremes, random validity masks and flags, and jittered or gapped timestamps.

## 8. FOR64 codec

- In-house, safe Rust (`#![forbid(unsafe_code)]`), no dependency, in `perfy-store`. Decoders follow the `perfy-wire`
  rules ([ipc.md](ipc.md) §2.2): bounds-checked reads, caps before allocation, no recursion, trailing bytes rejected;
  arbitrary-bytes campaigns of at least 10^6 cases.
- Encoding of one chunk:
  1. choose delta or delta-of-delta for the chunk, whichever encodes smaller;
  2. divide the signed differences by their greatest common divisor (GCD factoring, for example multiples of 4 KiB;
     a divisor above 2^62 is not used);
  3. zigzag-map the quotients to unsigned integers;
  4. split into frames of 128 values; each frame stores its own base and bit width, then the values minus the base,
     bit-packed at that width.
- Codec choice per chunk, by encoded size: EMPTY (no valid value), CONST (all values equal), RLE (run-length), FOR64.
- Byte layout, fixed at M1a.10a (`perfy-store/src/for64.rs`) and frozen at M2c:
  - CONST: the value (zigzag varint).
  - RLE: run count (varint), then per run the value (zigzag varint) and its length (varint, at least 1).
  - FOR64: order (u8, 1 or 2); first value (zigzag varint); first difference when the order is 2 (zigzag varint); GCD
    (varint, 1 to 2^62); then per frame of up to 128 residuals: base (varint), bit width (u8, at most 64), the
    residuals minus the base packed LSB-first, with zero padding bits up to the next byte.
  - All arithmetic wraps, so every i64 sequence round-trips exactly; decoding rejects widths above 64, non-zero
    padding, over-long runs and trailing bytes.
- Measured at M1a.10a on generated data (property tests, not yet on captured data): a constant 4 h chunk of 14 400
  values takes at most 2 B; a ±3 LSB random walk takes less than 0.5 B/sample; a counter of 14 400 values with a
  constant step takes less than 300 B.
- Why not pco: pco 1.0.3 would add 13 crates to the always-on service (half, zerocopy and others: about 53k lines and
  about 190 unsafe sites, plus the zerocopy-derive proc-macro at build time), none of them audited by the imported
  registries, for a small estimated gain (0.8-1.1 B/sample against about 1.37 for simpler codecs). It was not measured
  at M2c, since the projection at the service's 402 series is 2.0-2.2 GB after one year, under the 5 GB target (DEC-109,
  DEC-133). It is proposed only if it cuts the projected one-year size by at least 30 %, after full audits of pco,
  better_io, dtype_dispatch and rand_xoshiro and delta audits of half and zerocopy, and with approval (DEC-43, B9).

## 9. Resolution table and compression targets

Resolution = max(sensor LSB, analysis step):

| Quantity | Resolution |
|---|---|
| utilisation | 0.1 % |
| temperature | 0.1 °C |
| power | 0.1 W |
| current | 0.1 A |
| voltage | 1 mV |
| clock | 1 MHz |
| fan speed | 1 rpm |
| byte rates | 1 KiB/s |
| link speeds (capacity, not traffic) | 1 kbit/s (125 B/s), exact for every standard speed |
| memory | 1 MiB |
| energy deltas | 1 mJ |
| display refresh rate (item 406) | 0.01 Hz, the step of the frame rate it is compared with (`frame.fps`); a refresh rate is no clock |

- A sensor with a coarser native LSB keeps its native LSB. The store refuses a series whose resolution differs from the
  stored one (`CatalogueError::Conflict`), so another resolution needs a new metric or source name. The resolution of
  every stored metric is in [metrics.md](metrics.md).
- One derived series is finer: `label.clock.reference` (the classifier's reference clock of a CPU_ALL run, the
  median of clock readings stored at 1 MHz) has 0.5 MHz, which holds every such median exactly, so that a recompute
  taking the stored value gives the online tags (N3C-F01). It is constant over a run.
- The storage research proposed finer defaults (temperature 0.01 °C, voltage 0.1 mV, power 10 mW, bytes 1 B); the
  approved table above applies (DEC-133). Measured on the M2c capture (2026-10-12): 0.835 B/sample with the table, 1.098
  with every LSB divided by 10 ([../dev/runs/M2c-capture.md](../dev/runs/M2c-capture.md) §6.2).
- Targets: raw ≤ 1.0 B per sample on average; a typical day ≤ 100 MB including processes; ≤ 5 GB after one year.
- Evidence: entropy of first differences, 90 s at idle (measured): per-logical-processor `% Processor Utility` 10.0,
  7.8 and 5.1 bits at 0.01 %, 0.1 % and 1 % resolution; memory bytes 7.5 bits (5.1 at 1 MiB); disk bytes/s 3.5-3.9 bits
  (60 % zero differences); network bytes/s 1.9 bits (83 % zero). Each 10× of resolution costs 2.2-3 bits. The critic
  counted about 900-1,000 series (about 560 from `Processor Information` alone), which gives 65-150 MB/day raw and
  4-8 GB after one year before tuning (R11).
- Means: the resolution table; CONST, RLE or FOR64 per chunk; shared timestamps per group; per-logical-processor data
  limited to `% Processor Time` and parking (frequency per core, everything else per CCD and total;
  [sensors.md](sensors.md) §3.1); sparse process data while IDLE; daily compaction.
- Efficiency (B per sample, MB per day, one-year projection) is shown by `perfy-collector doctor`; `Diagnostics`
  gives the window's About page the bytes per sample and the database size.
  Implementation (M1b.6, `stats::efficiency`, aggregate queries only): rows, blob bytes, samples and days per kind
  (raw chunks, raw ticks, stage rows, L1, L2), valid raw samples, file and free bytes. A raw sample is one slot of
  a stored chunk (valid or not; series without a chunk in a block count none); a rollup sample is one bucket. Raw
  B/sample = (chunk + ticks bytes) / raw samples; raw MB/day = the same bytes / days with raw data (MB = 10^6 B);
  the one-year blob projection is 30 × raw bytes/day + 365 × (L1 + L2 bytes/day), and the file projection scales
  it by the current ratio of used file bytes to blob bytes. `Efficiency::targets` compares them with the targets
  above. M1b.20 adds the sealed process blobs (rows, bytes, stored process rows, days), the instance and image
  counts, bytes per process row and process MB/day; the day target and the one-year projection count raw and
  process bytes together (30 days of both). Measured on generated data (`process_rows_are_counted_with_their_bytes`:
  24 rows per second out of 40 instances, five of them replaced every minute, CPU time in clock ticks, memory
  moving in 4 KiB steps, sparse I/O): 2.4 B per row, 5.0 MB per day at 24 rows every second.
  Cost (P-F07 of the 0.2.4 audit): the read walks the chunk table, the largest of the store, and each walk reads
  every leaf page of it. `efficiency` walks it once: one statement gives the rows, bytes, slots, days and valid
  samples (a second statement for the valid samples walked it again). `stats::totals` (`StoreView::totals`) gives
  the efficiency and the history profile of §10 from that one walk, for a caller that shows both; `history_profile`
  alone still reads its own efficiency. Measured on 3 000 chunk rows of 4 h (18.9 MB of blobs, release build,
  `slow_bench_totals`, 2026-11-15): 8.8 ms per walk with the other sums, 7.6 ms for the walk removed, 8.8 ms for
  both totals. Diagnostics and the Settings page took six walks per round before (one read and two reads of two
  walks each); they take three with the callers unchanged, two when the Settings read asks for `totals`, and one
  when both share a result.

## 10. Rollups and retention

- Daily job: starts at 00:05 UTC, catches up missed days through `job_state`, runs on the writer thread (§6) in small
  transactions, and is idempotent (a crash mid-job resumes).
- Numeric rollups per series and UTC day: L1 = 60 s and L2 = 3600 s, each with count, min, max, sum (mean = sum /
  count), exact nearest-rank p95 and n_hot (samples above the metric's hot threshold). L2 adds fixed-edge histograms,
  which merge across any range (time above a threshold, approximate percentiles).
- Implementation of numeric rollups (M1b.2, `rollup.rs`): computed from the valid samples of the day in quantized
  units; invalid samples are not counted, nor are samples flagged IMPLAUSIBLE (DEC-125: a value outside the metric's
  physical range, kept in the raw chunks for display but never in a minimum, maximum, mean, count or percentile). p95 is the smallest value with at least 95 % of the bucket's samples at or
  below it (rank ⌈0.95·n⌉). n_hot counts samples whose SI value is strictly above the metric's hot threshold; a
  histogram bucket i holds SI values in `[edge(i-1), edge(i))`, with open-ended first and last buckets. Thresholds
  and edges are per metric (`metric.hot_threshold`, `metric.histogram_edges` as f64 LE), set with
  `catalogue::set_rollup_params`; a metric without them gets no n_hot column or histogram. Histograms merge across
  rollups with identical edges (`rollup::Histogram`). The numeric rollups are checked against a naive oracle.
- Label rollups (categorical, M6b): seconds per state × dominant × workload, ON-seconds per resource, seconds per tag,
  mean confidence and classifier version ([analytics.md](analytics.md) §11.2). Their input is the classifier's
  stored per-second record. Implementation (M6b,
  `label_rollup.rs`, part of the daily job after the process aggregates): per completed UTC day with label data
  (sealed ticks of a group holding `label.*` series) and level, one `label_rollup` row (UNIQUE level, day)
  whose blob holds the day's resources (kind suffix and entity key) and its non-empty buckets: seconds with a
  valid state, the confidence count and sum (0.001 units, exact), the classifier versions, the seconds per state
  × dominant × workload, the ON-seconds per resource, the seconds per tag and, since D-17 (item 391, blob version
  2), the seconds of the overlaps of `label_rollup::OVERLAPS` (a tag and a resource role in the same second, which the
  other counts cannot give; [../dev/storage-format.md](../dev/storage-format.md) §6.2). Rows stored before decode
  without them, as not measured; no schema change. One transaction per day with the
  mark `label_rollup` (failpoint `label_rollup.before_commit`, covered by the job crash test); a re-run writes
  the same blobs. Raw retention waits for the mark, so labels are rolled up before their raw days go. The
  current day is computed on the fly from raw data and the open block (`label_rollup::load`,
  `StoreView::label_rollups`), and the readers keep the part of it that comes from sealed rows (§11, item 507). A
  rollup reads only the label series it counts (state, workload, confidence, tags, version and the roles; not the
  scores, the reason, the headroom or the reference clock), so a row of another label series that does not decode
  no longer keeps a day's rollups from being written again by the relabel. The daily job's rollups of a day leave out
  the seconds of a block whose samples of an input that places a second in them are unknown (item 529, BC-977,
  BC-3491, `label_rollup::completed_day`, `label_rollup::leaves_seconds_out`: the state, the workload, the tags and every
  role): a block of such an input that does not decode (the job moves it to quarantine after its steps) and such an
  input's raw row already in quarantine (an upgrade's blob rewrite, or a job whose label step failed after another
  step met the row); before, those seconds were written as seconds without that input (a `label.tags` block: seconds
  without a tag). A block of `label.confidence` or `label.version` leaves only that value out of its seconds, as for
  a second without it: leaving its seconds out lost the tags and roles of a block whose confidence alone was unknown,
  and the cross scan, which picks its hours from the rollups, lost those hours unnamed. Such a day's rollups are
  written once and kept; the relabel never writes them again (`write_day_if_whole`). The rollups computed on the fly
  (a day after the mark, or one whose stored rollup does not decode) leave out the quarantined rows' seconds the same
  way, so that they read as the rollups the job will store; a block that does not decode in place keeps its seconds
  there, without the input, and is reported (`LabelRead::corrupt`) until the job moves it. The per-minute timeline
  (`query timeline`, the pipe's `Timeline` and, since protocol 10, `TimelineNotRead`) names the minutes such a block
  left out of the rollups (item 531, `timeline::minute_unread`: the block's minutes that hold one of its ticks and no
  second in the rollups, the ticks read over the whole block, BC-3577; once the raw retention has deleted the block's
  day, the minutes, or after the minute retention the hours, in which the day's numeric rollups of a label series hold
  a sample, item 592, BC-3766; none once those are deleted too, nor for a block whose chunk of every label series
  failed to decode or was moved before its day's first daily job, which no numeric rollup counts since the job rolls
  the day up before the writer moves the rows it met: its minutes then read as "Not recorded" instead of "Not read",
  a residual that only a damaged store gives, item 646; every minute without a second in the rollups at
  every age for a block whose ticks row was moved, its ticks being unknown) in a note, and `TimelineNotRead` carries them as
  not-read spans, which the window words "Not read" instead of a gap ([ipc.md](ipc.md) §6.3). Tested: L2 buckets are
  the sums of their L1 buckets, the blob round-trips and survives 10^5 arbitrary inputs, the stored rollup equals the
  live one, the overlaps equal a per-second count, the version 1 golden decodes without overlaps, the rollups equal
  those of the implementation before item 507 on random records and random stores (`label_rollup_reference.rs`), and
  a chunk already in quarantine when the job writes its day leaves its block out (`label.tags`) or only its value
  (`label.confidence`, `label.version`), the rollup computed before the job alike (`label_rollup_tests.rs`, item 529).
- Relabel (RELABEL, DEC-153, [analytics.md](analytics.md) §11.3): after a raise of the classifier version, one of
  the rewrites of sealed raw rows besides compaction and the blob migration (the other is the repair below). Per
  sealed block of the `labels` group, one transaction replaces its `label.*` chunks (same keys; the ticks row is
  checked, not rewritten), the episodes and sessions that start at its relabelled seconds (those of an older version,
  and those of the current version that a replayed row of the same key overlaps, unless the row has a second past
  the block's last tick (ends after that tick + 1 s) and runs on past every replayed row of its key, item 607), and
  that day's label
  rollups and the numeric rollups of its rewritten `label.*` series when the daily job already wrote them and every
  row they read decodes (otherwise the stored rollups stay). No schema change: the
  pending blocks are those whose `label.version` chunk has a minimum below the version; `job_state` rows
  `relabel/kept/<block start µs>/<tick count>` record blocks that keep older seconds because their inputs are gone
  or do not decode.
- Repair of the stored Ryzen Master records (item 301, DEC-217, `rmsdk_repair.rs`, BC-2998): records that the
  judgement of [sensors.md](sensors.md) §3.4 refuses (`perfy_model::rmsdk::judge`) were stored as readings before it
  existed (on the development PC, 2026-11-06 to 2026-11-10: the records of #152 and the records of zeros of item 292,
  which kept the Tctl minimum of Measurements at 0 °C over 7 and 30 days). A one-time repair, run by the writer's
  maintenance passes from the first start of a build that has it, flags IMPLAUSIBLE (DEC-125) the samples of each
  stored record the judgement refuses and each value it drops, then writes the minute and hour rollups of the
  series-days it changed again from the usable values.
  - Scope: the series of source `rmsdk` whose metric is a stored field of the record, per sample group and entity; a
    record is their samples at one tick. Only sealed raw chunks are read, and only those holding a sample to flag are
    written, with their row's count, minimum and maximum (which leave IMPLAUSIBLE samples out, as the seal does); of
    the rollups, only those of the changed series-days.
  - Flags, not deletion: a chunk keeps its flags in its blob (§7), so flagging rewrites the blob (decoded, the flag
    set, encoded again; the values and the validity do not change), which deleting the samples (validity off) would
    cost as well. Flags are reversible and auditable: a flagged sample keeps its value (the raw reader returns it
    with its flag; queries, exports and analyses leave it out, §11), and an `rmsdk` sample flagged IMPLAUSIBLE with a
    value inside its metric's range was flagged by the repair (the provider and the writer flag only values outside
    it; the provider writes each value as the store keeps it, rounded to the resolution of its series, so the flag
    is that of the stored value, integration follow-up review SR-05). Samples stored by a collector before that
    change may carry its flag on a bound of their range (a value read within half a step outside it, stored on the
    bound). A rewritten chunk takes a new row id, one above the largest of `raw_chunk`, so that a reader that keeps
    what it computed from the sealed rows of a day, and checks those rows by their count and newest id, sees the
    rewrite (the count does not change). No row refers to a chunk's id; two readers name one, and neither loses a
    moved row: the blob rewrite's saved position (`WHERE id > ?`, §13) scans a row moved above it again and skips
    none, and a report of a corrupt row names the row's id at the time of its read (the daily job quarantines the
    rows it reports in the same pass; the pipe's readers only count them).
  - Cover: the repair covers what was stored before the first start of a build that has it: at the first
    maintenance pass that reaches the repair, the tick after the latest tick of the target groups committed or in
    the open block, at most the writer's clock plus 1 µs (a stored tick after the clock, from a damaged or future
    `series.last_ts` or a clock set back, would cover the broker's records to come: the cap is logged at Warn,
    review I5; a clock behind records actually stored, a tick of the open block after it or a target group's
    sealed-until mark after it (the bound the writer refuses frames before, so a sealed block that starts before the
    clock may hold ticks after it), keeps no cover and judges nothing until a pass whose clock lies after them, logged
    at Warn, integration security review I2 and integration follow-up review SR-04), kept in
    `job_state` (`repair/rmsdk/v4/cover`, the version of the judgement in the key) so that a
    restart keeps it. A stage that judges records without a cover judges nothing and stops the repair until the
    next start (review I4). That pass is normally the one at start, before the writer takes any frame; a later one when
    that pass ran the daily job or the rewrite of older blobs, failed, or met failing commits (Bounds below), and its
    cover then also covers the frames taken meanwhile. Only the records before the cover are judged: a block that
    holds ticks on both sides of it (the 4 h block of the upgrade, or the day block of that day once the daily job
    compacted it) is judged up to it. The records after it are the broker's, whose helper judges each record with the
    same function ([sensors.md](sensors.md) §3.4), so a change of what the broker refuses or drops raises
    `perfy_model::rmsdk::VERSION`, and the repair runs again, with a cover of its own, over the records stored until
    then (`perfy-broker` `broker::rmsdk_version_tests` compares the broker's verdicts with the judgement's over seeded
    records and pins the version). Only sealed chunks are rewritten,
    so the repair waits until every tick of the target groups before the cover is sealed (at most one 4 h block).
  - Reported fields (item 304, DEC-220): the judgement refuses a stored reading of exactly 0 in a field the machine
    reports. The repair takes, per target, the stored readings with a usable sample other than 0 in a sealed chunk,
    before its cover or after it, from the chunk rows' minimum and maximum (which leave IMPLAUSIBLE samples out, so
    a value the collector or an earlier repair flagged reports nothing; `rmsdk_repair::reported`), once before the
    dry run, and the apply judges with the same sets. The sets of the dry run that decides to apply are written
    with its planned mark, in one transaction (`repair/rmsdk/v4/planned/reported/<group>/<entity>`, the bits), and
    a dry run again after a kill during the apply takes them instead of reading the samples again, which raw
    retention or a flag set meanwhile can change (follow-up review L4, 2026-11-18: the apply and its continuation
    judged with sets read at different times). The set is still read from the usable samples of every record,
    those the same run refuses included; a field given a value only by records it refuses is reported, and the
    guard holds a plan that refuses every record for it. A field whose every stored sample is 0 is not reported: its
    zeros are dropped as before, never a reason to refuse. A record is judged on its stored values, flagged or not,
    so a record whose 0 an earlier repair flagged as dropped is refused once its field is reported. The dry run
    logs the reported fields by their metric (`reported=cpu.tctl,...`) and the refusals for a 0 among the reasons
    (`reported_zero`); the done line names the same fields (follow-up review I5: it named none).
  - Steps: the dry run counts the records the judgement refuses (by reason), the values it drops, the samples to
    flag, the chunks, the days, the first and the last refused record, the records judged and the group-days with more
    than half of their records refused; the host logs it (`WriterStatus::repair`). A guard (review L1,
    `rmsdk_repair::held`) holds a plan that refuses more than a quarter of the judged records, or more than half of them
    on more than three group-days: nothing changes, a held mark (`repair/rmsdk/v4/held`, its cover, with the plan's
    counts under `.../held/`) replaces the done mark, so the repair of this version does not run again, and the host
    logs the plan at Warn; a later build, or a decision, acts on it. Otherwise the decision is kept
    (`repair/rmsdk/v4/planned`, its cover), so that a dry run again after a kill during the apply applies too, even
    once raw retention has removed older days and raised the refused share (integration security review I3), and
    the apply starts at the next maintenance pass (60 s later): one transaction per group and UTC day with something
    to flag (its chunks and the rollups of its changed series; failpoint `repair.before_commit`), then one
    transaction with the done mark `repair/rmsdk/v4` (its cover) and the counts (`.../refused`, `.../flagged`,
    `.../first`, `.../last`); the host logs what changed and, when samples were flagged, tells the Advice worker that
    the stored telemetry changed (item 254's trigger: a kept Advice result is evaluated again from the flagged
    samples). No event kind of §4 fits a repair of stored data (they
    record the machine, the collector's gaps and the readers' marks), so the log and these rows record it. A pass
    that fails (other than on a full disk, which leaves the repair for a later pass) stops the repair until the next
    start; the host logs it once at Warn from the status, and it is not a failed write: the writer's last error, which
    the Health page shows as "Writes failed", stays clear (BC-2988).
  - Crash safety and idempotence: a kill leaves each day either repaired whole, its chunks with its rollups, or as it
    was, and no done mark; the next start repairs what is left. A sample flagged already is neither counted nor
    written again, so a run after a complete one changes nothing. A day with a row that does not decode is skipped
    and counted; a changed day whose sealed rows do not all decode, or include a quarantined one, keeps its rollups
    (counted).
  - Rollups: a changed series-day whose rollups are stored gets both levels written again from its raw samples
    (`jobs::roll_up_series_again`); a day not rolled up yet is rolled up by the daily job from the flagged samples.
    Days whose raw data retention deleted keep their rollups as they are, with the refused records' values: the
    repair cannot tell those records any more. With the default 30 raw days, the raw data of 2026-11-06 to
    2026-11-10 left the raw tier from 2026-12-06 to 2026-12-10, after which no repair reaches those days; their
    minute rollups are kept 365 days and their hour rollups forever.
  - Version: `perfy_model::rmsdk::VERSION` names the judgement in the done mark; a later judgement that refuses more,
    or a change of the broker's verdicts, raises it, and the repair runs again with a cover of its own. It is 4 since
    a reading of 0 in a reported field refuses the record (item 304); 0.2.850 shipped the repair of version 3
    (the stored fields judged as stored; 2 since the broker's helper applies the judgement, 1 never shipped).
  - Second run, version 4 on a store that 0.2.850's repair (version 3) processed (item 304): the marks of each
    version are its own, so version 3's done or held mark leaves version 4 pending, and version 4 keeps version 3's
    marks as they are. Its cover is set at the first start of the build that has version 4, so it covers the
    records version 3 judged and those the broker of 0.2.850 stored since. Every record before it is judged again
    with version 4's judgement: the records version 3 refused are refused again (same reason: the new check comes
    after the others), and those it kept with a 0 dropped in a field the store reports, or with a single limit below
    0 dropped (item 305, `negative_limit`), are refused now. The samples
    version 3 flagged are neither counted among the samples to flag nor written again, so the apply flags only the
    other values of the newly refused records and rewrites only their chunks and the rollups of their series-days.
    The guard's shares count every record version 4 refuses, those version 3 refused included: they measure this
    judgement on the store, so a store version 3 applied may be held by version 4 (nothing changes then, and version
    3's flags stay). A record that the broker of 0.2.850 kept with its zeros dropped is stored without those fields:
    the repair cannot tell it from a record without them, and keeps it; so is a record that a broker of version 4
    kept with a 0 dropped in a field it had not learned yet (the first 10 minutes of readings after each broker
    start, sensors.md §3.4), which lies after the cover of version 4 and is judged by no repair. On the development PC's exports (2026-10-19
    to 2026-11-18) version 4 refuses 1 792 records more than version 3, on 2026-11-06 and 2026-11-09, 33 260 of
    1 056 373 in all (3.1 %), two days over half: under the guard. Tested: `rmsdk_repair_tests.rs`
    `version_4_refuses_what_version_3_kept_on_a_store_it_repaired`, `the_guard_of_version_4_counts_what_version_3_refused`
    and `a_field_whose_every_stored_sample_is_0_or_flagged_is_not_reported` (a test stands in version 3's repair
    with its judgement, `Repair::of_judgement`).
  - Bounds: 200 ms per maintenance pass (`rmsdk_repair::BUDGET`) and at least one day, in a pass of its own: not one
    that ran the daily job (whose budget the pass spent, and which runs again at once when it stopped at it) nor one
    that rewrote older blobs, so a pass still spends at most one such budget besides its seals and a vacuum's
    continuation, and the longest pass stays the daily job's (200 ms and one unit) followed by the blob rewrite's
    (200 ms and one row); a pass of the repair takes 200 ms and one group-day (250 ms measured below) besides the
    seals and a vacuum's continuation (`writer_thread::State::maintain`, BC-2990). Not while commits fail (§6: a
    full disk or another error, whose commits the writer retries with a back-off; the repair's transactions would
    meet the same error). One block in memory at a time,
    counted whole: its ticks, its blobs, the values of its target series as `f64` with a flag each, one decoded chunk
    and one bit per sample to flag (a list of the samples to flag took 8 bytes each, 6.9 MB for a day block whose
    every record is refused; item 301 review F6). Measured (`slow_the_repair_of_30_days_of_raw_data`, release build,
    beside other builds): 30 days of raw data at 1 Hz (day blocks of 86 400 ticks; the ten series and the `pawnio`
    Tctl; rolled up) with 31 312 refused records on 4 days: 4 passes (3 for the dry run), the longest 250 ms, 770 ms
    in all; 10.7 MB for one block at most (10 726 006 B, debug build, 2026-11-17; 9.9 MB before the ticks and the
    bits were counted). A block holds at most 2^20 ticks: about 0.13 GB plus its blobs.
  - Tested (`rmsdk_repair_tests.rs`): the dry run's counts against the judgement of the fixture's records, and that
    it writes nothing; the flags of the refused records and the dropped values, the values unchanged, every other
    series byte for byte; Tctl's rollup minimum (45 °C instead of 0) and the other series' rollups unchanged; the
    done mark and its counts, no repair at the next start; a second run that changes nothing; the wait for the seal
    of the cover; the records after the cover neither counted nor flagged, in the cover's block and in a day
    compacted before the repair read it; a store without `rmsdk` samples; a row that does not decode; absurd values;
    a kill inside each day's transaction (failpoint) and at seeded random points (6 in the default tier; 60 in
    `slow_kill_harness_of_the_repair_60_iterations`, 50 of which left some days repaired and others not), each day
    repaired whole or as it was, no done mark before the last day, and the end state an uninterrupted repair's; the
    host's log of each state (`host::tests::the_rmsdk_repair_is_logged_once_per_state`); the broker's verdicts equal
    to the judgement's and the version pinned (`perfy-broker` `rmsdk_version_tests`); a day cached by the readers
    before a pass, read again after it; the guard (a store whose every SoC voltage is 0.45 V held, one shaped like the
    development PC's applied); a missing cover that judges nothing; a cover capped at the writer's clock; a real
    SQLITE_FULL (`PRAGMA max_page_count`) during a day's apply, the day rolled back and the same day applied once the
    limit is raised.
- Daily process aggregates (`proc_day`). Implementation (M1b.21, `proc_jobs.rs`, part of the daily job after day
  compaction): per completed UTC day and image (keyed by `proc_image.id`, item 635), the instances seen, the
  stored rows, the CPU time (sum and largest row, 100 ns), the largest private bytes and working set and the I/O
  bytes read and written (bytes), from the sealed process blobs; one transaction per day with the mark `proc_day`
  (failpoint `proc_day.before_commit`); a re-run replaces a day's rows with the same values. They sum stored rows:
  while IDLE thinning keeps one tick in ten, a row stands for one second (the rows are not weighted).
- "Today" is computed on the fly from raw data.
- Retention:

  By default (the "Keep summaries" history choice, named "All" before DEC-193, the retention before #87; the About
  page quotes these rows):

  | Data | Kept |
  |---|---|
  | raw chunks and process blocks | 30 days, deleted only once L1, L2, the process aggregates and the label rollups exist for that day |
  | process instances | until the day of their last row is deleted |
  | L1 rollups | 365 days |
  | L2 rollups, process aggregates and image names, label rollups, events, episodes, sessions, inventory snapshots | forever |

  In general (`JobPolicy`, #87):

  | Data | Kept |
  |---|---|
  | raw chunks and process blocks | `raw_days` (30; `None`: forever) |
  | L1 rollups | `l1_days` (365; `None`: forever) |
  | label rollups of level 60 | forever; with a bounded history tier, `l1_days` |
  | the history tier: L2 rollups, label rollups of level 3600, process aggregates, events other than inventory changes (annotations, marks, recording and history changes among them, except the recording change in force at the cutoff), episodes, workload sessions, boot sessions, quarantined rows, the System-log events (`system_event`, by their time; G-01) | `history_days` (`None`: forever) |
  | image names | forever; with a bounded history tier, until no instance and no process aggregate names them |
  | inventory snapshots, inventory change events (kind 6), the catalogue | forever (DEC-185 RS-2) |

  Annotations and marks (events 7 and 8) come from clients and are kept with the history tier (forever by
  default), so the collector bounds them at 1000 per caller SID per UTC day besides 10 per minute (SG3a decision
  D3, [ipc.md](ipc.md) §6.2), about 0.7 MB a day per account at most.

  Inventory snapshots are kept whole and forever, whatever the history size (DEC-185 RS-2), and one is stored only
  when its facts differ from the latest. Facts that the console session's agent reports (Game Mode, BitLocker,
  `.wslconfig`, the displays, the Game Bar) store at most one snapshot every 10 minutes (`FACTS_INTERVAL`,
  SG3AR-F02), and the Advice refresh's readings at most one more every 10 minutes on a counter of its own, so a fact
  that flips all day (a tampered agent, TM-29) stored up to 288 snapshots a day beside the inventory thread's own:
  at the 22.7 KB of the bench of §4, about 6.5 MB a day, 2.4 GB a year (R476-B2; not measured on a real store, whose
  snapshot size depends on its devices), each with its change events (kind 6), kept forever too.

  Flapping facts (decision 491, `inventory::Pace`, in the writer, in memory only): a key whose value changed more
  than 4 times within an hour among the snapshots offered to the writer flaps (the collector offers a facts snapshot
  at most every 10 minutes per source, so up to about 12 changes an hour; a person's change of a setting or a device
  comes a few times a day). While it flaps, a snapshot that differs from the stored one only in the values of
  flapping keys is stored at most once every 3 h, with the then current values; a change of any other key, a key
  added or removed (a device among them) or a `*.count` change is stored at once and carries the flapping keys'
  current values; the first snapshot offered once the key settles (at most 4 changes in the hour again, so within
  an hour of its last change) is stored at once, and the inventory thread offers one at least every hour. What is
  stored is kept forever (RS-2). A flapping key thus stores at most 8 snapshots a day where it stored 288. Shown
  late while a fact flaps, by up to 3 h: the `Inventory` reply (Know your PC, the hardware report), the facts Advice,
  Explain, Compare and a relabel read from the stored snapshots, and the times of its change events; after it
  settles, by up to an hour and the next offered snapshot. The online classifier sees every snapshot offered
  (`runtime` `on_inventory`), so the labels it writes are not late. A writer start
  begins with no history of changes. Tests: `a_fact_flipping_every_minute_for_a_day_stores_a_bounded_number_of_snapshots`,
  `another_facts_change_during_flapping_is_stored_at_once`, `the_settled_value_is_stored_at_once`.

- History size (#87, DEC-183, DEC-185 RS-1 and RS-2, `retention.rs`): the Settings choices set `JobPolicy`'s
  three tiers (raw days, minute days, history days): 1 day (1, 1, 1), 1 week (7, 7, 7), 1 month (30, 30, 30),
  1 year (30, 365, 365), Keep summaries (30, 365, forever; code 6, "All" before
  DEC-193), Keep everything (forever, forever, forever; code 7, DEC-193). Code 5, 2 years (30, 365, 730), is no longer
  offered (item 218, DEC-198): a stored or received code 5 still decodes, and the service reads it as Keep summaries.
  The window reads the raw days from the
  choice of the `Settings` answer (`Choice::tiers`), never from a constant of its own: Explain's cutoff and
  sentence ([ui.md](ui.md) §3.3, BC-2959). A tier kept forever (`None`) has the
  cutoff `i64::MIN`: its raw or L1 retention pass deletes nothing, and the compaction of raw days runs from the
  first stored day, going from one day with raw data to the next (a stray ancient block costs one step). Choice codes are stable and ordered: a higher code keeps every tier at least as long. With a
  bounded `history_days`, the daily job adds three passes after the raw and L1 retention, each one UTC day per transaction committed with its mark:
  `retention/label_l1` (label rollups of level 60 older than `l1_days`; failpoint `retention.before_commit`),
  `retention/l2` (numeric and label rollups of level 3600; failpoint `retention.l2.before_commit`) and
  `retention/history` (process aggregates by day, episodes and workload sessions by their end, events other than
  inventory changes and the recording change in force at the cutoff (§4), boot sessions by their end, quarantined rows by their data's time and the System-log events by their time (G-01); failpoint
  `retention.history.before_commit`), then, in one transaction, the image names that no instance and no process
  aggregate names, except those of instances the writer has not committed yet (`jobs::Keep::images`). A pass
  deletes only days before both its cutoff and the `rollup`, `proc_day` and `label_rollup` marks, and lists its
  days from the rows rather than from its mark, so a row stored later with an older time (an annotation of a past
  range) goes at the next run; the mark is the end of the last day deleted. Queries read the days before
  `retention/l2` (and `retention/l1`) as gaps (§11). Grace (RS-1): the writer thread takes a new policy with
  `FrameSender::set_policy(policy, not_before, timeout)` (`Command::SetPolicy`); until the first daily run scheduled
  (00:05 UTC) at or after `not_before`, each tier keeps at least what the policy in force before the change keeps
  (`retention::policy_in_force`, `grace_after_change`; a second change within a grace keeps what the first one
  protects), so an Undo before `not_before` deletes nothing the old policy keeps. `set_policy` returns the running
  `retention::Grace`. The collector (plan step S6, `settings_control.rs`) computes `not_before` as the change time
  on its own clock plus 12 h, never from a pipe value, and the grace with `grace_after_change`; it stores both in
  `settings.toml` before the writer takes the policy (`try_set_policy`, which never waits for room in the queue; a
  policy a full queue refused is sent again from the host loop), and at each start it builds the writer's
  `JobPolicy` and `ThreadConfig::grace` from the file (`store_thread::Retention`), so a restart within the grace
  keeps it. A file whose grace part is refused is rejected whole, and its defaults (Keep summaries) delete
  nothing that a valid file would have kept: after a rejected or unreadable file the host gives the writer the policy
  of the longest history choice the store recorded (206b; the newest `RetentionChange` event and those of the last two
  days, `event::retention_codes_to_keep`) when it keeps more than the defaults. The first change saved afterwards is
  recorded from that choice, and a recording change that opens its grace records a change to the defaults; with an
  accepted file, each start records the file's choice (or its grace's kept choice) again when it keeps more than the
  defaults and the store lost that event (`host::retention_record`, 208: a crash before the commit, a full queue),
  never dated before the newest stored change (BC-1920) nor, during a grace, before the changes a rejection reads
  until it ends (a clock behind the file), and with the collector's SID, so Sessions says the collector recorded it
  (208b). Only an older service, which does not
  know code 7, prunes a Keep everything store to its own defaults ([architecture.md](architecture.md) §4, "Service settings"). The daily job keeps
  running while recording is stopped.
  `retention::pending_deletion(old, new, not_before)` gives the window the run that will delete and, per tier, the
  UTC day before which data goes. `stats::history_profile` gives the inputs of the size estimate: blob bytes per
  recorded day of the raw tier, minute rollups, hour rollups and the rest (events, episodes, sessions, inventory
  snapshots, process aggregates at 48 B a row), the file-to-blob overhead ratio, and the recording share over the
  last 30 days (sealed ticks of the 1 s group over elapsed seconds). Tested (`retention_tests.rs`): 400 simulated
  days under each choice keep exactly their tiers, inventory snapshots and changes always; a second run changes
  nothing; a crash at the retention failpoints ends like an uninterrupted run; a shortening deletes nothing at the
  run within its grace and applies at the next; an Undo deletes nothing; Keep everything deletes nothing, and a
  run under Keep summaries after it deletes per tier; a query over deleted hour rollups is a gap.

- Process retention (M1b.21): the raw retention transaction of a day also deletes that day's process blobs and
  the instances whose last row is before the end of the day (children keep the parent PID; their parent link
  becomes NULL), except the instances whose rows the writer still holds (`jobs::run_daily_keeping`; the writer
  commits its pending rows before the job, so this matters only when that commit failed on a full disk). The
  writer then forgets its committed instances and looks them up again. Image names stay while `proc_day` names
  them (a few kilobytes); only a bounded history tier deletes them, once nothing names them.

- Implementation of the daily job (M1b.3, `jobs.rs`, `Writer::run_daily`): `jobs::is_due` is true from 00:05 UTC once
  per UTC day (mark `daily`). The writer first seals every block that ended before the current one, so the completed
  days are final; the job then rolls up each UTC day before the current one that has raw data and is not yet rolled up,
  in transactions of 32 series (`JobPolicy::rollup_batch`), each committed with the cursor `rollup/next_series`; the
  series of a day are listed once, by one walk of the `series` table (`jobs::series_of_day`: a search per batch from the
  cursor on left out series, or came back to the same batch at every pass, with one damaged row number, BC-3746). A
  damaged number can also hide sound series from the search by their number: such a series has no rollups of the day,
  the others, the day and the retention go on, and the service logs their number and the first one at Warn once per
  UTC day (`JobReport::series_not_found`, security review stagewalk-4). The label rollups list their series by such a
  walk too: a hidden label series failed them with SQLITE_CORRUPT, and with them the raw retention. A finished day moves
  the mark `rollup` to the next day with raw data. Day compaction follows (§6 step 4). Retention then
  deletes raw ticks, chunks and process blocks of days before the raw cutoff (`raw_days`) and the `rollup`, `proc_day`
  and `label_rollup` marks, one day per transaction
  (mark `retention/raw`), and L1 rollups older than `l1_days` and before the day the rollup works on, one day per
  transaction (mark `retention/l1`), then, with a bounded history tier, the history passes above. A step that fails does
  not hold the steps after it (S-F06 of the 0.2.4 audit, 2026-11-15): the job goes on with the next step and returns the
  first error once every step ran, without setting the `daily` mark, so the next pass retries the failed step. This is
  safe because every step reads only committed rows and retention deletes only what the steps are done with: raw days
  before the `rollup`, `proc_day` and `label_rollup` marks, L1 rows before the rollup's day (that day may be half rolled
  up; its later series would write L1 rows behind `retention/l1`), and the history tier before all three marks. Corrupt
  sealed rows met by the rollups, compaction and the process and label steps are reported and moved to quarantine, also
  when a step failed (BC-2509, 2026-11-17: the job's error was returned before the quarantine, and a failed compaction
  dropped its own report, so the rows that the steps had moved their marks past stayed in place and every read reported
  them until retention deleted their day). Damaged rows (item 635, BC-3804, BC-3747): SQLite checks the types of a
  STRICT table on write only and never checks UTF-8, so a damaged file can hold a real or a text in an INTEGER column
  and bytes that are not UTF-8 in a TEXT column. A raw or process row whose group or block start is not an
  integer is a corrupt row of the step that reads it (left out, then moved to quarantine, a ticks row whose blob decodes
  at its first tick with the end of that tick's UTC day as its block end, another at 0 without an end, where no read
  range meets it); a tick or
  row count that is not an integer checks nothing, and the row is read (its blob holds the ticks). The
  steps select by range, and one flipped serial-type bit (6 to 7) turns a block start into a real of about 8.8e-309,
  below every range and the retention's mark: once per UTC day, before its steps, the daily job therefore searches
  `raw_ticks`, `raw_chunk` and
  `proc_block` by type for rows whose block start or group (a chunk's series) is not an integer
  (`quarantine::stray_rows`, at most 256 per table, through each table's unique index: 5.6 ms for 54 000 chunk
  rows of a 107 MiB table, SQLite 3.50.4, file in the OS cache, 2026-12-29) and reports them corrupt; before, nothing
  reported such a row, its samples were missing from every read without a report and it stayed for good (review
  635-robustness-1, BC-3807). A search that fails (a page of an index that does not read) is named in the day's line of
  the rows left (below) and fails neither the steps nor the job. A stored time that is not an integer names no time, and
  a mark that is not one is no mark: its step starts again from the data. A step that so goes over days it did before
  keeps the rows a day has already, unless every raw row of the day still decodes and none was moved to quarantine: the
  rows computed again would hold less (label rollups, process aggregates; review damage-3). A `rollup` or `compact` mark
  whose record does not read fails its own step at every run, as before item 635, and not the job. The image names of
  `proc_query::instances` are decoded lossily, up to three times their stored bytes (U+FFFD takes 3 bytes for each
  invalid byte) besides SQLite's copy, with no length cap yet (item 630). The label series are read by the indexes of
  `metric` and `series` and by their records, so that a name damaged in one copy is taken from the other; when neither
  is UTF-8, the label step fails, no day is written without the series and its mark stays
  (`label_rollup::label_series_rows`, review normal-2). The process aggregates key an image by its id (`proc_image.id`)
  and read an
  instance for its image only, so an image name that is not UTF-8, or a damaged pid, creation time or time of an
  instance, leaves the day's `proc_day` rows whole (keyed by the lossy name, or without the instance, they were not
  written while the mark moved past the day and the raw retention then deleted the process blocks). The writer's start
  reads the same way: a `seal/<group>` mark that is not an integer is derived from the group's stored blocks, the end of
  the block that holds the last tick of its latest raw ticks row (a compacted day included; the end of the block of that
  row's start when its ticks do not decode; a mark of 0 would make the start and the readers replay the sealed ticks
  that the stage rows still hold), a `series.first_ts` or `last_ts` that is not an integer is derived from the series'
  stored rows, the start of its earliest or latest raw chunk or rollup day, at or before the true time (a time of 0 would
  be kept by `min` for good as the series' first time, review 635-correctness-1), and the next
  commit writes them back as integers. A derived `last_ts` is earlier than the last committed tick by less than one
  block span, or, when the series' latest ticks are only in stage rows, by up to the span plus the stage rows' time:
  for a group sealed once a day (a period above 1.4 s) the start of the previous day, up to about two days early, until
  the series' next commit raises it (review doc-1 of item 635); a writer epoch or an entity's `last_seen` that
  is not an integer is replaced, and a stage row whose `t0` is not an integer or whose data is no blob is moved to
  quarantine as a row that does not replay is (the readers' rebuild of the open block counts it as skipped); each kept
  the service from starting. The writer's lookup of a process instance (`ProcCatalogue::intern`, after each start and
  each daily run) takes a `last_ts` that is not an integer as no committed time; read with
  `get::<i64>`, it failed every group-1 frame, samples included, whose process section listed the instance, until the
  raw retention deleted the instance (about a day; with no raw retention, as long as the process ran; review intern-1
  of item 635); that path now reads only row ids with a typed read (`proc_instance.id`, `proc_image.id`, always
  integers; a crafted `id` of 2^63 - 1 makes the next id a real and fails the insert of a new instance). Columns still
  read with a typed read, where a value of another type fails the read (open): on the daily job's path `series.scale`,
  `series.sample_group`, `sample_group.period_us` and `metric.hot_threshold` (`rollup::series_params`, as a number or
  NULL: a text or a blob there, which only a crafted store holds since one flipped bit of a real gives an integer,
  fails the rollup batch at every run); at the writer's start
  `series.scale`, `series.counter_bits`, `series.sample_group`, `metric.unit`, `metric.kind` and
  `sample_group.period_us` (`catalogue::load`, `load_groups`, `register_series`), and the metric names, entity keys,
  series sources and group names, read as UTF-8 (item 630); in the readers' rebuild of the open block
  `series.sample_group` and `series.scale`; every column of `proc_query::instances_at` (the workload reads). A
  `series.scale` that is a number but not positive or not finite (one flipped sign bit of the real) fails the same way:
  the writer's start refuses it ("series scale must be positive", `Writer::resume`), and every readers' rebuild of the
  open block and every `series_meta` read of that series fail (`ReadError::BadScale`). Also open:
  an update of a row that holds such a value fails, since SQLite checks every column of a STRICT row it rewrites (the
  seal's update of a running instance's `last_ts`, the retention's `ON DELETE SET NULL` of a child instance's parent,
  the times of a series whose `scale` is damaged), so that step or commit fails at every run; an instance whose stored
  image names no image leaves its rows out of the aggregates; a damaged column that only the table holds while the
  unique index keeps the integer is not found by the search by type, which reads the index (the range reads search the
  same index, and find the row whole); and a corrupt row that
  a daily run finds in a day its own raw retention deletes is not moved (the job moves its corrupt rows after its
  steps).

  One damaged copy of an indexed key (item 635, BC-3930, BC-3931). SQLite keeps an indexed key in the table's record and
  in each index entry; one flipped bit in either copy (a serial type 6 to 7 makes an integer a real, 9 to 8 makes 1 a 0)
  leaves them different, and `PRAGMA quick_check` sees it only for a type change in the record of a STRICT table. A read
  by key takes the key from the entry, so a row whose record is the damaged copy still reads whole. A delete of the row,
  or an update of an indexed column, builds the index key from the record, does not find it in the index and fails with
  SQLITE_CORRUPT_INDEX (extended code 779), and with it its whole transaction. Each of these then failed at that row at
  every pass: the raw retention stopped at its day for good, the L1 and history retention and the compaction too, every
  stage commit and seal that adopted the damaged process instance failed (samples kept in memory), and the moves to
  quarantine stopped at the first failed one. Now the row stays in place and everything else goes on (`damaged_key.rs`):
  a transaction of the raw retention that fails with this code runs again row by row, each row in a savepoint, and its
  mark passes the day (`damaged_key::whole_or_by_row`; a store without damage runs the same statements as before); the
  adoption changes the other children; the moves and the blob rewrite go on with the next row. A raw row that the
  retention leaves is older than the raw tier's mark, which the queries respect, so nothing reads it.

  The minute retention and the passes of a bounded history are not among them: at such a row they end with the error at
  every run, as before item 635, with the rows of its day, of the later days and of the tiers after it kept, and the
  Health page shows "Writes failed". A row by row delete there did worse: the history passes list their days from the
  stored rows, so a row left in place came first in every call, and with the budget of 200 ms the job never ended
  (review repair-final-1, BC-3967); and in the comparison below, a minute rollup whose record held the key of another
  series' row cost its own series every read over a range with that day.

  The rows left are in the daily job's report (`JobReport::left`) and in the writer's status, by reason, table and row
  id: at most 32 (`damaged_key::LEFT_ROWS_MAX`), the others counted. The reasons are a key that differs from the one in
  its index, a row that only a damaged entry made look corrupt and whose record is whole, one whose record could not be
  checked within the bound below, a move to quarantine that failed for another reason, which a note gives, and a stage
  row that a seal covered and could not delete, since a page of its table does not read (§6 step 5). The
  service logs them in one line at Warn per UTC day (`the store file is damaged, and the maintenance goes on past it:
  <n> stored row(s) stay in place because ...`; `the daily maintenance left out a part of its work: ...` when no row was
  met). Rows met after that line are in the line of the next daily job, unless the service stops before it. No write of
  a reading failed, so the line does not set the writer's last error, by which the Health page shows "Writes failed".
  The job is done for the day, and the next daily job that meets such a row tries its move again.

  `REINDEX` is not used as an answer to the failure: it copies the record's key to the index, and when the record is the
  damaged copy, a row that every read found is found by none. The keys are repaired only where the right copy is proven
  (below), before the steps; what follows is what the steps do with a key that is not repaired.

  The day compaction runs only while the daily check below finds no damaged key in `raw_ticks` and `raw_chunk`. An entry
  out of order misleads the searches near it, and which rows they pass over depends on where the index pages stand, so
  that the deletes and inserts of a compaction, of any group and day, could hide rows that the reads find. A record that
  holds the key of another row makes the delete of its own row remove that other row's entry, without an error: SQLite
  looks for the key alone, without the row id, in a unique index of NOT NULL columns. While a key stays damaged, or when
  the check of the day could not walk the tables, no day is compacted, the day's line says so, and the `compact` mark
  stays: the 4 h blocks take more space (about 53 B for each row that a day block would save).

  A move to quarantine asks the records first, read without the indexes (`quarantine::stays`). A row reported not
  an integer is moved when its record holds such a value. A chunk reported without ticks, or with a sample count that
  does not match them, is moved unless its record decodes to as many samples as the ticks record of a group at its block
  start holds ticks; an intact chunk stays, also when the damaged entry is the ticks row's, or when the damaged value is
  the group in the series' own record, by which every chunk of the series is reported (review damage-6). A row reported
  for its blob
  is moved. The quarantine row takes its time from the record when that holds an integer. The search of a chunk's ticks
  among the records reads at most 524,288 of them for all the moves of one job; past that bound, which only a damaged or
  crafted file reaches, the chunk stays.

  The history passes take no day from a time that is a real: it may stand in the index entry of an intact row of any
  day, and a delete of 1970-01-01 would remove that row, since SQLite does not compare the entry with the record when a
  table has no foreign key (episodes, sessions, label rollups, System-log events).

  The daily check of the keys (`key_repair.rs`, item 635). Once per UTC day, before the steps of the daily job, the writer
  walks the unique indexes of `raw_ticks`, `raw_chunk` and `proc_block` in their order, until the job's deadline, and goes
  on in the next pass (the steps wait for it). A sound store pays that walk, which reads the index and, for the entries of
  the days that a step still works on (not rolled up or compacted yet, or past the raw retention) and of a tenth of the
  other days, another tenth each day, their records. An entry whose key no block of the catalogue can have is compared
  with its record too; when they agree, the catalogue is the damaged part and nothing is done.

  When an entry is out of its order, does not read or differs from its record, every entry of the table is compared with
  its record, within the job's deadline as well. The entries are held in memory and the rows read in the order of their
  ids, so that a file on a disk is read from its start to its end. For each row that differs, the right copy is taken
  only from proof:

  - A copy is the damaged one when no block can have its key (its group or series is not in the catalogue, or its start is
    no multiple of 4 h, or no midnight for a group sealed once a day; one flipped bit never turns such a start into
    another).
  - The entry is the damaged one also when a row whose two copies agree has its key, or when it stands out of its place,
    provided that the entries of all such rows are in their order and that both its neighbours are among them.
  - The record is the damaged one also when a row whose two copies agree has its key and was stored before it (a smaller
    row id): SQLite would have refused the second row. A row stored after it proves nothing: with the entry damaged, a
    relabel does not find the chunk and stores another one with the right key (review repair-final-3). Nor does the
    place of a record's key: the blocks sealed after the damage are inserted beside the damaged entry, by its key, and
    the right key of the record is then out of its place.
  - When both copies stay possible, the rows that a seal writes together decide: the ticks of a chunk's or a process
    block's group at that start, or the chunks of a ticks row's group, exist for one of the two only (not asked when a raw
    row of that start was moved to quarantine, or may be in a damaged quarantine that the step to schema v3 set aside,
    §13).
  - A record is taken as the damaged copy only when its blob decodes with the row's count and, for ticks and processes,
    starts in the block. An entry that names no row, or a row that has its own entry, belongs to the row that no entry
    names and whose record holds the entry's key.
  - One row not decided leaves the whole table as it is: rebuilding the index would settle it by its record. So does an
    entry that does not read: it may be a damaged cell of an index page, and a rebuild, which frees the pages of the old
    index, could then free a page of another table.

  Otherwise, in one transaction, the index is rebuilt from the records (`REINDEX`; a sound row whose key a damaged record
  took waits meanwhile at a start that no block has), and the right key is written to each record that was the damaged
  copy. The transaction commits only when the index then holds, entry by entry, the keys and row ids expected: those of
  the sound rows and those decided. Rows sealed or rewritten since the comparison therefore roll it back, and the table is
  compared again. Nothing read before a repair is written after it: the steps read the store after it, and a relabel
  planned before it is refused as `Stale` (`relabel::Rewrite::repairs`, against the `job_state` mark `keys/repairs`).

  What holds the writer thread, whose queue takes 2 to 3 minutes of frames: a pass of the walk or of the comparison ends
  at the job's budget of 200 ms, looked at every 256 rows. The decisions and the transaction end after 5 s at most, and
  within 20 ms at a stop of the service, by an interrupt of the running statement (`interrupt::limited`), with nothing
  changed. A table that stays as it is, for that limit, its size, keys that nothing decides or an error of SQLite, is
  not compared again for ten days, also after a restart (mark `keys/rest/<table>`), so that rows that cannot be decided
  do not cost the comparison each day; its index is still walked each day, for the compaction. One whose repair met
  other rows, a busy file or a full disk at each try is compared again the next UTC day. A file that another program
  holds, a full disk, or a read that fails in the walk ends the job's pass and the next pass tries again, five times,
  before the steps go on without the check until the next UTC day; while the writer knows the disk to be full, no repair
  is tried. Rows stored or deleted between two passes of a walk start it again, five times at most. A table of more than
  500,000 rows (about three years of 470 series with every raw day kept) is not repaired, for the memory (DEC-81) and
  the limit of 5 s.

  Cost, test build, 2026-12-29, on 500 series with one row per series and day, in the order the compactions write them,
  two rows to a page of the table, with the file in Windows' cache and outside it (opened unbuffered in between):

  | Chunks | Walk, a tenth compared | Every record compared | Repair of one key, in all | Longest pass of the repair |
  |---|---|---|---|---|
  | 15,035 (117 MiB, 30 days), cached | 6 ms | 46 ms | 86 ms | 86 ms |
  | the same, not cached | 0.10 s | 1.2 s | 0.82 s | 0.21 s |
  | 100,035 (785 MiB, 200 days), cached | 41 ms | 0.34 s | 0.61 s | 0.41 s |
  | the same, not cached | 3.0 s | 9.9 s | 10.6 s | 0.51 s |

  A repair takes at most 48 MB more private bytes than the walk at 495,000 rows (entries, expected keys and SQLite's sort
  of the index in memory).

  The service logs at Warn, once per UTC day, each table repaired, each table that holds damaged keys and was left, with
  the reason and the days until the next check, and each table whose check met an error that says nothing of its keys.

  Left as they are: a key for which both copies stay possible and nothing beside them decides (the series changed to one
  of a group that has ticks at that start, but no chunk of its own, with the entry in its place; the series of a record
  changed to one whose chunk was stored after it); a record whose serial type was damaged, which shifts every value
  after it, its blob included; an entry that does not read; two damages in one table of which one is not decided; a
  damaged row id in the entry of a day that no step works on, for up to ten days. The rollups and day blocks written
  while an entry misled the reads are not computed again.

  Measured (`key_damage_tests`, slow tier) against what commit cf1b17cc6, the build before item 635, kept
  (`tests/golden/one-damaged-bit-cf1b17cc6.txt`): the samples, label samples and process rows read, the samples of the
  minute rollups, the seconds of the label rollups, the rows of the process aggregates, what the hour rollups count, the
  jobs that end without an error, and those that end at all, after the daily jobs of the next two days and one past the
  raw retention, on a store of three days not compacted and on one whose first day is. With a bounded history, the raw
  and minute tiers and the history are kept for 38 days and the budget of a call is zero: the last job, 40 days after
  the first day, deletes two days and keeps the third, all of it is read after that job, and the days before it of which
  a table still holds rows are counted. None of the damages below keeps less than before, or leaves more expired days.

  | Damaged bits, one at a time | Damages | Cost something before | Now |
  |---|---|---|---|
  | keys of eight block rows, the newest ones among them: every bit of the group or series and of the start in the record and in the index entry, 8 bits of the row id in the entry; nothing sealed after the damage | 2,808 | 2,646 | 355 |
  | the same, one block sealed between the damage and the first job | 2,808 | 2,646 | 355 |
  | the same, three blocks sealed | 2,808 | 2,646 | 356 |
  | the keys of the compacted store, with a bounded history | 1,400 | 1,195 | 142 |
  | the keys of a label chunk, with a relabel of its block before the first job | 184 | 73 | 11 |
  | other columns of three of those rows; rows of `series`, `metric`, `entity`, `sample_group`, `proc_instance`, `proc_image`, `rollup` and `label_rollup` (the hour level among them) with their index entries; the marks of the daily steps and of the seals | 6,848 | 3,620 | 2,777 |
  | the same on the compacted store, with a bounded history | 4,288 | 1,439 | 1,015 |

  Of the 355 with one block sealed, 216 are bits of a serial type in a record, 121 bits of a serial type in an entry
  (which then does not read), 16 a row id in the entry of a day already compacted, which the check finds within ten
  days, and 2 the first case above for which nothing decides. Of the 142, 138 are serial types and 4 keys not decided.
  Of the 11, 5 are serial types, 4 the series of the entry beside a chunk stored after it, and 2 the row id. Without the
  check, the daily jobs leave readable every sample and process row that read before them
  (`slow_the_jobs_hide_nothing_that_reads_beside_a_key_not_repaired`, the 8,424 damages of keys of the first three
  rows). With two random damages in the keys, and none, one or three blocks sealed after them (10,000 pairs, 6,080
  tables repaired, 3,299 left), nothing that read before the check failed to read after it (`key_repair::tests`, 1,500
  pairs in the slow tier).

  Residual, as before item 635: 11 damaged bits of an entry of the hour rollups (10 of the series or the row id, 1 of a
  serial type) make it name a series or a row that does not exist. The delete of the hour tier passes over such an entry
  without an error, and its day, which the pass lists from the index, comes first in every call. A call of 200 ms goes
  past it unless the transaction of that day takes all of them; with the budget of zero of the comparison the job does
  not end.

  Residual: a damaged entry that is not repaired misleads the reads and the rollups of its day. With one of `raw_chunk` out of order, the
  retention's delete through that index can pass over intact rows of the day without an error (measured on SQLite
  3.50.4), which then stay on disk past the retention policy; no check finds them. An `episode_end` or
  `workload_session_end` entry whose end is a real or a lower integer than its record's can make the relabel's search of
  the end index seek past it and its neighbours without an error: rows that the rewrite replaces then stay beside the
  new ones. Not covered, each failing at that row at every attempt as before: the relabel's deletes (label chunks,
  episodes, sessions, rollups written again), whose block is then kept with its old labels, and the one-time repair of
  the stored Ryzen Master records, whose update changes a chunk's row id; the repair then stops until the next start.

  Residual: a step that still fails on one day at every run (an I/O error, or a
  value of another type in a column the steps read with a typed read, such as `series.scale`, `series.sample_group`,
  `sample_group.period_us` or `metric.hot_threshold`) holds the raw
  cutoff at its mark for as long as it fails, since retention deletes only raw
  days before the `rollup`, `proc_day` and `label_rollup` marks. The raw tier then grows by its daily size, 65-150 MB
  per day at the §9 estimate (about 24 to 55 GB a year above the 30-day policy), until the step succeeds. A step is not
  skipped after repeated failures: that would delete raw days whose rollups were never written. The service logs the
  failure at each maintenance pass (`maintenance: ...`, in `C:\ProgramData\Perfy\logs`), and the Health page shows
  "Writes failed: Perfy's service could not save readings" until the service restarts (the writer thread never clears
  its last error); that text names the saving of readings, which goes on, and does not say that older raw data stays
  (the Health reply has one flag for store errors, `store_error`; a line of its own for the maintenance needs a wire
  field). The incremental vacuum runs last. Failpoints: `rollup.after_batch`, `retention.before_commit`. Tested: rollups
  equal the rollups of an oracle of accepted frames; a second run changes nothing; retention over 400 simulated days; a
  crash at each failpoint resumes without rolling up a series-day twice and ends in the same database state as an
  uninterrupted run; 40 simulated days under a manual clock from 2026-10-01 (DST change on 2026-10-25) give the same
  runs, rollups and retention as 40 days from 2026-08-06 (no change), the job runs once per UTC day at 00:05 UTC, and
  the rollup of 2026-10-25 keeps the two local 02:00-03:00 hours of Berlin apart (UTC hours 0 and 1).
- Explain needs raw data, so it covers the days whose raw data the history size keeps (30 by default).
- A nightly `PRAGMA incremental_vacuum` returns freed pages. Implementation (M1b.4, `compact::vacuum_if_due`, last step
  of the daily job): when the last vacuum (mark `vacuum`) is at least `JobPolicy::vacuum_every_days` old (1 day since
  DB-FREE, 2026-10-12; 7 days before), free pages are released in steps of 256 pages, each its own transaction, at most
  `vacuum_budget_pages` (16 384 pages, 64 MiB) per pass (T4-F05); the writer's next maintenance passes (every 60 s)
  continue a vacuum that stopped at its budget, and the mark is set only when the free list is empty; a writer start
  reads the marks (a `vacuum` mark older than the `daily` mark), so a restart continues it too (track S follow-up 6)
  instead of waiting for the next night. The vacuum is best effort (T4-F04): an error is reported in
  `JobReport::vacuum_error` and the writer's `last_error`, the daily job is still marked done for the day, and the
  unchanged mark makes the next night retry. While the writer is in disk-full mode the vacuum is not attempted (it
  writes the relocated pages to the WAL first, so it would fail too); it stays pending and runs at the first maintenance
  pass after commits succeed again. Failpoint `vacuum.after_step`. On the M2c capture's store (125.1 MB at the end, one
  day after the last weekly vacuum) the free list held 2 396 pages: an incremental vacuum brought the file to 115.3 MB
  (-7.8 %); a full `VACUUM` would reach 113.3 MB. The rest of the gap between file and blob bytes is not free pages:
  `proc_instance` with its four indexes (17.9 MB) and the B-tree and overflow-page slack.
- Time zone: storage is UTC. A DST test covers 2026-10-25 00:00-04:00 Europe/Berlin (UTC storage unchanged, daily jobs
  run exactly once); the retention test runs 40 simulated days under a manual clock.

## 11. Queries

- IMPLAUSIBLE samples (DEC-125) enter no query tier: the raw M4 envelope skips them like invalid samples, and the
  rollup tiers never counted them. The raw read (`reader::read_samples`, the pipe's latest values and the live ring)
  keeps them with their flag; analyses use `RawPoint::usable` / `Sample::usable`.
- Tier chosen by span: raw up to about 1 day, L1 up to about 2 months, L2 beyond, with at most 50 input points
  per pixel. Rule (M1b.5, `query.rs`): the finest tier whose input
  points over the range (range / sampling period for raw, range / 60 s for L1, range / 3600 s for L2) are at most
  50 per pixel column; for a 1 Hz series in 1920 columns that is raw up to 26.7 h, L1 up to 66.7 days, L2 beyond.
  A tier whose data before `from` was deleted (marks `retention/raw`, `retention/l1`) is replaced by the next
  coarser one; L2 has none, and its days before `retention/l2` (a bounded history tier, §10) read as gaps, like
  the L1 days before `retention/l1`. Rollup tiers read the stored rollups of days before the `rollup` mark and compute later days
  (today, and yesterday before the daily job ran) from raw samples and the open block with the same function; a
  bucket enters the envelope at its start, or at `from` for a partial first bucket, with its min, max and mean.
  The result names its parts (item 584, BC-977): `rolled_from`, where its stored rollups start (the range's start, or
  the start of the first day the tier's retention did not delete), and `raw_from`, where the part read from raw data
  starts (the range's start on the raw tier; on a rollup tier the start of the first day that starts at or after the
  `rollup` mark, or the range's start when later); the range reads stored rollups over `[rolled_from, raw_from)` and
  raw data from `raw_from` on, and either is the range's end when the query read no such part. A day goes whole to
  the part its start falls in, so both are day boundaries the query used (item 610): the daily job writes the marks
  at midnights, and a mark off a midnight (a damaged or edited store) lies inside a day read whole from its rollup or
  left out whole. A reader tells by them whether a raw row moved to quarantine lay in data the query read raw, where
  it reads as a gap, or in a day read from its rollup (advisor.md §12.5a); the UI pipe's chart replies send such rows
  and the rows of `corrupt` as spans not read since protocol 11 (item 585, [ipc.md](ipc.md) §6.3 v11), and the console
  host's `query history` and the pipe client's `query series` list them after the gaps. Tested:
  `query_tests::a_query_names_where_it_read_rollups_and_raw_data`,
  `query_tests::a_query_names_its_parts_on_the_day_boundaries_it_read_by`.
  Gaps: on the raw tier, intervals between consecutive ticks of the group (and the range ends) longer than 1.5
  periods; on rollup tiers, runs of empty buckets and days without a rollup; clipped to the range. Rollup gaps that
  touch are merged; raw-tier gaps that touch stay apart (item 548): they touch only at a tick, which holds a sample,
  and one gap over both put that sample inside it. After a resume whose first tick of a 30 s series came 19.4 s
  after the Resume and the next one 109.4 s after it, the merged gap's parts (§5) were the sleep up to the Resume
  and 109.4 s of no data over the sample; the two gaps give the sleep up to the first tick and 90 s of no data
  after it.
  Tested: raw envelopes and gaps equal a naive M4 and gap oracle over random frames across seals, a restart and
  the open block, with lone ticks between two holes; with bucket-aligned columns, L1 and L2 give the same columns,
  minima and maxima as raw; the on-the-fly rollups of the current day equal the stored ones after the daily job.
  Days computed from raw samples (P-F14 of the 0.2.4 audit, `query::live_day`): a query reads of a bucket its
  count, minimum, maximum and mean, so such a day is computed with `rollup::envelope` (the values of
  `rollup::compute` without the percentile, the hot count and the histogram; property-tested equal). The day is
  split at the group's sealed-until mark, which lies on the bucket grid: every sealed tick is before it, every
  tick of the open block at or after it. The open block's part is computed for each request. The sealed part,
  up to six 4 h blocks per series and day, is kept by the readers' shared state (`sealed_days.rs`, inside
  `SharedOpenBlock`, so for every view opened with `open_shared`) per series, level and day, and used only by a
  snapshot that holds the sealed rows it was computed from: the same sealed-until mark, and the same count and
  newest row id of the day's ticks rows of the group and of the day's chunk rows of the series (a seal moves the
  mark; a compaction, a quarantined row and a retention pass change a count). The relabel writes the chunks of the
  label group again (it deletes each one and inserts its new bytes; SQLite gives the inserted row the deleted one's id
  when that id was the largest), so its rewrite can leave the count and the newest id as they were, and series of
  that group are never kept; the repair of the
  Ryzen Master records (§10) gives each chunk it rewrites a new row id, so a day it rewrote is computed again. A read
  that met a corrupt row is not kept; an entry outlives a row that became corrupt after it was computed until the next seal
  or until the writer moves the row aside. A day in which no sealed block of the group starts (the days before
  the first data of a store) is not read at all. Without a mark (a store filled without a writer) the day is read
  whole, as before. A range that starts at or after the mark (the open block's part of today) reads nothing of the
  sealed part (item 516, BC-980): every bucket of it ends before the range. Before, each such query read or computed
  the whole sealed part of today, up to 1 200 minute buckets from up to five 4 h blocks per series, to use none of it.
  Bound: 131 072 buckets (4 MiB). To make room, the entries of the oldest data leave first: by day,
  then by sealed-until mark (an entry computed before a seal leaves before one computed after it), then the one used
  least recently; a new entry of data older than that of every kept entry is not kept, nor one of data as old as the
  oldest kept while each kept entry of that age was used within the last minute (item 516, BC-3323): six times the
  shortest interval at which the window asks a range it follows again (10 s; the series picker over the 15-minute
  preset asks every 15 s). So a round of queries over more buckets than the bound, asked again in the same order,
  finds what it kept the time before; when the entries stored first left first, each entry of such a round left
  before the round asked for it again. A round no longer asked gives way to the next round a minute after its last
  use (with 15 minutes, the charts asked after the picker closed found no room for a quarter of an hour).
  Such rounds exist. The series picker of Measurements asks every series of the catalogue over the page range in one
  column: over the 15-minute preset, every 15 s, the minute tier for every series sampled every 18 s or more often.
  Its range starts before the mark in the 15 minutes after each seal (00:00, 04:00, ..., 20:00 UTC); each series of a
  group sealed in 4 h blocks (a period of 1.4 s or less) then asks for the sealed part of today, with or without
  samples (its group's ticks rows suffice), and the series of groups sealed in daily blocks have none of today. The
  development PC's catalogue (488 series, 2026-12-21; each series' group period read over the pipe with
  `QuerySeriesCoverage`) holds 470 series of a 1 s period, 50 of them in the label group (computed each time, never
  kept), and 18 of 30 s to 10 min. The other 420 series of a 1 s period ask for 100 800 buckets after the 04:00 seal
  (within the bound), 201 600 after the 08:00 one, 504 000 after the 20:00 one (the bound keeps 109 entries) and,
  after midnight until the daily job, the whole day before, 604 800 (91 entries). The charts of the Overview and of the
  six views on the minute tier (7 days, 30 days in 864 columns or more, 24 h in fewer than 1 728) take at most 62
  series of that catalogue, 89 280 buckets, within the bound; a layout of the user's (up to 10 charts of 64 series;
  "all N" in the picker checks a whole family) can take more than the 91 to 109 entries the bound holds, and keeps
  what fits in the same way. Compare reads raw samples and asks nothing of the cache. Measured (release build,
  `slow_bench_series_picker_round_of_today`: 420 series at 1 Hz, today from five sealed 4 h blocks and half an hour of
  the open block, 64 series per view; each run gives the median of 10 rounds after a first one; three runs of each
  build, alternately, the process pinned to one logical processor while other builds ran on the PC: the package
  18.9 % busy on average, 61.9 % at most; 2026-12-21). In the 15 minutes after the 20:00 seal, a round found 109 of
  the 420 series in the cache, 0 when the entries stored first left first, and took 429 to 473 ms against 586 to
  634 ms. After those 15 minutes, a round reads no sealed block: 17 to 19 ms, against 573 to 609 ms before item 516
  and 420 to 449 ms with the new order alone (109 series found).
  Measured when the cache came (release build, 30 series over 7 days in minute buckets, today from five sealed 4 h
  blocks and the open block, no daily job yet; `slow_bench_rollup_tier_of_today`, 2026-11-15): 78 to 79 ms per
  round before; 68 to 69 ms without the
  cache; with it 73 to 74 ms for the first round and 3.0 ms for the next ones, 1.15 MB held. Tested:
  `the_sealed_part_of_a_day_is_computed_once_for_the_views_of_a_database`,
  `views_with_the_cache_of_sealed_days_answer_like_views_without_it` (random frames, seals, a daily job, a label
  chunk rewritten in place, chunk and ticks rows moved to quarantine; it fails without the label rule and
  without either row count), `a_round_of_more_sealed_days_than_the_cache_holds_finds_what_it_kept` (120 series
  of 1 200 buckets asked twice in 64-series requests over 19:55 to 20:10: the second round finds 109 of them; 0 with
  eviction in the order stored), `a_range_after_the_sealed_until_mark_reads_no_sealed_block` (4 misses and 2 hits
  before item 516), `ranges_from_and_across_the_sealed_until_mark_answer_like_the_stored_rollups`, and the cache's own
  tests in `sealed_days.rs` (the order of eviction, `IDLE`'s minute, the bound).
  The Advice worker's memo of sealed process blocks (item 503, advisor.md §12.5a) checks `proc_block` rows by
  identity too: row id, block start, tick and row counts and blob length (`proc_query::sealed_blocks`, which reads
  the record, not the blob's pages), for the blocks before the group's sealed-until mark. A process block is
  written once by its seal (`ON CONFLICT DO NOTHING`) and deleted by retention or moved to quarantine; the format
  rewrite of §13 is the only update in place, and it writes the same decoded values again. A pass that rewrites a
  process block with other values gives it a new row id, as the repair does for chunks; otherwise the memo goes on
  answering the values it read. A block damaged on disk under the same identity is answered as it was read until
  retention deletes it, the memo's cut of old blocks or its byte bound drops it, or the service restarts.
  Label rollups of the days computed from raw data (item 507, `label_rollup::load`, `sealed_label_days.rs`): a
  rollup reads only the label series it counts (§10), decodes each sealed block's ticks once for all of them, and
  counts the seconds in dense columns (one slot per tick) and one accumulator per bucket; the rollups equal those of
  the implementation before item 507 (`label_rollup_reference.rs`; differential tests on random records and on random
  stores with gaps, a UTC midnight, the open block, ticks inside the second, spoiled values, label series in two
  groups, rows that do not decode and ticks read twice). A tick read twice (sealed rows over the open block, or sealed
  blocks over one another: a store the writer did not write, since a seal raises the group's sealed-until mark and
  deletes the stage rows it covers in one transaction) is one second, as one key of the earlier per-second map was:
  the slots are then the group's ticks sorted and merged, each field takes the last value read (a series' sealed
  blocks by start, then its part of the open block), and each role series gives every valid role it holds at that
  second. The buckets of the sealed rows of a day after the `label_rollup` mark (today, and
  yesterday until the daily job ran) are kept by the readers' shared state (inside `SharedOpenBlock`) per day and
  level, with what they were computed from: the series read (id, group, resolution and field of each) with the
  resources the roles name, and, per sealed block of the day, its start, its tick count, the bytes of its ticks row
  and the bytes of the chunk of each series read. A read uses an entry only when its snapshot holds the same series
  and the same rows byte for byte, the row ids aside (it reads the snapshot's rows one at a time and stops at the
  first difference, item 543). Bytes, not row ids and lengths: the relabel's rewrite can keep a
  chunk's id, its length and the day's row counts (above; BC-2986, BC-3300), and a chunk written again with the same
  bytes changes nothing. A seal, a relabel, a row moved to quarantine, a compaction or a retention pass changes the
  rows; a new label series changes the series. A day without a sealed row is not kept (security review queries-3:
  requests over days to come filled the bound with them, and today's entry then left it until the service restarted).
  The open block's part of the day is computed at each read and its
  buckets added to the kept ones, also for a bucket that both parts fill: the open block holds the group's ticks after
  every sealed one, so no second is in both parts. A store whose open block's first tick of the day is not after the
  last sealed one (sealed rows over the open block) is computed at once, where a tick of both parts counts once. Only
  label series of one group are kept this way (the collector writes them in the `labels` group; with several groups a
  second's record joins series of several groups, and the day is computed at each read). A read that met a corrupt
  row keeps nothing, so every read reports the row until the writer moves it aside; unlike the sealed days above, a
  row that becomes corrupt after it was kept changes its bytes and is read again; a read lists each failing row
  once. Bound: 8 MiB counted (the rows' bytes, the buckets with their lists, the series). The entries of the oldest
  days leave first, an entry older than every day kept is not kept once the bound is reached, and an entry larger
  than the bound is not kept: a read keeps today and, until the daily job ran, yesterday, and when the mark lags a
  31-day read keeps the newest days that fit (about 10 full days of minute buckets) instead of evicting each day
  before the next read asks for it. A read drops the entries of the days before the mark. Measured
  ([../dev/overhead.md](../dev/overhead.md#45-queries)): today's rollup at 23:30 UTC took 117-138 ms per request
  before item 507, 11-14 ms with the series read and the dense columns alone, and 2.2-2.8 ms with the kept part (one
  entry of 0.62 MiB). Tested: `load_equals_the_earlier_implementation_on_random_stores` (two reads through views on
  one shared state equal the earlier implementation), `a_tick_read_twice_is_one_second_as_before`,
  `the_daily_job_counts_a_tick_of_two_sealed_blocks_once`,
  `a_minute_split_between_sealed_rows_and_the_open_block_is_added_up`,
  `merged_buckets_of_two_parts_equal_those_of_the_whole`,
  `kept_days_answer_as_fresh_reads_through_the_changes_of_the_store` (more ticks, a seal, a chunk written again under
  its id with the same length, a chunk that does not decode, another tick count, a deleted chunk, a new label series,
  a block's rows deleted, the daily job), `shared_reads_from_several_threads_answer_as_fresh_reads` (four readers while
  the writer stages, seals and chunks are written again), `the_kept_days_hold_at_most_max_bytes`,
  `a_read_of_more_days_than_the_bound_keeps_the_newest`.
  Statements per series: a view reads each job mark, each group's sealed-until mark and each group-day's ticks
  rows once for its snapshot (`query::SnapshotMemo`), and a query reads the series' group and resolution once.
  The raw tier takes two statements per series (one inside the open block), a rollup tier three, where each
  series took four to nine. Statements are still prepared per use: the statement cache of `rusqlite` is not
  compiled in (§2), and a view cannot hold prepared statements beside its connection.
- The raw reader merges sealed chunks, stage rows and the open block into (timestamp, value, flags). Implementation
  (M1a.18, `reader.rs`): one point per tick of the series' group in `[from, to)`, the dequantized SI value (`None`
  for an invalid sample or a tick without a sample of the series) and the flags; sealed blocks first, then the open
  block, which holds every committed sample not yet sealed after replay, so stage rows need not be read. A reader
  without the open block sees the sealed part only. A range that starts at or after the open block's first tick of
  the group reads no sealed block (the open block holds only ticks after every sealed one), so a chart that
  follows the last minutes fetches and decodes no 4 h block: 0.03 ms per series against 0.27 ms
  (`slow_bench_query_inside_the_open_block`, release build, 2026-11-15). Tested against a naive oracle across
  seals and restarts. A scan that reads one range in slices (the relabel, [analytics.md](analytics.md) §11.3)
  passes a `kept_blocks::DecodedBlocks` (`reader::read_series_kept`, item 260): the decoded ticks of each group's
  blocks and the decoded samples of each series' last read, packed as in the open block, with the bytes they came
  from. A later read fetches the rows as before and uses a kept block only when the rows hold the same bytes (the
  ticks blob and its tick count, the chunk blob), so the result equals a read that decodes (property test
  `kept_reads_equal_reads_as_the_rows_change`, with rows spoiled, deleted, given another tick count and compacted
  between reads); a block that fails to decode is not kept. BOUND: the bytes kept never exceed the budget the caller
  gives, what each entry takes beside its blobs, ticks and samples counted (`kept_blocks::TICKS_ENTRY`,
  `COLUMN_ENTRY`: a tampered store with a block per microsecond held about ten times the budget, security review
  queries-2, and ending such a read compared every kept block with every block read); a block past it is decoded for its read only, and its samples are not packed when its chunk bytes and one
  byte per sample already pass the budget (item 506, BC-3415: packing a compacted day costs about as much as
  decoding it). The raw tier of a query reads the same way through `StoreView::query_series_kept` (item 506): a pipe
  connection's `QuerySeries` requests keep each series' blocks for the next request, across views and snapshots, so
  `perfy export`'s 2 h windows decode a compacted day once per series instead of once per window while the day's
  blocks fit the connection's budget; past it, the blocks kept first stay and the others are decoded at each window
  (`query::tests::kept_queries_equal_queries_as_the_rows_change`,
  `kept_queries_interrupted_at_each_check_leave_blocks_that_answer_right`; the collector's bounds are in
  `perfy-collector` `ipc::kept_reads`, [overhead.md](../dev/overhead.md) §4.5).
  A reader on another connection rebuilds the writer's open block from the committed stage rows with
  `reader::open_block_from_stage` (M1b.11; the replay code of `Writer::resume`, `OpenBlock::replay_stage_row`,
  without writing, over the same walk of the stage table, §6 step 5; rows that cannot be replayed are counted, and the
  writer quarantines them at its next start, or leaves them when it cannot),
  so it sees everything up to the last stage commit. `reader::latest` returns the latest sample of a series that
  is valid or flagged without a scan: from the open block if it holds one, else at `series.last_ts`.
- Read handle (M1b.12, `view.rs`): `StoreView` owns a read-only connection and answers catalogue, statistics,
  latest-sample, raw-read and tiered queries through store functions, rebuilding the open block from the stage
  rows on the first read. Callers outside perfy-store (the console host's `query` commands, the query pool)
  use it instead of a connection: perfy-store does not re-export `rusqlite::Connection`, so SQLite stays an
  implementation detail of the store and the collector needs no `rusqlite` dependency. The collector's pipe
  requests open their views with `StoreView::open_shared` (V5.11, `shared_open.rs`): one copy of the open block
  for every request, brought up to date inside each request's read transaction with the stage rows committed
  since the previous one, and equal to a rebuild of that snapshot ([../dev/overhead.md](../dev/overhead.md#45-queries)).
  `StoreView::gap_parts` reads the events once for the ranges asked of a view (P-F14 of the 0.2.4 audit): each
  series of a request asked with its own first and last gap and read the event table twice. A call whose gaps'
  windows (each gap and the window margin on each side, §5) lie in the range already read reads nothing; another one
  reads the range that covers both. A part depends only on the events within its gap's window, the disk-full episodes that
  overlap it and the last recording change at or before its start, so the wider read changes no part
  (`gap_causes_are_read_once_for_the_range_they_cover`, `the_parts_of_a_gap_depend_only_on_the_events_of_its_window`).
  The events of a read are sorted kind by kind once (`event::GapCauses`), so a gap costs a few binary searches and the
  events of its window, not a walk over every event read as before; disk-full episodes that overlap or touch are held
  as one time, so that a gap under many of them walks one. The loop over the gaps, up to one per pair of ticks of a raw
  read, asks the job's interrupt at each gap, and the chart replies pass that interrupt on (security review queries-1:
  with 50 000 episodes over 200 000 gaps, which only a tampered store holds, it held a query thread for minutes after
  the request had timed out).
  R476-B3 (the class of R479-F1): the disk-full episodes that started before a range read (`event::load_range`,
  for `Timeline`, `Advice`, `Sessions` and the gap parts) and the last recording change before the first gap
  (`event::last_recording_change_within`) are looked for among the 10 000 newest event rows before that time
  (`event::LOOKBACK_ROWS`), picked from the `ts` index alone and then looked up by id. Both filtered on `kind`, which
  no index holds, and walked every older event row (185 ms over 1.5 million events, R479). A stop of recording or
  a disk-full episode writes few events while it lasts (no sample and no inventory reading while recording is
  stopped; the readers' notes are at most 1000 a day per account), so its row is found whatever its age unless
  10 000 events came after it; beyond, its gaps read "no data". The host's read at its start of whether recording
  is stopped (`event::last_recording_change`) keeps the whole walk. An index on `(kind, ts)` would need a further
  schema step (`the_reads_before_a_range_pick_the_newest_older_rows_from_the_index`). The same class in `HistorySpan`
  (`stats::tier_span`): the oldest event other than an inventory change walked every older inventory change (kept
  whatever the history size); it is looked for among the 10 000 oldest event rows, and when all of them are
  inventory changes the next row's time stands for it, no later than the real one, so the window asks before a
  shortening (`the_oldest_history_event_is_looked_for_among_the_oldest_rows`).
- Process queries (M1b.23, `proc_query.rs`): `read_procs` returns the stored process ticks of `[from, to)` from
  the sealed blobs (the blocks that can overlap the range, by the block span of their group) and the open block, with
  the corrupt blobs met
  (a blob that decodes to other tick or row counts than its row's `tick_count` and `row_count` is corrupt too, as
  is a tick blob of a series read whose ticks differ from its `tick_count`, T4-F06);
  `instances` resolves instance ids to PID, CreateTime, image name, parent and span; `top` sums the rows of each
  image over the range (instances, rows, CPU time, largest private bytes, I/O bytes) with the totals of every
  process including the "other" buckets (the base of shares), ordered by CPU, memory or I/O, ties by name, at most
  100 images. `StoreView::top_processes` and `StoreView::read_procs` expose them. Tested against a naive
  aggregation across a seal and the open block, and the view against the writer's own answers.
- `QuerySeries{ids ≤ 64, from, to, px ≤ 8192}` returns, per pixel column, first, min, max and last (M4; returned as f32
  on the wire, sparse columns, as fixed by the wire codec, [ipc.md](ipc.md) §6.4), plus the tier used and the gaps
  ([ipc.md](ipc.md) §6.3).
- M4 (Jugel et al., PVLDB 7(10), 2014) gives pixel-exact line charts that never hide spikes; it is implemented
  in-house. Implementation (M1b.1, `m4.rs`): `[from, to)` is split
  into `px` equal columns (1 ≤ `px` ≤ 8192); an item at `ts` falls in column `floor((ts - from) · px / (to - from))`,
  computed in 128-bit integers; items arrive in time order; columns without a value are left out. A raw sample is
  an item with four equal values; a rollup bucket is an item with its min, max and mean (as first and last).
  Tested against a naive per-column scan. Each column also has the mean of its samples (UIR-D16 option (i), for
  `QuerySeriesMeans` of wire v3): a raw sample weighs one, a rollup bucket its sample count, clamped to the
  column's min and max. It also counts its samples with the same weights, and the query result carries the
  series' sampling period (POWER-COVERAGE, for `QuerySeriesCoverage` of wire v6): a rollup bucket with one valid
  sample is no gap, so the time a column's data covers is its count times the period, on every tier. Old buckets
  need no migration: every stored rollup row holds its count (§10).
- Tested properties: per column min ≤ first, last ≤ max; global extremes kept; at most `px` columns; envelopes from a
  coarser tier contain those from a finer tier; no hole or duplicate at the seam between live ring and store; results
  equal direct store reads.
- The query pool has 4 threads at above-normal priority (STRESS-Q: below normal, every query timed out under a full-load
  stress test); when a query times out, the statements of its views are interrupted (`perfy_store::interrupt`,
  T3-F01, 2026-10-12; repeated for at most 250 ms until the job ends), and the long readers check the interrupt at
  the head of each series, sealed block and day, so a job also stops between statements (R2-F03).

## 12. Exports

- Format: CSV in invariant culture ('.' as decimal separator, ',' as field separator, ISO-8601 UTC timestamps with
  `Z`), one row per sample, whatever the user's format profile (whose decimal and list separators can both be ','). No
  command exports a replay trace: only the collector's `--record` and `--lossless` write one (§13).
- Flow: the client (`perfy export`) asks the data over the UI pipe with the requests of the charts (`QuerySeries`) and
  writes the file in its own security context. The collector never opens a client-supplied path.
- Redacted by default (`perfy::cli::redact::CLASSES`: the user and computer names, user-profile paths, e-mail
  addresses, SIDs, UUIDs and GUIDs, MAC addresses, interface aliases); `--no-redact` turns redaction off. There is
  no serial-number class: serial numbers and other device identifiers are left out of the entity text by
  construction, in both modes (see M10.2 status below), and a serial number in free text that a report carries,
  such as a note, is kept unless it has the shape of a UUID.
- Sanitizing: a CSV text cell that starts with `=`, `+`, `-`, `@`, TAB, CR or LF gets a `'` before it (OWASP), then one
  that holds a comma, a quote or a line break is quoted, with `"` doubled; numeric cells are left untouched.
- Test traces come from real runs, scrubbed, at most 1 MB each, in `tests/fixtures/traces/` with a README (origin, date,
  scenario, machine profile).
- Parquet export is backlog B4.
- M10.2 status: `perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]`
  (`perfy::cli::export`) writes CSV from the existing `QuerySeries` request (one column per second, raw tier only,
  windows of at most one day, requests of at most 2 h and 64 series cut at every 2 h boundary of UTC so that none
  crosses a 4 h block, the rows of each request window merged by second in catalogue order and written through a
  1 MiB buffer, at most 7 200 samples of 8 bytes kept per series; item 506: a day of every series in 8.3 to 9.6 s
  against 31.6 to 31.8 s with requests of one hour and 16 series, the CSV byte for byte the same). The service closes
  a connection without a request for 10 minutes (ipc.md §6.2), and the export sends none while the reader of its
  output takes a window's rows: the request that finds the connection closed is sent again once over a new
  connection (R506-2). The pipe has no export request of its own. The CSV is long-form, one row per sample
  (`utc,metric,entity,source,unit,value,text`), instead of a `name [unit]` column per series, because series of
  different periods and many entities do not share rows; `text` names the codes of the `label.*` series. Entities
  never carry identifiers (a disk by model, a GPU by vendor and device id, an interface by its position in the
  catalogue, `net/0`, never any part of its GUID, EXPORT-PRIVACY) and pass through the report redaction unless `--no-redact`; text cells get the OWASP prefix. Values cross
  the pipe as `f32`: about 7 significant digits, and a tag bitset with bits 24 places apart loses its low bits.
  For such a `label.tags` value the export asks the per-second Timeline of that hour of the request window once,
  counted from the window's start and after the window's series, so that it holds every second of those series also
  at the store's live end (an hour's runs, at most 3 600, fit the reply's 4 096; R506-1) and writes that second's tag
  names and the exact bitset (LE-25, BC-2671); the text ends in `+?` only when that answer is missing (an older
  service) or does not give the stored value.
  Tests: `crates/perfy/tests/export.rs` (a console host replays F2 across a 2 h cut; the exported PPT, label names,
  disk entities, order, each second's state once in the export of every series, and the refusal to replace a file)
  and unit tests in the module.

## 13. M2c: lossless capture, format benchmark and freeze

- Timing: about 7 days, alongside M3.
- Capture: the console host with `--lossless` collects the native series without quantisation (f64 values, bit-exact
  round trip), so finer resolutions can still be evaluated afterwards. `--record <trace>` (M2a.44) writes the
  assembled frames as f64 values and their process rows to a trace file ([architecture.md](architecture.md) §5), which
  replays into a store of any resolution (a 1 Hz native trace of the development PC is about 5 KB/s); `--lossless` is
  that recording, made fit for a week (M2c.8). The store keeps its resolutions (the
  capture also shows what they cost) and the trace keeps the f64 values and every process row before the store's
  IDLE thinning, so `bench-format` replays the traces into stores of each resolution and process
  cadence. The trace rotates every 256 MB, is flushed every 10 s of trace time, and the run is bounded by `--until`,
  `--lossless-max-gb` and `--min-free-gb` ([architecture.md](architecture.md) §5). A trace header holds the series
  registered at the start of each run; series registered later in a run (a device added) are left out and
  counted.
- Runner: a per-user logon scheduled task created with the user's approval, with the settings planned for the agent
  task: ExecutionTimeLimit PT0S (the default 72 h would stop it), Priority 4 (the default 7 means below-normal CPU, I/O
  and memory priority), MultipleInstancesPolicy Parallel, battery stop and start flags false, RestartOnFailure PT1M ×
  999. It resumes after reboots with gap markers.
  As built (M2c.9, `scripts/dev/capture-task.ps1`, run by the user, non-elevated): principal and logon trigger by
  the user's SID, InteractiveToken (only while the user is logged on, never elevated, no stored password); triggers
  at logon (30 s delay, repeated every 5 min while logged on), 30 s after each resume (System log,
  Microsoft-Windows-Power-Troubleshooter event 1) and every 5 min from the registration on, all ending at the capture's
  end time; MultipleInstancesPolicy
  IgnoreNew instead of Parallel (the agent runs one instance per session; the capture is one host per data
  directory, and the repeated trigger must not start a second one; the host's `perfy.lock` refuses it anyway); the
  other settings as above. It runs a copy of a gated release build under
  `%LOCALAPPDATA%\Perfy\capture\bin\perfy-collector-<first 12 hex of its SHA-256>.exe`, checked against the audited hash
  before and after the copy: `target\` is rebuilt by every cargo run (a capture binary must not change under a
  week-long run, and a running image blocks the build). The data directory is `%LOCALAPPDATA%\Perfy\capture\data`
  instead of `target\captures\`: outside the repository (never committed), and not removed by `cargo clean` or a
  worktree removal. A second task shows a toast (`scripts/dev/notify.ps1`) 2 min after the end time.
- Run record: `docs/dev/runs/<id>.md` (command, start UTC, ETA, end criteria, stop procedure); the ETA is stated in the
  conversation, and a Windows notification is sent at the end (`scripts/dev/notify.ps1`).
- Benchmark `bench-format`, over the resolution and the IDLE process cadence: bytes per sample before and after day
  compaction, MB per day, one-year projection, write and decode time, compared with the §9 targets.
  Implementation (M2c.13): `cargo xtask bench-format [--from-capture [--include-newest]] [<trace or folder>...]`
  runs the `perfy-store` example `bench_format` optimized. It replays the traces in name order through the real
  writer (`bench_replay`: the collector's registration, `accept_with_processes`, `seal_due` every 60 s of tick
  time, then the daily job) into one scratch store per configuration under `target\bench-format\`: the
  resolution table, every LSB divided by 10, and every process section kept. Sections recorded without a keep
  hint get the analytics idle gate's verdict, computed as the collector computes it. `format_stats` decodes every
  sealed blob and reports bytes per sample by value codec and by series class (the rows of the §9 table), the
  4 h-block and day-block sizes (day compaction), MB per 24 h of covered time, the one-year projection against
  the targets, and the write and decode times. Not covered: the classifier's label series (not in a trace),
  seal spans of 1 and 2 h (day compaction leaves only the current day in seal blocks), open-block RAM and pco.
- Freeze v1: `docs/dev/storage-format.md`, golden v1 fixtures, `user_version = 1`, and `migrate` (decode v0, re-encode
  v1, the same quantized values), so the data collected before the freeze is kept.
  Implementation of `migrate` (M2c.19, `perfy_store::migrate`, `perfy-collector migrate
  --data-dir <dir> [--dry-run]`): the version checks (another application id, a newer `user_version`, or an
  older one without a step in `SCHEMA_STEPS` is refused and nothing changes; the list holds the steps from v0 to
  v1, v1 to v2 and v2 to v3) and the blob rewrite: every stage row, raw chunk and ticks blob, rollup, process
  block and session summary older than the version this build writes is decoded and written again at the
  current version, with the same values, in transactions of 256 rows; current blobs stay as they are, so a
  second run changes nothing. A row whose blob does not decode (a failed CRC, bit rot) is moved to quarantine
  with the reason `migration: ...` and a `Quarantine` event, and the rewrite goes on (T4-F02); a session summary,
  which has no quarantine origin, is left as it is and listed by id; the plan (`--dry-run`) decodes the older
  summaries and counts those apart (`Plan::undecodable`), so a plan after such a migration is a no-op (track S
  follow-up 5); a blob newer than this build is listed as such, not as work to do. A blob whose version is newer than this build
  writes stops the migration before any write of its batch and is not quarantined (a later build wrote it).
  The command holds the data directory's lock file `perfy.lock`, which every host,
  the installed service included, holds while it runs: the command refuses while the service runs (R2-F02).
  Tested on every blob golden (each older version moves to the current one with the same decoded values, a
  current one is left as it is) and on a store holding older blobs.
  Automatic migration at start (T4-F01, R2-F02, freeze branch): a host (console host or service) whose store has
  an older schema version with a step runs only the schema steps (`migrate::migrate_schema`, one short
  transaction each) after it takes `perfy.lock` and before `Writer::resume`, logs them, and refuses to start only
  if a step fails; any other state is left to `db::open`. The blob rewrite does not hold the start: every build
  decodes every older blob version, so the writer rewrites the older blobs later, in its maintenance passes
  (`Writer::continue_rewrite`, every 60 s), at most `JobPolicy::rewrite_budget` per pass (4 096 rows or 200 ms,
  plus the decode of one row), and not while the disk is full; a STOP is read between passes. A pass reads the
  ids of a batch and then one row at a time: its blob is read, written again and dropped before the next row is
  read, inside the batch's transaction, which the first change opens (P-F19 of the 0.2.4 audit, 2026-11-15: a
  batch of 256 process blocks held every blob and its new encoding at once, 250 to 370 MB). The ids of a batch are
  taken in increasing order after the last one done (`migrate::next_ids`), so the rewrite ends whatever row numbers a
  damaged file holds (BC-3746); a row that a search by its number does not find keeps its older blob. When a pass reaches
  the end of every table it sets the `job_state` mark `migrate/blob_versions` to this build's blob versions, so
  later starts do not scan again; until then each committed batch saves its position (`migrate/rewrite_target`
  and `migrate/rewrite_at/<table>.<column>`, removed at the end), so a restart goes on from there instead of the
  first row (freeze review I2); an error (a blob newer than this build) ends the rewrite until the next start
  and is reported as the writer's last error. Two kinds of damaged row do not end it (BC-701, BC-3977): a value
  that is no blob is moved to quarantine as a blob that does not decode, and a row that SQLite does not write again,
  because another of its columns holds a value of a wrong type (an UPDATE of a STRICT table checks them all), is left
  with its older blob, which every build decodes; `perfy-collector migrate` lists the first 32 ids of these rows, the
  service does not log them. A row whose record does not read still ends the rewrite, and the plan of `migrate`, at that
  row in every run. A schema step that fails (R2-F05: disk full during the step, a v0
  file whose objects differ) stops the start as before, now with the stable code `store-migrate-failed` in the
  collector log and the event log, and an exit of cause `migrate` in `host-exits.txt`; `doctor` lists it and
  reports it as a problem while the store does not open. The host does not stay up degraded for it (it has no
  store to serve). An upgraded service therefore starts and serves on its older store
  without a separate `migrate` step or an MSI custom action. Measured on a copy of the M2c capture store
  (125 MB, 1 548 older rows, release build, 2026-10-13): the start's schema step took 0.02 s and the host served
  0.1 s after reading its configuration, where the full `migrate` takes 4.4 to 4.6 s; the maintenance passes then
  rewrote the stage rows and 7 of the 28 version-0 process blocks in their first 3 passes (130 s), each pass
  within the 200 ms budget plus one block. `perfy-collector migrate` still runs the whole rewrite at once.
  Tested: `host::fault_tests::os_a_host_started_on_an_older_store_migrates_it_and_serves`,
  `os_a_host_serves_an_older_store_before_its_blobs_are_rewritten`, `migrate::tests::the_writer_rewrites_older_blobs_within_its_budget_per_pass`,
  `a_maintenance_pass_rewrites_older_blobs`.
- The step to schema v3 on a damaged quarantine table (`perfy-store` `quarantine_step`, BC-3976, 2026-12-29).
  ALTER TABLE ADD COLUMN validates the whole table when it is STRICT or has a CHECK (`pragma_quick_check`, once per
  column added), so one row with a value of a wrong type, a NULL or an unknown origin, or one page that does not read,
  failed the step at every start, for a table that recording and serving do not need. A row whose record does not read
  passed it, and then failed every reader of the table. The step has two ways, each a whole transaction with
  `user_version` 3:
  1. The plain statements, then a read that every row's record parses: all that a sound table needs.
  2. Only when SQLite refuses the table in the first way or meets damage in it (SQLITE_CORRUPT): the table is renamed
     `quarantine_damaged`, a new `quarantine` is created, and every row that reads is copied with its id, from the first
     one on and from the last one back, on a read-only connection of its own. Damaged values are replaced in the copy.
     A value whose bytes are still in the row is restored from them (the type of a value is a number in the row's
     header): a start or a row id read as a real, a text or a blob, a reason read as a blob, data read as a text, an
     origin with one damaged character. Otherwise the start and the row id become 0, the reason or the data empty, and
     the origin the one of the data's envelope, else `stage`, whose quarantine rows no reader looks up. The row's
     reason ends with what was done ("... (damaged row, step to schema v3: origin restored to raw_chunk)"). On damaged
     pages a row with several damaged values is not copied: a damaged page pointer can lead to the rows of another
     table. The old table is dropped in the same transaction only when `quick_check` finds its pages sound, no page or
     record failed the first way, every row was copied, and each damaged row had one damaged value, restored from its
     bytes. Otherwise it stays: it may hold bytes that the copy does not (one flipped bit in a record's header can make
     the row read with other values), and DROP TABLE fails on a damaged page or follows a damaged pointer. Two messages of
     `quick_check` do not say whether a page is damaged or was not given by the disk; the check then runs once more.

  Any other failure fails the step and leaves the file as it was, and the next start tries again: a read error of the
  disk, a file in use, a full disk, a failed write. After some of them SQLite ends the transaction by itself, so the
  step checks that it is still open before `user_version` and before COMMIT (a read error in each read is a test; host
  starts were checked by hand with a page of the table locked by another process). A sector of the table that never reads
  therefore keeps the service down, as before. The log, which a large copy fills before it fails, is folded and
  truncated. The host logs what the second way did (a `store` warning), and `migrate` and its `--dry-run` print it. The
  dry run says that it does not see every damage: a record whose header seems to hold one column more shows only in a
  table with the columns of v3.

  While `quarantine_damaged` is in the store:
  - The schema check accepts it, in a store of v3 only, with exactly v2's columns, and no other table; only the step
    from v2 makes it, so a store has at most one. No statement reads or deletes its rows, the history retention
    included.
  - The incremental vacuum does not run: it moves pages, and moving an interior page of the damaged table writes the
    pointer-map entry of each page it names, one of another table included, which a later move then follows. The free
    pages are used again; the file does not shrink.
  - `quarantine::holds_sealed_rows` answers yes for every day whose rollups may have been written at the step, so the
    relabel does not write those days' rollups again: a row that did not read may have been moved from one of them. The
    mark `quarantine/set_aside` keeps the end of the last such day, taken from the later mark of the rollups and of the
    label rollups, not from the PC's clock; only when neither reads as an integer, from the raw ticks and the stage
    rows. The step needs none of these tables: one that does not read is left out.
  - A raw row missing from a block with the `Quarantine` event of a move proves no key right or damaged for the daily
    repair (§10, `key_repair::beside`): it may be in the damaged table.
  - `doctor` checks each other table by itself and reports those checks: the check of the whole file ends at the damaged
    table and would hide other damage.
  - A later schema step that creates a table or an index must expect a page of `quarantine_damaged` right after the last
    root page, where `auto_vacuum` puts a new root. CREATE TABLE moves such a page, so the step to v3 itself fails when
    that page belongs to the quarantine and it or its parent does not read.

  Checked on every single bit of the headers, cell pointers and rows (the first 64 bytes of each) of the root pages of
  four quarantine tables, 3,816 bits: a leaf page with four small rows, one with data of 900 bytes and a reason of 74, one
  with data of 20,000 bytes, and an interior page. The plain statements refuse 1,238 of these tables and leave a row that
  does not read in 467; the step now moves the store with each bit, no sound row that still reads is lost, the readers of
  the table answer, and every other table passes `quick_check`. In 497 cases the old table is gone and the damaged row is
  whole; in 1,208 it stays. The dry run did not foresee 2 of them.

  At most one row's reason and data are held at a time (tested with rows of 1 MiB under a heap limit of 8 MiB). The copy
  needs room for a second table in the file and in the log. Time for 100,000 rows with 200 and 4,000 bytes of data (test
  build, one run on the development PC under load, 2026-12-29): a sound table 1.3 s and 5.4 s, one damaged row 3.8 s and
  12 s, every row damaged 1.2 s and 13 s, one leaf page that does not read 4.9 s and 10 s.

  Not covered:
  - Two damaged rows on sound pages, one that SQLite refuses and one whose record seems to hold one column more: the
    second is copied as it reads, and the old table is dropped.
  - A damaged overflow pointer: the statements accept it, since the row's record parses, so it stays in the table as in
    earlier versions, and so does its risk in the vacuum.

  Tests: `quarantine_step_tests.rs`, `host_fault_tests.rs`
  `os_a_host_started_on_a_v2_store_with_a_damaged_quarantine_serves`.
- Store file name (FZ-6, DEC-133): the frozen v1 store is `perfy.db` (`datadir::DB_FILE`); the development store
  was `perfy.v0.db` (`datadir::LEGACY_DB_FILE`). While it holds the data directory's `perfy.lock`, the host (before
  the schema step above) and `perfy-collector migrate` move an existing store: when `perfy.db` is absent and
  `perfy.v0.db` exists, `perfy_store::db::checkpoint_truncate` folds the log into the main file (`-wal` and
  `-shm` disappear when the connection closes), then one rename gives it the new name (a stray `-wal` or `-shm`
  follows it); a `perfy.db-wal` or `perfy.db-shm` without `perfy.db` refuses the move, since SQLite would apply
  it to the moved file. When both files exist the host opens `perfy.db`, logs a warning that `perfy.v0.db` was
  left in place, and never reads or deletes the old file. A move that fails (typically another program holds
  `perfy.v0.db` open) stops the start with the stable code `store-rename-failed` (collector log, event log,
  exit of cause `rename`, `migrate` before H4-02); the store stays whole under its old name and the next start
  tries again. `migrate --dry-run` says the rename would happen and plans on the old file. Queries (`query`,
  `doctor`, `diagnostics`) read `perfy.db` only: while only `perfy.v0.db` exists they say that the store still
  has its old name and that the next start renames it (`datadir::missing_store`, H4-01), and `doctor` reports a
  recorded `rename` exit as the `store-rename-failed` problem with its time (H4-02). Tested: `datadir::tests`
  (move, log in the file, both files, stray log, foreign file, the old name in `query`, `diagnostics` and `doctor`),
  `host::fault_tests::os_a_host_started_on_the_v0_file_name_renames_it_migrates_it_and_serves`,
  `os_a_host_with_both_store_files_uses_perfy_db_and_leaves_the_old_one`,
  `os_a_failed_rename_refuses_the_start_and_leaves_the_store_usable`, `migrate_cmd::tests` (rename, dry run, both).
- The series of the vendor sources (M4, M9) are not in the capture, so their cost is an estimate
  ([../dev/runs/M2c-capture.md](../dev/runs/M2c-capture.md) §6.2); the codec byte allows a later codec.
- Captures and scenario databases stay in gitignored folders; only aggregated results are committed (V8).

## 14. Robustness and verification

- Failpoints: feature `failpoints`, never present in release builds, armed by `PERFY_FAILPOINT=<name>`. Points: before
  and after each stage commit; between the seal insert and the stage delete (which must be one transaction);
  mid-rollup; mid-retention; mid-migration. The parent test checks `integrity_check`, that every acknowledged sample is
  read exactly once, and that a restart is idempotent.
- Ack-based kill test: after each commit the child writer prints the timestamp of its last committed sample; the parent
  kills it at seeded random times (the seed is printed and `PERFY_TEST_SEED` replays it), waits for the process to exit
  (`TerminateProcess` is asynchronous), reopens the database and checks that the data reaches the last acknowledged
  sample and holds each tick once. 200 iterations run in the `slow` tier, 20 in the default profile. A process kill
  leaves the OS file cache intact, so these tests cover the process-crash bound only.
- Implementation (M1a.19): `perfy-store/src/failpoint.rs`. The points exist in the crate's own test binary and
  with the cargo feature `failpoints`, which is a compile error without `debug_assertions`; elsewhere `hit` is an
  empty inline function. `PERFY_FAILPOINT=<name>[@<n>]` exits the process with code 86 at the n-th hit (no
  destructors, the database is not closed). Points: `stage.before_commit`, `stage.after_commit`,
  `seal.before_delete` (inside the seal transaction), `seal.after_commit`; `rollup.after_batch` and
  `retention.before_commit` (M1b.3); `compact.before_commit` and `vacuum.after_step` (M1b.4);
  `proc_day.before_commit` (M1b.21); `label_rollup.before_commit` (M6b); `migrate.before_commit` (M2c.19, in each
  rewrite transaction; registered and crash-tested since BC-660); `relabel.before_commit` (RELABEL, in each relabelled
  block's transaction; crash-tested by `relabel::tests`); `repair.before_commit` (item 301, in each repaired day's
  transaction; crash-tested by `rmsdk_repair::tests`); `retention.l2.before_commit` and
  `retention.history.before_commit` (#87, the passes of a bounded history, §10) and `key_repair.after_reindex` (item
  635, in the transaction of a key repair). The job test
  (`jobs::tests::a_crash_in_the_daily_job_resumes_exactly`) stops a child running the daily job at two random hits
  of each job point and checks `integrity_check`, that the next run rolls up exactly the remaining series-days, and
  that the end state, process blobs, instances and aggregates included, equals an uninterrupted run's (its fixture
  carries process rows since M1b.21). The child of the kill and failpoint tests is the test binary itself, re-invoked on
  `recovery_tests::recovery_child`; it continues a fixed timeline (1 s steps, jumps of 1-6 h so blocks seal often,
  two groups) through the writer thread and prints `ACK <clock>` after each acknowledged flush. Checks after every
  run: `integrity_check`, stored ticks of each group are exactly a prefix of the timeline reaching every
  acknowledged tick, values equal the timeline's, a second restart gives the same data. Since M1b.20 every frame of
  the first group carries a process section (three instances restarting every 90 min, two of them children of the
  first): every stored tick of that group has exactly the timeline's rows, the stored instances are exactly those
  the rows name, with `first_ts` and `last_ts` at their first and last stored row and the parent of the rule
  (dropping the process rows from the stage blob makes both tests fail; checked once). Default profile: 20 kills
  and each failpoint once; `slow_kill_harness_200_iterations`: 200 kills. Breaking the replay filter or
  acknowledging before the commit makes these tests fail (checked once, not committed).
- Disk full: simulated with `PRAGMA max_page_count`; sampling continues in memory, frames past the memory bound are
  dropped and counted, writing resumes when the limit is raised, and an event is recorded.
- Damaged file or page: rows that do not decode are quarantined and the rest is kept (above). A file that does not open,
  or a damaged page that the writer's start has to read (the catalogue, the `stage` tree), fails the start, and the
  service does not record until the file is moved away by hand. Moving it aside and recording into a fresh database is
  not built (item 698, open).
- Corrupt rows (M1a.20): at startup, a stage row that fails to decode, or names a series or group the catalogue
  does not have, or does not follow the open block, is moved to the `quarantine` table (one transaction with a
  `Quarantine` event, kind 3) and replay continues. The raw reader skips a sealed ticks or chunk row that fails to
  decode (that block reads as a gap for the series) and reports it; `Writer::quarantine` moves such rows aside, a raw
  row with its group, series and block end (schema v3, §4), so that its readers still take its block as unknown. A
  row whose blob is longer than its kind's cap (§7, "Blob size caps") goes the same way without being read, and its
  quarantine row keeps an empty blob; so does a row whose value is no blob (NULL, or a value of another type in a
  damaged file), which the quarantine's `data BLOB NOT NULL` would refuse.
- Installed service (V6): after a kill, the last committed sample is no earlier than the kill time − 5 s and
  `quick_check` passes after the SCM restart; after a reboot, the last sample is at most 5 s before the shutdown event
  in the System log; a sleep writes a gap marker.
- Soak (M10, after a 24 h warm-up): private bytes grow by less than 5 MB per day, handle and thread counts stay flat,
  the WAL stays ≤ 64 MB, database growth stays within ±30 % of the estimate and within the §9 targets, and the V5
  overhead budget holds.
- M1 done-when (V3): property tests; oracles comparing rollups, p95, histogram merges, SI scaling and wrap or reset
  handling with naive implementations; crash matrix; disk full; quarantine; DST and clock jumps; pinned SQLite build;
  benchmarks (chunk encode and decode, stage commit latency, 4 h, 1-day and 30-day queries) recorded in
  [../dev/PROGRESS.md](../dev/PROGRESS.md). Implementation (M1b.7, `bench_tests.rs`): `slow_bench_*` tests time
  each operation over repeated runs with `std::time::Instant` and print the median and p95 (no thresholds):
  chunk encode and decode (4 h and 1 day of a ±3 LSB walk), a stage commit of 900 series × 5 s, queries of 4 h and
  1 day (raw) and 30 days (L1) at 1920 columns, the rollup of one series-day, the compaction of one group-day of 50
  series and the daily job. Run optimized: `cargo nextest run -p perfy-store --profile slow --cargo-profile release
  --no-capture -E 'test(/slow_bench/)'`.
