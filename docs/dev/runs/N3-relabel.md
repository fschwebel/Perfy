# N3 relabel after a classifier change (RELABEL, DEC-153)

Resume notes of the background relabel of stored seconds after a raise of `CLASSIFIER_VERSION`
([analytics.md](../../design/analytics.md) §11.3), worked in the worktree `..\Perfy-wt-n23-relabel` on branch
`wt/n23-relabel`. Nothing runs elevated or as a service: tests use fixtures and the console host only.

Status: review fixes done, 2026-10-16 (the review of 2026-10-16,
[N3-review-2026-10-15-relabel.md](../../security/audits/N3-review-2026-10-15-relabel.md), its Status lines updated):
N3R-F01 to F13 and F16 fixed, one commit each; then item 5 (read turns with the Advice evaluation). The delta review
of those fixes passed (§7 of the report: the relabel may run as the collector service); its findings N3R-F17 to F21
are fixed, one commit each.

## Plan (one commit each, prefix `RELABEL`, after `cargo xtask check` exits 0)

| # | Item | Status |
|---|---|---|
| 1 | Design: analytics.md §11.3, storage.md §10 note, DEC-153, this record | done, 351504c8 |
| 2 | Store: `perfy_store::relabel` (pending blocks, label block read, chunk overlay, version counts), `Writer::relabel_block` (one transaction: chunks, spans, episodes, sessions, rollups), writer-thread command, failpoint `relabel.before_commit`, `StoreView::open_sealed`; 14 tests in `relabel_tests.rs` | done, 0d4f322d |
| 3 | Collector: `recompute::InputStream` (the same inputs as `read`, slice by slice), the planner `relabel.rs` (selection, warm-up, tail, restarts, silence, overlay), the worker `relabel_worker.rs` (pacing, pause on load and battery, stop, kept on failure), `LiveLoad` noted by the analytics thread, `perfy_win::power::on_battery`, host wiring and status line; `Classifier::open_starts`, `SessionTracker::open_since`; F10d moved to the shared traces; 11 tests | done, b29e5cf8 |
| 4 | Advice Inputs line from the stored versions (`relabel::inputs_line`), the same line in `doctor`, commit times in the pass totals, the measurement store (`slow_relabel_measure_store`); measured speed and cost in analytics.md §14 | done, 93a46e00 |
| 5 | After the review (the orchestrator's request, closing next step 3): read turns with the Advice evaluation (`read_turns::ReadTurns`, shared by `IpcServer::read_turns`; `advice_bg::taking_turns` wraps the evaluation; the worker's `Turn`, taken before each read phase and given back while it sleeps, pauses, commits or idles; a step ends at the next pacing point when an evaluation asks; the evaluation waits at most 10 s); tests: four of `ReadTurns`, and a pass beside evaluations through the Advice worker's wrapper whose probe checkpoints the WAL without waiting (39 of 75 blocked without the turns, none with them); TM-93 residual closed, analytics.md §11.3 and §14, ipc.md | done, this commit |

## Review fixes (one commit each, prefix `N3R-F<nn>`, after `cargo xtask check` exits 0)

