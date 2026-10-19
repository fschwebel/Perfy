# Overhead (V5)

Measured CPU and memory cost of Perfy's processes against the V5 budget of [testing.md](testing.md#13-overhead-v5):
mean ≤ 15 ms of CPU per second of wall time (1.5 % of one core, DEC-81; 10 ms/s before 2026-10-04), p95 ≤ 20 ms/s, private bytes < 100 MB per process.
On 2026-10-04 the console host with every native provider used 10.8 ms/s on average at idle and 12.4 ms/s during
builds (over the budget by 8 % and 24 %), with the per-second p95 and the memory within budget; the process provider
accounts for about 6.3 ms/s at idle. The private bytes grew with the open 4 h block, the seal, the daily job and
queries (190 MB at the end of a block); with V5.1-V5.7 a console host stays under 35 MB outside the daily job
(2026-10-06, section 4), and with V5.10-V5.12 the pipe's store requests share one copy of the open block instead
of rebuilding it each (section 4.5). A frame capture cost the collector 7.1-11.5 ms/s at 60-500 fps; with V5.17-V5.19 it costs 0.9-1.7 ms/s (section 5). The
installed service used about 10 ms/s more than a console host while the window was open, reading whole-store
totals every 5 s for Diagnostics; with N3-CPU-DIAG they are read every 10 minutes (section 7). The Advice evaluation
took 8.7 s on a 14-day synthetic store in a release console host, past the 5 s query time-out; with ADVICE-BG it
runs in the background and the request answers from its result (section 8); with ADVICE-PARTS it takes 2.1-2.2 s on
that store with the labels written as the classifier writes them (7.1 s before), the cross scan 1.4-1.5 s (section 8.3).
X.cooling's cool-start read of 100 all-core runs takes 0.05 s on that store with eight runs a day (0.14-0.15 s
before N3C-F01 and N3C-F11; section 8.4).

Status: first measurement, M2b.14, 2026-10-04 (collector only; agent, broker, helpers and PresentMon come later);
memory fixes V5.1-V5.7 and their measurements, 2026-10-06 (section 4); shared open block for store requests
V5.10-V5.12, 2026-10-06 (sections 4.3, 4.5, 4.7); frame-capture CPU benchmark V5.16 and fixes V5.17-V5.19, 2026-10-06 (section 5); GPU process memory counters of AI.1,
2026-10-10 (section 6); the installed service above the budget through the window's Diagnostics refresh and its
fix N3-CPU-DIAG, 2026-10-14 (section 7); the Advice evaluation per part, ADVICE-BG, 2026-10-14 (section 8), and its cross scan bounded, ADVICE-PARTS,
2026-10-14 (section 8.3); the cool-start read, N3C-F11, 2026-10-15 (section 8.4)

## 1. Method

- Test `slow_v5_overhead_of_the_console_host` (`crates/perfy-collector/tests/overhead.rs`, slow tier): starts
  `perfy-collector --console` on a temporary data directory with the native source (12 providers: CPU, memory, CPU
  power, processes, GPU, GPU temperature, disk, NVMe health, ATA health, network, Wi-Fi, self-cost; the inventory
  thread), not elevated, waits 60 s, then reads the child every second for 600 s.
- CPU: the increase of the child's `QueryProcessCycleTime` per second, divided by the TSC frequency calibrated
  against QPC over the window (4.2999 GHz); cross-check: `GetProcessTimes` (kernel + user) over the whole window.
  Memory: `K32GetProcessMemoryInfo` every second (maximum of private bytes and working set).
- Build: release profile of commit `85eb930` plus the test (`PERFY_V5_EXE` pointed at
  `target\x86_64-pc-windows-msvc\release\perfy-collector.exe`).
- Breakdown: `runtime::tests::slow_native_providers_cpu_per_sample` (release, `--cargo-profile release`): process
  cycle time around one `sample()` of each provider, median of 5 samples 1 s apart.
- Machine: Ryzen 9 9950X3D, Windows 11 build 26200, about 400 processes and 9,000 threads.

## 2. Results

| Condition | Window | Mean (cycles) | Mean (`GetProcessTimes`) | p50 | p95 | Max | Private bytes max | Working set max | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| S1 idle desktop, 2026-10-04 04:01-04:12 UTC | 600 s after 60 s | 10.84 ms/s | 10.39 ms/s | 10.96 ms/s | 12.09 ms/s | 14.91 ms/s | 17.6 MB | 27.3 MB | mean fails (budget 10 ms/s); p95 and memory pass |
| S2 compile: release builds of the workspace with `-j16` in a loop (31 builds of 22 s), 2026-10-04 04:13-04:24 UTC | 600 s after 60 s | 12.38 ms/s | 12.16 ms/s | 12.38 ms/s | 14.23 ms/s | 16.79 ms/s | 18.0 MB | 27.8 MB | mean fails; p95 and memory pass |
| S1 idle desktop with `--lossless` (M2c capture; a Perfy service running too), 2026-10-04 14:31-14:41 UTC | 600 s after 60 s | 9.93 ms/s | 9.58 ms/s | 9.73 ms/s | 12.45 ms/s | 19.29 ms/s | 18.7 MB | 29.0 MB | pass (DEC-81); data directory +15.3 MB/h, of which traces about 13.1 MB/h ([runs/M2c-capture.md](runs/M2c-capture.md)) |

With the budget of DEC-81 (mean at most 15 ms/s, 2026-10-04), the first two conditions pass as well: their verdicts were taken against the earlier 10 ms/s.

M6b (online classifier, label series, episodes and sessions, on the code base with the service mode and replay),
release build, desktop with other builds running at times, 2026-10-04 09:45-09:48 UTC, 180 s after 30 s: mean
9.23 ms/s (`GetProcessTimes` 8.51 ms/s), p50 9.12, p95 11.48, max 12.82 ms/s, private bytes max 12.1 MB: within the
budget; the classifier does not show against the spread of the earlier runs (a shorter window than the 600 s of
the table).

