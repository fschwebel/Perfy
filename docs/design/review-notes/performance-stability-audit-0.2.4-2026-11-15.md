# Performance and stability audit, 0.2.4, 2026-11-15

Performance: with the window open, Perfy's processes used 34 to 39 ms of CPU per second on the
development PC; the collector alone averaged 18.9 and 24.4 ms/s over two windows (limit: 15 ms/s, DEC-81) and
peaked at 158 to 189 MB of private bytes every 10 minutes (limit: 100 MB). Section 4 gives 25 recommendations,
each with a calculated gain; recommendations 1, 4, 7 and 8 account for about 17 ms/s. Stability: no fault is
confirmed as the one a user reported; section 5 ranks 14 candidate sources, four of them supported by measurements
or records of this PC, and section 5.4 lists what to ask the reporter.

Status: findings recorded; fixed since: P-F02 and S-F02, P-F05 in part, P-F11 (section 4.1), and the changes of items 254 to 265
([fixes report](performance-stability-fixes-2026-11-17.md)); S-F13 in part by action 38 (item 266, [ui.md](../ui.md)
§1.3: the box when the window cannot start or stops; open: a driver reset that makes no buffer swap or make-current
fail is not detected, [pending note](performance-stability-pending-2026-11-17.md) item 266).
Decided: Q1, Q4, Q5 and Q6 (section 7); open: Q2 and Q3.

As of: 2026-11-15 (measurements 2026-11-14 22:49 UTC to 2026-11-15 00:20 UTC on the development PC; code at
604015bc; installed package 0.2.4).

## 1. Scope and method

- Scope: Perfy's own code in `crates/` (about 265 000 lines outside test files) and how it uses its dependencies
  (SQLite settings, egui repaint and painting calls, PDH, D3DKMT, vendor GPU libraries, PawnIO). The code of the
  dependencies was not audited. The per-commit gate and the test suite were not audited (items 230 to 235 measured
  and shortened them on 2026-11-12).
- Code review: 19 read-only reviews on disjoint file sets, 13 for runtime cost and 6 for risks to Windows
  stability. Each claim kept below was checked against the code or measured; estimates are marked as such.
