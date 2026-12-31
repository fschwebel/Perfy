# Overhead (V5)

Measured CPU and memory cost of Perfy's processes against the V5 budget of [testing.md](testing.md#13-overhead-v5):
mean at most 15 ms of CPU per second of wall time (1.5 % of one core, DEC-81), p95 at most 20 ms/s, private bytes
below 100 MB per process. The section numbers below are cited by code comments and by other documents.

Status: figures are from 2026-10-04 to 2026-10-15 (collector, console host and installed service; agent, broker,
helpers and PresentMon only through the soak records), except the console host's CPU before and after items 254 to 265
(section 4.6, 2026-11-17), the store requests of section 4.5, benched again on 2026-12-20 to 2026-12-22 (items 505,
507, 506 and 539), the Advice evaluation's of §8.5 to §8.8 (2026-11-15 to 2026-12-21) and one reading of the installed
service's private bytes (section 4.7, 2026-12-21). `slow_v5_overhead_of_the_console_host` has no recorded run after
2026-10-06; limits, tests and methods checked against the code 2026-12-31 (0.3.485)

| Subject | Current figure | Section |
|---|---|---|
| Console host, all native providers, idle desktop, 2026-10-06 | 12.4-12.6 ms/s mean, p95 17-19 ms/s, private bytes at most 13.2 MB over 10 min | 2, 4.6 |
| Console host without a client, after items 254 to 265, other builds running, 2026-11-17 | 10.10 ms/s mean over 302 s (13.03 ms/s for the build before, side by side) | 4.6 |
| Private bytes over a 4 h block | under 35 MB outside the daily job; daily job peak 51 MB (partial day) | 4.3, 4.4 |
| Pipe store requests | bringing the shared copy of the open block up to date: a median of 0.05-1.0 ms for one request at a time, 1.0-1.8 ms each for four at once after a stage commit, measured up to 19:55 UTC; the first request after a start is a rebuild, 0.2-0.3 s and 0.9-2.5 s at 14,340 stage rows (before item 505, 11-57 ms per request at 19:55 UTC; before V5.11, 233 ms and 9 MB each) | 4.5 |
| Label rollups of a per-minute Timeline at 23:30 UTC | today 2.2-2.8 ms, 31 days 9.1-12.5 ms per request with today's sealed part kept (before item 507, 117-138 and 124-148 ms) | 4.5 |
| `perfy export` of a compacted day of 488 series from a console host | 6.5-7.9 s and 3.7-4.7 s of the host's CPU with at most 16 MiB of decoded blocks kept for its connection (7.5-9.7 s and 4.8-6.5 s before item 506's collector part), release; the host's peak private bytes 76.9-78.7 MiB (60.3-60.6 MiB before) on a store written up to 03:15 UTC; on one written up to 18:34 UTC, 75.1-79.0 MiB since item 539 (99.9-102.9 MiB before): under V5's 100 MB | 4.5 |
| Frame capture at 60-500 fps | 0.9-1.7 ms/s (7.1-11.5 ms/s before) | 5 |
| GPU process memory counters | +0.35 ms/s | 6 |
| Installed service with the window open | 13.6 ms/s on 0.1.313 (23.6 ms/s on 0.1.302, before the fix) | 7 |
| Advice evaluation on a 14-day store | 2.1-2.2 s (8.7 s before ADVICE-BG and ADVICE-PARTS); the worker's later evaluations 1.34-1.36 s with its memo of sealed process blocks against 2.14-2.66 s without it, release, on a loaded PC; with item 504's reads 0.61-0.74 s against 0.71-1.19 s, release, by turns on one store | 8, 8.6, 8.7 |
| X.cooling cool-start read of 100 runs | 0.05 s (0.14-0.15 s before) | 8.4 |
| D3 and the stability watch over 50 000 change events of 16 devices | 0.10-0.17 s each, release (17.6-21.5 s and 2.9-3.7 s before item 100) | 8.8 |

## 1. Method

- Test `slow_v5_overhead_of_the_console_host` (`crates/perfy-collector/tests/overhead.rs`, slow tier): starts
  `perfy-collector --console` on a temporary data directory with the native source (CPU, memory, CPU power,
  processes, GPU, GPU temperature, disk, NVMe and ATA health, network, Wi-Fi, self-cost; the inventory thread; disk
  fill, power mode, battery and thermal zones came after the runs of sections 2 and 4.6), not elevated, waits
  `PERFY_V5_WARMUP_S` (60 s), then reads the child every second for `PERFY_V5_WINDOW_S` (600 s). It fails above a mean
  of 15 ms/s, a p95 of 20 ms/s or private bytes of 100 MB.
  `PERFY_V5_EXE` measures another build; `PERFY_V5_LOSSLESS=1` adds `--lossless` and reports the data directory's
  growth. The recorded numbers come from release builds.
- CPU: the increase of the child's `QueryProcessCycleTime` per second, divided by the TSC frequency calibrated
  against QPC over the window; cross-check: `GetProcessTimes` (kernel + user) over the whole window. Memory:
  `K32GetProcessMemoryInfo` every second (maximum of private bytes and working set).
- Breakdown: `runtime::tests::slow_native_providers_cpu_per_sample` (release, `--cargo-profile release`): process
  cycle time around one `sample()` of each provider, median of 5 samples 1 s apart.
- Machine: the development PC (16 cores, 32 logical processors), Windows 11 build 26200, about 400 processes and 9,000 threads, unless a section says
  otherwise. Other builds ran at times, so figures vary by 1-3 ms/s between periods; compare runs of the same period.

## 2. Results

| Condition | Window | Mean (cycles) | Mean (`GetProcessTimes`) | p50 | p95 | Max | Private bytes max | Working set max | Verdict |
|---|---|---|---|---|---|---|---|---|---|
| S1 idle desktop, 2026-10-04 | 600 s after 60 s | 10.84 ms/s | 10.39 ms/s | 10.96 ms/s | 12.09 ms/s | 14.91 ms/s | 17.6 MB | 27.3 MB | pass (DEC-81; failed the earlier 10 ms/s) |
| S2 compile: release builds of the workspace with `-j16` in a loop (31 builds of 22 s), 2026-10-04 | 600 s after 60 s | 12.38 ms/s | 12.16 ms/s | 12.38 ms/s | 14.23 ms/s | 16.79 ms/s | 18.0 MB | 27.8 MB | pass (DEC-81) |
| S1 idle desktop with `--lossless` (M2c capture; a Perfy service running too), 2026-10-04 | 600 s after 60 s | 9.93 ms/s | 9.58 ms/s | 9.73 ms/s | 12.45 ms/s | 19.29 ms/s | 18.7 MB | 29.0 MB | pass; data directory +15.3 MB/h, of which traces about 13.1 MB/h ([runs/M2c-capture.md](runs/M2c-capture.md)) |

With the online classifier (M6b: label series, episodes, sessions), 180 s after 30 s on 2026-10-04: mean 9.23 ms/s,
p95 11.48 ms/s, private bytes max 12.1 MB; the classifier does not show against the spread of the runs above.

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

The remaining 1.5 ms/s of the 10.84 ms/s are the runtime (lanes, assembler, supervisor), the writer thread (stage
commits every 5 s, SQLite) and the inventory thread. The disk fill provider (SSD-FILL, every 60 s, added after this
table) took 0.33 ms of wall time per sample for 2 disks in a debug build, below 0.01 ms/s. The GPU process memory
counters (section 6) came later too.

## 3. Findings and open points

- O1: the process provider costs 6.3 ms/s (58 % of the idle mean): the kernel's enumeration of every process and
  thread (about 0.6 µs per thread, [../design/sensors.md](../design/sensors.md) §4.2). Process sampling stays at 1 s,
  not 2 s or adaptive (DEC-81). The class-5 snapshot is shared with the self-cost and ready-queue readers, and with
  the frame-capture target check since V5.17 (section 5.3).
- O2: `GetProcessTimes` agrees with the cycle-based mean over 600 s (10.39 versus 10.84 ms/s) but not over 30 s
  (6.25 versus 10.84 ms/s): it advances by timer ticks, so only long windows are comparable.
- O3: under compile load (S2) the cost rises by 1.5 ms/s, consistent with more processes and threads to enumerate
  and with slower calls on loaded cores.
- O4: the other Perfy processes: the 15-minute quiet measurement of 0.1.302 gives agents 1.2 ms/s and brokers
  1.6 ms/s ([runs/M10-soak.md](runs/M10-soak.md)). The stored self-cost series (`self.cpu.time`, source `collector`)
  and the "Perfy's own cost" card of the window's About page repeat the measurement for the collector on any run; the
  other processes have no stored self-cost series.

## 4. Memory (V5 private bytes, 2026-10-05)

