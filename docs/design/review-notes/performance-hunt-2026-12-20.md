# Performance hunt, 2026-12-20

A search for gains of 5 times or more across the shipped programs and the development gate. Two measured gains
were taken: optimised test builds (item 500: summed test time 8,369 s to 3,730 s, the window's test binaries 7 to
13 times faster) and the Advice worker's wake-up after a sleep (item 501: the first report after a 10-hour sleep
waited 134 s for 4.3 CPU-seconds of work). Of the nine findings left open (next steps 502 to 510), four have an
estimated gain of 5 times or more on their own cost (F3, F5, F7, F8); F3 and F5 need a decision, F5 a measurement
first.

Status: items 500 to 502 and 504 to 510 are done, and the first part of item 503 (its option C waits for a
measurement); section 3 gives each finding's outcome.

As of: 2026-12-20 (0.3.135; stored series of the development PC over the 24 hours before the measurements;
main at b7edf69a, then 422027e3 for item 500 and 1aaca70f for item 501)

## 1. Scope and method

- **Machine**: the development PC, 32 logical processors, 63 GiB of memory, with other workloads running: 1 to 6
  logical processors busy before the measurements started (Perfy's stored `cpu.busy`, summed over the logical
  processors, per minute).
- **Installed service**: `perfy.exe export` of the collector's `self.*` series (24 h, 49,169 one-second samples)
  and of `cpu.busy` and `label.*`; `perfy report` and `perfy export` timed with `Measure-Command` and from Git Bash.
- **Development gate**: the whole test suite (`cargo nextest run --workspace --locked --profile full`: the
  per-commit tests and the full tier, 8,099 tests) built and run in three scratch target folders, one per build
  setting, with 12 build jobs and 32 test threads, one setting at a time with no gate running (checked before each
  run); incremental rebuilds timed after touching one source file, in two orders. The per-test durations were parsed
  from nextest's output and compared test by test.
