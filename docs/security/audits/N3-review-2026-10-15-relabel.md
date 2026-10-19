# N3 review: background relabel (RELABEL, DEC-153)

Diff review of `main...wt/n23-relabel` before the relabel runs in the collector service (AGENTS.md §6). Verdict: no
new privilege, process, network access, dependency, DACL or elevated path; each rewrite stays inside the `labels`
group and one UTC day and commits atomically. Three Medium findings, each reproduced with a probe: a compaction or any
other transient error during a plan records a whole day as kept for good (N3R-F01); the last step of each plan holds
a read snapshot across pacing and pauses, which stops WAL checkpoints for the length of a pause (N3R-F02); a missing
label block widens the row delete to rows that the relabel does not replace (N3R-F03). Fix N3R-F01 to N3R-F03 before
it runs as a service on this machine; the Low findings can follow in the same series.

Status: review of 2026-10-16 (requested 2026-10-15) and delta review of the fixes the same day (§7: the relabel may run
as the collector service); the findings were fixed on `wt/n23-relabel`, one commit each after `cargo xtask check`
(N3R-F01 to N3R-F13 and N3R-F16 to N3R-F21; N3R-F14 and N3R-F15 no action); the fixes of N3R-F17 to N3R-F21 are not yet
reviewed. This copy differs from the reviewer's only in its Status lines. Severity scale of the request: High, Medium,
Low, Info (High corresponds to Critical, Medium to Major and Low to Minor in
[../../dev/report-style.md](../../dev/report-style.md#6-findings-and-severity)).

## 1. Scope and method

- Range: `git diff main...wt/n23-relabel` (merge base `bd9b317b`; 30 files, +4302/-174): 351504c8 design, 0d4f322d
  store, b29e5cf8 collector, 93a46e00 Advice and doctor line. Line numbers below are at 93a46e00.
- Read in full: `perfy-store` `relabel.rs`, the `writer.rs`, `writer_thread.rs`, `view.rs`, `open_block.rs`,
  `label_rollup.rs` and `jobs.rs` changes; `perfy-collector` `relabel.rs`, `relabel_worker.rs`, the `recompute.rs`,
  `host.rs`, `analytics.rs`, `advice_cmd.rs` and `doctor.rs` changes; `perfy-win` `power.rs`; the three test files;
  analytics.md §11.3 and §14, storage.md §10 note, DEC-153, docs/dev/runs/N3-relabel.md.
- Read for context: AGENTS.md §6, §7, §15; storage.md §2 (WAL), retention table; storage-format.md §8;
  threat-model.md TM-82, TM-90, TM-91; DEC-81, DEC-133; the unchanged callees (`compact.rs`, `jobs::retain`,
  `quarantine::move_row`, `catalogue::register_series`, `db::open`, `compare_cmd::LABEL_CHANGES`, `sched.rs`).
- Probes (2026-10-16): a `git archive` copy of 93a46e00 in the session's scratch folder, six `#[test]` functions
  appended to `crates/perfy-collector/src/relabel_tests.rs`, run with
  `cargo test --locked --offline -p perfy-collector --bin perfy-collector review_probe` (dev profile; a release test
  build stops at the `fault-battery` guard). All six passed; their output is in §6. The copy and its target folder
  were deleted afterwards. The author's gate, the crash test and the slow measurement were not re-run; the installed
  service was not run.

## 2. Requested checks

| Check | Result |
|---|---|
| `apply` validation | Ticks row compared byte for byte inside the `BEGIN IMMEDIATE` transaction (store `relabel.rs:524-530`); every series checked against `rewrite.group` (557-563), but the group itself is not pinned (N3R-F07); each new chunk decodes to the row's tick count (564-571); every inserted row starts in `[start, block_end)` and passes `valid()` (534-547). The labels the plan read are not compared (N3R-F04). |
| Delete scope | Version below the target, start in `[start, block_end)`, outside the kept ranges (486-514, 589-599). `block_end` can lie past the block's last tick (N3R-F03). Bounded to one UTC day. |
| `format!` SQL | `delete_older_rows` is private and called only with the fixed array `["episode", "workload_session"]` (590). No injection path. |
| `job_state` cleanup | Deletes only rows with the `relabel/kept/` prefix whose block no longer exists (628-632); `substr` comparison, no `LIKE` wildcards. |
| Transaction | One `Transaction` per rewrite; every `?` and the early `Stale` returns drop it, which rolls back; `SQLITE_FULL` maps to `DiskFull`. The writer never leaves a transaction open between commands (`register_series` starts its own the same way). |
| `on_battery` FFI | Correct (N3R-F14). |
| `Relabel` command | Runs on the writer thread between frames; 187 ms per day block (author); no back-pressure at 1024 queued commands (N3R-F15); grows with the episode table (N3R-F06). |
| Pacing and pauses | 49.7 ms/s measured by the author; the budget is a mean, single steps last as long as one slice read. Pauses hold a read snapshot in the last step (N3R-F02); pause rule (N3R-F16). |
| Memory | Working set only (N3R-F08). |
| Stop | `stop_within(5 s)` bounds the host; a worker that waits up to 300 s for a commit is detached, and the writer applies the queued rewrite before the shutdown flush. Bounded as stated. |
| Failure isolation | Planner panics are caught per block (`relabel_worker.rs:363-394`); no `unwrap`, `expect` or indexing on stored data in shipped code; two unchecked additions (N3R-F11). Planning errors are kept too eagerly (N3R-F01), commit errors not at all (N3R-F05). |
| Determinism | Stated limits are correct; five more are not stated (N3R-F13). |
| Power cut | Atomic commit (WAL, `synchronous=FULL`); covered by `a_crash_before_the_commit_leaves_the_block_as_it_was` (not re-run). |
| Disk full | Rolled back, block stays pending; each retry plans the block in full first (N3R-F05). |
| Concurrent compaction | Serialized on the writer thread; non-first blocks of the day become `Stale`; the first block of the day fails its plan and is kept (N3R-F01). |
| Retention | Whole days of every group in one transaction (`jobs.rs:366-390`): the rewrite is `Stale`. |
| Quick restarts | The stored versions are the cursor; at most the block in progress is planned again; no duplicate rows, except after a commit timeout (N3R-F04). |
| Rows outside the labels group | Not modified: `raw_chunk` rows of the group only, episodes and sessions of an older version, the day's label rollups and the numeric rollups of the rewritten label series, `relabel/kept/*` rows, spans of the rewritten series, registrations in group 10. Inputs, process rows, events, inventory and annotations are untouched. |
| Corrupt or crafted store | Decoders bounded (`MAX_CHUNK_SAMPLES`, CRC-32C envelope, strictly increasing ticks); a quarantined label block widens the delete (N3R-F03); a crafted catalogue can redirect the label group (N3R-F07). |
| Compare | `LABEL_CHANGES` unchanged and still correct (a v4 to v6 relabel moves GAME seconds to CAPPED, row 5). A window that mixes relabelled and older units is "not comparable" for GAME until the pass reaches it; kept blocks, including those of N3R-F01, stay "not comparable". |
| Advice worker | Evaluations read one snapshot, so each sees whole commits; the end-of-pass trigger can be lost (N3R-F10); the Inputs line is wrong for blocks kept by N3R-F01. |

## 3. Findings

### N3R-F01 A planning error records the block as kept until the next version raise (Medium)

- Status: fixed in 3b49ff06: typed planning errors (`PlanError::{Block, Transient}`), a changed-block check in the last
  view (`Planned::Changed`), `keep` with the ticks row read before the plan; the probe is
  `a_block_compacted_during_its_plan_stays_pending`
- Location: `crates/perfy-collector/src/relabel_worker.rs:339-354` (`keep`), 363-394 (`plan`), 511-514, 601-619
  (`failed`); `crates/perfy-collector/src/relabel.rs:404-421`.
- Finding: every `Err` of `plan_block` is treated as a block that cannot be planned: `failed` records it as kept for
  the version, which removes it from `pending_blocks` until the next raise (a day block is never compacted again, so
  its key never changes). The errors include transient ones: a view that does not open, a SQLite read error, a
  registration that times out after 30 s while the daily job holds the writer queue (which the code says can last
  minutes, line 37), and a block changed by compaction during the plan. `keep` reads the ticks row again instead of
  using the one the plan read, so it records the changed block.
- Evidence: probe `review_probe_compaction_during_the_plan_of_the_first_block`: aged F10d store, plan of the 00:00
  block; at the first pacing call the daily job of the next day compacts the day. The plan fails with
  `label chunk: corrupt label block: 2897 samples for 1500 ticks` (line 410 reads the new day chunk). The steps of
  `keep` then record the day block (2897 ticks) as kept: `pending_relabel` is empty, `version_counts` gives current
  0, older 0, kept 2897, and the Inputs line reads "0 % of the labelled seconds ... follow the current rules
  (version 6); 2897 s keep the labels of an older version (their measurements are gone)", while every measurement
  is stored.
- Impact: once per upgrade, when the pass plans the first 4 h block of a day while that day is compacted (00:05 UTC)
  or meets any transient error, a whole day keeps its older labels, episodes and sessions in Advice, Timeline and
  Compare until the next version raise, and Advice says that its measurements are gone. A pass paused by load (often
  on this machine, run record) reaches the blocks of the upgrade day later, which widens the window.
- Suggested fix: (a) in the last view of `plan_block`, check that the ticks row is still `block.ticks_blob` and return
  a "changed" outcome otherwise, so the worker lists the blocks again; (b) give `plan_block` a typed error: decode
  errors of the block's own rows and classifier panics are kept, I/O, open, timeout and "changed" errors leave the
  block pending for the next pass; (c) `keep` takes the ticks blob the plan read, so a block changed since is
  `Stale`, not kept.
- Regression test: the probe, asserting that the day block stays pending and is relabelled by the next plan. Bug
  class: transient error treated as permanent.

### N3R-F02 The last step of a plan holds a read snapshot across pacing and pauses (Medium)

- Status: fixed in c6db8505: the old chunks are read in one view without pacing, and the view is dropped before they are
  patched; the probe is `no_read_view_is_open_while_the_plan_paces`
- Location: `crates/perfy-collector/src/relabel.rs:404-422`; `Pacer::end_step` and `wait_while_paused`
  (`relabel_worker.rs:127-156`).
- Finding: the view opened at line 404 (a `BEGIN` read transaction whose snapshot is taken at open, `view.rs`) stays
  open while `host.pace()` runs once per label series. `pace` sleeps for the budget (19 times the step at 50 ms/s)
  and then waits, without a limit, while a live GAME, VR or LIMITED second or battery power holds. SQLite cannot
  checkpoint the WAL past that snapshot meanwhile. analytics.md §11.3 promises one short read view per slice;
  storage.md §2 sets a 64 MB WAL limit and names readers that never finish as the cause of WAL growth.
- Evidence: probe `review_probe_a_read_view_is_open_across_pacing_in_the_chunk_loop`: at each pacing call the host
  writes one row and runs `PRAGMA wal_checkpoint(TRUNCATE)` on the writer connection. Of 75 calls, the 45 of the
  replay loop checkpoint; the 30 of the chunk loop (30 label series) are blocked (busy = 1).
- Impact: every plan holds the snapshot for at least the budget sleeps of its last step (about 1 s per 50 ms of chunk
  work, inferred); a pause that begins then (a game, a build, battery) holds it for the whole pause, and the WAL
  grows with every stage commit and seal of that period (not measured; a 4 h seal inside a long pause can pass
  64 MB, inferred). No data is lost; disk use and the cost of reads and commits grow until the pause ends.
- Suggested fix: read the old chunks of every series (about 30 rows) in the view without pacing and drop it before
  patching, or open one short view per series; never call `pace` with a view open.
- Regression test: the probe, asserting that no pacing call finds the checkpoint blocked. Bug class: long-lived read
  transaction (storage.md §2).

### N3R-F03 A missing label block widens the delete, and finished rollups are recomputed from partial rows (Medium)

- Status: fixed in 83862b4e: only older rows that start in runs of relabelled seconds are deleted, never past the
  block's last tick; a finished day's rollups are written again only when every row decodes, otherwise kept (open
  question 2, option A, accepted by the orchestrator, N3R-F21); tests
  `a_missing_label_block_does_not_widen_the_row_delete`, `a_day_with_a_row_that_does_not_decode_keeps_its_rollups`
- Location: `crates/perfy-store/src/relabel.rs:466-482` (`block_end`), 533-534 and 589-599 (`delete_older_rows`
  over `[start, block_end)`), 609-626 (rollups; corrupt rows ignored with `let _`).
- Finding: (a) the delete covers older-version episodes and sessions that start anywhere in `[start, block_end)`,
  where `block_end` is the next existing label block or the end of the UTC day. When a later label block of the same
  day is gone (the daily job moves an undecodable ticks row to quarantine, `compact.rs:136-150`,
  `quarantine.rs:43-71`), its hours fall inside the earlier block's range: their older rows are deleted, and nothing
  replaces them, because the replay steps only seconds with a stored label. (b) The day's label rollups and the
  numeric rollups of its label series are written again from the sealed rows that still decode (`write_day` and
  `roll_up_series` skip corrupt rows, and the list is discarded); on a day whose rows went partly to quarantine after
  the daily job, the rewritten rollups lose those seconds. Rollups and these rows are kept forever.
- Evidence: (a) probe `review_probe_a_missing_label_block_widens_the_row_delete`: aged F10d store with one episode and
  one session of version 4 at 05:00; the 04:00 label block deleted as quarantine does; the relabel of the 00:00 block
  reports `rows_deleted: 4, rows_inserted: 2`, and the rows that start at or after 04:00 go from (1 episode,
  1 session) to (0, 0). (b) inferred from the code, not run.
- Impact: only on a store with a corrupted label row (the brief's assumption): episodes and sessions of up to 20 h,
  and part of the day's rollups, are lost; after raw retention they are the only record of those hours. Other days,
  other versions and other tables are not touched.
- Suggested fix: (a) delete only rows that start at a relabelled second: pass the relabelled runs as `keep_rows_in`
  is passed, the same rule that `owns` applies to inserts; (b) when `write_day` or `roll_up_series` meets corrupt
  rows, keep the old rollups (skip that part and log it) instead of writing partial ones.
- Regression test: the probe (rows at 05:00 kept), plus a rolled-up day with one quarantined label block. Bug class:
  derived rows rewritten from incomplete sources.

### N3R-F04 A rewrite applied twice duplicates episodes and sessions (Low)

- Status: fixed in 0126c27a: the rewrite carries the `label.version` chunk its plan read, and `apply` is `Stale` when it
  differs; tests `a_rewrite_applied_twice_is_stale_the_second_time`, `a_second_application_of_a_rewrite_is_stale`
- Location: `crates/perfy-store/src/relabel.rs:519-530` (only the ticks row is compared);
  `crates/perfy-collector/src/relabel_worker.rs:38` (`COMMIT_TIMEOUT` 300 s), 486-500, 527-555.
- Finding: `apply` checks that the ticks row is the one read, not that the block's labels are still the ones the plan
  read. A second application of the same rewrite finds no older row to delete and inserts the rows again. The worker
  can produce one: when the writer does not answer within `COMMIT_TIMEOUT`, the rewrite stays queued; the next pass,
  10 min later, plans the block again if the first rewrite is still queued, and queues a second one.
- Evidence: probe `review_probe_a_rewrite_applied_twice`: first `Done { rows_deleted: 2, rows_inserted: 2 }`, second
  `Done { rows_deleted: 0, rows_inserted: 2 }`; episodes and sessions 1/1 after the first, 2/2 after the second.
- Impact: needs a writer thread busy for about 15 min or more (300 s, then 600 s, then one plan); the block's
  sessions and episodes then count twice in Advice, Timeline and Compare (inferred; not seen in the tests).
- Suggested fix: carry the version chunk blob (or a hash of the block's label chunks) in `Rewrite` and return `Stale`
  when it differs.
- Regression test: the probe, second application `Stale`.

### N3R-F05 A commit refused for a lasting reason stalls the relabel at the same block (Low)

- Status: fixed in e181a91d: typed commit refusals (`RelabelRefusal`); a refusal that may last fails the block after 3
  attempts and the pass goes on, a full disk or no answer ends the pass, nothing is planned while `disk_full_since` is
  set; tests `a_rewrite_the_store_keeps_refusing_fails_its_block_and_the_pass_ends`,
  `no_block_is_planned_while_the_disk_is_full`
- Location: `crates/perfy-collector/src/relabel_worker.rs:486-500`; logging 487-495 (at most 3 messages; `in_pass`
  stays set, so 3 per process); `crates/perfy-store/src/writer.rs:962-964`.
- Finding: every commit error ends the pass, and the next pass starts with the same newest block. Errors other than a
  full disk, a stopped writer or a timeout recur: `RelabelError::Invalid`, a CHECK constraint, or `SQLITE_CORRUPT`
  from a damaged page of the episode or session tables, which the delete reads whole (N3R-F06). While the disk is
  full, `relabel_block` refuses at once, but the worker plans the block in full before each attempt.
- Impact: older blocks are never relabelled; one full plan of the same block every 10 min (at most about 10 s busy
  for a day block, within the budget); Advice keeps saying "Perfy relabels the others". The writer's `last_error`
  shows "relabel: ..." in the store status.
- Suggested fix: classify commit errors: full disk, stopped writer and timeout end the pass; others record the block
  as failed and the pass goes on; skip planning while `WriterStatus::disk_full_since` is set.

### N3R-F06 The row delete scans the whole episode and session tables inside the writer transaction (Low)

- Status: fixed in b0afa4c9: `end_ts > ?1` added; both deletes search the end index
  (`the_row_delete_searches_the_end_index`)
- Location: `crates/perfy-store/src/relabel.rs:494-502`.
- Finding: `SELECT id, start_ts FROM {table} WHERE start_ts >= ?1 AND start_ts < ?2 AND version < ?3` has no usable
  index (only `episode_end` and `workload_session_end` exist, `db.rs:186, 196`), and both tables are kept forever
  (storage.md retention table). The writer hold time of a commit grows with the store's age.
- Evidence: probe `review_probe_query_plan_of_the_row_delete`: `SCAN episode`, `SCAN workload_session`. Probe
  `review_probe_commit_time_and_the_episode_table` (dev build): commit of a 4 h block 3.0 ms on the fixture,
  33.1 ms with 300 000 more episode rows.
- Impact: tens of milliseconds more per commit after a year or more of episodes (estimated from the probe; release
  build not measured); no back-pressure; a damaged page anywhere in either table fails every commit (N3R-F05).
- Suggested fix: add `AND end_ts > ?1` (a row that starts in the block ends after its start), so the end index
  bounds the scan, as the range queries of `labels.rs` do; no schema change.

### N3R-F07 The label group comes from the catalogue and is not pinned in `apply` (Low)

- Status: fixed in b01db2ac: the label group is pinned to id 10 and to `label.*` series in `label_series` and in
  `apply`; tests `only_the_label_series_of_the_label_group_are_rewritten`, `the_store_pins_the_collectors_label_group`
- Location: `crates/perfy-store/src/relabel.rs:127-153` (`label_series`: the group of the first `label.version`
  series), 557-563 (series checked against `rewrite.group` only).
- Finding: `apply` accepts any `rewrite.group` and checks only that each series belongs to it; `label_series` takes
  the group of whichever `label.version` series the catalogue lists first, provided `label.state` is in the same
  group. A catalogue in which both sit in an input group makes the planner treat every series of that group as a
  label series, and each gets invalid samples at the relabelled ticks, which erases input data of the block. The
  collector registers label series in group 10 only (`LABEL_GROUP`).
- Impact: needs a catalogue changed consistently, not random corruption; write access to the store allows worse.
  Defence in depth.
- Suggested fix: `label_series` requires group 10 (a constant in perfy-store, or passed by the caller); `apply`
  refuses a rewrite whose group is not that group or whose series metric does not start with `label.`.

### N3R-F08 Peak memory measured as working set only (Low)

- Status: done in the commit of this copy: private bytes with a concurrent Advice evaluation peaked at 37.3 MiB (1-day
  store) and 64.3 MiB (7-day store), below 100 MB; a pass adds about 35 MiB (analytics.md §14); a 30-day store is not
  measured (run record, next step 3)
- Location: analytics.md §14 (RELABEL measured); `crates/perfy-collector/src/recompute.rs:270-298`
  (`InputStream::next` decodes the process rows of each slice through `proc_seconds`).
- Finding: the 59.8 MiB peak is a working set; DEC-81 limits private bytes to 100 MB, which doctor checks
  (`self.mem.private`). The main term is the decode of the whole 4 h process block for every 30 min slice (32 rows
  per tick at most, about 460 000 rows per block). The Advice worker (TM-90) and process-row queries (TM-82) decode
  the same blocks and can run at the same time.
- Impact: private bytes during a pass, alone and with an Advice evaluation, are not measured; a total above 100 MB is
  possible (inferred). Doctor would warn; nothing crashes.
- Suggested fix: record `self.mem.private` in the measurement run with an Advice evaluation running; read the process
  rows bounded to the slice (run record, next step 1).

### N3R-F09 Self-cost warnings during a pass do not name the relabel (Low)

- Status: fixed in da5a5816: a self-cost series `self.relabel.busy` (no wire change); while the relabel runs, the
  own-cost card and doctor's self-cost warning say how much of the collector's CPU time it takes
- Location: `crates/perfy/src/ui/pages/sensors.rs:49, 199` (budget 15 ms/s on the mean);
  `crates/perfy-collector/src/doctor.rs:428`.
- Finding: a pass adds up to 50 ms/s to the collector's CPU for 1.6 h of wall time or more (analytics.md §14
  projection for 30 days), so the Sensors own-cost card turns to Attention and doctor reports "self-cost: mean CPU
  ... above the budget of 15 ms/s". DEC-153 accepts the cost, but neither place says that a relabel causes it; only
  the console status line shows the pass.
- Suggested fix: doctor already computes the stored versions: while older seconds remain, add "a relabel after a
  classifier upgrade is running" to its self-cost line; the UI needs the planned `RelabelStatus` (protocol 7) or the
  same stored-version count.

### N3R-F10 Blocks removed by compaction stay in `not_ready`, so the pass never ends (Low)

- Status: fixed in e935a71f: the entries of blocks not ready are kept only while the block is listed, and the tail waits
  only for runs that began at a relabelled second; tests `a_block_not_ready_then_compacted_does_not_hold_the_pass`,
  `a_session_that_began_after_the_upgrade_does_not_hold_the_block`
- Location: `crates/perfy-collector/src/relabel_worker.rs:422, 442-454, 503-509`; `crates/perfy-collector/src/relabel.rs:157-160`.
- Finding: an entry of `not_ready` is removed only when the same start is planned again. A NotReady 4 h block that
  compaction merges into the day block (every start but 00:00) is never planned again, so `not_ready.is_empty()`
  stays false for the process lifetime: `end_pass` does not run, the totals line is not logged and the Advice worker
  is not asked for a new evaluation (it still runs every 10 min, TM-90). `open_in_block` also waits for runs that
  started at current-version seconds of the block, which `owns` never inserts; a block that holds an upgrade waits
  for the end of the first session after it (up to the 24 h tail).
- Evidence: inferred from the code.
- Suggested fix: after each `pending()`, keep only the entries whose start is still listed; count only runs that
  start at an older second in `open_in_block`.

### N3R-F11 Unchecked additions of stored counts (Low)

- Status: fixed in 14378039: counts capped at the block's ticks and summed with saturation, the Inputs share computed in
  `f64`; the same class fixed in `format_stats` (BC-66)
- Location: `crates/perfy-store/src/relabel.rs:751, 756, 758`; `crates/perfy-collector/src/relabel.rs:438`.
- Finding: `valid_count` is a plain column (outside the blob CRC, CHECK `>= 0` only); three blocks with values near
  `i64::MAX` overflow the `u64` sums, and overflow checks are on in release builds, so `version_counts` and
  `inputs_line` panic in the Advice evaluation and in doctor. AGENTS.md §15 forbids unchecked arithmetic on stored
  data.
- Suggested fix: `saturating_add`, or cap each block's counts at its tick count.

### N3R-F12 Threat model and frozen-format reference not updated (Low)

- Status: fixed in 78e1fb64: TM-93; storage-format.md §8 lists the `relabel/kept/*` rows
- Location: `docs/security/threat-model.md` (no row for RELABEL); `docs/dev/storage-format.md` §8.
- Finding: the relabel is a new service-side rewrite of sealed rows with its own pacing, pause and failure rules, like
  ADVICE-BG (TM-90) and the blob rewrite (TM-91), but has no TM row. storage-format.md §8 lists the `job_state` names
  of format v1 (DEC-133) and says that each holds a timestamp except two; the `relabel/kept/<block start µs>/<tick
  count>` rows hold a classifier version and are not listed (storage.md §10 has the note).
- Suggested fix: add a TM row (corrupt or crafted store, WAL, CPU and memory cost, compaction and retention, the open
  findings as residuals); list the rows in storage-format.md §8.

### N3R-F13 Determinism limits not stated in analytics.md §11.3 (Info)

- Status: fixed in af306beb: the five limits added to the Determinism bullet of analytics.md §11.3
- Location: analytics.md §11.3, Determinism bullet.
- The replay uses the `[analytics]` app map in effect when the block is relabelled, not the one of the recording
  time, and a reload during a pass gives blocks different maps (consistent with §14 open item 3, not stated in
  §11.3).
- The layout binds the series stored in `[W, block end)`; series that first appear in the tail are not bound (only
  the ends of the block's episodes and session can differ).
- Each block has its own warm-up: an episode or session across a block boundary is rebuilt from the W of each side;
  with the states deeper than 300 s that §11.3 names, the two replays can differ and leave overlapping or split
  rows at the boundary.
- The oldest block within raw retention has no warm-up, and the older-version rows of the deleted day that run into
  it stay next to the new rows.
- A dropped second (queue full) at the boundary with an already relabelled newer block reads as a restart and ends
  the replay's episodes there; the online classifier continued them.
- Action: add these to the bullet; no code change.

### N3R-F14 `perfy_win::power::on_battery` (Info)

- Status: no action
- Location: `crates/perfy-win/src/power.rs:141-158`; `crates/perfy-collector/src/host.rs:578-584`.
- The call passes a zeroed, writable `SYSTEM_POWER_STATUS`; the SAFETY comment is accurate; a zero return is reported
  with `GetLastError`. `ACLineStatus` 0 is battery, 1 mains, anything else unknown, which the host treats as mains,
  so a PC that reports 255 is never paused. It is called about once per second of pacing. FFI stays in `perfy-win`
  (AGENTS.md §7). The test runs non-elevated; the call from session 0 as NT SERVICE\Perfy was not run here
  *(unverified)*.

### N3R-F15 Writer hold time and live writes (Info)

- Status: no action beyond N3R-F06 (b0afa4c9)
- 187 ms per day block (author, release). The queue holds 1024 commands, so the samplers do not block; the next
  stage commit (5 s cadence) and a suspend flush (`SUSPEND_FLUSH_TIMEOUT` 1.2 s, `runtime.rs:259`) wait behind a
  commit in progress. On battery the relabel is paused, so a suspend on battery does not meet a relabel commit. The
  commit's CPU runs on the writer thread at normal priority, outside the 50 ms/s budget (about 2 % of a day block's
  busy time).

### N3R-F16 Pause rule behaviour (Info)

- Status: decided and fixed in d3cb79a1: option C (accepted by the orchestrator, N3R-F21); the pause is noted on the
  monotonic clock, so a backward clock step no longer extends it
- Any LIMITED second pauses the pass for 70 s (run record open question); on this machine builds keep it paused.
  `LiveLoad` keeps the latest loaded tick with `fetch_max`; after a backward clock step of Δ, `loaded_at` stays true
  for Δ + 70 s (the saturating difference is negative).

## 4. Actions

1. Fix N3R-F01: changed-block check in the last view, typed planning errors, `keep` with the planned ticks blob; the
   probe as regression test.
2. Fix N3R-F02: no `pace` while a view is open; the checkpoint probe as regression test.
3. Fix N3R-F03: delete only rows that start at relabelled seconds; keep the old rollups when the day's rows do not
   all decode; the missing-block probe as regression test.
4. Fix N3R-F04 (label check in `apply`), N3R-F05 (commit error classes, no plan while the disk is full),
   N3R-F06 (`end_ts > ?1`), N3R-F07 (pinned label group), N3R-F10 (`not_ready` pruning) and N3R-F11 (saturating
   sums) in the same series.
5. Measure private bytes during a pass with a concurrent Advice evaluation (N3R-F08).
6. Self-cost line in doctor while older seconds remain (N3R-F09).
7. Threat-model row and storage-format.md §8 entry (N3R-F12); Determinism bullet (N3R-F13).
8. After actions 1-3, the relabel may run as the collector service on this machine; the changed code is service code
   that writes the store, so it gets a diff review of those fixes only (AGENTS.md §6).

## 5. Open questions

1. Pause on any LIMITED second (N3R-F16). Options: A keep the rule (the pass runs only in calm periods; on this
   machine it waits while builds run); B pause on GAME and VR only and rely on the below-normal priority and the
   budget; C pause on GAME, VR and on LIMITED by MEM, COMMIT or the store's disk, where the pass competes for the same
   resource. Recommendation: C.
2. Rollups of a day with rows that no longer decode (N3R-F03 b). Options: A keep the old rollups and log it (the day's
   labels and rollups then disagree for the relabelled seconds); B write partial rollups (current behaviour);
   C record the whole block as kept and leave its labels too. Recommendation: A.

## 6. Evidence

Probe output (2026-10-16, dev profile, `cargo test --locked --offline -p perfy-collector --bin perfy-collector
review_probe -- --nocapture`):

```text
PROBE plan episode: ["SCAN episode"]
PROBE plan workload_session: ["SCAN workload_session"]
PROBE plan error: label chunk: corrupt label block: 2897 samples for 1500 ticks
PROBE block at 00:00 now holds 2897 ticks (inputs 2897)
PROBE keep applied: Done { chunks: 0, rows_deleted: 0, rows_inserted: 0, label_rollup: false, numeric_rollups: false }
PROBE pending after keep: []
PROBE counts: VersionCounts { current: 0, older: 0, kept: 2897 }
PROBE inputs line: Some("  labels: 0 % of the labelled seconds of the last 30 days follow the current rules (version 6); 2897 s keep the labels of an older version (their measurements are gone)\n")
PROBE 0 extra episodes: commit 3.0206ms, Done { chunks: 5, rows_deleted: 0, rows_inserted: 0, label_rollup: false, numeric_rollups: false }
PROBE 300000 extra episodes: commit 33.1451ms, Done { chunks: 5, rows_deleted: 0, rows_inserted: 0, label_rollup: false, numeric_rollups: false }
PROBE pace calls 75, label series 30, checkpoint blocked at calls [46, 47, ..., 75]
PROBE rows starting at or after 04:00 before: (1, 1)
PROBE applied Done { chunks: 5, rows_deleted: 4, rows_inserted: 2, label_rollup: false, numeric_rollups: false }
PROBE rows starting at or after 04:00 after: (0, 0)
PROBE first Done { chunks: 5, rows_deleted: 2, rows_inserted: 2, label_rollup: false, numeric_rollups: false }
PROBE second Done { chunks: 5, rows_deleted: 0, rows_inserted: 2, label_rollup: false, numeric_rollups: false }
PROBE episodes/sessions after the first 1/1, after the second 2/2
```

Probe set-ups, all on the F10d trace from 02:35 UTC across the 04:00 boundary (`f10d(4 * 3600 - 1500)`), written
through the online path, sealed, copied and aged to version 4 with the test helpers of `relabel_tests.rs`:

- Compaction race: a planner host whose first `pace` runs `Writer::run_daily` for the next day, then the statements of
  `relabel_worker::keep` (ticks row read again, `Rewrite` with `kept_for`).
- Checkpoint: a planner host that writes one `job_state` row and runs `PRAGMA wal_checkpoint(TRUNCATE)` on the writer
  connection at every `pace`, recording the calls that return busy.
- Missing block: one episode and one session of version 4 inserted at 05:00, then the label group's `raw_ticks` and
  `raw_chunk` rows at 04:00 deleted, then plan and commit of the 00:00 block.
- Double apply: one plan of the 00:00 block, `Writer::relabel_block` called twice with it.
- Commit time: 300 000 episode rows of version 4 inserted 400 days before the trace, then plan and commit of the 04:00
  block, timed around `relabel_block`.

## 7. Delta review (2026-10-16)

Review of the fixes: `git diff d7f0bc5b..b9c14253` on `wt/n23-relabel` (15 commits, 37 files, +2899/-328; d7f0bc5b
is the merge of `main`). This section was written into the untracked copy of this report in the main working tree.
The branch has its own copy with updated Status lines, which the orchestrator reconciles. Verdict: every fix does what
its finding asked, apart from two gaps in N3R-F03. Five new findings: three Low (N3R-F17 to F19) and two Info (N3R-F20,
F21), none of them a security or stop problem. The read turns cannot deadlock, and the Advice wait is bounded at 10 s.
The relabel may now run as the collector service on this machine; N3R-F17 to F19 can follow in the next series.

### 7.1 Method

- Read in full: store `relabel.rs`, `label_rollup.rs`, `jobs.rs`, `writer_thread.rs`, `format_stats.rs` deltas;
  collector `relabel.rs`, `relabel_worker.rs` (whole file at b9c14253), `read_turns.rs`, `ipc/advice_bg.rs`,
  `ipc/mod.rs`, `host.rs`, `analytics.rs`, `doctor.rs`; `perfy-collect` `self_cost.rs`; the own-cost card change;
  the run record, DEC-153, TM-93, storage-format.md §8.
- Probes (2026-10-16): a `git archive` copy of b9c14253 in the session's scratch folder, deleted afterwards. One probe
  added (§7.4). The author's tests were run in that copy:
  `cargo test -p perfy-collector --bin perfy-collector -- relabel read_turns advice_bg --skip slow_` gave
  41 passed and 1 failed. The failing test, `the_pacer_keeps_the_work_within_its_budget`, measures the CPU time of
  the whole process, so the 12 parallel test threads of `cargo test` broke it. It passed when run alone, which is
  how nextest runs it (one process per test). `cargo test -p perfy-store --lib -- relabel jobs label_rollup --skip slow_`
  gave 37 passed. The gate was not re-run.

### 7.2 Fixes

| Finding | Commit | Result |
|---|---|---|
| F01 | 3b49ff06 | Fixed. `PlanError::Block` covers only `RelabelError::Corrupt` of the block's own rows (`block_error`) and `patch_chunk` errors; the patch now runs after the ticks row was checked unchanged in the same view, so a length mismatch means a corrupt chunk. Classifier panics are still kept. Everything else is `Transient` and leaves the block pending. `Planned::Changed` triggers a new listing. `keep` takes the ticks row and the version chunk read before the plan (`planned_block`), so a block changed since the plan is `Stale`. The compaction race is a regression test (`a_block_compacted_during_its_plan_stays_pending`). Transient errors have no limit (N3R-F19). |
| F02 | c6db8505 | Fixed. The old chunks are read in the view that checks the ticks row, before any pacing, and that view is dropped before patching. No other `pace` call runs with a view open: the first view ends before the replay, and each slice view ends before its steps. Regression test `no_read_view_is_open_while_the_plan_paces`. |
| F03 | 83862b4e | Partly fixed. Deletes and inserts are limited to the runs of relabelled seconds, and `apply` checks the runs against the block's ticks. But a run spans a time gap between two consecutive ticks (N3R-F17). The rollup rule keeps the old rollups only when a row still fails to decode, not when it was already moved to quarantine, and `rollups_kept` is not logged (N3R-F18). |
| F04 | 0126c27a | Fixed. `labels_read` holds the version chunk blob the plan read; `apply` is `Stale` when it differs, and refuses a `labels_read` series that is not group 10's `label.version`. Relabelled ticks always change that chunk, so a second application inserts nothing. `keep` carries the blob too. Regression test `a_rewrite_applied_twice_is_stale_the_second_time`. |
| F05 | e181a91d | Fixed. `RelabelRefusal::{DiskFull, Unanswered, Failed}`. A `Failed` refusal is counted per block; after 3 the block is failed and kept, and the pass goes on. If the kept record is refused as well, the block is skipped until restart (`given_up`). `DiskFull` and `Unanswered` end the pass without counting. No plan starts while the writer reports a full disk. The three attempts are separate full plans, a few minutes apart when other blocks progress (accepted). |
| F06 | b0afa4c9 | Fixed. `end_ts > ?1` is implied by the CHECK and lets SQLite search the end index (test `EXPLAIN QUERY PLAN`). There is one DELETE per run and table. |
| F07 | b01db2ac | Fixed. Group 10 is pinned in `label_series` and `apply`, with the `label.` prefix checked in both; `the_store_pins_the_collectors_label_group` asserts the store constant equals `LABEL_GROUP.id`. |
| F08 | 2c579020 | Accepted. Private bytes were measured with a concurrent Advice evaluation: peaks of 37.3 MiB (1-day store) and 64.3 MiB (7-day store), below 100 MB (run record, analytics.md §14). The 30-day Advice peak alone is still not measured (run record). |
| F09 | da5a5816 | Fixed. `self.relabel.busy` is a 64-bit counter series fed by a process-wide `AtomicU64`, with no `unsafe` code and no wire change; the own-cost card filters out NaN (the comparison is false); doctor appends the relabel share. |
| F10 | e935a71f | Fixed. `not_ready`, `refusals` and `given_up` keep only blocks that are still listed; `open_in_block` waits only for runs that began at a relabelled second. |
| F11 | 14378039 | Fixed. Counts are capped at the tick count and summed with saturation, the share is computed in `f64`, and the same class was fixed in `format_stats` (BC-66). |
| F12 | 78e1fb64 | Fixed. TM-93 added, storage-format.md §8 lists the rows. |
| F13 | af306beb | Fixed. The five limits are in §11.3. |
| F16 | d3cb79a1 | Fixed as option C: GAME, VR, and LIMITED by MEM, COMMIT or the store's disk, the disk taken by model from the last inventory snapshot (unknown means any disk). The pause is on the monotonic clock, so a clock step neither extends nor shortens it. The decision record is covered in N3R-F21. |
| Read turns | b9c14253 | Sound (§7.3); residuals in N3R-F20. |

### 7.3 Read turns (`read_turns.rs`, `relabel_worker.rs` `Turn` and `Pacer::rest`, `advice_bg::taking_turns`)

- No deadlock. The turns mutex is never held while the writer is called, and it is released by `wait_timeout`. The
  writer thread never waits for a turn. The Advice side waits for the relabel's turn for at most `ADVICE_WAIT`
  (10 s, deadline-based, robust to spurious wake-ups). The relabel waits for the Advice count to fall to zero, polling
  its stop flag every 100 ms. No wait is unbounded on both sides.
- Stop. `take_relabel` returns false once stopped. `Turn` releases on drop, also during unwinding. `AdviceTurn`
  decrements on drop, so a panicking or interrupted evaluation frees the turn. The host stops the relabel before the
  IPC server, so the Advice wait normally ends when the relabel thread exits. If that thread is detached while it
  holds the turn, the wait still ends after 10 s.
- No read view across a wait. The Advice turn is taken before `evaluate` opens its view. The relabel takes its turn
  at the loop start, before each block, and in `Pacer::rest`; none of these points has a view open (N3R-F02 fix).
  The relabel gives the turn back for budget sleeps, pauses, commits, failure records and idle waits.
- 10 s bound. It holds, and a late evaluation reads anyway and marks its timing line. A step normally ends within
  one slice read (about 160 ms here). Two waits that are not reads are made while the relabel holds the turn
  (N3R-F20).

### 7.4 New findings

#### N3R-F17 A run of relabelled seconds spans a gap between ticks (Low)

- Status: fixed in 8533cca8: `runs_of` takes the group's period and ends a run where the next tick comes later, so a run
  never spans a gap; the probe is `a_run_of_relabelled_seconds_ends_at_a_gap_between_ticks` (rows in the gap kept)
- Location: `crates/perfy-store/src/relabel.rs:446-459` (`runs_of`), used at `crates/perfy-collector/src/relabel.rs:442`
  and in `apply` (store `relabel.rs`, delete per run).
- Finding: `runs_of` joins consecutive ticks of the mask into one run whatever their distance in time, so a run
  covers every hour between two relabelled ticks. Older rows that start in such a gap are deleted and not replaced.
  The realistic trigger is a day block compacted after one of its 4 h label blocks was quarantined. That needs every
  orphan chunk of the quarantined block to be moved first, one per daily run (`compact.rs:186-216`), so it arises
  late, near raw retention (inferred).
- Evidence: probe `review_probe_a_run_spans_a_gap_between_ticks`: two runs of the F10d trace in the 00:00 block, one
  hour apart, plus a version-4 episode and session that start in the gap. The plan's runs:
  `[(1791072600000000, 1791081992000001)]` (one run from 00:10:00 to 02:46:32). `Done { rows_deleted: 6,
  rows_inserted: 4, ... }`; rows in the gap went from (1, 1) to (0, 0).
- Impact: under the same corrupted-store condition as N3R-F03, episodes and sessions of the gap hours are lost.
- Suggested fix: end a run where the next tick is more than one group period (1 s) after the previous one, or delete
  only rows whose `start_ts` equals a relabelled tick. Regression test: the probe, rows in the gap kept.

#### N3R-F18 The rollup rule misses rows already moved to quarantine, and kept rollups are not logged (Low)

- Status: fixed in 1c3aa9d6: the stored rollups are also kept when a sealed row of the day is in quarantine
  (`quarantine::holds_sealed_rows`), and a day that keeps them is logged once per pass and counted; test
  `a_day_with_a_quarantined_row_keeps_its_rollups`
- Location: `crates/perfy-store/src/label_rollup.rs:466` (`write_day_if_whole`), `crates/perfy-store/src/jobs.rs:292`
  (`roll_up_series_again`), `crates/perfy-store/src/relabel.rs:690-698`; `relabel_worker.rs` `commit` ignores
  `rollups_kept`.
- Finding: both functions keep the stored rollups only when a row they read fails to decode. A row that a reader
  reported and the writer moved to quarantine after the daily job rolled the day up is no longer read: the day's
  rollups are rewritten without its seconds, which is N3R-F03 (b) for that case (inferred from the code, not run).
  When the rollups are kept, the day's labels and rollups disagree (option A, accepted), but nothing records it: the
  worker drops `rollups_kept`.
- Suggested fix: also keep the rollups when `quarantine` holds a `raw_ticks` or `raw_chunk` row whose `ts` is in that
  day; log a kept-rollups day once per pass.

#### N3R-F19 Transient planning errors have no limit (Low)

- Status: fixed in 5187c9f4: after 3 transient errors in a row a block is skipped until the process restarts, so the
  pass can end, and the Inputs line counts the skipped blocks; test
  `a_block_that_keeps_meeting_transient_errors_is_skipped_and_the_pass_ends`
- Location: `crates/perfy-collector/src/relabel.rs:110-114` (`From<String> for PlanError`: every other error is
  `Transient`); `crates/perfy-collector/src/relabel_worker.rs:743-746, 828, 947-962`.
- Finding: some errors classed as transient last: `SQLITE_CORRUPT` from a damaged page in an input, catalogue or
  process read, and a registration `Conflict`. Such a block is planned again in every listing, which comes right
  after each pass in which another block progressed, then every 10 min, without end. Each time it costs a plan up to
  the point of the error. The block stays pending, so `end_pass` never runs, and the Inputs line keeps saying that
  Perfy relabels the others. Refusals (N3R-F05) have a limit of 3; transient errors have none.
- Impact: CPU within the budget, an unfinished pass and no end-of-pass Advice trigger, only on a damaged store
  (inferred).
- Suggested fix: count transient errors per block as refusals are counted. After a few, spread over at least two
  passes, record the block as failed. Alternatively treat `SQLITE_CORRUPT` and `Conflict` as `Block` errors.

#### N3R-F20 Two waits that are not reads are made while the relabel holds the turn (Info)

- Status: noted in TM-93's residuals in 30ab5ffe (no code change)
- Location: `relabel_worker.rs:724-728` (`disk_full()` asks the writer for its status, up to 10 s, after
  `turn.take`), 347-353 (`register`, up to 30 s, inside a plan step).
- While the writer is busy (the daily job), each block iteration holds the turn for up to 10 s on the status
  request. An Advice evaluation then waits its 10 s and reads beside the relabel, as designed for a late step. The
  turns cover only the background Advice worker; pipe queries (a timed `Advice`, Timeline, Explain) still read
  beside a relabel step. The relabel's per-slice state (one slice of inputs, the columns) stays allocated while an
  evaluation runs (a few MiB, estimated).
- Suggested fix (optional): call `disk_full()` before `turn.take`, and release the turn around `register`.

#### N3R-F21 Decision record of the two design choices (Info)

- Status: done in the commit of this copy: DEC-153 (text and decider column), analytics.md §11.3, the run record and the
  code comments say that the two rules were accepted by the orchestrator from the reviewer's recommendation on
  2026-10-16, and that the user decided only to relabel in the background
- Location: `docs/decisions.md` DEC-153; `relabel_worker.rs:65-69`; run record "The orchestrator's choices of
  2026-10-16".
- The pause rule (option C) and the rollup rule (option A) are recorded as "the orchestrator's choice of 2026-10-16",
  while the DEC-153 row names "User, 2026-10-15" as decider. Both were review recommendations. Under the user's rule
  that design choices are the user's pick, the row should say who accepted them, or the user should confirm.

### 7.5 Actions

9. Fix N3R-F17 (runs end at a tick gap) and N3R-F18 (quarantine check, kept-rollups log line), each with its probe as
   regression test.
10. Fix N3R-F19 (a limit for transient errors).
11. Optional: N3R-F20 (no turn held across the status request or a registration).
12. Have the user confirm the two choices of N3R-F21, or record who accepted them in DEC-153.
