# Run M2c-capture: one-week lossless capture

Run record of the M2c capture (storage.md §13): the console host with `--lossless` runs for 7 days in the user's
session, non-elevated, from a per-user scheduled task, so that `bench-format` can measure the storage format on this
machine's real data before the format freeze. Captures stay on this machine; only aggregated results are committed.

Status: ended 2026-10-11T20:00:00Z (`reason=end_time_reached`); ran from 2026-10-04T19:22:20Z, registered by the
orchestrator under the user's approval (2026-10-04) with the release collector built at 5b7fdd2. Both tasks were
removed with `capture-task.ps1 -Unregister` on 2026-10-12 (§3).

## 1. Command

Registered by the user, from the repository root, in a non-elevated `powershell.exe` or `pwsh` window:

```
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\capture-task.ps1 -Collector <release perfy-collector.exe> -Sha256 <audited SHA-256>
```

The script (M2c.9) checks the SHA-256, copies the collector to
`%LOCALAPPDATA%\Perfy\capture\bin\perfy-collector-<12 hex>.exe`, registers two tasks for the current user and starts
the capture. The task `Perfy M2c capture` runs:

```
%LOCALAPPDATA%\Perfy\capture\bin\perfy-collector-<12 hex>.exe --console --data-dir "%LOCALAPPDATA%\Perfy\capture\data"
    --pipe perfy-dev-<pid>-<16 hex> --lossless --lossless-max-gb 20 --min-free-gb 50 --until <end UTC> --interval-s 60
```

- Account: the user, InteractiveToken (only while the user is logged on), LeastPrivilege, no stored password.
- Triggers: logon (30 s delay, repeated every 5 min while logged on: a stopped host is started again) and 30 s after
  each resume from sleep or hibernation; both end at the end time. MultipleInstancesPolicy IgnoreNew; the host's
  `perfy.lock` refuses a second instance on the data directory.
- Settings: ExecutionTimeLimit PT0S, Priority 4, battery conditions off, RestartOnFailure PT1M x 999.
- The task `Perfy M2c capture end notice` shows a toast (`notify.ps1`) 2 min after the end time.
- A console window shows a status line every 60 s. It can be minimised. Closing it
  stops the host cleanly; the next logon, resume or 5-minute repetition starts it again.
- The installed `Perfy` service (M3b.7) keeps running beside the capture: both read the same sensors.

## 2. Data