Merged `main` first (d7f0bc5b; no conflict; main's unformatted `ui_tile_chart.rs` formatted). Order: F01, F02, F03
(required before the service), then F04, F07, F05, F06, F10, F11, F16, F09, F13, F12, F08 (committed in this order;
F08 waited for its measurement); the report copy with its Status lines in the last commit (F08). Gates run in
`..\Perfy-wt-n23-gate1` and `..\Perfy-wt-n23-gate2` (detached worktrees: the patch of the next fix is applied there
and checked while the following fix is written here; each commit is made there on the previous one, and the branch
is fast-forwarded to the last).

| Finding | Fix | Status |
|---|---|---|
| F01 | `PlanError::{Block, Transient}`; only the block's own rows that do not decode, and panics, are kept; `Planned::Changed` when the ticks row changed by the last view; `keep` takes the ticks row read before the plan (a changed block is `Stale`); transient errors counted, block pending | done, 3b49ff06 |
| F02 | the old chunks are read in one view without pacing, the view is dropped before patching; test: a checkpoint at every pacing call is never blocked | done, c6db8505 |
| F03 | `Rewrite::replace_rows_in` (runs of relabelled seconds, `runs_of`) replaces `keep_rows_in`: only older rows starting in them are deleted, inserted rows must start in them, runs end at the block's last tick; the planner's block ends at its last tick; `write_day_if_whole`, `roll_up_series_again`: a finished day's rollups are written again only when every row they read decodes (`Applied::Done::rollups_kept`); tests: the reviewer's missing-block probe, a rolled-up day with a row that does not decode | done, 83862b4e |
| F04 | `Rewrite::labels_read`: the `label.version` chunk blob the plan read; `apply` is `Stale` when it differs, so a second application inserts nothing; `keep` carries it too; tests: the reviewer's double-apply probe, a store test | done, 0126c27a |
| F07 | `relabel::LABEL_GROUP_ID` (10) and `LABEL_METRIC_PREFIX`: `label_series` reads group 10 only and lists only `label.*` series; `apply` refuses another group, a non-label series, labels read from another series than `label.version`; tests: a crafted catalogue, the collector's group id | done, b01db2ac |
| F05 | `RelabelRefusal::{DiskFull, Unanswered, Failed}` from `FrameSender::relabel`; the worker's `Committer` trait (the writer thread, wrapped in tests); a `Failed` refusal is counted (`Totals::refused`) and after `REFUSALS` (3) the block is failed and kept, the pass goes on (a block whose kept record is refused too is skipped until restart); a full disk or no answer ends the pass; no plan while `disk_full_since` is set; tests: a block refused three times, a full disk | done, e181a91d |
| F06 | the delete of older episodes and sessions adds `end_ts > ?1` (implied by CHECK `end_ts > start_ts`): SQLite searches `episode_end` and `workload_session_end` instead of scanning; the scan is then bounded by the rows that end after the block's start (at most the 30 days of raw retention for the oldest block); test: `EXPLAIN QUERY PLAN` of both deletes | done, b0afa4c9 |
| F10 | the worker keeps only the `not_ready` (and refusal) entries whose block is still listed; `open_in_block` waits only for runs that began at a relabelled second (`Replay::owns`); tests: a block not ready then merged into its day block (the pass ends; timed out before), a session that began after an upgrade inside the block (NotReady before) | done, e935a71f |
| F11 | BC-66: `version_counts` caps each block's counts at its tick count and saturates its sums; `inputs_text` (the Inputs line from the counts) computes the share in `f64`; the same class in `format_stats::Cost::add` (capped at the chunk's slots, saturating); tests: counts at `i64::MAX` in the store, the Inputs line and `format-stats` | done, 14378039 |
| F16 | option C (accepted by the orchestrator from the reviewer's recommendation, 2026-10-16; the user decided only to relabel in the background): `LiveLoad::loads` pauses on GAME, VR and LIMITED by MEM, COMMIT or the store's disk (`store_disk_model`: the inventory disk whose `disk.N.volumes` holds the data directory's letter; unknown: any disk); the latest loaded second is noted on the monotonic clock (`Options::clock` removed), so a backward clock step does not extend the pause; DEC-153 updated; tests: the pause table, a clock step, the store's disk | done, d3cb79a1 |
| F09 | a self-cost series `self.relabel.busy` (delta, s: the busy time the pacer measures, added to a process-wide counter that the self-cost provider reads; no wire change, a catalogue entry); the own-cost card shows "Of which up to N ms/s for the relabel after a classifier upgrade ..." while its 15 min mean is at least 0.05 ms/s; doctor's self-cost warning appends "of which up to N ms/s for the relabel ..." and its report shows the mean; tests: the provider's delta, the card in both themes, doctor's warning and report | done, da5a5816 |
| F13 | analytics.md §11.3 Determinism lists the five further limits: the app map of the relabel time, series first seen in the tail, a warm-up per block, the oldest block without warm-up, a dropped second at a relabelled boundary read as a restart | done, af306beb |
| F12 | threat-model.md TM-93 (corrupt or crafted store, WAL, CPU and memory cost, compaction and retention, double application; the review's fixes as mitigations, its open items as residuals); storage-format.md §8 lists the `relabel/kept/<block start µs>/<tick count>` rows and what they hold | done, 78e1fb64 |
| F08 | private bytes measured with a concurrent Advice evaluation (`--pipe`), 1-day and 7-day stores (`PERFY_RELABEL_MEASURE_DAYS`), each beside the same store before aging: peaks 37.3 and 64.3 MiB, below DEC-81's 100 MB; analytics.md §14, TM-93 | done, 2c579020 |
| F14, F15 | no action (F15: the end-index bound of F06) | - |

## Delta-review fixes (review §7, 2026-10-16; one commit each, prefix `N3R-F<nn>`, after `cargo xtask check` exits 0)

The delta review of d7f0bc5b..b9c14253 passed: the relabel may run as the collector service. Its new findings:

| Finding | Fix | Status |
|---|---|---|
| F17 | `runs_of` takes the group's period and ends a run where the next tick comes later (the label group's 1 s in the planner), so a run never spans a gap and older rows that start in a gap stay; tests: the reviewer's probe (two F10d runs an hour apart, rows in the gap kept; (0, 0) before the fix), a store test of `runs_of` | done, 8533cca8 |
| F18 | `quarantine::holds_sealed_rows`: `write_day_if_whole` and `roll_up_series_again` also keep the stored rollups when a `raw_ticks` or `raw_chunk` row whose block starts in the day is in quarantine (any group or series: the quarantine row does not say which); the worker logs a day that keeps its rollups once per pass and counts it (`Totals::rollups_kept`, in the totals line); test: a rolled-up day with a quarantined row keeps its label and numeric rollups (failed without the rule) | done, 1c3aa9d6 |
| F19 | `TRANSIENTS` (3): a block whose plans meet that many transient errors in a row (counted per block per process, reset by any other outcome) is skipped until the process restarts (`PerBlock`, with the refusals and the blocks given up), so the pass ends; `relabel::skipped_blocks` (process-wide) adds "N block(s) of them are skipped until the service restarts" to the Advice Inputs line of the service's own evaluations; test: every plan needs a registration the writer refuses, both blocks are skipped after 3 errors each and the pass ends (timed out without the bound) | done, 5187c9f4 |
| F20 | noted in TM-93's residuals: only the background Advice worker's evaluations take turns (other pipe reads, and an Advice on the query pool, read beside a relabel step); the full-disk status request and a registration hold the turn without reading; the per-slice state stays allocated during an evaluation; no code change | done, 30ab5ffe |
| F21 | DEC-153 (text and decider column), analytics.md §11.3, this record's decisions and the code comments say that the pause rule (N3R-F16 option C) and the rollup rule (N3R-F03 option A, extended by N3R-F18) were accepted by the orchestrator from the reviewer's recommendation on 2026-10-16, and that the user decided only to relabel in the background; the report copy has §7 with its Status lines | done, the last commit |

## Environment

`CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=10`, `NEXTEST_TEST_THREADS=10`, target in the worktree's own `target\`.
The gate takes about 25 minutes here.

## Decisions

- The user's choice (2026-10-15): relabel in the background after an upgrade that changes the classifier, oldest
  last, low priority, interruptible, from the stored measurements.
- Defaults taken in the design (provisional, DEC-153): 50 ms of busy time per second of wall time; pause for 70 s
  after a live GAME, VR or LIMITED second, and on battery; warm-up 1 h; tail at most 24 h; slices of 30 min.
- The review's two open questions, accepted by the orchestrator from the reviewer's recommendation, 2026-10-16; the
  user decided only to relabel in the background (N3R-F21): pause only on GAME, VR and LIMITED by MEM, COMMIT or
  the store's disk (N3R-F16, option C); a day whose rows do not all decode, or one of whose rows is in quarantine,
  keeps its old rollups (N3R-F03 option A, N3R-F18).

## Measurement (analytics.md §14)

Release console host, `--source replay:<folder>\idle.ptrace --replay-speed recorded` on a copy of the store written
by `PERFY_RELABEL_MEASURE_DIR=<folder> cargo nextest run -p perfy-collector --profile slow -E
'test(slow_relabel_measure_store)'` (the folder in the session's scratch directory, not kept). One day (86 352 s):
9.7 s busy and 9.7 s of extra process CPU, the commit 187 ms, peak working set 59.8 MiB against 13.6 MiB. Without a
replayed idle trace (native source), the live classifier labelled this machine's seconds LIMITED (other builds) and
the relabel stayed paused for the whole 4 min run, as designed (the rule of the time; since N3R-F16 a LIMITED
second of the CPU no longer pauses it).

N3R-F08 (2026-10-16): the same host with `--pipe` (the Advice worker evaluates 15 s after start and every 10 min),
the stores of `PERFY_RELABEL_MEASURE_DAYS=1` and `7` (the 7-day store took 719 s to write), the process's
`PrivateMemorySize64` sampled every 250 ms by a script in the scratch directory, each run beside the same store
before aging (`live\perfy.db`). 1 day: peak 37.3 MiB (the whole pass, 203 s) against 7.3 MiB. 7 days, 660 s: peak
64.3 MiB at the Advice evaluation of 15 s, 57.5 MiB at the one of 605 s, at most 45.0 MiB otherwise, against
67.4 MiB at the start evaluation and about 10 MiB otherwise without relabel work; the pass's CPU 32.7 s over
660 s (49.5 ms/s). Below DEC-81's 100 MB in every run; table in analytics.md §14.

## Open questions

- Perfy health card row: needs a protocol 7 pipe message (`RelabelStatus`); not built.
- A change of the `[analytics]` app map does not trigger a relabel (only a version raise does).

## Next steps

1. Reading speed: every 30 min slice decodes the day chunk of each series and the 4 h process block again (about
   80 % of the time; 4 h slices took 3.7 s instead of 9.7-14 s per day, at 126 MiB peak). A streaming chunk reader
   (one decode per block and series) and a process-block read bounded to the slice would cut both.
2. Perfy health card row (protocol 7), if wanted.
3. Done (item 5): the relabel no longer reads while an Advice evaluation runs, so their peaks cannot add up. Still
   open: the Advice evaluation's own peak on a 30-day window (67.4 MiB on 7 days; TM-90), not measured.
4. The own-cost card's relabel line was checked through AccessKit in both themes (kittest), not on a live
   window: the gallery's synthetic data has no self-cost series.

## Notes

- The cursor is the stored `label.version` of each sealed label block (`raw_chunk.min_value`), plus `job_state`
  rows `relabel/kept/<block start µs>/<tick count>` for blocks that keep older seconds.
- Found while testing item 3: a version change at a block boundary also appears when the later block was already
  relabelled (newest first), so a restart is a version change across a gap in the seconds; the end of the stored
  data (no second for more than 76 s) ends the open episodes and session instead of waiting for a seal.