The 0.1.113 collector held 193-210 MB of private bytes (soak monitor, M10.6), against the V5 limit of
100 MB. The 10-minute measurements of section 2 (12-19 MB) did not show it: the memory grows with the open 4 h
block and with the daily job, not in the first minutes. Fixes V5.1-V5.7 and V5.10-V5.12 (sections 4.3 and 4.5)
closed it.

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
| Open block process ticks: `ProcRow` 104 B, up to 24 rows per tick | 6 MB/h measured at an idle desktop (16 process rows per second), up to 36 MB per block | scratch build |
| Queries: each `StoreView` rebuilds the open block from the stage rows, with the same 24 B per sample, on up to 4 query threads | one `history` query in its own process: peak private bytes 56 MB at 1 h 33 min, 94 MB at 2 h, 105 MB at 3 h; four clients querying in a loop for 60 s took a console host from 84 MB to 324 MB (112 MB two minutes later) | code reading (`reader::open_block_from_stage`), section 4.5 |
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
| V5.1 packed open-block columns (`open_column.rs`: delta varints, a mark every 1,024 samples), sealed ticks released, the seal encodes one column at a time | 24 B per sample; unit test (300 series x 1 h, a third nearly constant, a third +-100 LSB, a third random in 0-1,000): 26 MB | the same test: at most 3 B per sample (`the_block_holds_about_two_bytes_per_sample_and_releases_sealed_ticks`); console host after 15 min: 27.8 MB before, 22.5 MB after; the difference grows by about 20 MB per hour of the block |
| V5.2 packed process ticks (`open_procs.rs`): staged ticks in segments of 64 ticks with the stage blob's process codec; the unstaged ticks (one stage interval) stay as `ProcTick` | 104 B per row; about 25 MB per 4 h block at an idle desktop, 36 MB at 24 rows/s | unit test (24 rows per tick for an hour): at most 16 B per row (`staged_ticks_cost_a_fraction_of_their_rows`), about 5 MB per block at 24 rows/s |
| V5.3 day compaction one series at a time (`compact.rs`): each series' day column is decoded, encoded and dropped before the next | every series of the group-day decoded at once: 2 MB per 1 Hz series, about 470 MB for the 233 series of the 1 s group | one day column (2 MB) and the encoded day chunks; measured peak: section 4.4 |
| V5.4 packed live ring (`ipc/ring.rs`): frames kept as series-id deltas, a header byte and the 8-byte value; unpacked outside the lock when a subscriber reads | 32 B per sample as `GroupFrame` (about 8 MB for 15 min of 277 series) | unit test (15 min of a 233-series frame): at most 11 B per sample (`a_full_window_holds_about_ten_bytes_per_sample`); console host after 15 min: 21.7 MB with V5.3, 16.5 MB with V5.4 |
| V5.5 the seal walks the packed process ticks (`procs::encode_proc_block_from`, `ProcCatalogue::write_spans`): the proc-block encoder holds at most `ENCODE_BATCH_ROWS` (32,768) rows' worth of instances at a time, one walk over the ticks per batch | the sealed block's ticks unpacked (up to 36 MB at 24 rows/s) plus the encoder's per-instance columns of every row (about as much again) | about 3.7 MB of encoder columns and one packed segment at a time; a batched encoding decodes to the ticks of a single walk (`batched_encoding_decodes_to_the_same_ticks`; in blob version 3 each walk is one segment, so the bytes depend on the batch size); measured peak: section 4.4 |
| V5.6 the daily process aggregates (`proc_jobs::aggregate_day`) and `read_procs` read the sealed process blocks one at a time (`proc_query::for_each_sealed`) | every process tick of the day unpacked at once: up to about 200 MB, once a day | one decoded 4 h block (up to 36 MB at 24 rows/s, about 25 MB at 16 rows/s) and the aggregates; `read_procs` itself still returns every tick of its range (its callers ask for minutes, the explain trace) |
| V5.7 explicit SQLite memory settings (`db.rs`): writer page cache 2,000 KiB (SQLite's default, now set and read back), 512 KiB per read-only connection, `mmap_size` 0 | 2,000 KiB per connection, defaults left implicit | one `history` query of a 4 h range in its own process, 4 runs each: peak private bytes 10.9-11.1 MB with 2,000 KiB, 9.6-10.1 MB with 512 KiB; time 95-120 ms with either (`db::tests::reopening_keeps_the_data_and_accepts_the_schema`) |
| V5.10-V5.12 one shared copy of the open block for the pipe's store requests (`shared_open.rs`, 4.7 P1): a packed column freezes each full interval of 1,024 samples into an `Arc<[u8]>` and packed process segments are `Arc`s, so a clone shares them; the collector keeps one `SharedOpenBlock`, and each request brings it up to date inside its own read transaction with the stage rows committed since the previous request | each request rebuilt the open block from every stage row: 233 ms and 9.0 MB held per request | 2.2-3.4 ms per request, one 8.9 MB version in all; measured in section 4.5 |

### 4.4 Results over a block, a seal and a daily job

Console hosts of the build before the fixes (a883f65) and of V5.1 to V5.6, one per build, started on 2026-10-05
between 20:48 and 22:19 UTC and run side by side on the same desktop; the 4 h block that began at 20:00 was sealed at
00:00 and the daily job ran at 00:05. Private bytes from the 30 s samples; peaks from `PeakPagefileUsage` read at
23:58, 00:02 and 00:10. Some hosts also served query tests (section 4.5), which raise their later values.

Private bytes at the same age of the host (no query load before these times, except a883f65 at 1 h 39 min):

| Build | 15 min | 1 h | 1 h 15 min | 1 h 39 min |
|---|---|---|---|---|
| a883f65 (before) | 27.8 MB | 58.1 MB | 84.3 MB | 116.8 MB (after a query burst at 1 h 19 min) |
| V5.1 | 22.5 MB | 34.2 MB | 37.1 MB | 40.8 MB |
| V5.2 | 21.3 MB | 27.0 MB | 29.3 MB | 29.5 MB |
| V5.5 | 16.1 MB | 19.9 MB | 22.0 MB | not comparable (query test) |
| V5.6 | 16.0 MB | 21.6 MB | 23.8 MB | 24.4 MB |

The a883f65 host reached 190 MB at 23:58 (open block 3 h 10 min; its columns double their capacity at 2 h 16 min
of a 1 Hz block), the size the installed service showed.

Seal and daily job (MB):

| Build | Private at 23:58 | Peak at 00:02 (seal) | Peak at 00:10 (daily job) | Private at 00:10 |
|---|---|---|---|---|
| a883f65 | 190.5 | hidden by a 331 MB query peak | hidden | 236.0 |
| V5.2 | 35.3 | 87.2 | 87.2 | 33.2 |
| V5.5 (one query client at 23:49) | 31.9 | 33.9 | 53.8 | 22.7 |
| V5.6 | 24.4 | 33.4 | 50.9 | 20.3 |

- The seal of V5.1-V5.4 unpacked the block's process ticks and built the encoder's columns of every row: +40 to
  +52 MB for a 2-3 h block. With V5.5 the seal adds about 2-9 MB.
- The daily job of V5.5 and V5.6 adds about 18-20 MB here: the day held 1 h 40 min of process rows of the 1 s group
  (one decoded block in `aggregate_day`) and the rollups and compaction of the partial day. For a full day at
  24 rows/s the decoded 4 h process block reaches 36 MB (section 4.7, P2).
- Day compaction (V5.3) could not be measured on a full day here; its bound is one day column (2 MB) and the
  encoded day chunks.

### 4.5 Queries

The pipe's store requests (`QuerySeries`, `Advice`, `Compare`) used to open a `StoreView`, which rebuilds the
writer's open block from every committed stage row the first time it reads samples or process rows. One `history`
query (240 min, 30 columns) run in its own process (`perfy-collector query --data-dir`) against the database of the
running a883f65 host, 3 runs each; the time is the rebuild (the same with a 1-minute range) and grows with the age of
the open block:

| Open block age | a883f65: peak private, time | V5.7: peak private, time |
|---|---|---|
| 1 h 33 min | 56.4-56.8 MB, 100-173 ms | 9.6-10.1 MB, 95-117 ms |
| 2 h 3 min | 93.2-94.1 MB, 136-154 ms | 11.0-11.2 MB, 147-260 ms |
| 2 h 52 min | 104.9-106.2 MB, 171-213 ms | 14.4-15.1 MB, 161-186 ms |

Four clients querying in loops for 60 s took the a883f65 host from 84.3 MB to 323.6 MB (mean query time 210 ms,
p95 253 ms). The UI sends its requests one at a time on one connection (`Catalog`, `Status`, `Diagnostics`,
`Inventory` and `Processes` every 5 s, which do not rebuild the open block; the store requests of the page shown), so
one client is the usual load.

With V5.10-V5.12 the pipe's store requests (`QuerySeries`, `Advice`, `Compare`, and the timeline, Explain and session
requests) take the open block from the collector's shared copy
([`shared_open.rs`](../../crates/perfy-store/src/shared_open.rs)); `perfy-collector query` in its own process still
rebuilds it. Measured in `perfy-store`'s `slow_bench_shared_open_block` (release build, 2026-10-06;
277 series at 1 Hz, 16 process rows per tick, the open block 3 h 30 min old and 8.9 MB packed; heap bytes from the
store's own accounting, `OpenBlock::heap_bytes` and `shared_bytes`):