| Path | Content | Expected size after 7 days |
|---|---|---|
| `%LOCALAPPDATA%\Perfy\capture\data\perfy.v0.db` (+ `-wal`) | the store at the §9 resolutions | see section 5 |
| `%LOCALAPPDATA%\Perfy\capture\data\traces\capture-<start UTC>-NNN.ptrace` | f64 frames and every process row, 256 MB per file, one series of files per host start | see section 5 |
| `%LOCALAPPDATA%\Perfy\capture\data\traces\runs.txt` | one line per start (version, executable SHA-256, end time, first trace file), refusal and stop (reason, uptime, data directory bytes) | a few kB |
| `%LOCALAPPDATA%\Perfy\capture\data\logs\` | collector logs (14 daily files kept) | a few MB |

The traces and the database hold process image names and device names of this machine: they are never committed
(V8). Only aggregated results of `bench-format` go into the repository.

## 3. Timing

- Start UTC: 2026-10-04T19:22:20Z (`runs.txt`: pid, version 0.1.0, exe_sha256
  552F2D15B48C88CBD987901CB7AE346A27402FD87FA1A5871DB52A621096D439, until 2026-10-11T20:00:00Z).
- Restart checks right after the start (gaps in the lossless traces only; the installed service kept recording):
  - kill at 19:23:01Z: no restart in 6 min. The logon trigger's 5-minute repetition only runs after a logon, and
    registration started the task directly; RestartOnFailure does not cover a killed action. Restarted by hand at
    19:29:18Z. Fixed in the live task (a time trigger repeating every 5 min from 19:30:34Z to the end time, added
    in place: principal unchanged, InteractiveToken, Limited) and in `capture-task.ps1` (M2c.11).
  - kill at 19:29:42Z: restarted at 19:30:34Z by the time trigger.
  - the killed run's first trace replays 32 frames up to its last flush, then reports "truncated data" (as designed).
- End: the `--until` time, 7 days after registration rounded up to the next whole hour (the script's default);
  stated in the conversation as the ETA when the run starts.
- Recorded end (checked 2026-10-12, freeze step 1): `runs.txt` holds 9 starts, 2 stop lines and 34 refusals. The
  last host stopped at 2026-10-11T20:00:00.9Z with `reason=end_time_reached` (uptime 43 417 s, data directory
  1 376 053 624 bytes); every later start of the 5-minute trigger was refused with the same reason. One stop on
  request (2026-10-10T19:52:07Z, `stop_requested`, uptime 87 715 s); no guard stop (`disk_space_low`,
  `capture_size_limit_reached`). Starts without a stop line, as for a killed host or a logoff: 2026-10-04T19:30:35Z
  (the log ends 2026-10-06T23:38Z; no host until 2026-10-09T19:30:13Z) and the three short starts of 2026-10-10
  19:56, 20:11 and 20:30 UTC (the host of the last one ended before the start of 2026-10-11T07:56:22Z). The
  trace files of those runs read up to their last flush (§4). Whether the end notice appeared was not observed.
- Removal: `capture-task.ps1 -Unregister`, non-elevated, at 2026-10-12T17:25:34Z: stop file created, the capture
  task was not running (state 3, Ready), both tasks deleted, exit 0. The data stays in place: `perfy.v0.db`
  125 116 416 bytes, 11 trace files (1.25 GB).
- The host also stops early, and does not start again, when the volume has less than 50 GB free (`--min-free-gb`)
  or the data directory reaches 20 GB (`--lossless-max-gb`); `runs.txt` then shows the reason
  (`disk_space_low`, `capture_size_limit_reached`).

## 4. End criteria and stop procedure

- Normal end: the host stops at the end time (`runs.txt`: `reason=end_time_reached`); later starts exit at once.
  The end notice appears 2 min later. Then: `capture-task.ps1 -Unregister` removes both tasks.
- Early stop: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\dev\capture-task.ps1 -Unregister`
  creates `%LOCALAPPDATA%\Perfy\capture\data\stop` (the host stops within 1 s with a final flush and never runs again
  while the file exists), waits up to 30 s for the task to stop running, then deletes both tasks. The data stays.
- Usable capture: at least 5 days of logged-on time in the traces, with at least one sleep and resume and one
  restart, no guard stop in `runs.txt`, and every trace file complete (end record) except where a stop line is
  missing (power loss or a killed process: such a file reads up to its last flush, at most 15 s earlier).
- Progress checks during the run, non-elevated:
  `perfy-collector query --data-dir "%LOCALAPPDATA%\Perfy\capture\data" stats` (store efficiency) and the last
  lines of `runs.txt`.

## 5. Overhead and size, measured before the start

Measured on 2026-10-04 with `slow_v5_overhead_of_the_console_host` and `PERFY_V5_LOSSLESS=1` (the console host with
every native provider and `--lossless`, non-elevated, not under the task; the installed `Perfy` service running at
the same time), release build of the working tree that became M2c.7-M2c.8 (`--locked --offline`, fresh target
directory), 600 s window after a 60 s warm-up, 14:31:41-14:41:41 UTC, desktop otherwise idle:

| Quantity | Result | Budget or target |
|---|---|---|
| CPU, mean (process cycle time) | 9.93 ms/s (`GetProcessTimes` 9.58 ms/s) | at most 15 ms/s (DEC-81): pass |
| CPU, p50 / p95 / max per second | 9.73 / 12.45 / 19.29 ms/s | p95 at most 20 ms/s: pass |
| Private bytes, max | 18.7 MB (working set 29.0 MB) | under 100 MB: pass |
| Data directory growth | 15.3 MB/h (2.54 MB over the window) | - |
| of which traces | 2.41 MB over the 660 s since the start, about 3.6 kB/s or 13.1 MB/h | - |
| Projected size after 7 days | 2.56 GB if the user stays logged on all week (15.3 MB/h x 168 h) | `--lossless-max-gb 20` |