- **Code review**: five independent read-only reviews, one per area (Advice evaluation cost, Advice latency, the
  read path, the window, the test suite's structure), each given the measured facts above and the audit of
  2026-11-15 with its fixes and pending list. Their gains are estimates built on measured unit costs; this report
  marks them so. They were given a private-bytes rise of 35 to 80 MB per evaluation, measured afterwards as a median
  of 122 MiB (M1); only F3's memory remark depends on it.

## 2. Measured results

| ID | Result | Method |
|---|---|---|
| M1 | Collector: hourly means of 7.05 to 7.20 ms/s of CPU in the hours without a window (p50 7.1 ms and p99 10.8 ms per second over the 24 h); 8.5 to 12.9 ms/s in the hours with the window open, from Advice evaluations: 17 bursts of 3.5 to 4.6 CPU-seconds in 4 to 6 s each, one every 10 to 60 minutes, each raising the private bytes from 70-94 MiB to about 200 MiB (median rise 122 MiB) | stored `self.cpu.time` and `self.mem.private`, 24 h |
| M2 | Agent: 627 CPU-seconds since its start nine days earlier, 0.8 ms/s averaged over that wall time (the PC also slept) | `Get-Process` |
| M3 | The first `perfy report` 4 minutes after a resume from a 10-hour sleep took 134 s; the collector's CPU stayed at its 8.7 ms/s baseline and its private bytes flat for 130 s, then one evaluation ran 4.3 CPU-seconds and the report ended. The same command later returned in 0.08 to 0.13 s (the kept result) | `Measure-Command`; stored `self.*` per second |
| M4 | `perfy export` of 24 h of every series: 19.0 s | `Measure-Command` |
| M5 | Test builds, opt-level 0 / dependencies at 3 / dependencies at 3 and the workspace at 1: summed test time 8,369 / 5,392 / 3,730 s; run 279 / 186 / 132 s; per-commit set (full tier left out) 6,057 / 3,771 / 2,794 s | section 1 |
| M6 | Per test binary with both settings: the window's binaries 7 to 13 times faster (`ui_tiles` 312 to 25 s, `ui_widths` 563 to 79 s, the gallery example 468 to 71 s); `perfy-collector` 1,827 to 1,411 s, `perfy-store` 704 to 567 s, `perfy-broker` 207 to 211 s | section 1 |
| M7 | Rebuild of every test binary after touching `perfy-analyze`: 61 / 49 / 33 s; after touching `perfy-store`, run in the reverse order: 46 / 40 / 27 s. Build from an empty folder 1 min 31 s / 1 min 49 s / 3 min 34 s; folder 13 / 12 / 11 GB | section 1 |
| M8 | The bundled SQLite object is 3.6 MB at opt-level 0 and 7.65 MB with the dependency setting: `cc` passes `/O2` instead of no optimisation flag | the build folders |
| M9 | The gate of item 500 with both settings: 15 steps in 484 s, the per-commit tests 103 s for 8,071 tests after a rebuild of 3 min 41 s; the gate of item 501 (perfy-collector and its dependents): 11 steps in 106 s, 3,423 tests in 62 s | `cargo xtask check` |

M6 also shows where the rest of the suite's time goes: the tests whose time did not move with the optimisation
(the Advice replays of `perfy-collector`, the store's daily-job and oracle tests, the broker) wait on the disk or the
clock. For the Advice replays it is the disk, measured on 2026-12-21 (item 510): the 93 tests of `workload_cmd` and
`advice_cmd` in the default profile summed 335 s with the store's writers at `synchronous=FULL`, as shipped, and 65 s
in a build whose writers commit with `synchronous=OFF` (the sum of each test's median over three interleaved runs of
each build; the medians of the three runs' sums are 334 s and 70 s; 8 test threads; the run took 53 to 58 s against
11 to 13 s). Unlike the runs of section 1, these ran while two other tracks built and tested and other workloads ran
on the PC, which lengthens the waits for the disk. About four fifths of their time (79 to 81 %, by either statistic)
is the wait for the flush of each commit; the four slowest `advice_cmd` tests, whose writers use the default stage
policy (a commit for every 5 s of ticks), took 11 to 36 times as long with the flushes as without.

## 3. Findings

The fixed findings first, then the open ones. The gains marked estimated come from the reviews (section 1).

| ID | Finding | Evidence | Gain | Status |
|---|---|---|---|---|
| F1 | After a sleep of the PC, the Advice worker sleeps for the rest of its wait (up to 10 minutes) while an evaluation is due: a timed wait does not count the sleep, and a request or a change wakes the worker only when its new time comes before the planned one, which a past time never allows (BC-3292) | M3; `Kept::bring_forward` in `advice_schedule.rs` and `next()` in `advice_bg.rs` (`crates/perfy-collector/src/ipc/`) | 134 s measured; about 6 s after the fix (estimated: the evaluation plus one 2 s poll of the report; checked live with the next release); worst case about 600 s | fixed, item 501 |
| F2 | Test binaries built at opt-level 0: egui, the window's layout code and the bundled SQLite ran unoptimised | M5 to M9 | summed test time 2.24 times lower, the window's binaries 7 to 13 times; rebuilds 1.7 to 1.9 times faster | fixed, item 500 |
| F3 | Each Advice evaluation decodes again the sealed data it read the time before: up to 48 four-hour process blocks, 30 days of label series per reader, up to 20 one-hour session slices per slice reader; nothing derived from the store survives an evaluation (`advice_wire.rs`, `advice_cmd.rs` `evaluate_bounded`, `workload_cmd.rs` `telemetry_read`) | M1; the audit's 91-93 MB read per evaluation | estimated 4.5 to 18 times on an evaluation (3.6-4.6 s to 0.25-0.8 s); the collector's added cost with a window from 1.4-5.8 ms/s to 0.15-1.0 ms/s; the share of the private-bytes rise that decoded blocks take is not estimated | first part done, item 503: the worker's later evaluations 2.47 s before, 1.35 s after on the 14-day store (release); option C waits for a measurement on the PC's own data |
| F4 | Inside one evaluation, the cross scan reads every label series of the catalogue (it uses about 7), and slice readers decode a whole compacted day per one-hour slice and series | code; per-read costs in overhead.md | estimated 1.3 to 1.4 times alone, about 2 times with the first step of F3 | done, item 504: the worker's later evaluations 1.03 s before, 0.68 s after on the 14-day store (release); the cross scan 0.38-0.65 s before, 0.24-0.29 s after |
| F5 | Every store request scans the whole stage index of the open block (`shared_open.rs` `Snapshot::read`), whose rows pile up until the 00:00 UTC seal (about 720 an hour on the development PC, audit P-F09): the Measurements page's default round of 8 requests every 15 s costs an estimated 6.7 ms/s of collector CPU at 20:00 UTC and 1.4 ms/s at 02:00 | per-row cost from overhead.md (2.2 ms at 2,520 rows); not measured live | estimated 8 times on the round at 20:00 UTC, up to 30 times with one connection per query thread | fixed, item 505: 11-52 ms per request at 19:55 UTC before, 0.07-0.16 ms after (bench, release); live: no growth through the day on the development PC (7.0-7.4 ms per export at 20:00 UTC against 6.0-7.2 ms at 13:09), so the live gain is below the estimate |
| F6 | `perfy export` asks 672 chart queries of 16 series and one hour each, decodes a compacted day up to 24 times per series and formats every CSV row with several allocations | M4; `crates/perfy/src/cli/export.rs` | estimated 3 times from the client side alone, 5 to 6 times with the collector's block reuse | client part done, item 506, with its review's fixes: a day 27-31.5 s before, 7.8-8.3 s after, the same bytes; collector part done, item 506 (decoded blocks kept for one connection at a time, at most 16 MiB, a bound V5 sets): a day of 488 series from a console host 7.5-9.7 s before, 6.5-7.9 s after (means 7.95 and 6.91 s), the host's CPU 4.8-6.5 s before, 3.7-4.7 s after, the same bytes, the host's peak 60.6 MiB before and 78.7 MiB after; 64 MiB on each of two connections gave 1.3 times on the wall time and 1.7 on the CPU but took the host to 134-138 MiB (overhead.md §4.5, §4.7); the replies' memory done, item 539 (each `QuerySeries` reply held once on its way to the pipe): on a store with 18.5 h in the open block, the host's peak during a full-day export 99.9-102.9 MiB before, 75.1-79.0 MiB after, the wall time within the spread of runs (8.50-10.41 s before, 9.77-10.65 s after), the same bytes |
| F7 | Timeline per minute rebuilds today's label rollup from raw samples on every request, through a per-second `BTreeMap` (`label_rollup::load`) | code | estimated 5 to 8 times per request, 15 to 25 times with today's sealed part kept | done, item 507: today's per-minute Timeline 117-138 ms of store reads before, 2.2-2.8 ms after; 31 days 124-148 ms before, 9-12.5 ms after (bench, release) |
| F8 | The window names the programs that hold GPU memory from a snapshot of every process and thread (5.4 to 6.4 ms each, every 2 to 10 s on Now) where a lookup by process ID exists (`perfy_win::nt::process_image_name`) | overhead.md; `ui/gpu_users.rs` | estimated 70 times per read; 0.5 to 3.2 ms/s of the window on Now | fixed, item 508: 5.4 ms per read before, 0.008-0.016 ms after |
| F9 | Now lays out every card on every pass, off-screen ones included, and each pass driven by the pointer (60 to 240 a second) rebuilds the tiles, their charts and the power estimate | the audit's per-pass costs | estimated 35 to 50 % of Now's pass; 36 to 216 ms/s less while the pointer moves | done, item 509: Now's pass without a screen reader 2.87 to 1.78 ms (first of a second), 2.27 to 0.95 ms (nothing new) |
| F10 | The test suite rebuilds the same setup per test: an App over the gallery's hour per page and width in `ui_widths`, 60 minutes of frames replayed to keep 15, the relabel tests' sealed store built 19 times | durations of the gates of 2026-12-09 | estimated 1.15 times on the gate (about 1,040 test-seconds) | done, item 510: the relabel and Compare tests' summed time 90.2 s before (52 tests), 28.4 s after (56 tests), their run 18.6-21.1 s before, 8.6-8.9 s after; `ui_widths` 67.7 s before, 17.6 s after and `ui_learn` 20.4 s before, 15.5 s after (sums of per-test medians), their windows over the gallery's hour replaying 2,434 of its 9,720 frames (8 test threads); the Advice replays wait on the disk's flushes (M6); item 523 commits the writers that the `advice_cmd` and `workload_cmd` tests make themselves without a flush: `advice_cmd::tests` 53.0 s before, 3.4 s after, the 40 `workload_cmd` tests without a replay 30.2 s before, 12.0 s after (the 109 tests 360.6 s before, 297.6 s after; sums of per-test medians, 8 test threads), while the 26 that replay through the console host still flush (275.4 s before, 281.0 s after; next step 523); item 560 commits the other test writers of perfy-store, perfy-collector and perfy's `power_tiers` without a flush: their 1,906 tests 3,770 s before, 2,045 s after (sums of per-test medians, three interleaved runs, 8 test threads, other builds and tests running), the two oracle tests 84 s and 69 s before, 3.5 s and 1.8 s after (medians), `tests/query.rs` and `tests/query_advice.rs` 112 s before, 4.3 s after; item 522 builds perfy-collector's live F10d stores of the relabel, relabel worker and Explain tests once per test binary: their 29 tests 135.1 s before, 29.2 s after (sums of per-test medians, run alone, 8 test threads), and two more stores shared by two tests each: their 4 tests 8.9-15.5 s before, 4.0-6.0 s after (summed per run); items 536 and 537 give the windows of `ui_now_pass` and the gallery example's live-hour scenes the live span as well: `ui_now_pass` 4.50 s before, 3.54 s after (10 tests), the gallery example 57.5 s before, 47.7 s after (30 tests; sums of per-test medians, 8 test threads, other builds running), its README captures byte for byte the same |
| F11 | An Advice evaluation running when the PC suspends is ended as past its 60 s deadline at the resume (`Instant` counts the sleep), and the next one waits a 60 s back-off (BC-2680); what only the worker's timer starts waits up to 10 minutes after a resume (review R501-7) | code | rare: about 0.7 % of suspends with a window open (estimated) | fixed, item 502: an evaluation across a sleep ends done (each sleep counts at most 1 s toward its 60 s deadline) and its result ages from its end in awake time; a resume wakes the worker at once instead of after up to 10 minutes (tests with an injected clock and the service's resume command; not measured live) |

No gain of 5 times was found in: the collector's sampling at rest (M1; audited on 2026-11-15), the window's steady
visible state (one pass per data second since 02e265bf), and the agent (M2).

## 4. Actions

Next steps in [PROGRESS.md](../../dev/PROGRESS.md), each with its evidence and what it needs:

- 502 ADVICE-SLEEP-REST: F11, with the worker woken at a resume.
- 503 ADVICE-MEMO: F3 (question Q1).
- 504 ADVICE-READS: F4.
- 505 STAGE-SCAN: F5 (measure first, then question Q2).
- 506 EXPORT-SHAPE: F6.
- 507 TIMELINE-ROLLUP: F7.
- 508 GPU-HOLDER-NAMES: F8.
- 509 NOW-PASS: F9 (with item 256's recommendation 10).
- 510 TEST-SETUP: F10, and a measurement of whether the Advice replay tests wait on the disk.

## 5. Open questions

**Q1 (503): what may an Advice evaluation keep from the previous one?** Today nothing: each evaluation costs 3.5 to
4.6 CPU-seconds and decodes the same sealed blocks again (M1, F3).

- A. Nothing, as today.
- B. The per-hour results of each sealed 4 h process block (item 254's recommendation 3). Process blocks are written
  once at the seal and deleted only by retention, so nothing else can make a kept result stale. Estimated 1.3 to
  2.5 times on the evaluation.
- C. B, plus the results of every sealed unit (cross-scan hours, session slices, UTC days), counted toward the same
  bounds so that the Inputs text stays that of a fresh evaluation, and dropped by the relabel's label-version rule.
  Estimated 4.5 to 18 times; a larger change, proved by an equality test against fresh evaluations.

Recommendation: B, then C once B's gain is measured on the real store.

**Q2 (505): how should a store request avoid reading the whole stage index?** The cost is estimated, not measured
(F5); the measurement comes first.

- A. Decide "same" and "extend" from the writer's epoch, its marks and the last stage id. Estimated 8 times on the
  Measurements round at 20:00 UTC; it relies on the writer being the only one to change stage rows within an epoch
  (the R8 argument of `shared_open.rs`), which some tests break on purpose and would have to change.
- B. A covering index on the stage table. Estimated 4.5 times; a store format change (version 3: an older build
  refuses the file) and about 70 MB more written a day.
- C. Neither: fewer stage rows (item 258's recommendation 13) lower the cost about 4 times at 20:00 UTC.

Recommendation: A, after the measurement confirms the cost; it changes no file format.