| Request | Rebuild per request (before) | Shared copy (V5.11) | Shared copy, item 505 (2026-12-20, three runs) |
|---|---|---|---|
| one request, no stage commit since the previous one | 233 ms median, 239 ms p95; 9.0 MB held for the request | 2.2 ms median, 3.2 ms p95 (reading the marks, the catalogue and the stage index); nothing copied | 0.05-0.09 ms median, p95 up to 0.11 ms (the marks, the catalogue and the largest stage row id) |
| one request after a stage commit (5 s of samples) | the same | 3.4 ms median, 4.3 ms p95; a version owns 0.72 MB, shares the rest | 0.55-0.62 ms median, p95 up to 0.80 ms; the same 0.72 MB |
| four requests at once after a stage commit | 330-351 ms each; 4 x 9.0 MB | 4.4-5.7 ms each; one 8.9 MB copy, plus 0.72 MB per version still held by a running request | 1.0-1.8 ms each |
| first request after the collector starts | 233 ms | 367 ms (a rebuild, then kept) | 200-255 ms (a rebuild) |

The copy is held from the first request on (about 9-15 MB at the end of a block, the size of the writer's own open
block) and replaced at each later request that sees new stage rows. In-process pipe test:
`ipc::tests::os_pipe_queries_share_one_open_block`. Not measured: the private bytes of the installed service under a
multi-client load (the 72 h soak, M10, measures the service).

Item 505 (2026-12-20): the stage rows that hold a tick of a group sealed daily stay until 00:00 UTC (P-F09 of the
0.2.4 audit), 720 an hour, and up to item 505 each request read the whole stage index (`id`, `t0`, `t1`,
`length(data)`) into a map and compared it with the version's rows. A request now reads the writer epoch, the marks,
the series catalogue and the largest stage row id, and decides "same" or "extend" from them and from one entry per
sample group (the argument is in the module documentation of `shared_open.rs`). Measured in `perfy-store`'s
`slow_bench_shared_open_block_late_in_the_day` (release build, 2026-12-20; 280 series at 1 Hz, 20 at 2 s and 10 at
5 s, a stage commit every 5 s; "same": no stage commit since the previous request, "extend": one stage commit of 5 s
since; each request on a connection of its own). Each run gives the median of 30 requests; the table gives the range
of those medians over three runs of the build before item 505 (the base commit with this bench) and three of the
build after, run alternately. The medians of one build's three runs differ by up to 2.1 times.

| Stage rows (UTC time) | Rows of 4.4 kB (16 process rows per tick): same / extend, before | After | Rows of 3.9 kB (8 process rows per tick): same / extend, before | After |
|---|---|---|---|---|
| 720 (01:00) | 0.36-0.39 / 0.69-1.00 ms | 0.06-0.09 / 0.56-0.70 ms | 1.9-2.4 / 2.1-2.6 ms | 0.06-0.12 / 0.41-0.69 ms |
| 7,200 (10:00) | 4.4-6.3 / 5.5-7.9 ms | 0.07-0.12 / 0.57-0.78 ms | 19.8-25.9 / 26.0-27.4 ms | 0.12-0.16 / 0.55-0.73 ms |
| 14,340 (19:55) | 11.3-12.6 / 12.3-17.1 ms | 0.07-0.16 / 0.76-0.99 ms | 39.9-52.4 / 41.8-56.7 ms | 0.12-0.16 / 0.62-0.85 ms |

- Before, most of a request was the index read, which walks every leaf page of the stage table: one page per row
  when the row fits a 4 KiB page (3.9 kB), about one per 8 rows when the row has an overflow page (4.4 kB; its leaf
  cell then holds about 0.5 kB). At 19:55 UTC, in one run with a temporary breakdown of the same bench: the read alone
  7.8 ms (4.4 kB rows) and 48.9 ms (3.9 kB rows), the map 0.9 and 2.2 ms more, the comparison with the version's rows
  3.6-4.1 ms; the series catalogue (310 series) 0.10 ms and the marks and epoch (3 groups) 0.08 ms.
- After, "same" is these fixed reads. "Extend" adds the clone of the version's block (its ticks and the open interval
  of its columns, which grow with the block, not with the stage rows) and the replay of the new row; its p95 reached
  1.27 ms.