The recording costs no measurable CPU against the spread of the earlier runs (docs/dev/overhead.md: 10.84 ms/s
idle without it). The store's share of the 10-minute growth (WAL and stage rows) is not representative of a day:
blocks seal every 4 h and the day compaction runs daily; the §9 target (at most 100 MB per day) bounds it at
0.7 GB per week, so the capture stays under 3 GB, well within the 20 GB bound and the 50 GB free-space floor.

## 6. Measured afterwards

`bench-format` (M2c, storage.md §13) replays the traces into stores of each configuration and reports, against the
§9 targets (raw at most 1.0 B per sample, a typical day at most 100 MB with processes, at most 5 GB after one year):

- resolution (the §9 table and the finer research defaults) x seal span (1, 2, 4 h) x day compaction x IDLE process
  cadence: bytes per sample, MB per day, one-year projection, encode and decode time, open-block RAM;
- the store written during the capture (`query stats`) as the reference of the default configuration;
- pco 1.x on the same series, in a scratch crate outside the workspace (§8).

Results go to the M2c row of PROGRESS.md and to the format freeze document (`docs/dev/storage-format.md`).

### 6.1 Partial results, 2026-10-05

`cargo xtask bench-format --from-capture` (M2c.13) on the finished trace files at 2026-10-05 20:02 UTC: three
files (trace format version 2, the two short files of the restart checks and the first 256 MB file of the main
run), 73 079 frames, 15 977 043 samples of 239 series, 19.61 h of 1 s ticks from 2026-10-04T19:22:22Z to
2026-10-05T15:06:42Z. The two short files end early as recorded (killed hosts). The recorder wrote every process
section without a keep hint; the idle gate gave 11 755 ACTIVE and 58 854 IDLE seconds (17 %). Per-day values are
scaled to 24 h of covered time.

| Configuration | Raw B/sample (4 h blocks / day blocks) | Raw MB/day | Process MB/day | Rollup MB/day | Day MB | One year GB (file) | ≤ 1.0 B/sample | ≤ 100 MB/day | ≤ 5 GB/year |
|---|---|---|---|---|---|---|---|---|---|
| default: resolution table, idle thinning | 0.856 / 0.855 | 16.72 | 1.77 | 1.22 | 19.70 | 1.13 | pass | pass | pass |
| fine: every LSB / 10 | 1.115 / 1.114 | 21.78 | 1.77 | 1.56 | 25.11 | 1.42 | fail | pass | pass |
| all-rows: no idle thinning | 0.856 / 0.855 | 16.72 | 3.58 | 1.22 | 21.52 | 1.19 | pass | pass | pass |

- Codecs (default, day blocks): CONST 21.0 % of the samples at 0.001 B/sample, RLE 15.0 % at 0.146, FOR64
  64.0 % at 1.301; no EMPTY chunk.
- Classes (default; fine in brackets), B/sample: utilisation and ratios (68 series) 1.187 (1.519); clock (35)
  1.481 (1.892); energy (17) 1.327 (1.742); power (21) 0.603 (0.997); event rates (10) 0.975 (1.173); time (7)
  0.682 (0.821); byte rates (6) 0.634 (0.875); memory (16) 0.437 (0.614); temperature (4) 0.246 (0.246); counts
  and states (52) 0.069 (0.069); signal (1) 0.111; link speeds (2) 0.000.
- Process rows: 4.59 B per stored row (314 596 rows after thinning, 1 230 439 recorded).
- Day compaction saves rows, not blob bytes (0.856 to 0.855 B/sample); the file is 1.13 times the blob bytes.
- Scaled to 1 000 series of the same mix: 76.8 MB/day and 4.56 GB after one year, inside the targets with
  little margin. The installed service stores more series than this non-elevated console capture (broker and
  agent sources) in another mix, so this is an estimate; the label series of the classifier are not in a
  trace and not counted.
- Write and decode times of this run were taken while other builds ran on the machine (write path 0.15-0.19 M
  samples/s, decode of every sealed blob 0.15-0.21 s): not a benchmark.

### 6.2 Results of the whole capture, 2026-10-12 (freeze steps 2 and 3)