Short runs before the window above (same day): release build, 30 s after 10 s: mean 10.84 ms/s; debug build, 10 s
after 5 s: mean 19.86 ms/s (debug builds are not representative).

CPU per `sample()` (release, median of 5, 2026-10-04):

| Provider | Period | CPU per sample | CPU per second |
|---|---|---|---|
| processes (NtQSI class 5) | 1 s | 6.293 ms | 6.29 ms/s |
| gpu (PDH GPU Engine, adapter memory) | 1 s | 0.796 ms | 0.80 ms/s |
| gpu temperature (D3DKMT) | 1 s | 0.660 ms | 0.66 ms/s |
| cpu power (EMI) | 1 s | 0.467 ms | 0.47 ms/s |
| cpu (PDH Processor Information) | 1 s | 0.290 ms | 0.29 ms/s |
| self-cost | 1 s | 0.251 ms | 0.25 ms/s |
| disk (PDH PhysicalDisk) | 1 s | 0.199 ms | 0.20 ms/s |
| memory | 1 s | 0.159 ms | 0.16 ms/s |
| network | 1 s | 0.124 ms | 0.12 ms/s |
| wi-fi | 1 s | 0.088 ms | 0.09 ms/s |
| disk health nvme | 30 s | 0.466 ms | 0.02 ms/s |
| disk health ata | 10 min | 0.320 ms (122 ms of wall time, blocking device commands) | < 0.01 ms/s |
| sum of the 1 s providers | | | 9.33 ms/s |

The disk fill provider (SSD-FILL, added 2026-10-14 after this measurement, every 60 s) took 0.33 ms of wall time
per sample for 2 disks in a debug build (`os_the_system_disk_gets_a_fill_level`), below 0.01 ms/s.

The remaining 1.5 ms/s of the 10.84 ms/s are the runtime (lanes, assembler, supervisor), the writer thread
(stage commits every 5 s, SQLite) and the inventory thread.

## 3. Findings and open points

- O1: the mean exceeds the budget by 0.84 ms/s. The process provider costs 6.3 ms/s (58 %): the kernel's
  enumeration of every process and thread (about 0.6 µs per thread, [../design/sensors.md](../design/sensors.md) §4.2).
  Options to decide (not implemented): sample processes every 2 s, or every 5-10 s while the analytics idle gate says
  IDLE (the store already keeps IDLE process rows only every 10 s); share the class 5 snapshot with the self-cost and
  ready-queue readers through `TickCtx` as the design proposes.
- O2: `GetProcessTimes` agrees with the cycle-based mean over 600 s (10.39 versus 10.84 ms/s) but not over 30 s
  (6.25 versus 10.84 ms/s): it advances by timer ticks, so only long windows are comparable.
- O3: under compile load (S2) the cost rises by 1.5 ms/s, consistent with more processes and threads to enumerate
  and with slower calls on loaded cores.
- O4: the other Perfy processes (agent, broker, helpers, PresentMon) are not measured yet; the 24 h run repeats the
  measurement from the stored self-cost series (`self.cpu.time`, source `collector`).

## 4. Memory (V5 private bytes, 2026-10-05)

The 0.1.113 collector held 193-210 MB of private bytes (soak monitor, M10.6), against the V5 limit of
100 MB. The 10-minute measurements of section 2 (12-19 MB) did not show it: the memory grows with the open 4 h
block and with the daily job, not in the first minutes.

### 4.1 Method

- Console host, release build, `perfy-collector --console --data-dir <scratch> --pipe perfy-dev-<pid>-<random>
  --source native`, not elevated, sampled every 30 s from outside (`Process.PrivateMemorySize64`, working set,
  handles, threads, `TotalProcessorTime`). 277 series in 3 groups (the agent's and the broker's providers are not
  in the console host; the service has more series).
- Attribution: code reading, then a scratch build (not committed) that printed the open block's and the live ring's
  vector lengths and capacities every minute, and the heap accounting of the store's own types
  (`OpenBlock::heap_bytes`, `PackedColumn::heap_bytes`) in unit tests.

### 4.2 Attribution (0.1.113, before the fixes)