- The installed service used 6.0-7.2 ms of CPU per `perfy export` of one series at 13:09 UTC on 2026-12-20 (about
  9,400 stage rows), in the range of the 4.4 kB rows (inferred: the service's row sizes were not read).
- A version keeps one entry per sample group instead of one per stage row (about 2 MB at 14,400 rows, estimated from
  the entry layout: a B-tree entry of 56 B and a vector of the row's groups).
- The first request after a start is still a rebuild: 0.9-2.5 s at 14,340 rows in these runs.

Item 507 (2026-12-20, F7 of the [performance hunt](../design/review-notes/performance-hunt-2026-12-20.md)): the label
rollups that a per-minute Timeline reads (Timeline, Bottlenecks, Measurements' lanes and the Sessions detail over more
than 6 h; the Advice's telemetry reads 30 days of them too). Up to item 507 each request computed today's rollup from
raw data: every `label.*` series of the day was read (26 on a PC with one GPU, one disk and one network interface, of
which a rollup counts 14), each sealed block's ticks were decoded once per series, and the samples were joined in a
map keyed by the second, then counted in a map per bucket. Since item 507 a rollup reads only the 14 series it
counts, decodes each block's ticks once, and counts in dense columns and one accumulator per bucket (storage.md §11);
the readers' shared state keeps the buckets of today's sealed rows, keyed by the rows' bytes, and a request computes
only the open block's part. Measured in `perfy-store`'s `slow_bench_label_rollups_of_a_timeline_per_minute`
(release build, `--profile slow --cargo-profile release`; the classifier's 26 label series every second with
real-looking workloads (`testutil::LabelGen`): 30 days before today with the PC off from 01:00 to 07:00 UTC and their
label rollups stored, then today from 00:00 to 23:30 UTC with a 20-minute sleep, in five sealed 4 h blocks and 3 h
30 min in the open block; 25 MB on disk). Each run gives the median of 20 requests, each on a view of its own whose
open block is replayed before the timed part; the table gives the range of the medians over three runs of the build
before item 507 and three of the build after, run alternately. "Views without the shared state" (`StoreView::open`)
keep nothing between requests: they measure the series read and the dense columns alone.

| Request (minute buckets) | Before | After, views without the shared state | After, views on the shared state |
|---|---|---|---|
| Today, 00:00 to 23:30 UTC | 116.9-137.6 ms | 11.1-14.4 ms | 2.2-2.8 ms |
| 31 days (30 stored days and today) | 123.7-148.2 ms | 19.9-25.6 ms | 9.1-12.5 ms |

- The first request on the shared state computes today's sealed part and keeps it: 12.1-18.2 ms. The next ones use
  it while the day's sealed rows of the 14 series stay the same; a seal (every 4 h), the relabel of one of the day's
  blocks, a row moved aside or a new label series computes it again once.
- Kept: one entry of 0.62 MiB for 20 h of sealed blocks (the minute buckets, and the bytes of the 5 ticks rows and
  70 chunks they were computed from); the bound is 8 MiB (`sealed_label_days::MAX_BYTES`).
- After the review of item 507 (a tick read twice merged into one slot, oldest days evicted first), two more runs of
  each build alternately, on a busier PC: before 196-198 ms (today) and 200-208 ms (31 days); after 15.4-15.7 and
  27.1-28.8 ms without the shared state, 3.4-3.6 and 12.7-13.0 ms with it. The ratios are those of the table.
- What a request on the shared state still does: it reads the day's sealed rows of the 14 series and compares their
  bytes with the kept ones, computes the open block's part (3 h 30 min here) and copies the kept buckets into its
  answer. A 31-day request also decodes the 30 stored rollups, 7-10 ms of its 9-12 ms (30 days of 1,080 non-empty
  minute buckets, the PC being off from 01:00 to 07:00, with their lists, allocated for each request).
- Row 312's first part (the collector's cost of a 31-day per-minute Timeline at each range change) is answered by the
  31-day row: 124-148 ms of store reads per request before item 507, 9-12 ms after, on this store at 23:30 UTC. The
  reply's other reads (runs, episodes, sessions, events) are not timed here.

Item 506, the collector part (2026-12-21, F6 of the [performance
hunt](../design/review-notes/performance-hunt-2026-12-20.md)): `perfy export` asks a day in windows of 2 h and 64
series (the client part of item 506), and each request decoded again the sealed blocks of its series: a compacted day
once per window, 12 times per series. A connection's `QuerySeries` requests (and `QuerySeriesNotRead`, protocol 11)
now read the raw tier through the decoded blocks of each series' last read of sealed blocks (`perfy-collector`
`ipc::kept_reads`, [ipc.md](../design/ipc.md) §6.5): at most 16 MiB, one connection at a time, dropped 60 s after the
connection's last such request that read sealed blocks through them, as soon as a request leaves them empty, and when
the connection ends. V5 sets the bound
(section 4.7): the version first reviewed kept up to 64 MiB on each of two connections, and a full-day export took a
console host to a peak of 134-138 MiB of private bytes (69-71 MiB before).

- Store reads alone: `perfy-store`'s `slow_bench_export_requests_of_a_day` (release build, `--profile slow
  --cargo-profile release`). Its store is written through the writer: 488 series, as many as the development PC's
  catalogue (240 every second, 122 every 2 s, 100 every 5 s, and the classifier's 26 label series every second with
  real-looking workloads), three days compacted by the daily job and a fourth in progress, 87.0 MB on disk. The
  export's 96 requests of a compacted day, each on a view of its own on the readers' shared state: 3.90-3.98 s read
  plainly, 2.97-3.03 s through kept blocks of 16 MiB (three rounds, alternately, 2026-12-21 at 05:07 UTC, the PC
  otherwise quiet). Plain reads decode 11,712 blobs (a ticks blob and a chunk blob per series and window). One pass
  per budget:

| Budget | Time | Decodes | Kept at most |
|---|---:|---:|---:|
| 8 MiB | 3.23 s | 8,404 | 8.0 MiB |
| 16 MiB | 3.07 s | 7,953 | 16.0 MiB |
| 32 MiB | 2.91 s | 7,029 | 32.0 MiB |
| 64 MiB | 1.65 s | 767 | 64.0 MiB |
| 128 MiB | 1.50 s | 492 | 67.5 MiB |

- A day of this store keeps 67.5 MiB: each group's ticks of the day at 8 bytes each (0.7 MB for a group sampled every
  second) and each series' samples packed at one or two bytes each, with its chunk blob. Below that, the blocks kept
  first stay and the others are decoded at each window: within 16 MiB the ticks of the groups read first and the
  samples of about a quarter of the series. The time halves only once the whole day fits (64 MiB keeps all but 25
  series: 767 decodes against 492).
- Packing (BC-3415): up to the review, a decoded column was packed before the budget refused it, and packing a
  compacted day costs about as much as decoding it, so a pass through 16 MiB took about as long as plain reads (5.3
  and 5.7 s against 5.6 s plain on a busier PC, 4.2 s with the fix in the same run). A column whose chunk bytes and
  one byte per sample pass the budget is no longer packed.
- Keeping each group's ticks before the samples (dropping kept samples to make room for them) was measured and left
  out: 5,047 decodes against 7,953 at 16 MiB, but 2.78-2.85 s against 2.88-3.11 s (five rounds, alternately): a
  ticks blob of a regular group decodes in about 0.05 ms.
- End to end: release console hosts of the base (420a86a9) and of the change, each on its own copy of a store
  written by this bench up to 03:15 UTC (81.6 MB, `--source none`), a full-day `perfy export` of every series in turns
  on 2026-12-21 at 05:09 UTC: one export per host to start, then four rounds of base and change. One client for both:
  a release build with debug assertions in the `perfy` crate
  (`--config profile.release.package.perfy.debug-assertions=true`), which `--pipe` needs; its output read and hashed
  in memory, never written to disk. Every export wrote 29,732,822
  rows, 1,666,092,666 bytes, with the same SHA-256 for both builds. The host's CPU time is its `TotalProcessorTime`
  read before and after each export; its peak private bytes are its `PeakPagedMemorySize64` (`PeakPagefileUsage`: the
  most it committed since it started) read after each export, so a later export can only raise them.

| Host | Wall time | Host CPU time | Host private bytes, peak |
|---|---:|---:|---:|
| base | 7.51-9.67 s | 4.81-6.53 s | 60.3-60.6 MiB |
| change | 6.46-7.92 s | 3.69-4.73 s | 76.9-78.7 MiB |

- Means of the four rounds: 7.95 s against 6.91 s of wall time (1.15 times), 5.07 s against 4.00 s of the host's CPU
  time (1.27 times); the first exports took 9.67 s (base) and 7.22 s. The wall time less the host's CPU time is 2.7 to
  3.2 s in every export of both builds (inferred: the client's work and the transfers, which the change does not
  touch; not timed apart).
- V5 (private bytes under 100 MB per process): the change's peak, 78.7 MiB (82.5 MB), passes on this console host:
  the base's peak and the 16 MiB kept. The kept blocks are freed when the export's connection ends (17-20 MiB after
  each export, 16-26 MiB for the base). The installed service holds more than a console host without sources (section
  4.7).
- The version first reviewed, measured the same way on 2026-12-21 at 03:20 UTC on a busier PC (three rounds): 7.6-8.5 s
  of wall time and 5.0-5.9 s of host CPU before, 5.1-6.6 s and 2.4-3.3 s after; the host's peak 69-71 MiB before and
  134-138 MiB after. What the host still does per request (from the code, not timed apart): the raw tier's envelopes
  of 7,200 columns per series, the rows fetched and compared with the kept bytes, and the reply of about 8 MB.

Item 539 (2026-12-22): the memory of each `QuerySeries` reply. Store: the bench's store above written with
`PERFY_EXPORT_MEASURE_DIR` up to 18:34 UTC (116.3 MB: three compacted days and 18.5 h in the open block); release
console hosts with `--source none`, a full-day `perfy export` of 2026-12-21 (96 requests), the client and the
counters as above.

- Where the memory went, per request (temporary probes in an uncommitted build, reading the host's `PrivateUsage`
  and `PeakPagefileUsage` at each step of every reply; two exports; the median of the requests whose buffers passed
  7.5 MiB, above the private bytes at the request's start, which include the kept blocks):

| Step | Before: buffer | Before: above the start | After: buffer | After: above the start |
|---|---:|---:|---:|---:|
| store read, envelopes built | 12.3-14.0 MiB | 15.4 MiB | 7.7-8.8 MiB | 10.4 MiB |
| encoded payload | 8.0 MiB | 24.1 MiB | (with the frame) | |
| frame | 6.9-7.9 MiB | 31.6 MiB | 6.9-7.9 MiB | 17.8 MiB |
| copy into the pipe's write slot | 6.9-7.9 MiB | 38.5 MiB | none | |
| reply dropped | | | | 7.8 MiB |
| written | | 24.2 MiB | | 0.0 MiB |

- Before: the coverage reply's lists (28 bytes per column in a list grown by doubling, 8,192 places for 7,200
  columns), kept by the in-place conversions of `into_means` and `split`; the payload's buffer grown by doubling
  (while it doubled from 4 to 8 MiB, both at once: the first full request raised the peak by 9.8 MiB during the
  encoding); a frame copied from it; a copy in the pipe's write slot; and the reply and the payload held until the
  write ended. After: the envelopes built at their size (20 bytes per column), encoded after the frame prefix in a
  buffer of the reply's encoded length (`SeriesData::encoded_len`), the reply dropped, and the buffer handed to the
  write slot (`Pipe::write_owned`). The wire is unchanged (the golden frames, `a_server_frame_is_the_framed_payload`).
- End to end, five exports per build in turns from 18:50 UTC, the first included:

| Host | Wall time | Host CPU time | Host private bytes, peak |
|---|---:|---:|---:|
| before (48421ce1) | 8.50-10.41 s | 4.84-5.83 s | 99.9-102.9 MiB |
| after | 9.77-10.65 s | 5.52-5.73 s | 75.1-79.0 MiB |

- Every export wrote the same 29,732,822 rows, 1,666,092,666 bytes, with the same SHA-256 for both builds. The
  times overlap (means 9.62 s and 10.11 s of wall time, 5.50 s and 5.60 s of host CPU) on a PC running other builds;
  the counting pass of `encoded_len` is not timed apart, and five runs per build on a loaded PC do not exclude a
  cost of a few percent from it and from the allocation per reply. Between exports both hosts held 40-44 MiB, against 16-26 MiB
  on the store of 03:15 UTC (inferred: the shared copy of an open block of 18.5 h instead of 3.25 h); the before
  host's peak, above V5's 100 MB on this store, is under it after the change.

### 4.6 CPU (V5, DEC-81)

`slow_v5_overhead_of_the_console_host` (no pipe, 600 s after 60 s), 2026-10-06, one after the other on an idle
desktop (the installed service and the capture collector running, as in section 2):

| Build | Mean (cycles) | Mean (`GetProcessTimes`) | p50 | p95 | Max | Private bytes max | Working set max |
|---|---|---|---|---|---|---|---|
| a883f65 | 12.41 ms/s | 12.92 ms/s | 12.08 | 17.42 | 28.25 ms/s | 20.6 MB | 31.3 MB |
| V5.7 | 12.62 ms/s | 13.05 ms/s | 12.24 | 18.50 | 26.64 ms/s | 13.2 MB | 24.6 MB |

Both pass (mean at most 15 ms/s, p95 at most 20 ms/s): packing costs no measurable CPU (the difference is within the
spread of runs). The seven hosts of section 4.4, sampled side by side over the same 10 minutes, used 12.8-13.8 ms/s
each. A query cost its rebuild time (section 4.5) on a query thread; since V5.10-V5.12 the pipe's store requests bring
the shared copy up to date instead.

Items 254 to 265 (2026-11-17; threads that wait for events instead of time-outs, one `GPU Engine` collection per tick):
console hosts without a client of the build before (046dd4d9) and after, side by side over 302 s on a PC with other
builds running, `QueryThreadCycleTime`: 10.10 ms/s against 13.03
([report](../design/review-notes/performance-stability-fixes-2026-11-17.md), sections 3 and 8). No run of
`slow_v5_overhead_of_the_console_host` on this or a later build is recorded.

### 4.7 Open points and budget

- P1, store requests: done (V5.10-V5.12, section 4.5): one shared copy of the open block, held once and brought up
  to date inside each request's read transaction. Since item 505 that takes a median of 0.05-1.0 ms for one request
  at a time and 1.0-1.8 ms each for four at once after a stage commit, measured up to 19:55 UTC; the first request
  after a start is a rebuild (0.2-0.3 s, and 0.9-2.5 s at 14,340 stage rows).
- P2, daily process aggregates (SG4 decoder track, `procs.rs`): open. `aggregate_day` still decodes one 4 h process
  block into ticks (up to 36 MB at 24 rows/s). Aggregating from the decoder's per-instance columns would remove it.
- Budget: the 100 MB target held for the loads measured up to 2026-10-15 without a change of budget. Estimate for
  the installed service at the end of a block (more series than the console host, the agent hub and broker client):
  about 30-35 MB held, plus the seal (2-9 MB), the daily job (up to about 40 MB at 24 rows/s) and the shared
  open-block copy of the store requests (about 15 MB once a client has queried), which do not normally coincide: at
  most about 90 MB. Four store clients querying without pause add about 1 MB per running request to the shared copy
  (before V5.11: about 95-110 MB). The kept sealed part of the label rollups (item 507, section 4.5) adds about
  0.6 MiB per day it holds (today, and yesterday until the daily job), at most 8 MiB. The 2 h soak run of 2026-10-13
  on 0.1.302 (DEC-141, [runs/M10-soak.md](runs/M10-soak.md)) kept private bytes flat under 100 MB.
- A full-day `perfy export` of every series (section 4.5, 2026-12-21) took a console host without sources, at
  16-26 MiB between exports, to a peak of 60.6 MiB with the replies of its requests alone (64 series of 7,200
  columns each, since item 506's client part), and the decoded blocks its connection keeps add at most 16 MiB (item
  506's collector part, `ipc::kept_reads::KEPT_BYTES`: 78.7 MiB at the peak, 82.5 MB, under the target). Each reply
  held a median of 38.5 MiB above its request's start (item 539, section 4.5, measured on 2026-12-22 on a store with
  18.5 h in the open block, where the peak reached 99.9-102.9 MiB); since item 539 a median of 17.8 MiB at its largest
  step (the reply's envelopes and its frame; the frame alone while it is written), and that export's peak is
  75.1-79.0 MiB. Not measured on the installed service; estimated from the estimate above (about 45-50 MB held at
  the end of a block, with the shared copy) plus what an export added on the console host, its peak less the level
  between exports. Before item 539, on the store of 03:15 UTC: 60.6 MiB less 16-26 MiB, 35-45 MiB (36-47 MB), so
  about 81-97 MB with the replies, and about 98-114 MB with the kept blocks at their 16 MiB (16.8 MB). On the store
  of 18:34 UTC, where the console host kept blocks in both builds: 99.9-102.9 MiB less 40-44 MiB, 56-63 MiB
  (59-66 MB), so about 104-116 MB, before item 539; 75.1-79.0 MiB less 40-44 MiB, 31-39 MiB (33-41 MB), so about
  78-91 MB, with it, and about 61-74 MB without the kept blocks (less their bound of 16.8 MB). The
  decoded blocks of the Advice readers count toward the evaluation's memory, at most 16 MiB (item 504, §8.7), and
  the first evaluation of a process gained about 81 MiB in a test process (§8.6, §8.7); neither is in the estimate
  above.
- On 2026-12-21 a 0.3.135 service held 82.6 MiB of private bytes and had reached 239.4 MiB
  since it started (its process counters `PrivateMemorySize64` and `PeakPagedMemorySize64`, read without elevation,
  which does not give its start time): the target does not hold for it, and what raised it is not measured.

## 5. Frame capture (PresentMon frames)

Finding (2026-10-06, SG4 C4 evidence, 0.1.134): over 75 s of a game at a median of 76 fps
(8-462 fps), the collector used 20.4 ms/s and PresentMon 2.1 ms/s; without a capture the collector uses about
12.4-12.6 ms/s (section 4.6), so the capture added about 8 ms/s, over the DEC-81 mean of 15 ms/s.

### 5.1 Method

- `frametiming::supervisor::ingest_tests::slow_frame_ingestion_cpu_per_simulated_second` (perfy-collect, slow tier,
  `--cargo-profile release`): a deterministic synthetic PresentMon stream in the file format of 2.5.1 and 2.6.0
  (byte-order mark, UTF-16LE, 60 s each at 60, 240 and 500 fps; jittered intervals, 1 % stutters, 2 % dropped frames,
  1 % rows of another process),
  one row per read, through the reader loop (decoder, parser, the per-second collection under the lock), then once
  per simulated second `FrameTiming::take` (with its target check) and `FrameProvider::sample` (reduction), all
  on one thread, as fast as possible. CPU: that thread's `QueryThreadCycleTime` per simulated second over the TSC
  frequency. Run with the production check (a class-5 snapshot, the bench process as the target) and without it.
  The same stream's provider values are the golden records of `the_reduced_seconds_match_the_golden_records`
  (`tests/golden/frame-ingest.txt`, f64 bits): every change below keeps them byte-identical.
- `tests/frametiming_cpu.rs` `slow_frame_capture_cpu_at_real_pace` (slow tier, release): the production supervisor
  (reader threads, limits, 10 Hz poll) and check with `perfy-fake-presentmon --fake paced`, which writes and
  flushes each row when it is due, and the process provider then the frame provider sampled every second; CPU: the test
  process's `QueryProcessCycleTime` per wall second (every thread; the child is another process) less the process
  provider's own cycles; the runs below measured 15 s per rate after 3 s (`PERFY_FRAME_CPU_S`, default 20 s). This
  adds what the first test cannot show: one pipe read and one reader-thread wake per row, and the poll.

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
(thread wakes) varies most. Columns are the real-pace CPU.

| Fix | 60 fps | 240 fps | 500 fps | How it is checked |
|---|---|---|---|---|
| Before (V5.16) | 7.07 ms/s | 8.46 ms/s | 11.49 ms/s | section 5.2 |
| V5.17 the target check confirms the rows on the process provider's snapshot of the same tick (`check::watch`, `check::record`, `Sighting`): the provider records what its snapshot shows for the watched PID with the QPC time read before the call; `take` hands over the rows read before that time and keeps the later ones for the next second; without a sighting since the previous handover (no process provider, a failed sample) the check takes its own snapshot as before | 1.58-2.16 ms/s | 4.40-5.86 ms/s | 7.08-12.01 ms/s | in-process: 0.12, 0.27 and 0.72 ms/s (own snapshot: 5.2-8.4 ms/s in the same runs); `os_a_sighting_since_the_previous_handover_confirms_without_a_snapshot_of_its_own`, `rows_read_after_the_confirming_snapshot_wait_for_the_next_handover`, golden records unchanged |
| V5.18 the output reader reads in batches: after a read that did not fill its buffer it waits 50 ms (`READ_PAUSE`; a full read is followed by the next at once), the standard-output pipe holds 64 KiB (`OUTPUT_PIPE_BUFFER`, 16 KiB before) and a read takes up to 64 KiB: about 20 reads per second instead of one per frame; a frame reaches its second at most 50 ms after PresentMon wrote it | 1.05-1.22 ms/s | 1.45-1.72 ms/s | 1.83-2.23 ms/s (p95 2.05-2.43) | `a_short_read_waits_the_pause_and_a_full_one_does_not`, `the_output_pipe_holds_a_batch_without_a_reader` (fails with a 16 KiB pipe: the child's writes wait) |
| V5.19 no allocation per row or read in the parser: the header maps each position to its used column, so a row's fields are placed as they are split; integers are read digit by digit; the stream decodes into a kept buffer and splits lines a run of bytes at a time; the reader keeps its row buffer; the per-second medians and the p99 use a selection (`select_nth_unstable_by`) instead of a sort | 0.88-1.06 ms/s | 1.10-1.30 ms/s | 1.42-1.65 ms/s (p95 1.58-2.00) | in-process parse and reduce at 500 fps: 0.39-0.42 before, 0.21-0.23 ms/s after (one row per read); the campaign of `presentmon_csv.rs` compares rows, counters and encoding with the parser before V5.19 (`tests/support/csv_reference.rs`) on 10^5 inputs per commit and 10^6 in `slow_`; `median_and_percentile_equal_their_sorted_definitions`; golden records unchanged |

### 5.4 Result

At 500 fps the frame capture costs the collector 1.42-1.65 ms/s (p95 at most 2.0 ms/s), from 11.49 ms/s: with
the idle cost of 12.4-12.6 ms/s (section 4.6) the collector stays within DEC-81 (mean at most 15 ms/s) while a
capture runs. At the 76 fps of the SG4 C4 evidence the estimate is about 1 ms/s (from about 8 ms/s). What
remains: about 0.6 ms/s of fixed cost (the supervisor's 10 Hz poll, of which the child's `QueryProcessCycleTime`
is 0.24 ms/s, and the per-second handover), about 20 reads per second, and 0.4 µs of parsing per row. The
installed service has not been measured again with the capture since (the evidence step `frame-timing-evidence`
runs only when the capture code changes).

## 6. GPU process memory counters (AI.1, R24-F01, 2026-10-10)

AI.1 added `\GPU Process Memory(*)\Local Usage` and `\Non Local Usage` to the PDH GPU provider's query, read every
second (sensors.md §5.2).

- Method: `providers::gpu::tests::slow_process_memory_counters_cpu_per_sample` (`perfy-collect`, slow tier,
  `--cargo-profile release`, non-elevated): two GPU providers, with and without the pair, sampled alternately 0.5 s
  apart, 60 samples each after a first one; process cycle time around each `sample()` as in section 1's breakdown.
  About 40 `GPU Process Memory` instances and 389 `GPU Engine` instances on this machine; three runs.
- Result: the pair costs 0.31-0.47 ms per sample more (medians; means 0.34-0.35 ms; 0.93-1.07 ms with the pair
  against 0.54-0.77 ms without), so about 0.35 ms/s at one sample per second, roughly 0.6 times the GPU provider's
  cost without it. Against DEC-81: the idle collector of section 4.6 (12.4-12.6 ms/s) becomes about 12.8-13.0 ms/s,
  and with a 500 fps frame capture (section 5.4, 1.42-1.65 ms/s) about 14.2-14.6 ms/s: within the budget, with less
  than 1 ms/s left in the capture case.

## 7. Installed service above the budget: the window's Diagnostics refresh (N3, 2026-10-14)

The 0.1.302 service used 23.6 ms/s on a quiet machine with about 540 processes
([runs/M10-soak.md](runs/M10-soak.md) section 8), against 12.4-12.6 ms/s for the console host of section 4.6. The
difference came from the store, not from sampling: the window asks for `Diagnostics` every 5 s, and that reply read
whole-store totals (BC-980).

- Method: release console host of main (784747d plus f9d121e), `--console --pipe perfy-dev-<pid>-<hex>` on a fresh
  data directory, CPU from `TotalProcessorTime` over 600 s after 60 s; the installed collector over the same windows
  from `Win32_PerfRawData_PerfProc_Process` (readable without elevation), and per thread from
  `Win32_PerfRawData_PerfProc_Thread` over 120 s. Machine shared with two other build tracks (470-490 processes), so
  absolute figures run 1-3 ms/s above a quiet desktop.
- Console host against the installed service, same 10-minute windows: no client 16.63 ms/s against 28.52 ms/s; one
  subscriber (`client subscribe`, all series) 13.85 against 25.43; subscriber and a console agent
  (`perfy-agent --worker --pipe`) 15.38 against 26.65. The installed service's busiest thread (the 1 s lane) used
  11.6 ms/s, as the console host's (13.3); the rest of its 25.9 ms/s were five threads of 2.1-3.1 ms/s that the
  console host does not have (query pool workers).
- Cause: the window's session refresh (`crates/perfy/src/ui/source/session.rs`, every 5 s, `REFRESH`) sends Catalog,
  Status, Diagnostics, Inventory and the process rows. `Diagnostics` read `StoreView::efficiency` for its two
  stored-sample totals: seven aggregate scans over `raw_chunk`, `raw_ticks`, `stage`, `proc_block`, `proc_instance`,
  `proc_image` and `rollup`. On a synthetic store (400 series, 8 KB per 4 h chunk, ten tick blocks and one 5 MB
  process block per 4 h) one call took 12.9 ms at 1 day (50 MB), 49 ms at 4 days (201 MB) and 126 ms at 10 days
  (501 MB): about 13 ms per day of data, up to about 0.4 s at the 30 days of raw retention: at one call per 5 s,
  about 2.6 ms/s per day of data while the window is open (10 ms/s at 4 days, about 75 ms/s at 30 days).
- Fix N3-CPU-DIAG, extended by N4-F01-04: the totals are read at most every `STORED_TOTALS_MAX_AGE` (10 minutes) and
  reused in between; the scan runs on a below-normal thread of its own (`perfy-totals-scan`), never on the request
  path, so a request answers at once with the last totals (before the first ones it waits at most 1 s,
  `FIRST_SCAN_WAIT`; `crates/perfy-collector/src/ipc/handlers.rs`, `StoredTotals`). The Storage card of About shows
  them, up to 10 minutes old.
- Result, console host on a copy of the 4-day store (dated in the future, so the daily job leaves it alone), with
  Status, Diagnostics and Catalog asked every 5 s, 300 s after 30 s, runs alternated (measured with the first
  version of the fix): before 31.18 and 26.37 ms/s (mean 28.8); after 17.79 and 17.93 ms/s (mean 17.9); after, no
  client 16.54 ms/s. On the installed service, a 5-minute measurement after the upgrade to 0.1.313 (435 processes,
  window open): 13.6 ms/s for the collector ([runs/M10-soak.md](runs/M10-soak.md)).
- What is left: with the fix the requests cost about 1.4 ms/s (17.9 against 16.5), and the console host itself
  13.9-16.6 ms/s at 470-490 processes on a shared machine. The process provider grew with the process count:
  7.35 ms per sample at 444 processes (6.29 ms at about 400 in section 2, about 16 µs per process with its
  threads, of which the per-process GPU engine query 0.82 ms); at 540 processes it is about 8.9 ms/s, and the sum
  of the 1 s providers about 11 ms/s. The 15 ms/s budget of DEC-81 therefore holds on a quiet desktop of about
  400-450 processes but not with 500 or more; the options are those of O1 (section 3), not decided.

## 8. Advice evaluation per part (ADVICE-BG, 2026-10-14)

0.1.313 answered Advice with "the query timed out" (5.2 s, twice, at 20 % CPU) on about 13 days of
data with games and AI sessions. The parts were measured on a synthetic store. Since ADVICE-BG the evaluation runs
in a background worker (60 s deadline, `ipc/advice_bg.rs`) and the `Advice` request answers from its result in under
100 ms (`os_advice_answers_from_the_background_result_within_100_ms`).

### 8.1 Method

- Store: `advice_measure_tests::slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline`
  (`cargo nextest run -p perfy-collector --profile slow`), written directly: 14 days ending at the build time,
  process rows each second (24 services, a browser, and `game.exe` 19:00-23:00 or `ollama.exe` 14:00-16:00 UTC),
  six GPU memory holder series each second, memory and label series every 5 s (LIMITED GAME or AI, IDLE otherwise;
  commit at 95 % of its limit with COMMIT ON during the games), one 4 h GAME and one 2 h AI session a day, and the
  daily job. 13 MB on disk; `PERFY_ADVICE_MEASURE_DIR` keeps it. Since ADVICE-PARTS (8.3) the classifier's 15 label
  series are written each second in their own group (`LABEL_GROUP`), as the classifier writes them.
- Release console host on a copy of that store: `perfy-collector --console --data-dir <copy>\data --pipe
  perfy-dev-<pid>-<random> --source none`; the parts from `perfy-collector client --pipe <name> diagnostics` (the
  `AdviceStatus` reply) and the service log line. 32 logical processors, other tracks building.
- The synthetic store has 16 series; a real store has hundreds, so the series reads (memory D4, network, SoC
  voltage, disks) are underestimated; the label, session and process-row reads are of a heavy user.

### 8.2 First result (ADVICE-BG, labels in the 5 s group)

Release console host total 8.68 s (debug test 33.0 s). The cross scan (stress tools and thermal limit, H1-04; process
rows of up to 48 hours with memory or thermal pressure) took 5.19 s and the AI placement 2.23 s, 86 % of the time
together; both read process blocks. Telemetry: memory need (H1-01) 0.60 s, memory (D4) 0.39 s, label rollups
0.13 s, game VRAM 0.11 s; every other part at most 0.01 s. `perfy report --at <now>` (then evaluated on the query
pool, since ADVICE-PARTS by the worker) failed after 5.2 s with "the query timed out", as on the installed service.
The AI placement's 2.23 s was not
reproduced in 8.3 (the first run was taken while other tracks built, and the worker's thread runs below normal
priority, so its parts include waiting for a processor); its reads are already bounded (20 h of one-hour slices).

### 8.3 Cross scan bounded (ADVICE-PARTS, 2026-10-14)

- Profile (timed test, opt-level 3 with debug assertions, counters around each read, then removed): of the cross
  scan's 5.83 s, 4.59 s went to the stress-tool seconds of the process rows (0.63 s decoding the process blocks,
  1.46 s copying each row into a `ProcSecond`, the rest testing each row's image with `is_stress_tool`, BC-1110) and
  1.18 s to the labels (0.58 s reading 15 series for each of 48 hours, each read decoding the whole block again,
  and 0.60 s copying the metric and entity per point, BC-1111).
- Changes: the stress-tool test runs once per stored instance (`advice_cmd::stress_hours`); the labels are read once
  per 4 h block for the scanned hours it holds, and their points name their series by index (`timeline::stored_labels`).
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
  70 s after each run start (at most 100 x 86 seconds per series); the clock series only for runs whose labels
  were written before the reference series existed.
- Result, release console host on copies of the same store (`--source none`, the worker's first evaluation, read
  with `client diagnostics`), two runs each, alternating:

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

### 8.5 D4's commit holders under constant pressure (245, 2026-11-15)

- Store: 7 days with commit at 95 % of its limit every second (1 Hz memory series and 26 process rows each second in
  the analysed group), so every second is one of D4's high seconds and each block read keeps holders for each of
  its seconds (`slow_d4_under_seven_days_of_constant_commit_pressure_reads_its_holders_in_bounded_time`; it asserts
  under 20 s and holders within the blocks read).
- Result, debug build, D4's memory read only (16 block reads, 230 400 seconds with holders, 604 800 high seconds):

| Holder scan | D4 memory read (s) |
|---|---:|
| none (holder work turned off for the measurement) | 3.9 |
| an image name lowered per row, a new map per second (35cf9016) | 6.7 |
| one key per instance, a reused list per second (BC-1110) | 5.0 |

### 8.6 Memo of sealed process blocks (item 503, 2026-12-20)

- Change: the Advice worker keeps, across its evaluations, the per-hour results of each sealed 4 h process block
  that an evaluation read whole (stress-tool seconds and D4's holders), used again while the block's stored
  identity and D4's wanted seconds of it are unchanged (advisor.md §12.5a, `advice_memo`). Before, each evaluation
  decoded again the sealed blocks the previous one had read (F3 of the
  [performance hunt](../design/review-notes/performance-hunt-2026-12-20.md)).
- Store: the store of §8.4 (`advice_measure_tests::build`), every process block before the evaluation's 4 h block
  sealed.
- Test profile (the workspace at opt-level 1, its dependencies at 3, debug assertions on; item 500):
  `slow_bench_the_advice_memo_on_the_14_day_store` (`cargo nextest run -p perfy-collector --profile slow`, run
  alone) evaluates the store ending 2026-10-14 00:00 UTC four times on one view, in this order: fresh, first with
  a new memo, second with the same memo, fresh again. It asserts that both evaluations with the memo equal the fresh
  one and that the second reads no block from the store.

| Evaluation | Block reads (from the store) | Total (s) | memory (D4) | memory need (H1-01) | cross scan | Other parts |
|---|---:|---:|---:|---:|---:|---:|
| fresh | 28 (28) | 1.99 | 0.44 | 0.25 | 0.93 | 0.37 |
| first with the memo | 28 (28) | 1.93 | 0.48 | 0.24 | 0.89 | 0.32 |
| second with the memo | 28 (0) | 0.99 | 0.04 | 0.03 | 0.60 | 0.32 |
| fresh again | 28 (28) | 1.82 | 0.48 | 0.20 | 0.83 | 0.31 |

- The memo held 34 KiB for the 28 blocks; one sealed block read alone (`recompute::proc_seconds` over one second)
  took 27 ms. Private bytes gained at most (`advice_measure_tests::peak_private_bytes`, a lower bound): fresh +81
  MiB, first with the memo +80 MiB, second +11 MiB, fresh again +16 MiB; after the first evaluation the process
  reuses the heap it grew, so these figures do not compare the reads.
- Release console hosts (§8.1 method), the base commit 64586510 and the change, each on its own copy of one store
  written up to the measurement time (`PERFY_ADVICE_MEASURE_DIR`), run in turn (base, change, base, change: two
  rounds). Each host's worker evaluated three times, requested with a debug `perfy report --pipe`: first without
  a time, then twice as of now, 12 s apart. The first evaluation of a process costs 0.5 to 0.8 s more than the
  later ones (review of item 503), so the comparison is of the second and third. Other tracks were building on the
  development PC meanwhile and the worker's thread runs below normal priority, so every time is higher than on an
  idle PC; the parts are from the service log:

| Host, round | Evaluation | Total (s) | memory (D4) | memory need (H1-01) | cross scan | GAME seconds | Other parts |
|---|---|---:|---:|---:|---:|---:|---:|
| base, 1 | second | 2.14 | 0.56 | 0.25 | 0.92 | 0.18 | 0.23 |
| base, 1 | third | 2.43 | 0.63 | 0.26 | 1.05 | 0.18 | 0.31 |
| change, 1 | second | 1.36 | 0.06 | 0.02 | 0.79 | 0.19 | 0.30 |
| change, 1 | third | 1.36 | 0.06 | 0.02 | 0.79 | 0.19 | 0.30 |
| base, 2 | second | 2.66 | 0.72 | 0.33 | 1.06 | 0.24 | 0.31 |
| base, 2 | third | 2.66 | 0.68 | 0.30 | 1.12 | 0.22 | 0.34 |
| change, 2 | second | 1.34 | 0.06 | 0.02 | 0.77 | 0.18 | 0.31 |
| change, 2 | third | 1.35 | 0.07 | 0.02 | 0.79 | 0.19 | 0.28 |

- Later evaluations: 2.14 to 2.66 s without the memo (mean 2.47 s), 1.34 to 1.36 s with it (mean 1.35 s), 1.8
  times faster. The first evaluations took 2.83 and 3.04 s (base) and 2.96 and 3.19 s (the change, the memo empty).
  The review's own release run (one host of the change, the memo emptied by a request as of 60 days ahead before
  each evaluation without it, a loaded PC) gave 2.17 to 2.42 s without the memo against 0.88 to 1.28 s with it; an
  earlier run of one host of the change gave 0.78 and 0.79 s for its later evaluations.
- What the later evaluations still decode (the change, release): the cross scan's label series, clocks and
  temperature limits of the blocks it scans (0.77 to 0.79 s), the AI placement and the GAME seconds of the
  sessions (0.18 to 0.19 s together, see the correction below), the other parts (the game VRAM peaks, the label
  rollups, the cool-start clock and the CPU telemetry: 0.28 to 0.31 s together), D4's memory series per UTC day with
  the process block of its peak holder (0.06 to 0.07 s) and H1-01's minute envelopes (0.02 s).
- Correction (item 504): the part named `telemetry: GAME seconds` in these logs timed the AI placement and the GAME
  seconds together, and the part named `AI placement` timed the NVMe drives' reads, as the marks stood one read
  late; the GAME seconds column above, and the 0.18 to 0.19 s of the bullet above, are therefore the AI placement
  and the GAME seconds (the change's release logs of §8.7 give 0.05 to 0.07 s to each). The marks now name what
  they time (`telemetry: headroom and GAME seconds`, `AI placement`, `telemetry: NVMe drives`).

### 8.7 Reads within one evaluation (item 504, 2026-12-20)

Item 504 (F4 of [the performance hunt](../design/review-notes/performance-hunt-2026-12-20.md)): the readers that
read a series in many short ranges keep the decoded blocks of each series' last read (the cross scan, the game VRAM,
the AI placement, the X3D placement, the game list and the VRAM history), the cross scan reads only the label
series it uses (at most 8; 6 on the 14-day measure store, which has no all-core CPU labels), and the headroom and the
GAME seconds read the UTC days in one pass ([advisor.md](../design/advisor.md), "Reads within one evaluation"). The
14-day measure store of §8.6 has no `label.headroom`, no parked flags and no game list series, so its figures show
the cross scan, the game VRAM and the AI placement only; the memory of the one pass is measured on a 30-day store of
labels (the last bullets).

- Decodes (each ticks blob and chunk blob decoded) and kept bytes, test profile (item 500)
  (`advice_measure_tests::slow_bench_the_advice_reads_on_the_14_day_store`, each reader alone, plain and kept by
  turns, twice; the plain reads counted through decoded blocks with no room):

| Reader | Decodes, plain | Decodes, kept | Kept at most | Time, plain | Time, kept |
|---|---:|---:|---:|---:|---:|
| cross scan (plain: every label series) | 912 | 132 | 3,600 KiB | 0.87 s (1.59 s the first, cold) | 0.39 to 0.40 s |
| game VRAM | 240 | 35 | 1,990 KiB | 0.12 s | 0.05 s |
| AI placement | 280 | 90 | 3,426 KiB | 0.13 to 0.14 s | 0.09 s |

- Keeping more than each series' last read, measured for the cross scan on the same store: every block that fits
  in 16 MiB made 240 decodes (the 16 MiB full, later blocks were decoded at each read), every block (25.3 MiB at
  most) 132, the same as the last read. The scan goes through its blocks in the rank of their hours, which on this
  store keeps a day's blocks together; on a store whose ranks alternate between days, a day is decoded again at
  each return to it, as before the item.
- Benches of the heavy stores (test profile, each test alone, two runs before and after):
  `slow_the_game_vram_read_of_a_heavy_gamer_stays_under_2_s` 113 and 130 ms before, 15.6 and 16.1 ms after;
  `the_ai_placement_read_of_a_heavy_user_is_capped_and_bounded_in_time` 122 and 133 ms before, 20.0 and 20.6 ms
  after.
- Release console hosts (§8.6 method): the base a7b7c819 and the change, each on its own copy of one 14-day store
  written up to the measurement time, run in turn for four rounds (base, change, base, change...), three
  evaluations each, the memo on:

| Host | Later evaluations (8) | Mean | Cross scan | Game VRAM | AI placement, GAME seconds and NVMe drives | First evaluations (4) |
|---|---:|---:|---:|---:|---:|---:|
| base | 0.71 to 1.19 s | 1.03 s | 0.38 to 0.65 s (mean 0.57) | 0.06 to 0.09 s | 0.11 to 0.17 s | 1.94 to 2.57 s |
| change | 0.61 to 0.74 s | 0.68 s | 0.24 to 0.29 s (mean 0.27) | 0.03 to 0.04 s | 0.11 to 0.14 s | 1.99 to 2.14 s |

- Later evaluations 1.5 times faster by their means; the cross scan 2.1 times. The AI placement's own cost on this
  store is mostly its process rows, which item 504 does not change. An earlier run of the change with the cross
  scan keeping every block that fits (four rounds) gave 0.59 to 0.95 s against 0.86 to 1.14 s.
- Memory: the decoded blocks a reader keeps count toward the evaluation's memory, at most 16 MiB
  (`advice_reads::KEPT_BYTES`), 3.5 MiB at most on this store. The first evaluation of a process gained +82 MiB of
  private bytes on the base and +81 MiB with the change (`slow_bench_the_advice_memo_on_the_14_day_store`, test
  profile, both run the same day); the later evaluations of that bench (base +81, +58 and +59 MiB, change +72, +68
  and +21 MiB) depend on the heap the earlier ones left and do not compare the reads.
- Memory of the one pass of the headroom and the GAME seconds (review 504-correctness-1), the 30-day labels store
  of `slow_the_headroom_and_soc_voltage_reads_hold_one_day_at_a_time` (label.headroom, state and workload each
  second) with the GAME seconds read on every day, test profile, two runs each; private bytes gained at most:

| Read | Game capped 4 h a day | Game capped all day |
|---|---:|---:|
| two passes, the headroom keeping a value per second (before item 504) | +16, +18 MiB | +56, +56 MiB |
| one pass, the headroom keeping a value per second | +20, +22 MiB | +88, +88 MiB |
| one pass, the headroom counting by value (`ValueCounts`, item 504) | +16, +18 MiB | +56, +56 MiB |

- The one pass read the 30 days in 0.17 to 0.27 s (capped 4 h a day) and 0.31 to 0.38 s (all day), the two passes
  in 0.30 to 0.32 s and 0.48 to 0.52 s. What is left in the all-day case is mostly the GAME seconds' own values
  of the CAPPED seconds per game (8 bytes each), as before the item.

### 8.8 D3 and the stability watch at the cap of change events (item 100, 2026-12-21)

- Finding: N4-DSR-D-02 of [the delta review D](../security/audits/N4-review-2026-11-01-delta.md): D3's change
  evidence and the stability watch cost the change history times the GPU or module count (19 s with 16 discrete GPUs
  at the store's cap of 50 000 change events, `perfy_store::event::MAX_EVENT_ROWS`). D3 built and paired the device
  lists at each change of the Resizable BAR state again for each discrete GPU, and each list read every key of every
  device through its formatted key and a search among all the family's keys.
- Change (`advice::devices`, [advisor.md](../design/advisor.md) §12.5a): one track per key, held by index; each
  change time's lists built once, from those of the time read before it, only a device with a change in between read
  again (`Family::newest_first`); D3 pairs each change time once for every GPU (`Family::changes_by_device`); the
  watch looks at a module that kept its index only at a time with a change that starts it. The results are those of
  the former reading (differential tests on random histories against the former code, kept in the tests).
- Bench: `watch::tests::slow_bench_d3_and_the_stability_watch_at_the_event_cap` (`cargo nextest run -p perfy-analyze
  --profile slow -E 'test(slow_bench_d3)' --no-capture`, with `--cargo-profile release` for the release build): 50 000
  change events ten minutes apart; D3 over 16 discrete GPUs of one model whose Resizable BAR state reads `unknown` in
  one snapshot of two, the watch over 16 memory modules whose slot label is not read in one snapshot of two (every
  change time is one the watch pairs; none starts it). The base is a copy of f51c9c9c (`git archive`, its own target
  folder) with the bench appended, since the bench does not exist at that commit; on it the bench's result checks
  pass and its 2 s bound fails. Each batch is one process running three runs of each check; the base and the change
  ran by turns, two rounds per build profile, then two more rounds of the test profile, on 2026-12-21 from 02:14 to
  02:24 UTC, each round started with no gate running. Load: the busy logical processors of 32, summed per second over
  Perfy's own `cpu.busy` history (`perfy export`) and averaged over the batch, the bench's own thread included; other
  builds ran during some batches.

| Build, round (start UTC) | Busy logical processors, base / change | D3, base | D3, change | Watch, base | Watch, change |
|---|---:|---:|---:|---:|---:|
| test profile (item 500), 1 (02:14) | 13.8 / 15.9 | 29.3 to 31.6 s | 269 to 272 ms | 5.3 to 5.6 s | 184 to 192 ms |
| test profile, 2 (02:16) | 7.9 / 1.9 | 23.4 to 32.1 s | 190 to 236 ms | 4.2 to 5.1 s | 129 to 131 ms |
| test profile, 3 (02:21) | 1.8 / 1.3 | 19.4 to 20.5 s | 154 to 169 ms | 3.2 to 3.3 s | 109 to 112 ms |
| test profile, 4 (02:22) | 14.2 / 23.6 | 19.6 to 37.1 s | 258 to 272 ms | 3.2 to 5.6 s | 191 to 200 ms |
| release, 1 (02:18) | 2.0 / 0.1 | 17.6 to 20.6 s | 101 to 105 ms | 2.9 to 3.0 s | 96 to 102 ms |
| release, 2 (02:19) | 2.9 / 3.3 | 21.3 to 21.5 s | 137 to 174 ms | 3.5 to 3.7 s | 122 to 165 ms |

- From the fastest run of each batch, D3 is 76 to 174 times faster and the watch 17 to 32 times. The lowest ratios
  are those of test profile round 4: its base batch had its fastest run before a load started, and its change batch
  ran under that load (23.6 busy logical processors). In the change batches with at most 3.3 busy logical processors
  (test profile rounds 2 and 3, both release rounds), D3 took 154 to 236 ms in the test profile and 101 to 174 ms in
  release, the watch 109 to 131 ms and 96 to 165 ms.
- The first run of a base batch took 1.0 to 1.4 times as long as the faster of the two runs after it: 1.2 times in
  release round 1 on a quiet PC (20.6 s against 17.6 and 17.9 s), 1.4 times in test profile round 2 under load
  (32.1 s against 25.4 and 23.4 s). A load that started during test profile round 4 made its third base run take
  37.1 s, against 19.6 s for its first. The bench keeps the fastest run.
- What is left, about 2 to 3 µs per change time with 16 devices (release): the lists of references and the pairing of
  each time, which grow with the device count. N4-ANL-05's slow test (10 000 events of 2 GPUs and 4 modules: D3 and
  two watches) took 42 ms as a whole in the test profile, its process start included. The bench asserts that the
  fastest of its three runs of each check takes under 2 s.
- Not done: N4-DSR-D-03, a stored history with one device index per change event ([advisor.md](../design/advisor.md)
  §12.5a, "Change history"): it would save at most the pairing that is left, 0.10 to 0.17 s for each check here in
  release.