`cargo xtask bench-format --from-capture --include-newest` at 612a628 (process blob version 3, PROC-CODEC) on
2026-10-12 from 18:43 UTC, 9 min 33 s while other builds ran: the 11 trace files (1.25 GB), 356 628 frames,
74 784 603 samples of 247 series, 95.71 h of 1 s ticks covered from 2026-10-04T19:22:22Z to
2026-10-11T20:00:00Z (4.0 days of the 7: the gaps of §3). Six files end early with "truncated data", as recorded
in `runs.txt` (the killed hosts of the restart checks and the starts without a stop line); none is lost beyond its
last flush. Process sections: 138 789 ACTIVE and 205 728 IDLE seconds (40 % ACTIVE), 6 566 769 rows recorded, 3 016 331
stored after thinning. Per-day values are scaled to 24 h of covered time.

| Configuration | Raw B/sample (4 h blocks / day blocks) | Raw MB/day | Process MB/day | Rollup MB/day | Day MB | One year GB (file) | ≤ 1.0 B/sample | ≤ 100 MB/day | ≤ 5 GB/year |
|---|---|---|---|---|---|---|---|---|---|
| default: resolution table, idle thinning | 0.861 / 0.835 | 16.39 | 2.61 | 1.28 | 20.28 | 1.33 | pass | pass | pass |
| fine: every LSB / 10 | 1.115 / 1.098 | 21.20 | 2.61 | 1.61 | 25.42 | 1.61 | fail | pass | pass |
| all-rows: no idle thinning | 0.861 / 0.835 | 16.39 | 3.80 | 1.28 | 21.47 | 1.36 | pass | pass | pass |

- Codecs (default, day blocks): CONST 15.0 % of the samples at 0.002 B/sample, RLE 18.6 % at 0.117, FOR64
  66.3 % at 1.227; one EMPTY chunk.
- Classes (default; fine in brackets), B/sample: utilisation and ratios (69 series) 1.138 (1.480); clock (35)
  1.480 (1.897); energy (17) 1.087 (1.532); event rates (12) 1.087 (1.287); byte rates (8) 0.737 (0.955); time
  (9) 0.719 (0.882); power (21) 0.532 (0.908); memory and bytes (16) 0.525 (0.719); temperature (4) 0.280
  (0.281); signal (1) 0.135 (0.153); counts and states (53) 0.086 (0.086); link speeds (2) 0.003 (0.003).
- Process rows: 3.46 B per stored row with process blob version 3 (10 424 195 B for 3 016 331 rows). The store
  written during the capture holds them in versions 1 and 2 at 5.07 B per row (15 290 922 B); with version 2 the
  default configuration would store about 3.8 MB of processes per day instead of 2.61.
- Day compaction saves 3 % of the raw bytes (0.861 to 0.835 B/sample); the projected file is 1.28 times the blob
  bytes (1.04 GB of blobs after one year).
- Scaled to 1 000 series of the same mix: 74.2 MB/day and 5.08 GB after one year (file), above the 5 GB target.
- Series count of the service (step 3), read on 2026-10-12 through the installed `perfy.exe export` over the
  service's pipe (one hour, 17:40-18:42 UTC, redacted; the file was deleted after counting): 402 series in the
  catalogue export, 345 of them with samples in that hour, 26 of which are classifier label series. By source:
  `pdh-cpu` 117, `pawnio` 47, `pdh` 39, `emi` 38, `analytics` 26, `adlx` 17, `pdh-mem` 14, `rmsdk` 10, `nt-proc`
  9, `nvme` 8, `kraken` 5, `collector` 5, `ata` 5, `d3dkmt` 2, `agent` 2, `adl` 1. Scaled to 402 series of the
  capture's mix: about 30 MB/day and 2.0 to 2.2 GB after one year (file; from the 1 000-series figure or from the
  247 measured series), inside the three targets; the broker and agent
  series (`pawnio`, `emi`, `adlx`, `rmsdk`, `kraken`) are not in the capture, so their mix is an estimate.
- Coverage: 4.0 days of 1 s ticks, below the 5 days that §4 asks of a usable capture (the host did not run from
  2026-10-06T23:38Z to 2026-10-09T19:30Z, and overnight on 2026-10-10/11). Whether that is enough for the freeze is
  one of the decisions of step 4.
- Times (default): 113.5 s for the write path (658 660 samples/s), 6.0 s for the daily jobs, 0.69 s to decode
  every sealed blob; taken while other builds ran: not a benchmark.