| Contributor | Size | How it was found |
|---|---|---|
| Open block columns: `Vec<ChunkSample>`, 24 B per sample, 4 h of every series | 22 MB/h of samples (277 series at 1 Hz), up to 96 MB at the end of a block, 110 MB with the spare capacity of doubling vectors | scratch build: 3.6 MB of samples and 6.1 MB of capacity after 10 min |
| The capacity of those columns after a seal: `Vec::drain` keeps it | the peak of the previous block, for ever | code reading (`OpenBlock::take_front`) |
| Seal: a copy of the whole block's columns before encoding | + the size of the block, during the seal | code reading (`Writer::seal_inner`) |
| Open block process ticks: `ProcRow` 104 B, up to 24 rows per tick | 6 MB/h measured at an idle desktop (16 rows/s), up to 36 MB per block | scratch build |
| Queries: each `StoreView` rebuilds the open block from the stage rows, with the same 24 B per sample, on up to 4 query threads | measured, one `history` query in its own process against the open block of a running console host: peak private bytes 56 MB at 1 h 33 min, 94 MB at 2 h, 105 MB at 3 h; four clients querying in a loop for 60 s took a console host from 84 MB to 324 MB (to 112 MB two minutes later) | code reading (`reader::open_block_from_stage`), section 4.5 |
| Day compaction: the columns of every series of a group-day decoded at once | 2 MB per 1 Hz series: about 470 MB for the 233 series of the 1 s group | code reading (`compact.rs`); the service's peak page-file bytes were 305 MB |
| Live ring (15 min of frames for the pipe's subscribers) | about 8 MB once full | scratch build |
| Day process aggregates: every process tick of the day unpacked at once (`proc_jobs::aggregate_day` through `read_procs`) | up to about 200 MB at 24 rows/s, once a day | code reading |
| The rest (code, 16-19 threads, SQLite page cache of 2 MB per connection, PDH, analytics) | about 11 MB | private bytes after 90 s |

The Windows heap keeps part of a freed peak committed: after the four-client query load above, 28 MB of the
240 MB peak stayed, and the daily job of a console host of this build left 236 MB from 163 MB. Transient peaks
therefore count, not only what is held.

### 4.3 Fixes and measurements

| Fix | Before | After |
|---|---|---|
| V5.1 packed open-block columns (`open_column.rs`: delta varints, about 1-2 B per sample, a mark every 1,024 samples), sealed ticks released, the seal encodes one column at a time | 24 B per sample; unit test (300 series × 1 h, a third nearly constant, a third ±100 LSB, a third random in 0-1,000): 26 MB | the same test: at most 3 B per sample (`the_block_holds_about_two_bytes_per_sample_and_releases_sealed_ticks`); console host after 15 min (2026-10-05, the two runs side by side): 27.8 MB before, 22.5 MB after; the difference grows by about 20 MB per hour of the block |
| V5.2 packed process ticks (`open_procs.rs`): staged ticks in segments of 64 ticks with the stage blob's process codec; the unstaged ticks (one stage interval) stay as `ProcTick` | 104 B per row; scratch build at an idle desktop: 3.1 MB after 29 min (16 rows/s), about 25 MB per 4 h block, 36 MB at 24 rows/s | unit test (24 rows per tick for an hour, realistic values): at most 16 B per row (`staged_ticks_cost_a_fraction_of_their_rows`), about 5 MB per block at 24 rows/s. The seal still unpacks the sealed block's ticks for the proc-block encoder (a transient of up to 36 MB for well under a second, every 4 h) |
| V5.3 day compaction one series at a time (`compact.rs`): the chunks of a group-day are read in series order and each series' day column is decoded, encoded and dropped before the next | every series of the group-day decoded at once: 2 MB per 1 Hz series (24 B × 86,400), about 470 MB for the 233 series of the 1 s group, plus every chunk blob of the group-day | one day column (2 MB) and the encoded day chunks (at most the size of the 4 h chunks, which they replace only when smaller); measured peak: section 4.4 |
| V5.4 packed live ring (`ipc/ring.rs`): frames kept as series-id deltas, a header byte and the 8-byte value; unpacked outside the lock when a subscriber reads | 32 B per sample as `GroupFrame` (about 8 MB for 15 min of 277 series, 32 MiB at the sample cap) | unit test (15 min of a 233-series frame): at most 11 B per sample (`a_full_window_holds_about_ten_bytes_per_sample`); console host after 15 min (the ring full): 21.7 MB with V5.3, 16.5 MB with V5.4 |
| V5.5 the seal walks the packed process ticks (`procs::encode_proc_block_from`, `ProcCatalogue::write_spans`): the proc-block encoder holds the rows of at most 32,768 rows' worth of instances at a time (one walk over the ticks per batch, same bytes) | the sealed block's ticks unpacked (up to 36 MB at 24 rows/s) plus the encoder's per-instance columns of every row (about as much again) | about 3.7 MB of encoder columns (112 B per row with `in_run`) and one packed segment at a time; the bytes are unchanged (`batched_encoding_gives_the_same_bytes` and the golden files); measured peak: section 4.4 |
| V5.6 the daily process aggregates (`proc_jobs::aggregate_day`) and `read_procs` read the sealed process blocks one at a time (`proc_query::for_each_sealed`) | every process tick of the day unpacked at once: 86,400 ticks of up to 24 rows of 104 B, up to about 200 MB, once a day | one decoded 4 h block (up to 36 MB at 24 rows/s, about 25 MB at 16 rows/s) and the aggregates; `read_procs` itself still returns every tick of its range (its callers ask for minutes, the explain trace) |
| V5.10-V5.12 one shared copy of the open block for the pipe's store requests (`shared_open.rs`, overhead.md 4.7 P1 option 1): a packed column freezes each full interval of 1,024 samples into an `Arc<[u8]>` and packed process segments are `Arc`s, so a clone shares them; the collector keeps one `SharedOpenBlock`, and each request brings it up to date inside its own read transaction with the stage rows committed since the previous request (marks, catalogue and stage index read without blobs; ticks of raised marks dropped from a clone) | each request rebuilt the open block from every stage row: `slow_bench_shared_open_block` (release; 277 series at 1 Hz and 16 process rows per tick, 3 h 30 min of a block, staged every 5 s): 233 ms median (239 ms p95) and 9.0 MB held per request; four requests at once 330-351 ms each and 4 × 9.0 MB | the same test: 2.2 ms median without a commit since the previous request, 3.4 ms (4.3 ms p95) after one stage commit; one version of 8.9 MB held in all, of which 0.72 MB its own per concurrent version (ticks and open intervals); four requests at once 4.4-5.7 ms each; the first request after the collector starts still rebuilds (367 ms) |
| V5.7 explicit SQLite memory settings (`db.rs`): writer page cache 2,000 KiB (SQLite's default, now set and read back), 512 KiB per read-only connection, `mmap_size` 0 | 2,000 KiB per connection, defaults left implicit | one `history` query of a 4 h range in its own process, against the 1 h 33 min open block of a running console host, 4 runs each: peak private bytes 10.9-11.1 MB with 2,000 KiB, 9.6-10.1 MB with 512 KiB; time 95-120 ms with either (`db::tests::reopening_keeps_the_data_and_accepts_the_schema` reads the settings back) |

### 4.4 Results over a block, a seal and a daily job

Seven console hosts, one per build (a883f65 and V5.1 to V5.6), started on 2026-10-05 between 20:48 and 22:19 UTC
and run side by side on the same desktop; the 4 h block that began at 20:00 was sealed at 00:00 and the daily
job ran at 00:05. Private bytes from the 30 s samples; peaks from `PeakPagefileUsage` read at 23:58, 00:02 and
00:10. Some hosts also served the query tests of section 4.5 (noted), which raise their later values.

Private bytes at the same age of the host (no query load before these times, except a883f65 at 1 h 39 min):

| Build | 15 min | 1 h | 1 h 15 min | 1 h 39 min |
|---|---|---|---|---|
| a883f65 (before) | 27.8 MB | 58.1 MB | 84.3 MB | 116.8 MB (after a query burst at 1 h 19 min) |
| V5.1 | 22.5 MB | 34.2 MB | 37.1 MB | 40.8 MB |
| V5.2 | 21.3 MB | 27.0 MB | 29.3 MB | 29.5 MB |
| V5.3 | 21.7 MB | 27.2 MB | 29.0 MB | 29.4 MB |
| V5.5 | 16.1 MB | 19.9 MB | 22.0 MB | not comparable (query test) |
| V5.6 | 16.0 MB | 21.6 MB | 23.8 MB | 24.4 MB |

The a883f65 host reached 190 MB at 23:58 (open block 3 h 10 min; its columns double their capacity at 2 h 16 min
of a 1 Hz block), the size the installed service showed.

Seal and daily job (MB):

| Build | Private at 23:58 | Peak at 00:02 (seal) | Peak at 00:10 (daily job) | Private at 00:10 |
|---|---|---|---|---|
| a883f65 | 190.5 | hidden by a 331 MB query peak | hidden | 236.0 |
| V5.1 | 53.4 | 94.9 | 94.9 | 33.1 |
| V5.2 | 35.3 | 87.2 | 87.2 | 33.2 |
| V5.3 (four query clients at 23:42) | 87.8 | 100.3 | 100.3 | 83.6 |
| V5.4 (query tests at 22:00) | 57.4 | 93.0 | 93.0 | 60.7 |
| V5.5 (one query client at 23:49) | 31.9 | 33.9 | 53.8 | 22.7 |
| V5.6 | 24.4 | 33.4 | 50.9 | 20.3 |

- The seal of V5.1-V5.4 unpacked the block's process ticks and built the encoder's columns of every row: +40 to
  +52 MB for a 2-3 h block. With V5.5 the seal adds about 2-9 MB.
- The daily job of V5.5 and V5.6 adds about 18-20 MB here: the day held 1 h 40 min of process rows of the 1 s
  group (one decoded block in `aggregate_day`) and the rollups and compaction of the partial day. For a full
  day at 24 rows/s the decoded 4 h process block reaches 36 MB (section 4.7, P2).
- Day compaction (V5.3) could not be measured on a full day here (the hosts started at 20:48 or later); its
  bound is one day column (2 MB) and the encoded day chunks.

### 4.5 Queries

The pipe's store requests (`QuerySeries`, `Advice`, `Compare`) each open a `StoreView`, which rebuilds the writer's
open block from every committed stage row the first time it reads samples or process rows. One `history` query (240 min, 30 columns) run in its own process
(`perfy-collector query --data-dir`) against the database of the running a883f65 host, 3 runs each:

| Open block age | a883f65: peak private, time | V5.7: peak private, time |
|---|---|---|
| 1 h 33 min | 56.4-56.8 MB, 100-173 ms | 9.6-10.1 MB, 95-117 ms |
| 2 h 3 min | 93.2-94.1 MB, 136-154 ms | 11.0-11.2 MB, 147-260 ms |
| 2 h 52 min | 104.9-106.2 MB, 171-213 ms | 14.4-15.1 MB, 161-186 ms |

The time is the rebuild (the same with a 1-minute range) and is unchanged by the fixes; it grows with the age of
the open block. Query load on running hosts, `perfy-collector client query` in loops for 60 s:

| Host | Load | Private before → after | Query time mean (p95) |
|---|---|---|---|
| a883f65, block 1 h 19 min | 4 clients | 84.3 → 323.6 MB (112.5 MB two minutes later) | 210 ms (253 ms) |
| V5.4, block 23 min | 4 clients, 3 rounds | 17 → 40 → 47 → 51 MB, then flat | 113-150 ms |
| V5.3, block 2 h 9 min | 4 clients | 31.7 → 87.8 MB | 308 ms (347 ms) |
| V5.5, block 1 h 37 min | 1 client | 22.5 → 31.9 MB | 178 ms (194 ms) |

The UI sends its requests one at a time on one connection (`Catalog`, `Status` and `Diagnostics` every 5 s, which
do not rebuild the open block; `QuerySeries` when a History range is drawn), so one client is the usual load.

With V5.10-V5.12 the pipe's `QuerySeries`, `Advice` and `Compare` requests take the open block from the
collector's shared copy ([`shared_open.rs`](../../crates/perfy-store/src/shared_open.rs)); `perfy-collector query`
in its own process still rebuilds it. Measured in `perfy-store`'s `slow_bench_shared_open_block` (release build,
2026-10-06; 277 series at 1 Hz, 16 process rows per tick, the open block 3 h 30 min old and 8.9 MB packed; heap
bytes from the store's own accounting, `OpenBlock::heap_bytes` and `shared_bytes`):

| Request | Rebuild per request (before) | Shared copy (V5.11) |
|---|---|---|
| one request, no stage commit since the previous one | 233 ms median, 239 ms p95; 9.0 MB held for the request | 2.2 ms median, 3.2 ms p95 (reading the marks, the catalogue and the stage index); nothing copied |
| one request after a stage commit (5 s of samples) | the same | 3.4 ms median, 4.3 ms p95; a version owns 0.72 MB, shares the rest |
| four requests at once after a stage commit | 330-351 ms each; 4 × 9.0 MB | 4.4-5.7 ms each; one 8.9 MB copy, plus 0.72 MB per version still held by a running request |
| first request after the collector starts | 233 ms | 367 ms (a rebuild, then kept) |

The copy is held from the first request on (about 9-15 MB at the end of a block, the size of the writer's own
open block) and replaced at each later request that sees new stage rows. In-process pipe test:
`ipc::tests::os_pipe_queries_share_one_open_block`. Not measured yet: the private bytes of a console host or the
installed service under the four-client load of the table above (the 72 h soak, M10, measures the service).

### 4.6 CPU (V5, DEC-81)

`slow_v5_overhead_of_the_console_host` (no pipe, 600 s after 60 s), 2026-10-06 00:12-00:34 UTC, one after the
other on an idle desktop (the installed service and the capture collector running, as in section 2):

| Build | Mean (cycles) | Mean (`GetProcessTimes`) | p50 | p95 | Max | Private bytes max | Working set max |
|---|---|---|---|---|---|---|---|
| a883f65 | 12.41 ms/s | 12.92 ms/s | 12.08 | 17.42 | 28.25 ms/s | 20.6 MB | 31.3 MB |
| V5.7 | 12.62 ms/s | 13.05 ms/s | 12.24 | 18.50 | 26.64 ms/s | 13.2 MB | 24.6 MB |

Both pass (mean ≤ 15 ms/s, p95 ≤ 20 ms/s): packing costs no measurable CPU (the difference is within the spread
of runs). The seven hosts of section 4.4, sampled side by side over the same 10 minutes (21:47-21:57 UTC), used
12.8-13.8 ms/s each, a883f65 13.05 ms/s. A query costs its rebuild time (section 4.5) on a query thread.

### 4.7 Open points and budget

- P1, store requests: done with option 1 (V5.10-V5.12, section 4.5): one shared copy, brought up to date
  inside each request's read transaction; requests take milliseconds and the copy is held once. The options
  were:
  1. A shared replay kept up to date in the collector (recommended): one copy of the open block, brought up to
     date inside each view's read transaction with the stage rows committed since the previous request and the
     sealed-until marks; requests no longer copy or rebuild it (expected: one copy of 10-15 MB in all, requests
     in milliseconds instead of 100-300 ms).
  2. One rebuild at a time (a lock in the collector's handlers): memory bounded to one copy; concurrent requests
     wait, up to about 1 s for the fourth at the end of a block (the request timeout is 5 s).
  3. As is: one client (the UI) adds about 15 MB at the end of a block; four clients querying without pause
     about 60 MB.
- P2, daily process aggregates (SG4 decoder track, `procs.rs`): `aggregate_day` still decodes one 4 h process block
  into ticks (up to 36 MB at 24 rows/s). Aggregating from the decoder's per-instance columns would remove it.
- Budget: the 100 MB target holds for the measured loads without a change of budget. Estimate for the installed
  service at the end of a block (more series than the console host, the agent hub and broker client): about
  30-35 MB held, plus the seal (2-9 MB), the daily job (up to about 40 MB at 24 rows/s) and the shared open-block
  copy of the store requests (about 15 MB once a client has queried, V5.11), which do not normally coincide: at
  most about 90 MB. Four store clients querying without pause add about 1 MB per running request to the shared
  copy instead of 15 MB each (before V5.11: about 95-110 MB). The 72 h soak (M10) measures the installed
  service.

## 5. Frame capture (PresentMon frames)

Finding (staged upgrade, 2026-10-06 19:54 UTC, SG4 C4 evidence, 0.1.134): over 75 s of a game at a median
of 76 fps (8-462 fps), the collector used 20.4 ms/s and PresentMon 2.1 ms/s; without a capture the collector uses
about 12.4-12.6 ms/s (section 4.6), so the capture added about 8 ms/s, over the DEC-81 mean of 15 ms/s.

### 5.1 Method

- `frametiming::supervisor::ingest_tests::slow_frame_ingestion_cpu_per_simulated_second` (perfy-collect, slow tier,
  `--cargo-profile release`): a deterministic synthetic PresentMon 2.5.1 stream (byte-order mark, UTF-16LE, 60 s
  each at 60, 240 and 500 fps; jittered intervals, 1 % stutters, 2 % dropped frames, 1 % rows of another process),
  one row per read, through the reader loop (decoder, parser, the per-second collection under the lock), then once
  per simulated second `FrameTiming::take` (with its target check) and `FrameProvider::sample` (reduction), all
  on one thread, as fast as possible. CPU: that thread's `QueryThreadCycleTime` per simulated second over the TSC
  frequency. Run with the production check (a class-5 snapshot, the bench process as the target) and without it.
  The same stream's provider values are the golden records of `the_reduced_seconds_match_the_golden_records`
  (`tests/golden/frame-ingest.txt`, f64 bits): every change below keeps them byte-identical.
- `tests/frametiming_cpu.rs` `slow_frame_capture_cpu_at_real_pace` (slow tier, release): the production supervisor
  (reader threads, limits, 10 Hz poll) and check with `perfy-fake-presentmon --fake paced`, which writes and
  flushes each row when it is due, and the provider sampled every second; CPU: the test process's
  `QueryProcessCycleTime` per wall second (every thread; the child is another process), 15 s per rate after 3 s.
  This adds what the first test cannot show: one pipe read and one reader-thread wake per row, and the poll.
- Machine as in section 1, desktop with other work running.

### 5.2 Before (2026-10-06, commit V5.16)

| Rate | In-process, parse and reduce | In-process, with the check | Real pace | Real pace without the check |
|---|---|---|---|---|
| 60 fps | 0.05 ms/s | 1.46-1.52 ms/s | 7.07 ms/s (p95 8.07) | 1.72 ms/s |
| 240 fps | 0.19-0.25 ms/s | 1.62-1.77 ms/s | 8.46 ms/s (p95 9.17) | 3.33 ms/s |
| 500 fps | 0.37-0.38 ms/s | 1.84-1.96 ms/s | 11.49 ms/s (p95 16.64) | 5.91 ms/s |

Attribution:

- The target check (SG4-F02) takes its own class-5 snapshot at every `take`: about 5.4 ms/s (5.4 ms per snapshot
  measured one per 50 ms; 1.4-1.9 ms when repeated back to back, warm). It repeats, once per second, the process
  provider's own snapshot of the same tick (6.3 ms per sample, section 2).
- Per row at real pace: about 9.5 µs, of which about 0.75 µs parsing and reduction; the rest is one `ReadFile` and
  one wake of the reader thread per row.
- Fixed: about 1.1 ms/s, of which the child's `QueryProcessCycleTime` at the 10 Hz poll is 0.24 ms/s (24 µs per
  call; `job.usage` 1.4 µs, `wait(0)` 0.2 µs).

### 5.3 Fixes

Ranges are over 2-3 runs on a desktop where other builds and tests ran at times; the per-row cost at real pace
(thread wakes) varies most.

| Fix | 60 fps | 240 fps | 500 fps | How it is checked |
|---|---|---|---|---|
| Before (V5.16), real pace | 7.07 ms/s | 8.46 ms/s | 11.49 ms/s | section 5.2 |
| V5.17 the target check confirms the rows on the process provider's snapshot of the same tick (`check::watch`, `check::record`, `Sighting`): the provider records what its snapshot shows for the watched PID with the QPC time read before the call; `take` hands over the rows read before that time and keeps the later ones for the next second; without a sighting since the previous handover (no process provider, a failed sample) the check takes its own snapshot as before | 1.58-2.16 ms/s | 4.40-5.86 ms/s | 7.08-12.01 ms/s | in-process: 0.12, 0.27 and 0.72 ms/s (own snapshot: 5.2-8.4 ms/s in the same runs); `os_a_sighting_since_the_previous_handover_confirms_without_a_snapshot_of_its_own`, `rows_read_after_the_confirming_snapshot_wait_for_the_next_handover`, golden records unchanged |
| V5.18 the output reader reads in batches: after a read that did not fill its buffer it waits 50 ms (`READ_PAUSE`; a full read is followed by the next at once), the standard-output pipe holds 64 KiB (`OUTPUT_PIPE_BUFFER`, 16 KiB before) and a read takes up to 64 KiB: about 20 reads per second instead of one per frame; a frame reaches its second at most 50 ms after PresentMon wrote it | 1.05-1.22 ms/s | 1.45-1.72 ms/s | 1.83-2.23 ms/s (p95 2.05-2.43) | `a_short_read_waits_the_pause_and_a_full_one_does_not`, `the_output_pipe_holds_a_batch_without_a_reader` (fails with a 16 KiB pipe: the child's writes wait); with a 25 ms pause and the 16 KiB pipe: 1.52-2.34, 2.18-3.44 and 2.63-3.21 ms/s |
| V5.19 no allocation per row or read in the parser: the header maps each position to its used column, so a row's fields are placed as they are split (no `Vec` of 28 fields); integers are read digit by digit; the stream decodes into a kept buffer and splits lines a run of bytes at a time; the reader keeps its row buffer; the per-second medians and the p99 use a selection (`select_nth_unstable_by`) instead of a sort | 0.88-1.06 ms/s | 1.10-1.30 ms/s | 1.42-1.65 ms/s (p95 1.58-2.00) | in-process parse and reduce at 500 fps: 0.39-0.42 before, 0.21-0.23 ms/s after (one row per read); the campaign of `presentmon_csv.rs` compares rows, counters and encoding with the parser before V5.19 (`tests/support/csv_reference.rs`) on 10^5 inputs per commit and 10^6 in `slow_` (a digit rule changed on purpose fails it); `median_and_percentile_equal_their_sorted_definitions`; golden records unchanged |

### 5.4 Result

At 500 fps the frame capture costs the collector 1.42-1.65 ms/s (p95 at most 2.0 ms/s), from 11.49 ms/s: with
the idle cost of 12.4-12.6 ms/s (section 4.6) the collector stays within DEC-81 (mean at most 15 ms/s) while a
capture runs. At the 76 fps of the SG4 C4 evidence the estimate is about 1 ms/s (from about 8 ms/s). What
remains: about 0.6 ms/s of fixed cost (the supervisor's 10 Hz poll, of which the child's `QueryProcessCycleTime`
is 0.24 ms/s, and the per-second handover), about 20 reads per second, and 0.4 µs of parsing per row. The
installed service is measured again at the next staged upgrade (SG4 C4 evidence).

## 6. GPU process memory counters (AI.1, R24-F01, 2026-10-10)

AI.1 added `\GPU Process Memory(*)\Local Usage` and `\Non Local Usage` to the PDH GPU provider's query, read every
second (sensors.md §5.2).

- Method: `providers::gpu::tests::slow_process_memory_counters_cpu_per_sample` (`perfy-collect`, slow tier,
  `--cargo-profile release`, non-elevated): two GPU providers, with and without the pair, sampled alternately 0.5 s
  apart, 60 samples each after a first one; process cycle time around each `sample()` over the TSC frequency
  calibrated against QPC, as section 1's breakdown. About 40 `GPU Process Memory` instances and 389 `GPU Engine`
  instances on this machine (R24 probe), on a desktop where other builds ran at times; three runs at commit
  `dc6f783` plus the test.
- Result:

| Run | With the pair (median / mean) | Without (median / mean) | Difference (median / mean) |
|---|---|---|---|
| 1 | 0.934 / 0.935 ms | 0.542 / 0.587 ms | 0.392 / 0.348 ms |
| 2 | 1.074 / 1.052 ms | 0.768 / 0.716 ms | 0.306 / 0.336 ms |
| 3 | 1.067 / 0.986 ms | 0.598 / 0.641 ms | 0.470 / 0.345 ms |

- At one sample per second the pair costs about 0.35 ms/s (mean of the three runs' means 0.34 ms/s, medians
  0.31-0.47 ms/s), roughly 0.6 times the GPU provider's cost without it. Against DEC-81 (mean at most 15 ms/s):
  the idle collector of section 4.6 (12.4-12.6 ms/s) becomes about 12.8-13.0 ms/s, and with a 500 fps frame
  capture (section 5.4, 1.42-1.65 ms/s) about 14.2-14.6 ms/s: within the budget, with less than 1 ms/s left in
  the capture case. The V5 run of the console host (section 1) measures it whole at the next overhead check.

## 7. Installed service above the budget: the window's Diagnostics refresh (N3, 2026-10-14)

The 0.1.302 service used 23.6 ms/s on a quiet machine with about 540 processes ([runs/M10-soak.md](runs/M10-soak.md)
section 8), against 12.4-12.6 ms/s for the console host of section 4.6. The difference came from the store, not
from sampling: the window asks for `Diagnostics` every 5 s, and that reply read whole-store totals (BC-980).

- Method: release console host of main (784747d plus f9d121e, the build fix), `--console --pipe perfy-dev-<pid>-<hex>` on a
  fresh data directory, CPU from `TotalProcessorTime` over 600 s after 60 s; the installed collector over the same
  windows from `Win32_PerfRawData_PerfProc_Process` (readable without elevation), and per thread from
  `Win32_PerfRawData_PerfProc_Thread` over 120 s. Provider breakdown as section 2 (median of 10 samples, release).
  Machine shared with two other build tracks (470-490 processes), so absolute figures run 1-3 ms/s above a quiet
  desktop; each comparison below is between runs of the same period.
- Console host against the installed service, same 10-minute windows:

| Console host configuration | Console host | Installed service |
|---|---|---|
| no client | 16.63 ms/s (487 processes) | 28.52 ms/s |
| one subscriber (`client subscribe`, all series) | 13.85 ms/s (473) | 25.43 ms/s |
| subscriber and a console agent (`perfy-agent --worker --pipe`) | 15.38 ms/s (476) | 26.65 ms/s |

- Per thread: the installed service's busiest thread (the 1 s lane) used 11.6 ms/s, as the console host's (13.3);
  the rest of its 25.9 ms/s were five threads of 2.1-3.1 ms/s that the console host does not have (query pool
  workers). The subscriber and the agent cost the console host about 1.5 ms/s together.
- Cause: the window's session refresh (`crates/perfy/src/ui/source/session.rs`, every 5 s) sends Catalog, Status,
  Diagnostics, Inventory and the process top-N. `Diagnostics` read `StoreView::efficiency` for its two stored-sample
  totals: seven aggregate scans over `raw_chunk`, `raw_ticks`, `stage`, `proc_block`, `proc_instance`, `proc_image`
  and `rollup`. On a synthetic store (400 series, 8 KB per 4 h chunk, ten tick blocks and one 5 MB process block per
  4 h) one call took 12.9 ms at 1 day (50 MB), 49 ms at 4 days (201 MB) and 126 ms at 10 days (501 MB): about
  13 ms per day of data, up to about 0.4 s at the 30 days of raw retention: at one call per 5 s, about 2.6 ms/s
  per day of data while the window is open (10 ms/s at 4 days, about 75 ms/s at 30 days).
- Fix N3-CPU-DIAG: the totals are read at most every `STORED_TOTALS_MAX_AGE` (10 minutes) and reused in between
  (`crates/perfy-collector/src/ipc/handlers.rs` `StoredTotals`); the Sensors page shows them up to 10 minutes old.
- Result, console host on a copy of the 4-day store (dated in the future, so the daily job leaves it alone), with
  Status, Diagnostics and Catalog asked every 5 s, 300 s after 30 s, runs alternated:

| Build | Run 1 | Run 2 | Mean |
|---|---|---|---|
| before (784747d plus f9d121e) | 31.18 ms/s | 26.37 ms/s | 28.8 ms/s |
| after (N3-CPU-DIAG) | 17.79 ms/s | 17.93 ms/s | 17.9 ms/s |
| after, no client | 16.54 ms/s | | |

- What is left: with the fix the requests cost about 1.4 ms/s (17.9 against 16.5), and the console host itself
  13.9-16.6 ms/s at 470-490 processes on a shared machine. The process provider grew with the process count:
  7.35 ms per sample at 444 processes (6.29 ms at about 400 in section 2, about 16 µs per process with its
  threads, of which the per-process GPU engine query 0.82 ms); at 540 processes it is about 8.9 ms/s, and the sum
  of the 1 s providers about 11 ms/s. The 15 ms/s budget of DEC-81 therefore holds on a quiet desktop of about
  400-450 processes but not with 500 or more; options for that are in section 3 (O1: sample processes every 2 s, or
  every 5-10 s while idle; share the class-5 snapshot), a decision for the user.

## 8. Advice evaluation per part (ADVICE-BG, 2026-10-14)

0.1.313 answered Advice with "the query timed out" (5.2 s, twice, at 20 % CPU) on about 13 days of
data with games and AI sessions. No copy of a capture store was found under the repository's or the worktrees'
`target` folders, and the installed service's data is not used, so the parts were measured on a synthetic store.

### 8.1 Method

- Store: `advice_measure_tests::slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline`
  (`cargo nextest run -p perfy-collector --profile slow`), written directly: 14 days ending at the build time,
  process rows each second (24 services, a browser, and `game.exe` 19:00-23:00 or `ollama.exe` 14:00-16:00 UTC),
  six GPU memory holder series each second, memory and label series every 5 s (LIMITED GAME or AI, IDLE otherwise;
  commit at 95 % of its limit with COMMIT ON during the games), one 4 h GAME and one 2 h AI session a day, and the
  daily job. 13 MB on disk; `PERFY_ADVICE_MEASURE_DIR` keeps it.
- Release console host of commit ADVICE-BG part 3 on a copy of that store: `perfy-collector --console --data-dir
  <copy>\data --pipe perfy-dev-<pid>-<random> --source none`; the parts from `perfy-collector client --pipe <name>
  diagnostics` (the `AdviceStatus` reply) and the service log line. 32 logical processors, other tracks building.
- The synthetic store has 16 series; a real store has hundreds, so the series reads (memory D4, network, SoC
  voltage, disks) are underestimated; the label, session and process-row reads are of a heavy user.

### 8.2 Result

| Part | Release console host (s) | Debug test (s) |
|---|---:|---:|
| catalogue, inventory and changes | 0.00 | 0.00 |
| telemetry: label rollups | 0.13 | 0.76 |
| telemetry: sessions and episodes | 0.00 | 0.01 |
| telemetry: headroom | 0.00 | 0.00 |
| cross scan (stress tools and thermal limit, H1-04) | **5.19** | **16.48** |
| telemetry: AI VRAM | 0.00 | 0.00 |
| game VRAM (H1-02) | 0.11 | 1.09 |
| telemetry: memory need (H1-01) | 0.60 | 2.23 |
| AI placement | **2.23** | **10.65** |
| VRAM history | 0.01 | 0.01 |
| X3D placement | 0.00 | 0.00 |
| game list | 0.00 | 0.00 |
| network | 0.00 | 0.00 |
| memory (D4) | 0.39 | 1.75 |
| SoC voltage and disks | 0.00 | 0.00 |
| day-0 rules, workload rules, rest | 0.01 | 0.01 |
| **Total** | **8.68** | **33.00** |

- The cross scan (process rows of up to 48 hours with memory or thermal pressure) and the AI placement (GPU
  memory and process rows of every AI session) take 86 % of the time; both read process blocks.
- On the same host, `perfy report --at <now>` (still evaluated on the query pool) fails after 5.2 s with "the
  query timed out", as on the installed service; `perfy report` without a time takes 157-674 ms in all (debug
  `perfy.exe`, two connections and the rendering), and the `Advice` request answers from the background result in
  under 100 ms (test `os_advice_answers_from_the_background_result_within_100_ms`).
- The worker's 60 s deadline leaves a margin of about 7 times on this store in a release build; the slow-tier test
  asserts it in a debug build (33 s).
- Next: bound the cross scan and the AI placement's process-row reads (the two bold parts), then read the parts
  from the installed service's log line once ADVICE-BG ships. Done for the cross scan in §8.3.

### 8.3 Cross scan bounded (ADVICE-PARTS, 2026-10-14)

- Store: the store of §8.1 wrote the labels in the 5 s memory group; the classifier writes them each second in
  their own group (`LABEL_GROUP`, 1 s), which the cross scan reads (`timeline::stored` filters on it), so the
  scan's label reads cost nothing there. The measure store now writes 15 label series each second in that group
  (the state fields, and a role and a score for commit, memory, memory bandwidth, GPU and VRAM).
- Profile (timed test, opt-level 3 with debug assertions, counters around each read, then removed): of the cross
  scan's 5.83 s, 4.59 s went to the stress-tool seconds of the process rows (0.63 s decoding the process blocks,
  1.46 s copying each row into a `ProcSecond`, the rest testing each row's image with `is_stress_tool`, BC-1110) and
  1.18 s to the labels (0.58 s reading 15 series for each of 48 hours, each read decoding the whole block again,
  and 0.60 s copying the metric and entity per point, BC-1111).
- Changes: the stress-tool test runs once per stored instance (`advice_cmd::stress_hours`); the labels are read once
  per 4 h block for the scanned hours it holds, and their points name their series by index (`timeline::stored_in`).
- Result, release console host on copies of the same store (`--source none`, the worker's first evaluation, read
  with `client diagnostics`), base f7e92ba4 against this change, two runs each:

| Part | Before (s) | After (s) |
|---|---:|---:|
| cross scan | 5.67, 5.63 | 1.37, 1.50 |
| telemetry: memory need (H1-01) | 0.55, 0.58 | 0.12, 0.12 |
| memory (D4) | 0.36, 0.40 | 0.10, 0.10 |
| AI placement | 0.11, 0.11 | 0.10, 0.10 |
| label rollups, game VRAM, the rest | 0.38, 0.39 | 0.46, 0.50 |
| **Total** | **7.07, 7.11** | **2.05, 2.22** |

- The memory need and D4 share the stress-tool hours with the scan (`StressHours`), so they gain as well.
- AI placement: 0.10-0.11 s before and after, also on the §8.1 store in the timed test (0.10 s); the 2.23 s of
  §8.2 was not reproduced. §8.2 was measured while other tracks built, and the worker's thread runs below normal
  priority, so its parts include waiting for a processor; its reads are already bounded (20 h of one-hour slices).
- What is left of the cross scan is mostly decoding 4 h process blocks (two per evening of games) and the label
  blocks; the worker's 60 s deadline leaves a margin of about 27 times on this store.


### 8.4 Cool-start read of X.cooling (N3C-F11, 2026-10-15)

- Store: the store of §8.3 with eight 20-minute all-core runs a day (from 00:05, 02:05, ..., 12:05 and 17:05 UTC,
  outside the AI and game hours): a CPU_ALL episode per run, the package clock, Tctl and the cHTC limit each second
  (5.4 GHz for the first 15 s, then 4.8 GHz; Tctl from 60 °C up to 95 °C), and the stored reference clock
  (`label.clock.reference`, N3C-F01) from each run's 11th second. 112 runs over the 14 days, of which the read takes
  the latest 100; 14.7 MB on disk.
- Before (722fd095): per UTC day with runs, the clock, Tctl and cHTC series over the span from the day's first to
  its last run start plus 10 s, every second of the span kept in a map. After (N3C-F01, with the memory part of
  N3C-F11): the stored reference, Tctl and cHTC over the same days, keeping only the seconds from 16 s before to
  70 s after each run start (at most 100 × 86 seconds per series); the clock series only for runs whose labels
  were written before the reference series existed.
- Result, release console host on copies of the same store (`--source none`, the worker's first evaluation, read
  with `client diagnostics`), two runs each, alternating; 32 logical processors, other sessions may have been
  building:

| Part | Before, 722fd095 (s) | After (s) |
|---|---:|---:|
| cool-start clock | 0.15, 0.14 | 0.05, 0.05 |
| cross scan | 1.11, 1.14 | 1.09, 1.11 |
| label rollups, game VRAM, memory, AI placement, the rest | 0.49, 0.47 | 0.44, 0.48 |
| **Total** | **1.75, 1.75** | **1.58, 1.64** |

- Debug timed test (`slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline`, after): the
  cool-start clock 0.46 s and 0.45 s of 13.4 s and 13.0 s. The test also asserts that the read took 100 runs, all
  cool starts, and learned 5.4 GHz.
- The review estimated up to 0.9 s of decoding and 15 million map updates on 30 days in the worst case. The reads
  stay one per series and UTC day with runs (at most 30 days, 3 series, 4 with the clock of older labels); the
  maps now hold only the seconds around the run starts. The worker's 60 s deadline leaves a margin of about 37
  times on this store.