- Measurements on the development PC (a 16-core processor, 32 logical processors, 63 GiB, Windows 11 build 26300,
  an AMD graphics card with driver 32.0.32015.7029, one SATA hard disk, one NVMe SSD, 358 processes and 7 353
  threads), not elevated:
  - M1: 0.2.4 (both services, agent, window open), raw process counters every 5 s for 10 min.
  - M2: the same for 26 min. A test run of another build track loaded the PC during M2, M5 and M9.
  - M3: CPU per thread from `QueryThreadCycleTime` over 93 s, for the installed window and agent (processes of
    the signed-in user; the services' threads cannot be named without elevation).
  - M4: a release console host of 604015bc (`perfy-collector --console --source native`, 255 series, 283 with
    the label series) on a new data directory: CPU per named thread over 183 s without a client and 93 s with
    one window.
  - M5: `slow_native_providers_cpu_per_sample` (optimised build with debug assertions).
  - M6: the store benchmarks `slow_bench_*` (release).
  - M7: a release window of 604015bc with a pass counter, on the console host of M4, with its own preferences
    folder: passes per second, time per pass, CPU per thread, private bytes.
  - M8: a headless harness (egui_kittest) on the live data of M4, one frame per second and the frame after it,
    with scope timers in 20 functions.
  - M9: the same benchmarks built with thin LTO and with fat LTO and one codegen unit.
  - M10: three prototypes and scratch tests (connection open time, stage rows left by a seal, log bytes per
    commit).
  - Windows event logs of the last 30 days and `perfy export` of stored series, for section 5.
- Not measured: a laptop, an NVIDIA or Intel GPU, a PC with less than 16 logical processors, a hard disk as system
  drive, Modern Standby. The installed service's data directory cannot be read without elevation, so its database
  size is inferred from its read volumes.
- Severity scale: [report-style.md](../../dev/report-style.md) §6. A performance finding is Major when a limit of
  the plan (DEC-39, DEC-81) is exceeded.

## 2. Measured baseline

CPU in ms per second of wall time; memory in private bytes.

| Process | M1 mean (10 min) | M2 mean (26 min, PC loaded) | Memory | Notes |
|---|---:|---:|---|---|
| `perfy-collector` (service) | 18.9 | 24.4 | 70 to 189 MB | 11.6 (M1) and 12.8 (M2) outside the bursts of P-F01 and P-F07 |
| `perfy.exe` (window, page not known) | 9.2 | 8.6 | 195.5 MB | 14.0 to 15.2 ms/s for the test window on Now (M7) |
| `perfy-broker` | 0.3 | 0.4 | 4.2 MB | |
| helper (PawnIO) | 2.7 | 2.5 | 8.1 MB | 263 device-control calls per second |
| helper (Ryzen Master) | 0.8 | 0.9 | 2.6 MB | |
| `perfy-agent` worker | 2.2 | 2.6 | 9.7 MB | 2.65 by thread cycles (M3) |
| `perfy-agent` supervisor | 0.3 | 0.2 | 1.4 MB | |
| Sum | 34.4 | 39.5 | | 3.4 % and 4.0 % of one logical processor |

Collector, by thread (M4, console host, 604015bc):

| Thread | No client | One window | What it does |
|---|---:|---:|---|
| `perfy-fast-lane` | 8.23 | 9.25 | the 1 s providers |
| `perfy-assembler` | 1.02 | 1.05 | 43 wake-ups/s on a 20 ms time-out |
| `perfy-slow-emi` | 0.54 | 0.50 | one 0.31 ms read per second, 31 wake-ups/s |
| six other slow lanes | 1.19 | 1.08 | 0.17 to 0.21 each, 15 wake-ups/s each; their own work is below 0.07 in total |
| `main` | 0.40 | 0.41 | 50 ms sleep loop |
| `perfy-writer` | 0.25 | 0.23 | stage commits |
| `perfy-relabel` | 0.11 | 0.13 | 100 ms sleep loop, nothing to do |
| `perfy-analytics` | 0.11 | 0.11 | the online classifier |
| `perfy-pipe-accept` | 0.10 | 0.10 | 50 ms wait loop |
| four `perfy-query-*` | 0 | 0.81 | the window's 5 s refresh |
| `perfy-pipe-conn` | 0 | 0.20 | 50 ms wait loop per connection |
| Total | 11.95 | 14.26 | private bytes 13.5 and 22.0 MB (new store) |

CPU per `sample()` (M5): processes 6.08 ms, gpu 1.08, cpu 0.57, cpu power 0.31, self-cost 0.23, disk 0.19,
memory 0.14, network 0.11, wi-fi 0.07, gpu temperature 0.03 and power mode 0.03 (each once per second, 8.8 ms/s
together); nvme 0.28 per 30 s, disk fill 0.41 per 60 s, ata 0.44 per 10 min, battery 0.07 and thermal zones 0.04
per 5 s.

Window (M7, Now page, 283 series, 15-minute rings): 2.9 to 3.1 passes per second at 2.9 to 3.3 ms each; main
thread 11.5 to 12.6 ms/s, four threads of the AMD OpenGL driver 2.3 to 2.4 ms/s, source thread 0.19 ms/s (14.0
and 15.2 ms/s in two runs). Minimized: 0.8 ms/s (main thread 0.61, source thread 0.20). Frame cost per page (M8,
pass and tessellation; the frame one second after the last one, then the frame right after it): Now 5.66
and 4.29 ms; Components 3.79 and 2.34; Measurements 2.62 and 1.90; Sensors & coverage 2.52 and 1.67; Bottlenecks
1.47 and 0.78; Advice 1.13 and 0.56; Settings 1.13 and 0.51; Learn 0.93 and 0.41; Compare 0.70 and 0.20;
Sessions & events 0.66 and 0.22 (1280 x 900; at 2560 x 1360 each value is within 16 % of these).

## 3. Performance findings

### P-F01 The Advice evaluation runs every 10 minutes without condition (Major)

- Status: open.
- Location: `crates/perfy-collector/src/ipc/advice_bg.rs:213-223` (`Schedule::default`: `every` 600 s) and
  `:677-681` (`control_loop`); `crates/perfy-collector/src/workload_cmd.rs:1502-1556` (`headroom`).
- Finding: after each evaluation the next one is scheduled 600 s later whether or not a client is connected and
  whether or not its inputs changed. Each run reads whole 30-day and 7-day series into memory.
- Evidence (measured, M1 and M2, five runs): 3.3 to 4.4 s of CPU per run (2.7 s user and 0.6 s kernel in M1),
  private bytes from 70-73 MB to 158-189 MB for less than 10 s, 91 to 93 MB read in 4 KiB reads, 1.44 million
  page faults. Runs were 603 s apart; one extra run came 122 s after another. `headroom` reads `label.headroom`
  over 30 days as one vector of 32-byte points (2.59 million points, 83 MB, on a PC that is always on) on every
  run (code).
- Impact: 5.4 ms/s of the collector's mean in M1 (29 %) and 10.1 ms/s in M2 (41 %, four runs); the DEC-81 mean
  and the DEC-39 memory limit are exceeded by this job alone. On a PC with fewer and slower cores a run takes a
  larger share of one core for longer; the reads go through the file cache and reach the disk when memory is short.
- Fix: recommendations 1 to 3. Decision Q1.

### P-F02 A minimized window queues its live data without bound (Major)

- Status: fixed 2026-11-15 (item 256; section 4.1). The locations below are those of 604015bc.
- Location: `crates/perfy/src/ui/source/session.rs:738-758` (`ThreadFeed::spawn`: an unbounded
  `mpsc::channel::<Event>()` filled by the source thread) and `:793-795` (`poll` drains it);
  `crates/perfy/src/ui/app.rs:1094-1095` (`poll` is called only from `App::ui`).
- Finding: eframe runs no `ui` pass for a minimized window, so nothing reads the channel while the source thread
  keeps filling it with every live frame and with the Status, Diagnostics, Inventory and process replies of the
  5 s refresh.
- Evidence (measured, M7, real window minimized for 300 s on a 283-series host): 11 passes in 305 s; 8 group
  frames applied during that time and about 620 at the restore, in one poll of 27.9 ms; private bytes
  flat for 150 s (free heap space reused), then +2.5 MB in the next 150 s: 17 kB/s, 60 MB per hour, 1.4 GB per
  day. The memory was released after the restore.
- Impact: the window's memory grows for as long as it stays minimized, and the restore blocks the window for
  about 5.6 ms per minimized minute (8 s after one day). On a PC left for days with the window minimized this
  reaches several GB of commit charge. It is also stability candidate S-F02.
- Fix: recommendation 9.

### P-F03 Threads that wake on timers with nothing to do (Minor)

- Status: open.
- Location: `crates/perfy-collect/src/runtime.rs:1057` (supervisor, `recv_timeout` 20 ms, then a clone of every
  provider status at `:1628`); `crates/perfy-collect/src/schedule.rs:258` (every lane waits at most 100 ms);
  `crates/perfy-collector/src/host.rs:972` (50 ms sleep); `crates/perfy-collector/src/ipc/session.rs:276` and
  `agent_session.rs:215` (50 ms); `crates/perfy-win/src/pipe.rs:297` (accept, 50 ms);
  `crates/perfy-collector/src/relabel_worker.rs:707` (100 ms); `crates/perfy-agent/src/contain.rs:242-267` (six
  source threads, 100 ms), `supervisor.rs:167-181` and `crates/perfy-win/src/window.rs:173-201` (100 ms);
  `crates/perfy-broker/src/broker/pawnio_helper.rs:1201` and `rmsdk_helper.rs:324` (100 ms).
- Evidence (measured): the installed collector made 327 context switches per second (M1). In M4 the threads
  listed in section 2 that only wait cost 2.9 ms/s without a client and 3.0 ms/s with one, 24 % and 21 % of the
  process. In the agent (M3) the three source threads whose work is due every 15 s or 600 s cost 0.11 ms/s each
  (9 wake-ups per second, 11.6 µs per wake-up), and the supervisor process, whose only recurring work is two such
  loops, 0.35 ms/s.
- Impact: about 3 ms/s in the collector, 1.2 ms/s in the agent's two processes and an estimated 0.4 to 0.7 ms/s
  in the broker and its helpers; about 500 timer wake-ups per second in total, which also shortens processor idle
  periods (battery).
- Fix: recommendations 4 to 6.

### P-F04 Six driver calls for each Super I/O register (Minor)

- Status: open; the choice among the options is decision Q2.
- Location: `crates/perfy-broker/src/broker/pawnio_helper.rs:516-550` (`ec_read`, `select_and_read`) and
  `:565-595` (`read_superio`); profile `nct6687::MSI` in `crates/perfy-model/src/board.rs:183-231`.
- Finding: every 2 s each of the profile's 82 registers is read with a page-register poll, two page writes, an
  index write, a data read and a release write: 492 calls per cycle. 38 of the 82 registers serve inputs without
  a checked name (temperatures 4 to 15, voltages 5 to 7, 10 and 13 to 15).
- Evidence (measured, M1): the PawnIO helper used 2.67 ms/s, all kernel time, at 262.7 device-control calls per
  second: 10.2 µs per call.
- Impact: the largest cost outside the collector and the window; the ISA bus mutex is held for the whole cycle.
- Fix: recommendation 7.

### P-F05 The window draws each batch of live data twice, and once more per second (Minor)

- Status: fixed in part 2026-11-15 (item 256; section 4.1): the feed's repaint request. Open: the 1 s timer, and
  the passes of a covered window. The locations below are those of 604015bc.
- Location: `crates/perfy/src/ui/mod.rs:251-254` (the feed's wake calls `ctx.request_repaint()`);
  `crates/perfy/src/ui/app.rs:1097` (`request_repaint_after(REPAINT_PERIOD)`, 1 s).
- Finding: egui 0.36.2 turns a repaint request without delay into two passes ("Each request results in two
  repaints", its `context.rs:139`); a request with a delay gives one. Each pass also re-arms the 1 s timer. The
  window state is not consulted: a covered window is drawn at the same rate (code; not measured).
- Evidence (measured, M7): 2.9 to 3.1 passes per second on a visible window with one data batch per second;
  main thread 11.5 to 12.6 ms/s. A minimized window ran 11 passes in 305 s and used 0.8 ms/s.
- Impact: two of three passes show the same data as the pass before them.
- Fix: recommendations 8 and 9.

### P-F06 Each pass of the Now page recomputes data that changes once a second or less (Minor)

- Status: open.
- Location and evidence (measured, M8, µs per pass at one pass per second; inclusive times, nested items
  overlap): `power_tile::tile` 323 (of which `power::ring_estimates` 251 and `power::sources` 61); `strip::tiles`
  326; `live::unit_width` 258 in 185 calls and `live::line_height` 51 in 245 calls; `FormatProfile::quantity` 247
  in 492 calls; `tile::draw_chart` 236 in 7 calls; `Model::cpu_facts` 233 in 13 calls;
  `pages::support::now_line` 218; `cards::absent_sources` 196 in 9 calls; `DeviceNames::from_snapshot` 152 in 9.5
  calls; `App::top_bar` 132; `Topology::from_keys` 84 in 4 calls; `Model::ring_stats` 70 in 71 calls.
- Finding: about 2.2 ms of the 5.66 ms pass (and 2.1 ms of the 4.29 ms second pass) is spent in these functions.
  Their inputs change only when the catalogue or the inventory changes (CPU facts, topology, device names,
  hardware-support line, absent sources: 0.9 ms), when the font or number style changes (widths: 0.3 ms) or once
  per second (tiles, power estimate, charts: 0.9 ms).
- Impact: with P-F05, 14.2 ms per second in the harness and 11.5 ms/s measured on the main thread.
- Fix: recommendation 10. Components (`Model::ring_stats` 194 µs in 225 calls, `quantity` 243 µs in 702 calls)
  and Sensors & coverage (`sources::disagreements` 204 µs, `support::Input::from_model` 108 µs) gain from the same
  caches.

### P-F07 Three scans of the raw chunk table every 10 minutes (Minor)

- Status: open.
- Location: `crates/perfy-store/src/stats.rs:172-244` (`efficiency`) and `:330` (`history_profile`);
  `crates/perfy-collector/src/ipc/handlers.rs` (`StoredTotals`); `crates/perfy-collector/src/settings_control.rs:304`.
- Finding: the Diagnostics totals call `efficiency` once and the Settings history profile calls it twice; each
  call scans `raw_chunk` for its sums.
- Evidence (measured, M2): every 600 s one burst of 141 MB of reads and one of 283 MB about 100 s later, 0.31 and
  0.33 s of CPU: 424 MB read and 0.64 s per 10 minutes (1.07 ms/s). 1 902 MB were read in the 26 minutes of M2,
  including P-F01.
- Fix: recommendation 11.

### P-F08 The `GPU Engine` counter is collected twice per second (Minor)

- Status: open.
- Location: `crates/perfy-collect/src/providers/process_gpu.rs:181-209` and
  `crates/perfy-collect/src/providers/gpu.rs:858-859, 1058-1073`: two PDH queries on
  `\GPU Engine(*)\Utilization Percentage`, both on the 1 s lane.
- Evidence: code (two reviews found it independently). One collection costs 0.44 to 0.56 ms
  ([sensors.md](../sensors.md) §5.2) and 0.82 ms inside the process provider ([overhead.md](../../dev/overhead.md)
  §7); the GPU provider costs 1.08 ms per sample (M5).
- Fix: recommendation 12.

### P-F09 Stage rows that hold a tick of a slow group stay until the daily seal (Minor)

- Status: open.
- Location: `crates/perfy-store/src/writer.rs:719-733` (a row is deleted only when every group in it is sealed);
  `crates/perfy-store/src/seal.rs:23-32` (groups slower than 1.4 s seal daily).
- Evidence (measured, M10, 280 series): 10 minutes before and after a 4 h boundary, the seal deleted 100 of 100
  earlier rows without a slow group, 0 of 100 with a 2 s group, 0 of 119 with a 5 s group and 80 of 100 with a
  30 s group. The Super I/O group (2 s), the DIMM, battery and thermal-zone groups (5 s) are such groups.
- Impact: up to 14 400 rows (43 MB of blobs at 2 971 B per row, one 4 KiB page or more each) late in the UTC day
  instead of 2 400; a service start replays them all; each store request reads the stage index; the seal at
  00:00 UTC deletes them in one transaction and the nightly vacuum moves the freed pages.
- Fix: recommendation 13.

### P-F10 Each 5 s commit rewrites the last-sample time of every series (Minor)

- Status: open.
- Location: `crates/perfy-store/src/writer.rs:583-589` and `crates/perfy-store/src/catalogue.rs:252-269`
  (`extend_spans`); `crates/perfy-store/src/proc_catalogue.rs:179-207` (one prepared statement per process
  instance).
- Evidence (measured, M10): one commit of 6 ticks wrote 33.5 kB of log with the span updates and 17.0 kB without
  (280 series), 39.1 and 18.5 kB (400 series); 1.91 and 1.30 ms per commit. The installed collector wrote 20.1
  (M1) and 31.9 kB/s (M2), 1.7 to 2.8 GB per day, for a stage payload of 3 to 4 kB per commit.
- Fix: recommendation 14.

### P-F11 Every store connection rebuilds a reference schema (Minor)

- Status: fixed 2026-11-15 (item 258; section 4.1). The locations below are those of 604015bc.
- Location: `crates/perfy-store/src/db.rs:513-532` (`check_objects` opens an in-memory database and runs the
  whole schema at each `open`); `crates/perfy-collector/src/ipc/handlers.rs:715-723` opens one connection per
  request.
- Evidence (measured, M10): a read-only open takes 1.12 ms (median of 400); 0.47 ms with the expected objects
  kept in a `OnceLock`.
- Fix: recommendation 15.

### P-F12 The window's 5 s refresh re-reads unchanged data (Minor)

- Status: open.
- Location: `crates/perfy-collector/src/ipc/handlers.rs:760-775` (`catalog` loads every series row to count them,
  then usually answers `Unchanged`) and `:513-532` (`inventory` reads and rebuilds the last snapshot).
- Evidence (measured, M4): the four query threads used 0.81 ms/s and the connection thread 0.20 ms/s with one
  window.
- Fix: recommendation 16.

### Other performance findings

| ID | Severity | Finding | Location | Basis |
|---|---|---|---|---|
| P-F13 | Minor | A raw read inside the open block still fetches and decodes the day's last sealed block, then drops it | `perfy-store/src/reader.rs:197-244` | code; a 4 h chunk decodes in 0.18 ms (M6) |
| P-F14 | Minor | Rollup tiers recompute the current UTC day from raw samples for each series and request; gap causes run two scans of the event table per series; a query prepares 4 to 9 statements per series, none cached | `perfy-store/src/query.rs:273-288`, `view.rs:337`, `query.rs:172-260` | code; estimates |
| P-F15 | Minor | Label readers decode every label series and build one map entry per second; the History limiter line asks a whole Timeline every 10 or 60 s; Compare reads the catalogue and all label series once per unit | `perfy-collector/src/timeline.rs:55-93`, `ipc/timeline_wire.rs:404-428`, `compare_cmd.rs:243-288`, `perfy-store/src/label_rollup.rs:130` | code; estimates |
| P-F16 | Minor | Process provider: two hash operations per thread per tick on maps rebuilt each second; self-cost takes a thread snapshot of its own process each second; PDH array reads probe the size, allocate a zeroed buffer and two strings per instance | `perfy-collect/src/providers/process.rs:279-297`, `self_cost.rs:257`, `perfy-win/src/pdh.rs:273-345`, `bytes.rs:82-93` | code; estimated 0.7 to 1.4 ms/s together |
| P-F17 | Minor | Agent sources: the AIO cooler read is issued and cancelled 10 times per second; each foreground change allocates 1 MiB and takes a full process snapshot, every second while the lookup fails; ADLX interfaces are re-acquired and five unused getters called at every read | `perfy-win/src/hid.rs:187-243`, `perfy-agent/src/sources.rs:340-356`, `perfy-gpu-amd/src/monitor.rs:214-225` | code; the `gpu` thread uses 1.26 ms/s and `cooler` 0.37 ms/s (M3) |
| P-F18 | Minor | The window process holds 182 to 238 MB, 220 MB one second after its start; a headless process with the same model and every page drawn holds 34.6 MB | M7, M8 | measured; the difference is in the OpenGL stack (AMD driver image 80.5 MB, four driver threads); decision Q3 |
| P-F19 | Minor | Seal and daily job on the writer thread: chunk encoding divides every residual, also by 1, and decodes each column twice; the daily job has no time budget (322 ms for 50 series in M6, about 2.6 s at 400); the process aggregate decodes a whole 4 h block; a blob rewrite after an upgrade loads 256 blobs at once | `perfy-store/src/for64.rs:131-144`, `jobs.rs:234-259`, `proc_jobs.rs:55-115`, `migrate.rs:577-618` | code; estimates |
| P-F20 | Minor | The relabel decodes every input block once per 30-minute slice (8 times per 4 h block, about 50 times per compacted day) | `perfy-collector/src/relabel.rs:382-399` | code; estimate |
| P-F21 | Minor | Other pages recompute per pass what changes per answer: Timeline clones the reply and rebuilds lanes (up to 4 096 runs), History recomputes scales, legend widths and gap lists and draws dashed lines one shape per dash, Sessions lays out every row, Advice and Compare re-derive the reply | `perfy/src/ui/pages/timeline.rs:2402-2491`, `ui/lanes.rs:387-424`, `pages/history/chart.rs:1218-1241`, `legend.rs:474`, `pages/sessions.rs:820-883`, `pages/advice.rs:858-873, 1243` | code; page totals measured (section 2) |
| P-F22 | Info | The online classifier costs 0.11 ms/s (M4). Its label keys are rebuilt and searched in the catalogue each second, and a user application map would be folded again at every lookup (no cost while the map is empty) | `perfy-analyze/src/record.rs:202-276`, `inventory.rs:396-427` | measured total; code |
| P-F23 | Info | Link-time optimisation: thin LTO lowers the Now pass by 7 % and fat LTO with one codegen unit by 10 % (M9); the store benchmarks move by less than their spread; a release build takes 49, 78 and 215 s | `Cargo.toml` `[profile.release]` | measured |
| P-F24 | Info | Measured and found small: the second D3DKMT temperature query per GPU and tick (0.03 ms per sample in M5, against 0.66 ms recorded in October); the window's followed-drive choice (45 to 56 µs per group frame, 0.1 ms/s, M7) | `perfy-collector/src/agent_gpu.rs:52-73`, `perfy/src/ui/model.rs:1533-1555` | measured; no action |

## 4. Recommendations with calculated gains

Gains are in ms of CPU per second unless stated. "Measured" names the measurement the calculation starts from;
"estimated" marks a unit cost or a count that was not measured.

| # | Change | Finding | Calculated gain | Basis |
|---|---|---|---|---|
| 1 | Evaluate Advice on request and when its inputs change (a session or episode ended, inventory, configuration, relabel, daily job), with a fallback period of 60 min instead of 10 (Q1) | P-F01 | Collector mean -4.0: today 143 runs/day x 3.3 s = 472 s/day = 5.4; after, at most 24 fallback runs and an assumed 12 event runs: 36 x 3.3 s = 119 s/day = 1.4. All 5.4 while no client is connected if the fallback also needs a client. Memory peaks from 143 to at most 36 per day | measured cost per run (M1); assumed event count |
| 2 | The evaluation reads one UTC day at a time (headroom, SoC voltage, D4) and reuses its buffers | P-F01 | Private-bytes peak from +88 to +119 MB to an estimated +10 to +25 MB (one day of 1 Hz points is 2.8 MB per series); page faults per run from 1.44 million to an estimated 0.1 to 0.2 million; -0.2 to -0.5 s per run | measured peak; estimated result |
| 3 | Keep the stress-tool hours of sealed process blocks across runs; read label series by column and only those a caller uses; one read per series and day instead of one per hour slice | P-F01, P-F15 | -0.9 to -1.3 s of the 3.3 s per run (0.3-0.5 + 0.3-0.5 + 0.13-0.3); with 1: 36 x 2.2 s = 79 s/day = 0.9 | estimated (reviews), on the measured run time |
| 4 | Collector threads wait for an event or their next deadline: supervisor, lanes, host loop, relabel, pipe accept and connections | P-F03 | -2.9 without a client, -3.0 with one window: assembler 1.02 to an estimated 0.1; six slow lanes 1.19 to 0.07; EMI lane 0.54 to 0.31; main 0.40 to 0.02; relabel 0.11 and accept 0.10 to 0; connection 0.20 to 0.03 | measured per thread (M4) |
| 5 | Agent: each source waits until its next due time; a stop event replaces the 100 ms polls of both processes | P-F03 | -1.2 to -1.3 of 3.0: three threads with nothing due 0.11 each (0.32); four threads lose 9 of 10 wake-ups at 11.6 µs (0.42); worker main loop 0.21 to 0.01; supervisor process 0.35 to 0.01 | measured per thread (M3) |
| 6 | Broker and helpers: wait on the pipe and a stop event; helpers sleep until the next cycle | P-F03 | -0.4 to -0.7: about 59 wake-ups per second fewer (broker 25, each helper 17) at 11.6 µs | counts from the code; unit cost measured in the agent |
| 7 | Super I/O (Q2). A: read only the 44 registers of named inputs. B: select the page once per cycle. A and B together | P-F04 | A: 228 of 492 calls per cycle, 114 calls/s x 10.2 µs = -1.16. B: 168 calls per cycle, 162 calls/s = -1.65. A and B: 92 calls per cycle, 200 calls/s = -2.04 of 2.67. The ISA mutex hold shortens by 46 %, 66 % and 81 % | measured (M1) |
| 8 | Window: live batches request a repaint after a delay (one pass), and the 1 s timer is armed only when no data arrived | P-F05 | Prototype of the first half (the feed's request delayed by 100 ms, timer unchanged): 1.4 to 1.7 passes per second; process 8.3 against 14.0-15.2 (-5.7 to -6.9): main thread 6.9, driver threads 1.1. With the timer change (one pass per second): an estimated 5.6 (main 4.6, driver 0.75, source 0.2) | measured prototype (M7); second half estimated |
| 9 | Window: drain the feed when no pass runs (eframe's `logic`), with a cap on the queue; no pass while fully covered (needs a visibility probe, winit reports none) | P-F02, P-F05 | Minimized: memory growth from 17 kB/s (1.4 GB/day) to 0; restore stall from 5.6 ms per minimized minute to 0. Covered: from 14.0-15.2 to about the minimized 0.8 | measured (M7) |
| 10 | Now page: keep catalogue- and inventory-derived data until they change, widths until the font or number style changes, tiles and the power estimate until the next data second | P-F06 | First pass of a second 5.66 to an estimated 4.4 ms (-1.2); repeated pass 4.29 to 2.2 ms (-2.1). With 8: main thread a further -1.0 to -1.1 | measured shares (M8) |
| 11 | Totals: one scan shared by Diagnostics and Settings; later, running totals kept by the writer | P-F07 | Shared scan: -283 MB read and -0.43 s per 10 min (-0.7). Running totals: -424 MB and -0.64 s per 10 min (-1.07) | measured (M2) |
| 12 | One `GPU Engine` collection per tick, shared by both providers | P-F08 | -0.5 to -0.8 | one collection: 0.44-0.56 ms and 0.82 ms (recorded measurements) |
| 13 | One stage row for the groups sealed every 4 h and one for the groups sealed daily | P-F09 | Rows late in the UTC day from 14 400 to 2 400 plus small daily rows: blobs from 43 to 7 MB; start replay and the 00:00 UTC delete divided by 6 | measured (M10) |
| 14 | Write the last-sample time at the seal, at stop and suspend and when a series stops, not at each commit | P-F10 | Log bytes per commit -49 % (280 series) to -53 % (400 series), 16.5 to 20.6 kB; an estimated -0.5 to -0.7 GB of the 1.7-2.8 GB written per day; commit 1.91 to 1.30 ms (-0.12) | measured (M10); daily volume estimated |
| 15 | Build the expected schema objects once per process | P-F11 | -0.65 ms per connection (1.12 to 0.47): -0.26 per connected window; -5.2 ms per round of 8 charts | measured prototype (M10) |
| 16 | `Catalog` answered from the writer's series count; `Inventory` from a reply kept per snapshot | P-F12 | Query threads from 0.81 to an estimated 0.25 per window (-0.55) | measured total (M4); estimated remainder |
| 17 | Skip the sealed read when the range starts inside the open block | P-F13 | -0.25 to -0.35 ms per series and request; -0.6 while a 30-series view follows the last 15 minutes | chunk decode measured (0.18 ms); rest estimated |
| 18 | Keep the current day's rollups of sealed blocks; read gap causes once per view; keep prepared statements | P-F14 | An estimated -50 ms per 30-series chart over 7 or 30 days, and -20 to -35 ms per chart at 1 000 stored events | estimated (reviews) |
| 19 | Process provider: baselines per process instance, the own-process row for self-cost, a kept PDH buffer and borrowed names | P-F16 | -0.7 to -1.4 (0.2-0.6 + 0.15-0.2 + 0.3-0.6) | estimated (reviews) |
| 20 | Agent sources: keep the AIO cooler read pending; keep the process reader and remember a failed foreground lookup; hold the ADLX interfaces | P-F17 | -0.05 to -0.15; -2 to -3 ms per foreground change; ADLX share unknown | estimated |
| 21 | Seal and daily job: no division by 1 and one decode per column; a time budget per maintenance pass; one blob at a time in the rewrite | P-F19 | -0.1 to -0.5 s per 4 h seal; frames no longer wait behind a 2.6 s job; rewrite peak from 250-370 MB to one blob | estimated; job time measured (M6) |
| 22 | Relabel: one decode per chunk and plan | P-F20 | Busy time per stored day from an estimated 8 s to 0.2 s at 200 series | estimated (review) |
| 23 | Per-answer caches on Timeline, Measurements, Sessions, Advice and Compare | P-F21 | An estimated 50 to 90 % of each page's pass (0.7 to 2.6 ms measured on this data; 5 to 10 ms estimated for a Timeline of 4 096 runs) | pass times measured (M8); shares estimated |
| 24 | Thin LTO for release packages only | P-F23 | -7 % of the window's pass (-0.3 at one pass per second); release build +29 s; collector within the spread | measured (M9) |
| 25 | Decide the window's memory limit (Q3) | P-F18 | None in bytes; the limit becomes checkable | decision |

Expected result with 1, 4 to 12, 15 and 16 (M1 conditions, test window on Now): collector 18.9 to about 9.8 ms/s
(-4.0, -3.0, -0.7, -0.65, -0.26, -0.55); window 14.0 to 8.3 ms/s with the prototype of 8, to about 5.6 with one
pass per second and about 4.5 with 10; PawnIO helper 2.7 to 1.5 (7 A) or 0.6 (7 A and B); agent 3.0 to 1.8; broker
and Ryzen Master helper 1.0 to about 0.6. Sum: 39.6 to about 18.2 ms/s (-54 %).
The process provider (6.1 ms per sample, kernel time of one `NtQuerySystemInformation` call) stays the largest
single cost; its period is DEC-81's decision and is not reopened here.

### 4.1 Done

Measured on instrumented release builds (counters of passes, polls and applied frames) on a console host of
283 series, test window on Now, the build without the change measured the same day on the same host.

| # | Done | Measured result |
|---|---|---|
| 8, the delayed request | 2026-11-15, item 256 | The data thread asks for a repaint after 100 ms for live data alone, and at once for a change of the connection or an answer to a request. Visible on Now: 1.5 to 1.9 passes per second after the first 20 s (2.5 there), against 2.6 to 4.1; process 9.0 ms/s against 14.4 to 14.5 (main thread 7.4 against 11.9 to 12.0, the three driver threads 1.4 against 2.2). Minimized: 0.99 ms/s, against 1.23 with the change of 9 alone and 1.05 before both. Open: the 1 s timer armed only when no data arrived |
| 9, the feed and its queue | 2026-11-15, item 256 (BC-2944) | The window takes its feed at every repaint request (eframe's `logic`), with or without a pass, and the feed's queue is limited to 2^21 samples (about 64 MiB; frames dropped beyond it are counted as "live frames dropped"). Minimized for 300 s: no pass, every group frame applied as it arrived (2.0 to 2.2 per second, none dropped), 0.15 to 0.26 ms/s in polls, the largest 0.37 ms; the first poll after the restore 0.26 ms. Without the change: no poll for 120 s minimized, then 346 events (250 frames) in one poll of 11.3 ms (27.9 ms after 300 s in M7). Minimized for 25 minutes with the change of 8 as well: 3 078 frames applied, none dropped; private bytes rose by 4 MB in the first 11 minutes, while the window's 15-minute live rings filled, and stayed at 176.3 to 176.4 MB for the last 12 minutes (the queue grew by 17 kB/s before, 12 MB in that time). Process while minimized 1.23 ms/s against 1.05 (the data is applied when it arrives); visible 14.5 against 14.4. Open: no pass while the window is fully covered |
| 15 | 2026-11-15, item 258 | This build's schema objects are built once per process; each open still reads the file's objects and compares them. Read-only open beside an open writer, median of 400 opens (`slow_bench_read_only_open`, release build, three runs each, the PC under other load): 0.83 to 1.04 ms against 1.60 to 1.65 (-0.6 to -0.8 ms per connection; M10 measured 1.12 to 0.47 with the prototype). A review of the diff for the service found no security issue |

## 5. Stability

A user reported an unspecified "Windows stability issue after installation". Nothing below is confirmed as that
fault. The candidates come from six code reviews and from the development PC's records; each states how to
confirm it on the reporter's PC.

### 5.1 What an installation changes

Read from `installer/perfy.wxs`, `installer/expected/tables.txt` and `crates/perfy-broker/src/setup/`: two
services with automatic (not delayed) start, `Perfy` (collector, `NT SERVICE\Perfy`) and `PerfyBroker`
(LocalSystem, feature Broker), both restarted after 5 s, 30 s and then every 60 s on failure; an HKLM Run value
that starts `perfy-agent.exe --supervise` at every logon; two event sources; `HKLM\SOFTWARE\Perfy`;
`C:\Program Files\Perfy`; `C:\ProgramData\Perfy` with protected access control; the collector's service SID in
Performance Monitor Users, and in Performance Log Users with the FrameTiming feature; a Start-menu shortcut. Not
installed: drivers, scheduled tasks, firewall rules, environment variables, shell extensions, performance
counters, per-user resources. No table entry can trigger a Windows Installer self-repair (no advertised shortcut
or feature, every key path under Program Files or HKLM).

### 5.2 Records of the development PC, 30 days to 2026-11-14

| Record | Result |
|---|---|
| Application Error, Application Hang and Windows Error Reporting events naming Perfy, PresentMon or PawnIO | 0 |
| Service Control Manager events naming Perfy | 48, all 7045 (installs and upgrades); none of 7000, 7009, 7011, 7022, 7024, 7031, 7034 |
| MsiInstaller events naming Perfy | 658 from installs, upgrades and repair tests; 5 x 11708 (failed installations, 2026-11-10 to 2026-11-12, installer development); no 1001 or 1004 (self-repair) |
| Bugchecks | 1: 0x116 (VIDEO_TDR_FAILURE) on 2026-11-03, see S-F01. Display 4101: 0; LiveKernelEvent reports: 0; WHEA-Logger: 0 |
| Storage | stornvme 129: 0; storahci 129: 0; disk 51: 80 and disk 153: 8, all on a third disk number that is not one of the two fixed disks, each burst within one second (a disk attached for a short time; Perfy sends no health command to USB or virtual disks) |
| Sleep | 6 sleep and resume cycles; no service failure event after them |
| Application log, source Perfy | 67 events, none an error: 31 starts, 30 stops, 6 settings changes |
| Application log, source PerfyBroker | 11 581 events, all from state changes of the helpers: the Ryzen Master helper started 557 times, entered CrashLoop 360 times, reported values that are not readings 811 times and an SDK error 413 times, and found `Global\Access_PCI` held for its whole wait 5 007 times; the PawnIO helper started 32 times |
| Agent log, 2026-10-17 to 2026-11-14 | 4 vendor GPU calls blocked for more than 30 s: 2 across a sleep, 1 for 87 s during a display driver update, 1 for 55 s in the event of S-F01 |
| Hard disk | 132 of 132 ATA health reads answered over 22 h, see S-F08 |

### 5.3 Candidates

Ordered by severity, then by how well they are supported. "Confirm" names what to look at on the reporter's PC.

#### S-F01 GPU sources call the driver every second, during and after a driver hang (Major)

- Status: open; cause of the development PC's bugcheck not established.
- Location: `crates/perfy-agent/src/gpu.rs:586-591` (`GpuSource::poll`) and `:62` (`RETRY_FAILED`, 5 s);
  `crates/perfy-gpu-amd/src/monitor.rs:214-225`; `crates/perfy-collect/src/providers/gpu.rs:1233-1253`
  (`GpuTemperature::sample`) and `:51` (`REINVENTORY_TICKS`, 30); `crates/perfy-agent/src/supervisor.rs:104-126`.
- Finding: per GPU and second the agent calls ADLX and ADL (or NVML) and the collector calls D3DKMT and collects
  the PDH GPU counters twice, from sign-in, whether or not the window is open. Nothing pauses these reads when the
  session is locked, the display is off, a read was slow or the driver is being reset. After a failed read the
  agent re-initialises the vendor library every 5 s; at resume it does so at once; a native fault in a vendor
  library ends the worker, which the supervisor restarts without limit (1 s doubling to 60 s).
- Evidence (development PC, 2026-11-03, times in UTC; stored series through `perfy export`, the agent's log, the
  System log): GPU idle before the event (0 % load, 28 °C, 11 to 12 W). 16:24:22 to
  16:24:24: dedicated GPU memory in use falls from 3 662 MB to 45 MB. 16:24:23: last ADLX and ADL readings.
  16:24:35 to 16:24:39: no sample from the collector's 1 s lane; D3DKMT temperature invalid from 16:24:35.
  16:24:52: agent log "source gpu: poll() did not return within 30000 ms", so its vendor call had been blocked
  since 16:24:22. 16:25:17: "the hung poll() returned". 16:25:20: D3DKMT temperature valid again. 16:25:21: last
  stored sample (commits every 5 s). 16:25:47: kernel start of the next boot; bugcheck 0x116 recorded. If the
  read that returned at 16:25:17 failed, the agent's re-initialisation of the vendor library was due at 16:25:22
  (inferred from `RETRY_FAILED`; not logged). This is one event in 30 days of continuous use; the order of events
  is consistent with Perfy's calls contributing to a failed driver recovery and does not prove it. The agent's
  log holds three more blocked vendor calls in four weeks: two in flight across a sleep (2026-11-02, 2026-11-05)
  and one for 87 s while a display driver update replaced the driver (2026-11-05); the collector's 1 s lane
  stalled for 3 to 8 s four times during that update.
- Impact: Perfy's sources keep calling a driver that hangs or is being reset, and re-open it within seconds.
  Whether this can turn a recoverable driver time-out into a failed recovery is not established. Periodic stutter
  from 1 Hz sensor reads is reported for some drivers *(unverified)*.
- Confirm: bugcheck code (0x116, 0x119) or Display 4101 and LiveKernelEvent 141 or 117 in Reliability Monitor;
  `%LOCALAPPDATA%\Perfy\logs`: "source gpu: poll() did not return"; GPU model and driver version; whether the
  problem stops with `[vendors] adlx = "off"` in the collector's configuration and with the service stopped.
- Fix: action 26.

#### S-F02 The window's memory grows while it is minimized (Major)

- Status: fixed 2026-11-15 (item 256; section 4.1), in the builds after 0.2.4. Measured in 0.2.4 (P-F02): 17 kB/s,
  1.4 GB per day, released at restore after a block of 5.6 ms per minimized minute.
- Impact: a PC left for days with the Perfy window minimized loses several GB of commit charge; other programs
  can then fail to allocate, and the restored window does not respond for seconds (about one minute after a week).
- Confirm: private bytes of `perfy.exe` in Task Manager (Details, "Commit size"); whether the window stays
  minimized; whether the problem stops when the window is closed (the services keep recording).
- Fix: action 27 (recommendation 9).

#### S-F03 Hardware access by the broker is selected by default and has no board or chassis check (Major)

- Status: open.
- Location: `installer/perfy.wxs:713-720` (the "Hardware sensors" box is ticked on a first install when PawnIO or,
  on an AMD CPU, AMD's SDK is found); `crates/perfy-broker/src/broker/pawnio_helper.rs:410-425` (`Bus::Isa =>
  Ok(())`), `:469-511` (detection), `:516-550`, `:1070-1165`; `crates/perfy-broker/src/broker/supervisor.rs:655,
  1086-1100, 1172-1191`; `crates/perfy-broker/src/broker/rmsdk_helper.rs:244-256`;
  `crates/perfy-broker/src/broker/host.rs:137, 683-697`.
- Finding (code): no write reaches a data or control register, an MSR or an SMBus device, and the allow-list is
  enforced at one call site. The risks are indirect. (a) On every PC with PawnIO the helper writes 0x87, 0x87,
  0x20, 0x21 and 0xAA to the index ports 0x2E and 0x4E before the chip is identified, and probes SMBus addresses
  0x50 to 0x57 on every AMD CPU, at each start, each resume and each abandoned mutex; laptops and other vendors'
  embedded controllers are not excluded. (b) One register read is six driver calls; a helper killed between them
  (3 s without a record, a broker crash) leaves the page register selected and nothing frees it. (c) Deadlines
  count sleep time and nothing stops a helper before suspend, so every cycle runs at once at wake and a healthy
  helper can be killed as hung inside a cycle. (d) Only `GetCPUParameters` runs under the PCI mutex, and AMD's own
  SDK client is not known to take it *(unverified)*. (e) Without a matching chip the helper is restarted every 10
  minutes for ever, with the probe writes each time; with a chip whose monitor range reads 0xFF the detection
  repeats every 2 s. (f) Missing bus mutexes are created for SYSTEM and Administrators only.
- Evidence: code. On the development PC (PawnIO 2.2.0) the PawnIO part ran for weeks
  without a WHEA or service failure event. The Ryzen Master part did not run cleanly there: in 30 days the helper
  was started 557 times and reported invalid values or SDK errors 1 224 times (section 5.2), beside AMD's own
  client of the same driver.
- Impact: wrong readings or a lost write in another monitoring, fan or RGB tool; a firmware access redirected at
  sleep or wake is possible and not proven.
- Confirm: `sc query PerfyBroker`; Application log, source `PerfyBroker` ("Running after a passed side-effect
  check", "Hung", "CrashLoop"); chassis type and board vendor; other monitoring, fan and RGB tools; whether the
  problem follows sleep; whether it stops after Modify, "Hardware sensors" off.
- Fix: action 28. Decision Q4.

#### S-F04 Sampling and hardware reads continue in Modern Standby (Major on such laptops)

- Status: open; not measured (the development PC has S3 only).
- Location: `crates/perfy-win/src/suspend.rs:30-33` (only `PBT_APMSUSPEND` and `PBT_APMRESUMEAUTOMATIC`); no crate
  registers a power-setting notification; `crates/perfy-collect/src/runtime.rs:1281`;
  `crates/perfy-collect/src/providers/battery.rs:419`, `power_mode.rs:73`.
- Finding (code): on S0 low-power-idle systems the 1 s lanes, the broker's helpers, the 60 s maintenance, the 10
  minute Advice evaluation and the 5 s commit run whenever the platform is awake; services are not suspended with
  desktop applications. On laptops the battery state is asked every 5 s and the power status every second, and a
  discrete GPU is read every second without a power-state check.
- Impact: battery drain and heat with the lid closed; latency spikes on firmware whose battery method is slow.
- Confirm: `powercfg /a`; `powercfg /sleepstudy` (perfy-collector or perfy-broker among the active processes);
  whether the drain stops with both services stopped.
- Fix: action 29.

#### S-F05 A service that cannot start is restarted every 60 s for ever (Major)

- Status: open.
- Location: `crates/perfy-broker/src/setup/plan.rs:66-67` (`RESTART_DELAYS_MS` 5, 30, 60 s; reset after 86 400 s);
  `crates/perfy-collector/src/service.rs:55-75, 295-316`; `crates/perfy-collector/src/exits.rs:168-173` (the
  limiter covers four run-time causes only); `crates/perfy-broker/src/setup/tree.rs:298-311`.
- Finding (code): start refusals, a store that cannot be opened or migrated, a taken pipe name, a panic and a
  crash all end the service with a failure, and Windows repeats the last action without limit. Each attempt
  builds every provider and may replay the stage rows; each writes a System and an Application event (about
  3 000 to 4 000 per day). Triggers: a changed access-control list on `C:\ProgramData\Perfy` (Explorer's
  "Continue" adds an entry), a damaged database, a full disk, kept data of another schema. An upgrade or a repair
  sets a disabled service back to automatic start, and an upgrade renames the whole data folder aside when its
  descriptors differ.
- Confirm: System log, Service Control Manager 7024, 7031 or 7034 for Perfy at 60 s intervals; Application log,
  source Perfy, level Error; `sc qfailure Perfy`; `C:\ProgramData\Perfy.quarantine-*`.
- Fix: action 30.

#### S-F06 The service has no free-space floor and one unbounded failure mode (Major)

- Status: open.
- Location: `crates/perfy-collector/src/host.rs:273` (the free-space check exists for the console host only);
  `crates/perfy-store/src/writer.rs:386-469` (only SQLITE_FULL is tolerated and bounded);
  `crates/perfy-store/src/jobs.rs:234-259`.
- Finding (code): the service writes until the system drive has 0 bytes free; while full it cannot release
  space. On any other commit error (I/O error, damaged page, locked file) the samples stay pending without bound
  and every frame retries; after 2^20 pending samples staging fails for good. A failing daily job is retried
  every 60 s and blocks retention.
- Impact: a full system drive, or commit charge and one core consumed by the collector.
- Confirm: free space on C:; size of `C:\ProgramData\Perfy\data\perfy.db` and its `-wal` file; private bytes and
  CPU of perfy-collector over hours; log key `store`.
- Fix: action 31.

#### Other candidates

| ID | Severity | Candidate | Conditions | Evidence | Confirm | Action |
|---|---|---|---|---|---|---|
| S-F07 | Minor | Periodic load: an Advice evaluation every 10 min (3.3 to 4.4 s of CPU, +88 to +119 MB, 91 MB read, 1.44 million page faults), 424 MB of table scans per 10 min, the first evaluation 15 s after the service starts at boot, one synchronous flush every 5 s, about 500 timer wake-ups per second | PCs with 2 to 4 cores, a hard disk or eMMC system drive, little free memory | measured (P-F01, P-F03, P-F07) | CPU, I/O read bytes and private bytes of perfy-collector peaking every 10 min; boot time with delayed start | 1 to 6, 11, 32 |
| S-F08 | Minor | Storage: the NVMe health log is read every 30 s without a power-state check; the ATA read every 10 min is skipped only for a disk Windows turned off, and keeps the 20 min idle time-out from expiring; device queries have no time-out; a newly arrived NVMe or SATA disk is read at once, and device changes are not coalesced | NVMe drives slow to wake, SATA hard disks, failing drives, docks | development PC, 22 h: every one of 132 ATA reads answered although the disk had seven stretches longer than 20 min without other I/O, up to 175 min (Windows time-out 20 min) | a symptom period of 30 s or 10 min; stornvme or storahci 129, disk 153; SMART attributes 4 and 193 | 33 |
| S-F09 | Minor | Shutdown, sleep and resume: the collector's stop has 18 s of bounded waits and three unbounded ones against 10 s of preshutdown; sleep entry is held up to 1.8 s; after a resume a provider call longer than 2 s is abandoned and more than four abandoned threads restart the service; logoff waits up to 4 s | slow disks, a relabel after an upgrade, devices slow to wake | code; no such event on the development PC | Service Control Manager 7043 or 7011; collector log "abandoned", "the host restarts" | 34 |
| S-F10 | Minor | Frame capture: PresentMon is started with an ETW session against any foreground process that uses 30 % of the 3D engine, 2 s after it takes the foreground; the agent opens a query handle on the foreground process; a session can stay after a collector crash | games with anti-cheat; feature FrameTiming | code | game and anti-cheat message; `logman query -ets` shows `Perfy_PM` | 35 |
| S-F11 | Minor | Agent: without a listed cooler every HID interface is opened once a minute; a tool that needs the cooler exclusively fails while the agent holds it | Bluetooth or selectively suspended HID devices; cooler vendor software | code | a peripheral reacting once a minute; stops when the agent is closed | 36 |
| S-F12 | Minor | Installer: programs holding Perfy files are closed by Restart Manager (`MSIRMSHUTDOWN=1`); a silent run without `/norestart` can restart Windows; the state after a rolled-back upgrade is untested (MSI-T3 over an installed product); a removal can be refused; images are unsigned | upgrades with another user signed in, silent deployment, Smart App Control | code; 5 failed installations on the development PC during installer work | MsiInstaller 11708, 1038, 1005; RestartManager 10005, 10006, 10010; CodeIntegrity 3077 | 37 |
| S-F13 | Minor | Window: a failed OpenGL context creation is written to an output nobody sees; nothing handles a lost context after a driver reset | Remote Desktop, virtual machines, after a driver reset | code | `perfy.exe ui` from a terminal | 38 |
| S-F14 | Info | A clock set more than 30 days ahead during a maintenance pass seals and deletes raw data and blocks recording until that date; the broker writes one event per admitted connection; the device-event list is never trimmed; machine PATH folders are opened hourly | date changed by hand; a refused broker record | code | no new data while sources are Ok; Application log volume | none proposed now |

### 5.4 Questions for the reporter

1. What happens: a blue screen (which stop code), a freeze, stutter, a black screen, a slow boot or shutdown, a
   failed sleep or wake, battery drain, another program failing, disk noise? When, and with which period (1 s,
   30 s, 10 min, after sleep, after days)?
2. The PC: laptop or desktop, CPU, GPU and driver version, board vendor, RAM, system drive type and free space,
   hard disks and USB enclosures.
3. Which Perfy features are installed (Hardware sensors, Frame timing), and is PawnIO or AMD's SDK present?
4. Other monitoring, fan, RGB or overlay tools, and anti-cheat games.
5. Is the Perfy window left open or minimized for days?
6. Does the problem stop (a) with the window closed, (b) with the agent ended, (c) with `PerfyBroker` stopped,
   (d) with `Perfy` stopped? Each step removes one group of candidates: S-F02 and S-F13; S-F01 in part and
   S-F11; S-F03; the rest.
7. Reliability Monitor's entries for the days concerned, and the System log filtered on Service Control Manager,
   Display, disk, stornvme, Kernel-Power and BugCheck.

## 6. Actions

Performance actions are the recommendations 1 to 25 of section 4. Stability actions:

| # | Action | Candidate |
|---|---|---|
| 26 | GPU sources: after a slow or failed read, stop every GPU read (ADLX, ADL, NVML, D3DKMT) for a settle period with back-off, and never re-initialise a vendor library within it; one sensor path per GPU; pause while the session is locked or the display is off; close vendor sessions at suspend and reopen 10 to 30 s after resume; a crash budget for the agent worker | S-F01 |
| 27 | Window: recommendation 9 | S-F02 |
| 28 | Broker: the "Hardware sensors" box unchecked by default (Q4); a board and chassis check before the first port write; helpers stopped at suspend and deadlines rebased at resume; a stop request before a kill; no restart loop without a device; per-bus failure counters | S-F03 |
| 29 | Power: register for display-state and standby notifications; on S0 low-power-idle systems hold sampling, Advice, maintenance and the broker's reads while the display is off; battery state on notifications | S-F04 |
| 30 | Service start: count failed starts and, after three, stay up without recording and report the reason; move a damaged database aside; report a quarantined data folder | S-F05 |
| 31 | Store: a free-space floor (stop staging and delete the oldest raw days early); a bound and a back-off for every commit failure; retention independent of the earlier job steps | S-F06 |
| 32 | Start: delayed automatic start; the first Advice evaluation and maintenance minutes after the start; background I/O priority for the evaluation | S-F07 |
| 33 | Storage: NVMe health every few minutes and only in D0; ATA health only when the disk had I/O since the last read, otherwise hourly (Q6); a deadline and cancellation for device queries; device changes coalesced over 2 s | S-F08 |
| 34 | Lifecycle: one deadline for the whole stop, final commit first, helpers stopped in parallel; a grace period for the watchdog after resume | S-F09 |
| 35 | Frame capture: an opt-out per game and a default deny-list; the session stopped on every exit path | S-F10 |
| 36 | Agent: filter HID interfaces by vendor and product in the path before opening; a setting that turns the cooler source off | S-F11 |
| 37 | Installer: refuse an install while a restart is pending; run MSI-T3 over an installed product; document `/norestart` | S-F12 |
| 38 | Window: a message box when the window cannot start; detect a lost context | S-F13 |
| 39 | Ask the reporter the questions of 5.4 | all |
| 40 | Measure on a laptop with Modern Standby and hybrid graphics, and on a PC with four cores and a hard disk as system drive | S-F04, S-F07 |

## 7. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q1 | How often is Advice evaluated? | A: on request and on change, 60 min fallback while a client is connected. B: every 10 min, only while a client is connected. C: as today | A |
| Q2 | Super I/O read cost | A: read only named inputs (38 fewer registers; "Board temp4" to "temp15" and seven voltages leave the catalogue). B: one page selection per cycle (changes the per-read coexistence check; needs a hardware-safety review and a staged hardware run). C: A and B. D: as today | A now; B after its review |
| Q3 | Does the 100 MB limit of DEC-39 apply to the window? | A: record the measured split (35 MB own, the rest in the OpenGL stack) and set a separate limit for the window. B: keep 100 MB and evaluate another renderer against the dependency policy | A |
| Q4 | Is "Hardware sensors" ticked by default when PawnIO or AMD's SDK is found? | A: unchecked by default, with a note on shared buses. B: as today | A |
| Q5 | GPU sensor reads | A: pause when locked or display off, settle after a failure, slow sensors (temperature, power, fan) every 2 to 5 s. B: 1 Hz always, with the settle only | A |
| Q6 | Disk health cadence | A: NVMe every 5 min, ATA only after I/O or hourly. B: as today (30 s and 10 min) | A |

Decided 2026-11-15: Q1 option A (DEC-215); Q4 option B, Q5 option B and Q6 option B (DEC-216: no sensor is
read less often, no healthy source is paused, the installer default stays). Q2 and Q3 are open.

## 8. Evidence appendix

- M1 and M2: `Win32_PerfRawData_PerfProc_Process` filtered on `Name LIKE 'perfy%'`, every 5 s; CPU from
  `PercentProcessorTime` (100 ns units). Collector bursts in M2 (start of interval, CPU in the interval, private
  bytes, MB read, page faults): 67 s 1.42 s 189 MB 58 MB 0.55 M; 72 s 1.92 s 33 MB 0.89 M; 670 s 1.97 s 189 MB
  61 MB 0.60 M; 676 s 2.16 s 30 MB 0.85 M; 792 s 0.91 s 158 MB 36 MB 0.21 M; 797 s 3.50 s 57 MB 1.24 M; 1 393 s
  1.66 s 186 MB 58 MB 0.51 M; 1 398 s 2.27 s 35 MB 0.95 M. Scans: 204 to 209 s 141 MB; 310 s 282 MB; 807 s
  141 MB; 909 s 283 MB; 1 408 s 142 MB; 1 515 s 283 MB.
- M3, M4, M7: `QueryThreadCycleTime` per thread at the start and the end of the window, over the nominal 4 300 MHz;
  thread names from `GetThreadDescription`; the module of each thread's start address for the unnamed threads of
  the window (four in `atio6axx.dll`).
- M7: the real window was found by its class and title: the process has a second visible top-level window
  (`Winit Thread Event Target`), which .NET can return as the main window. Two early runs addressed that
  window and are not used. Window memory while minimized (s, MB): 0 182.2; 60 181.8; 150 181.8; 180 182.1; 210
  182.8; 240 183.4; 270 183.8; 300 184.3.
- M9 (median of three interleaved runs, ms): Now first pass 2.15 (baseline), 2.00 (thin), 1.94 (fat, one codegen
  unit) in a tight loop; Components 1.67, 1.53, 1.57; Sensors & coverage 0.57, 0.55, 0.54; day compaction of 50
  series 222, 195, 180; chunk decode of one day 0.69, 0.70, 0.55; stage commit 1.35, 1.56, 2.25 (flush time).
  Executable sizes: `perfy.exe` 14.6, 15.0, 14.1 MB; `perfy-collector.exe` 10.6, 10.7, 10.3 MB.
- M10: `perfy_store::db::open` read-only, 400 runs, median 1.117 ms and 0.472 ms. Stage rows: section P-F09. Log
  bytes: `perfy.db-wal` growth over 100 commits with `wal_autocheckpoint` 0.
- S-F08: `perfy export --metric disk.temp --metric disk.busy` from 2026-11-14T00:00Z to 22:00Z; a second counts
  as active above 0.5 % busy; 38 active seconds outside the health reads.
- The measurement scripts and the instrumented sources were scratch files outside the repository.