## 7. Freeze checklist (Mon 2026-10-12)

The format freeze ([../storage-format.md](../storage-format.md) §11) follows the end of the capture. Steps, in
order; each code change is its own commit through the gate.

1. Capture end: `runs.txt` ends with `reason=end_time_reached` (2026-10-11T20:00Z) and the end notice appeared.
   Then `capture-task.ps1 -Unregister`. A guard stop or a missing stop line is noted in §3.
2. Benchmark: `cargo xtask bench-format --from-capture --include-newest` (every trace file, about 2 min per
   configuration and day of capture). Record the results in §6 as in §6.1: the three configurations against the
   targets, codecs, classes, process rows, and the scaled projection.
3. Series count of the service: the number of series of the installed collector (UI catalogue, About page) gives
   the scale of the one-year projection; the capture covers the non-elevated sources only.
4. Decisions to take with the user, from the results (one recommendation each in the freeze report): the
   resolution table stays or a class changes resolution (a change creates new series, storage.md §9); idle
   thinning stays; pco is not measured unless the scaled projection is above 5 GB per year (§8 requires a gain of
   at least 30 %).
5. Freeze commits:
   - `perfy_store::db::SCHEMA_VERSION` = 1, the file `perfy.db`, the schema golden `schema-v1.sql`;
   - the step from v0 to v1 in `perfy_store::migrate::SCHEMA_STEPS` (the v0 schema as it stands; the step sets
     `user_version` and moves the file), with a test from a v0 database built by the current writer;
   - the current goldens (stage v3, process blob v2, session summary v2, chunk, ticks and rollup v0, trace v6)
     named as the v1 reference in storage-format.md, whose status becomes "frozen v1".
6. Migration of real data, non-elevated: a copy of the capture's `perfy.v0.db` (after the host stopped) in
   `target\`, `perfy-collector migrate --data-dir <copy> --dry-run`, then without `--dry-run`, then a second run
   (nothing to do) and `query stats` and `query history` equal before and after. The installed service's store is
   migrated by the upgraded service itself at its first start (T4-F01: the host migrates an older store with a
   step in process, after taking `perfy.lock` and before the writer resumes), after the next MSI upgrade (staged
   run, security review of the diff first). No MSI custom action is needed.

Frozen when: the gate passes with `SCHEMA_VERSION` 1; every blob kind has a v1 golden; the migration of the
capture's store succeeds, is idempotent and reads back the same values; the default configuration meets the three
§9 targets at the service's series count; the user approved the v1 format (decision recorded by the
orchestrator). From then on a format change is a new blob version or a new schema step (storage-format.md §10).

### 7.1 Decisions for the user (step 4), proposed 2026-10-12

From §6.2. Proposed only: the orchestrator records the user's picks as decisions; nothing below is decided.

| ID | Question | Options | Recommendation |
|---|---|---|---|
| FZ-1 | Does the resolution table (storage.md §9) stay for v1? | A: keep it. B: coarsen the costliest class, clock (35 series, 1.480 B/sample at 1 MHz), to 10 MHz: new series (§9), an estimated 0.4 B/sample less (3.3 bits) on 15 % of the samples, about 8 % of the raw bytes (not measured). C: the fine table (every LSB / 10): 1.098 B/sample, fails the ≤ 1.0 B/sample target | A: the default meets the three targets at the service's 402 series (about 30 MB/day, 2.0-2.2 GB after one year); B changes series identities for an estimated 8 % of the raw bytes |
| FZ-2 | Does idle thinning (process rows on the 10 s grid while IDLE) stay? | A: keep it. B: keep every process row | A: B adds 1.19 MB/day (+6 % of the day, +0.03 GB/year) for detail of seconds the idle gate called idle (60 % of the seconds) |
| FZ-3 | Is pco measured before the freeze (§8 requires a gain of at least 30 %)? | A: no, the projection at the service's series count is 2.0-2.2 GB/year, under 5 GB. B: yes, because the 1 000-series projection is 5.08 GB/year | A: the checklist measures pco only above 5 GB at the service's count; a new C dependency in the service needs a gain the targets do not call for |
| FZ-4 | Is a capture of 4.0 days enough? §4 asks at least 5 days of logged-on time | A: accept it for the freeze. B: capture 3 more days before freezing | A: the per-sample figures barely moved between 19.6 h (§6.1: 0.856 B/sample) and 95.7 h (0.861); the gaps are logged-off time, not lost data. B delays the freeze by about 4 days |
| FZ-5 | Is process blob version 3 (PROC-CODEC, 612a628) the v1 reference? | A: yes, v1 freezes with process blob v3. B: freeze with v2 and add v3 later as a new version (allowed after the freeze, storage-format.md §10). C: drop v3 | A: -31.8 % of the process bytes on the capture (5.07 to 3.46 B per row), decode faster, encode 0.1 s per 4 h block; the migration re-encodes the stored blocks anyway. The steady-state gain is small (process blobs are kept 30 days: about 1.2 MB a day, 35 MB in all on this machine) and B costs a second migration later |
| FZ-6 | When does the file become `perfy.db` (checklist step 5)? | A: in a follow-up commit after tonight's tracks are integrated: `datadir::DB_FILE`, `perfy-collector migrate` moving the file after the v0 to v1 step, the UI, docs and tests (29 files in `perfy-collector`, `perfy`, `perfy-model`). B: keep `perfy.v0.db` as the name of v1. C: rename now, in the freeze commits | A: the rename crosses crates that other tracks change tonight; B leaves a misleading name in the data folder for good. Decided A (DEC-133) and done in the commit "FZ-6 Name the v1 store perfy.db and move an existing perfy.v0.db at start": `datadir::DB_FILE` is `perfy.db`; the host (under `perfy.lock`, before the schema step) and `perfy-collector migrate` move `perfy.v0.db` to `perfy.db` after a log checkpoint (details and tests: storage.md §13). The names in sections 3, 4 and 7.2 are those of the capture at the time |

### 7.2 Freeze steps 5 and 6, prepared 2026-10-12 (awaiting the user's approval)

- Step 5, on branch `wt/n1-t4` (not on `main` until the approval): `SCHEMA_VERSION` 1 with the objects of v0
  (`schema-v1.sql`, the same text as `schema-v0.sql`); the step from v0 to v1 in `SCHEMA_STEPS` (objects checked
  by `db::open_older`, `user_version` 1 in one transaction), tested from a v0 database written by the current
  writer (`migrate::tests::a_v0_database_moves_to_v1_once_with_the_same_values`) and with a crash inside the step
  (`a_crash_in_the_schema_step_leaves_version_0`); the v1 reference goldens named in storage-format.md §11, status
  "frozen v1" subject to the approval. Not done: the file name `perfy.db` (decision FZ-6).
- Step 6, on a copy of the capture's `perfy.v0.db` (taken after the host stopped, SHA-256 6e2e1224...958241d,
  125 116 416 B) in the worktree's `target\capture-copy\work`, non-elevated, with release builds of this branch
  before (v0) and after (v1) the freeze commit:
  - `migrate --dry-run`: schema step v0 to v1; 1 548 rows to rewrite (stage version 1: 1 480, process blobs
    version 0: 28, session summaries version 1: 40); chunks, ticks and rollups current.
  - `migrate`: the step and the 1 548 rows in 3.3 s, "migrated". A second run: "nothing to do" (every blob at
    its current version: stage 3, processes 3, session summary 2).
  - Read back: `query series`, `query history` of 7 series (CPU busy, effective clock, memory used, package power
    and energy, process count, saturated threads) over 10 min (raw), 1 h, 1 day and 7 days, and `query top` by
    CPU, memory and I/O over the week and over one hour: all 35 outputs identical byte for byte before (v0 build)
    and after (v1 build). `query stats` differs only in the process blob bytes (15 290 922 to 10 427 583 B, 5.07
    to 3.46 B per row) and the stage bytes (3 775 887 to 3 776 368 B, stage version 3), as the re-encoding
    implies.
  - The file stays 125.1 MB, with 14.66 MB on the free list after the rewrite (9.81 MB before); an incremental
    vacuum brings it to 110.4 MB. The next nightly job does that if DB-FREE (nightly vacuum) is integrated;
    otherwise within 7 days.
