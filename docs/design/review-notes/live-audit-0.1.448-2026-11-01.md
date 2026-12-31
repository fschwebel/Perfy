# Live UI audit of 0.1.448, 2026-11-01

Live audit of Perfy 0.1.448 (1a8e76f) through the real window, captured off screen against the installed
service, with export and report cross-checks, read a second time. Four Major findings: the collector's own CPU time is
stored 66 to 142 times too high since the PC woke from a 12-day sleep (LE-01); the live classifier never receives the
agent's GPU series, so the GPU power tag of #79 is never stored live (LE-02); Advice raises a false alert "Resizable BAR
is off again" (LE-03); Compare calls one game and one compile "Comparable" (LE-05). The classifier 7 relabel has
finished; #84 holds; the #83 seconds stored before the fix mostly stay OTHER (LE-09). 10 Minor, 15 Polish.

Status: second reading done (section Critique). The audit of 0.1.798 found 21 of LE-01 to LE-29 fixed; LE-11, LE-17,
LE-20, LE-22 and LE-29 were fixed after it (730db590, 34983aa1, 44cbdd20, 1cb23f95, 6834af74); LE-04, LE-09 and
LE-10 were not re-checked.

As of: 2026-11-01 (captures 2026-10-31T22:29:59Z-23:02:44Z and, second reading, 23:44:07Z-23:50:37Z; cross-checks
22:28Z-23:09Z and 23:20Z-23:35Z; data windows 2026-10-31 from the wake to 23:34:09Z and 2026-10-16T08:46Z-10:05Z UTC; code at
1a8e76f3; the cited files are unchanged on main at 6031a270 except `doctor.rs` (lines moved) and `health.rs` (one
line, same numbering))

## Scope and method

- Build: the worktree `Perfy-wt-n28-ms`, detached at 1a8e76f3 (the 0.1.448 package commit), its own target folder,
  `PERFY_PRODUCT_VERSION=0.1.448`, `PERFY_BUILD_COMMIT=1a8e76f`, `CARGO_BUILD_JOBS=8`,
  `cargo build --release --locked --offline -p perfy --example livecap`. The example source was copied into
  `crates/perfy/examples/livecap/` for the build only and removed; `git status` of the worktree is clean. The second
  reading added `--pipe perfy-test-<uuid>` (a console-host pipe instead of the service's) and rebuilt the same way
  (`bin/livecap2.exe`); the worktree is clean again. The window reports "This window: Perfy 0.1.448 (1a8e76f), build
  0.1.448+1a8e76f, protocol 6" and "Service: Perfy service, build 0.1.448+1a8e76f, protocol 6"; Connection: "Pipe
  Perfy.Ui.v1", "owned by NT SERVICE\Perfy, served by the Perfy service's process" (frames `r9-set-02`, `r9-set-03`).
  The tool logged the service's Hello: protocol 6, build 0.1.448+1a8e76f. The service accepted the window in all 10
  runs against it.
- Tool: `livecap`, written again (the earlier source is lost) from `crates/perfy/examples/gallery/main.rs` and
  `perfy::ui::run`; source and usage in the scratch folder `n31/audit/livecap/` (`main.rs`, `README.txt`). It builds the
  same `App` as `perfy.exe`: `ThreadFeed` over `PipeSource` on `Endpoint::service()` (or `Endpoint::console` with
  `--pipe`), `SystemClock`, `TimeZone::system()`, `PrefsStore::user_default()`. Its `Local` reads the facts through
  `SystemLocal` and refuses the agent start, "Save the report" and "Show in folder". The window is created inactive
  (`with_active(false)`: winit shows it with `SW_SHOWNOACTIVATE`), always at the bottom of the z-order, without a
  taskbar button, at (3200, 100) pt (the only monitor is 2560 x 1440 px at (0, 0)), 1600 x 1000 px at 1.5 px/pt. Real
  pointer and keyboard events are dropped in `raw_input_hook`. Script commands: `connected`, `page`, `wait`,
  `waitfor`, `shot`, `sweep`, `top`, `move`, `click`, `drag`, `gone`, `wheel`, `zoom`, `key`, `text`, `scale`, `size`,
  `range`, `save`, `log`, `quit`. Frames come from `ViewportCommand::Screenshot` and are encoded with eframe's PNG
  encoder. `APPDATA` pointed at a scratch folder; its `ui.toml` sets the dark theme and the development PC's power setting, read
  from its file without changing it. "Save the report" was not
  clicked; nothing was written outside the scratch folders.
- Runs (11 launches, 296 frames, folders `n31/audit/shots/r1` to `r10` and `r12`): r1 Settings and Now; r2 every page
  swept at 1600 px; r3 Now hovers, the game session in Sessions, Advice Inputs and the D1 evidence, the Compare result,
  the Measurements cursor; r4-r8 Bottlenecks custom range around the game, Explain of one of its seconds, Details, the
  classifier trace; r9 Local AI sessions over 30 days, then every page at a 1000 pt layout (1.6 px/pt). Second
  reading: r10 the development PC's own view, 2560 x 1350 px at 1.725 px/pt (display scale 150 % x text size 115 %, about
  1484 x 783 pt, as its maximized window), with a copy of the development PC's `ui.toml` without its `[window]` section
  (its Measurements view and range); r12 the disconnected state, `--pipe perfy-test-<uuid>` that nobody serves
  (the service was not touched). Frames were read as images, directly or as contact sheets and crops (Pillow); a
  sweep stops at the first frame identical to the previous one.
- Cross-checks: `perfy.exe report --out` (22:28:29Z, 40 614 bytes, redaction on, `cli/report-a.md`); `perfy.exe export`
  (CSV, redaction on): `self.*`, `cpu.busy`, `proc.count` for 2026-10-31T00:00-22:40Z (284 807 rows); `frame.*`,
  `gpu.*`, `label.*` for 4 min around the game (15 282 rows); `gpu.power.*` and labels for 2026-10-16T08:46-08:47:30Z;
  labels and GPU series for 2026-10-16T09:44-10:05Z (52 309 rows); `self.cpu.time` for 22:42:40-22:43:10Z and
  23:08:26-23:09:26Z; second reading: `label.workload` and `label.tags` for 2026-10-31 (18 460 rows, `crit/wl-1031.csv`).
  The collector's CPU time was also read from the raw WMI counter
  `Win32_PerfRawData_PerfProc_Process.PercentProcessorTime` (5 intervals of 5 s, one of 60 s). Process creation times
  of the Perfy processes were read through CIM (filtered to Perfy). Scripts: `n31/audit/tools/`.
- Machine state: the services Perfy and PerfyBroker had run since before a 12-day sleep (Sessions & events shows the
  sleep and the wake each in its own date's offset, UTC+02:00 before the clock change, frames `r3-sess-game-01`,
  `r9-ai-01`), and so had the agent (supervisor and worker). The machine was
  not quiet during the captures: other workflow tracks built and tested Rust code from 22:19Z (package load 18-53 % per
  5 min, SSD active time up to 100 %, also during r10). Quiet reference window: 21:31-22:20Z (load 1.0-2.1 %, no window
  connected). Display 144 DPI (150 %); Windows apps use the dark theme, so "auto" resolves to dark.
- Not reviewed frame by frame: Measurements parts 6-16 (the page bottom with the live chart moved), Sensors parts 5-16
  and Compare parts 2-16 (pixel difference to the previous part below 0.2 %: repeats), Components parts 13-15
  (repeats), most r10 frames beyond Now, Measurements and Sensors.
- Not reached: the service-down banner with the service really stopped (the disconnected state was reached through an
  unserved test pipe, r12), the agent start, a change of the alert badge, the light theme (not used on this machine).

## Checks asked for this release

| Check | Result |
|---|---|
| a. Classifier 7 relabel (DEC-153) | Finished. No relabel notice at the top of Advice (`r2-adv-01` 22:36:20Z, `r3-adv-open-01` 22:49:20Z); Inputs read shows "Classifier version 7" and no relabel line; the report says "classifier version: 7" without a relabel line; `self.relabel.busy` is 0 in every second from the wake to 22:40Z; stored seconds of 2026-10-16 carry `label.version` 7. It finished before the sleep, within about 2 h of the install *(inferred: no relabel time since the wake)*. The own-cost card shows no relabel line. |
| b. GPU power and hotspot tags (#79) | The agent reports the limits: Now's GPU block "Board power limit <L> W", "Hotspot limit 110.0 °C" (`r9-now-03`, `r10-now-02`, also idle); export: `gpu.power.limit` L and `gpu.temp.hotspot.limit` 110 °C (source adlx) in every second of the game. One game since the install: 2026-10-31 (96 s, GPU-limited 98 %). Board power was at or above 0.97 x L in 91 of 96 s, but no stored second carries the power tag: the live classifier never receives the agent's series (LE-02; the agent's sources started 20.8 min after the service, `r2-sens-04`); the relabelled seconds of 2026-10-16T08:46Z carry it (59 of 59). Hotspot 65-83 °C against 110 °C: no thermal tag expected, none stored. |
| c. #83 and #84 | No local AI session since the install: the 14 Local AI sessions of the last 30 days are all on 2026-10-16, 09:44:50Z-10:52:28Z (`r9-ai-01`). Relabelled calibration windows (version 7): #83 (GPU-only inference, 09:52:15Z-09:54:39Z, 145 s, GPU 96-98 % busy) is no longer IDLE: "LIMITED, GPU dominant, tag power"; workload OTHER in 122 s, AI in 21 s, 2 s unlabelled; every labelled second on the 10 s UTC grid reads AI (13 of 13), because the other seconds' process rows were thinned when the old gate stored them IDLE (LE-09). #84 (S4c, 09:57:58Z-09:59:55Z, partial offload): 112 of 118 s "AI, UNCONSTRAINED" (tags offload, vram_taken, prefill), 6 s (09:57:58Z-09:58:03Z) VRAM-limited; before the fix 117 of 117 s were VRAM-limited. The export loses the low tag bits of these AI seconds (LE-25); the high tags named here are reliable. The limiter these seconds should take is #84's open "Run B" point. |
| d. Own CPU against DEC-81 (15 ms/s; LC-20, LD-04) | The page is wrong (LE-01): "CPU now 827.6 ms/s, Mean 15 min 1 387.6 ms/s, p95 1 624.1 ms/s", amber budget (`r2-sens-04`). Corrected for the sleep, the quiet window 21:31-22:20Z (2 940 s) gives mean 15.3 ms/s, median 9.8 ms/s, p95 11.4 ms/s: 0.3 ms/s above the mean budget, p95 within 20 ms/s. Per-minute means are 9.5-10.6 ms/s except the minutes with a background Advice evaluation (3-4 s near one core, every 10 min), which add about 5.5 ms/s to the mean (LE-04). |
| e. Export and report | Consistent with the pages, apart from LE-02, LE-03 and LE-25; values below. |

Value cross-checks (page against report or export): Advice badge "Advice (6)" and "To act on (6)" against the report
summary "6 items to act on (1 alert)" (D1 post-BIOS, GAME.display, BUILD.link, AI.vramtaken, AI.vram, X.commit). Gaming
"<n> sessions, <h> on <d> days", "States: Limited 51.4 %, Capped 41.5 %, Unconstrained 7.0 %" against the report
(the same sessions, hours and states). Game session "Frame rate: median 58 fps, 1 % low 49 fps" against the export
(`frame.fps` mean 57.4, minimum 48.9 over 96 s) and Compare A "57.8 fps (no interval)", "48.9 fps". HDD on Now 29 °C,
0 reallocated, 0 pending, 0 uncorrectable, CRC <n>, fill 25.1 % (`r9-now-06`) against D6 "<n>, unchanged since
2026-10-04". SSD fill 91.7 % (Now) against D11 "91 % full". Memory 63.4 GiB (Now) against D4 "63.4 GiB RAM". Power
tile 199 W = 114 + 12 + 60 + 13 and 128 W = 62 + 12 + 42 + 12 (`r9-now-01`, `r3-now-gpuhover`): LD-06 not observed.

## Findings

### LE-01 Major | Sensors & coverage, doctor, Now | The collector's own CPU time is 66 to 142 times too high since the wake: the TSC is calibrated across the sleep

- Frames: `r2-sens-04` (22:36:44Z): "Collector 827.6 ms/s, Mean 15 min 1 387.6 ms/s, p95 1 624.1 ms/s, Of one core 82.8 %,
  Of the whole CPU 2.6 %, 65 MiB, budget 15 ms/s" (amber). `r9-sens-04` (23:02:17Z, 1000 pt): 771.8, 1 377.9 and
  1 209.1 ms/s, 77.2 %.
- Measured: WMI raw counter of perfy-collector, 5 s intervals 22:42:42Z-22:43:07Z: 24.6, 12.3, 21.6, 12.4, 6.2 ms/s;
  stored `self.cpu.time` for the same seconds 0.70-1.65 s/s. 60 s at 23:08:26Z-23:09:26Z: WMI 71.8 ms/s, stored mean
  4 713.7 ms/s (60 samples), ratio 65.6. That stored mean is dominated by one Advice-evaluation burst: 5 of the 60
  seconds hold 9.1 to 66.7 s of CPU per second, more than the 32 logical processors can deliver; the median is
  722 ms/s.
- Model: the ratio equals the time since the service start over the time awake since then. At 23:09Z: 291.6 h /
  4.41 h = 66.1, against 65.6 measured (awake 2 h 02 min before the sleep and 2 h 22 min since the wake); right after
  the wake it is 142. With this correction, the per-minute values of the quiet window 21:31-22:20Z are flat at
  9.5-10.6 ms/s, while the stored values fall from about 1 000 to 800 ms/s as the awake time grows.
- Cause: `crates/perfy-collect/src/providers/self_cost.rs:151-163`: `first` is set at the first sample after the
  service start (line 153), and `tsc_hz` (lines 73-77) divides the TSC ticks since then by the QPC seconds since then.
  QPC counts the sleep, the TSC does not, so the frequency is too low by the factor above and every CPU time is too
  high by it. `on_event(Resume)` (lines 165-169) clears `prev` only. Same class:
  `crates/perfy-collect/src/frametiming/provider.rs:168` (`first_cpu`), whose provider has no `on_event` at all (lines
  50-51, 168-172): `frame.capture.cpu` read 0.098-0.219 logical processors in the game of 2026-10-31 against
  its budget of 0.015 *(corrected mean 0.0013, inferred)*. The other TSC calibrations in the tree are slow-tier tests
  over one short interval (`perfy-collector/src/runtime.rs:617-652`, `perfy-collect/src/providers/gpu.rs:1659-1687`).
- Impact: a false amber budget on Sensors & coverage after every sleep until the service restarts; the same false
  "self-cost: mean CPU ... above the budget of 15 ms/s" line in doctor (`perfy-collector/src/doctor.rs:442-450`, lines
  512-520 on main; read in the code, doctor not run); the Capture CPU row of Now during games; stored history wrong
  since the wake of 2026-10-31 (raw retention 30 days). The same page's Perfy health card says "Collector CPU below
  0.01 % of the machine since it started" (LE-21).
- Fix: in both providers, restart the calibration on `Resume` (clear `first` with `prev`; give the frame-timing
  provider an `on_event`), and restart it when one tick's QPC progress exceeds its TSC progress at the calibrated rate
  by more than a second (a suspend without a Resume event). Test: a reading sequence with a QPC jump without TSC
  progress keeps the per-second CPU time. Bug-class search done: rates anchored on a first reading across a suspend
  (the two providers above).
- Class: clear fix (a measurement defect; nothing to choose).

### LE-02 Major | Bottlenecks, Sessions & events, Advice | The live classifier never receives the agent's GPU series: no GPU power tag (#79) in stored labels, while a recompute of the same seconds has it

- Export, the game of 2026-10-31 (`label.version` 7): `gpu.power.board` 0.42-1.01 x L, mean 0.98 x L;
  `gpu.power.limit` L every second; 91 of 96 s at or above 0.97 x L; the power bit of
  `label.tags` is set in 0 s (tags stored: stutter 9 s, bg_spinner 4 s; these tag values are below 2^24 and exported
  exactly, unlike LE-25). Stored record of its 44th second: LIMITED, GPU dominant, confidence 0.8, no tag, with board power
  1.00 x L in the same second.
- Frames: Explain of that second, classifier trace (`r8-t03` to `r8-t05`): the recompute writes "tags:
  power / power: board power >= 0.97 x L" and "missing sources: none", then "stored record: Limited, dominant
  GPU <graphics card name>, workload Game, confidence 80 %, tags - (differs: the stored record had more history; the
  online classifier started earlier)" (`r8-t04`). Sessions (`r3-sess-game-01`): the GPU episode lists "Tags: stutter"
  only. Sensors & coverage (`r2-sens-04`): the agent's sources (agent, the AIO cooler's, adlx, adl) count 12 680-12 681 samples
  against 13 924-13 929 for the collector's own sources: they started 20.8 min after the service.
- Relabelled seconds carry the tag: 2026-10-16T08:46:00Z-08:47:29Z (version 7): 59 of 59 s at or above 0.97 x L are
  tagged power.
- Cause *(read in the code at 1a8e76f3, unchanged on main; not reproduced in a test)*: the service starts the pipe
  server with the agent hub (`perfy-collector/src/host.rs:324`), registers its providers (`host.rs:339`) and binds the
  classifier's inputs once (`host.rs:451` calls `analytics::prepare`, `analytics.rs:255-298`; `Layout::new` at
  `analytics.rs:192`) from the series described at registration. The `adlx`, `adl` and `nvml` providers describe the
  agent's series only once an agent has declared them (`agent_gpu.rs:6-8`); the runtime then registers them through
  `FrameSink::register_series`, which the service's sink forwards to the store only
  (`perfy-collector/src/runtime.rs:236-244`). The online mapper and the analytics thread keep the layout built at start
  (`analytics.rs:534` `Mapper::new(p.layout)`, `analytics.rs:1040` `LabelEngine::new(p.layout.clone(), ..)`), and
  `Layout` binds by series id (`perfy-analyze/src/mapper.rs:421-447`), so the values of later ids are dropped:
  `GpuField::BoardPower`, `PowerLimit`, `Hotspot`, `HotspotLimit`, `MemActivity` and `VramUsed` (`mapper.rs:1426-1443`)
  stay empty and `tags.rs:850-883` sees no board power, hotspot or memory activity. The Explain recompute binds every
  stored series. Supporting: the stored confidence is 0.80 in 87 of 96 s, the formula's factor f = 0.8 for fewer than
  2 onset signals (`perfy-analyze/src/label.rs:782-785`), while the recompute reports "f 1.0"; board power at the cap
  is one of the GPU score's corroborators (`score.rs:739-741`). The trace's reason text is fixed for any difference
  within one classifier version (`perfy-collector/src/timeline.rs:694-710`).
- Impact: on the installed service the agent always declares its GPUs after the binding (it starts at logon; after a
  service restart it reconnects with a backoff, after the registration), so stored live labels never have the agent's
  GPU inputs: no GPU power, thermal or VRAM_BW tag, no `generate && power` or `generate && thermal` branch of the AI
  limiter (`perfy-analyze/src/ai.rs:134-138`), and #79 changes stored labels only through a relabel. The same binding
  misses every other series registered after the start: the PawnIO board series, described from the broker's first
  samples (`broker_client.rs:603-644`), and disks, adapters and GPUs that appear later (their providers'
  `description_changed`), so a USB drive plugged in after the start can never be a live limiter *(inferred)*. The CPU
  limits the classifier reads come from `rmsdk`, which declares its series at start (`broker_client.rs:420-427`), and
  are bound. Wrong result under a normal condition.
- Fix: rebind the online mapper and the analytics thread's engine when the runtime registers a series after start
  (pass the id and description from `Sink::register_series` to `Online`, and extend the `Layout` with it, keeping the
  instance indexes of the classifier's state stable), or bind by series key per frame. Test: series registered after
  `prepare` (an agent that connects late) reach the classifier, and the power tag holds at the limit. Make the trace
  name the real difference (inputs missing in the stored record) instead of "more history". Bug-class search: state
  built once from the registration at start.
- Class: clear fix for the binding and the trace text (restores the designed behaviour); the relabel of the stored
  seconds is question 1.

### LE-03 Major | Advice (Setup checks), report | False alert "Resizable BAR is off again": D1 compares GPUs by index, and the discrete GPU moved from index 1 to 0

- Frames: `r3-adv-open-02`: "Alert BIOS update ... 1 setting regressed after the BIOS change on 2026-10-10. 1. Resizable
  BAR is off again: re-enable Re-Size BAR in the BIOS." Evidence: "GPU 2 resizable bar: on before, (absent) now". The
  report of 22:28:29Z has the same alert (lines 16-27), and D3 in the same report says "Resizable BAR is on: the BAR of
  the discrete GPU maps its whole VRAM" (`gpu.0.resizable_bar: on`, lines 76-86). Inventory changes
  2026-10-16: `gpu.0.device` from the integrated GPU's PCI ids to the graphics card's, `gpu.1.*` -> absent, `gpu.count` 2 -> 1 (the integrated
  GPU was turned off).
- Cause: `crates/perfy-analyze/src/advice/watch.rs:147-163`: `indexed_keys(.., "gpu", "resizable_bar")`, then
  `before == "on" && after != "on"`, so an absent index reads as off. The memory-speed check below it
  (`watch.rs:166-185`) uses the same index idiom but skips a missing value, so it cannot alert falsely; a moved module
  would escape it. The other indexed inventory reads in advice (`cpu_rules.rs:44-71`, `rules.rs:991-1046`,
  `workload_rules.rs:1113-1115`) read one snapshot and are not affected.
- Impact: the machine's only alert asks the user to change a BIOS setting that is on, and contradicts D3 on the same
  page. Advice that would be wrong.
- Fix: match GPUs by PCI vendor and device (and instance when two of one model exist); report an absent device as "not
  compared", never as off. Regression test with the inventory history of 2026-10-16.
- Class: clear fix (D1's intent is fixed; only the matching is wrong).

### LE-05 Major | Compare | "Comparable" for one Gaming session against one Compiling session; the default change is a display unplug

- Frame `r3-cmp-result-01`: change "Display refresh rates 60.00 Hz -> 60.00, 59.95, 30.00 Hz, Display 2 removed,
  Displays 2 -> 1, 2026-10-31 [time]", 24 h each side (B ends at the capture), all sessions. A: 1 unit (1 min 36 s,
  frame rate p50 57.8 fps: the game). B: 1 unit (2 min 40 s, no frame rate, CPU package power 144.9 W: the Compiling
  session). Statistics: "Comparable: no difference in coverage, classifier version, workload mix or coolant found".
- Cause: `crates/perfy-collector/src/compare_cmd.rs:321-345` builds each side's mix from all non-idle labelled seconds
  of the window (L1 label rollups), and `crates/perfy-analyze/src/compare.rs:384-400` compares those window shares
  (`MIX_GAP` 0.20); both windows are mostly General use, so the units' own workloads are never compared.
- Impact: under the default settings the verdict "no difference in ... workload mix" is false for the units compared,
  and the rows beside it ("CPU package power +69.5 W (+92.0 %)", "CPU temperature (Tctl) +11.4 °C") read as effects of
  the display change. Raised from Minor in the second reading: a wrong result under a normal condition.
- Fix: compute the mix from the units' labelled seconds (`compare_cmd.rs` already reads each unit's per-second records
  for its limiter seconds and coverage); with "All sessions", warn when the units' workloads differ ("A: 1 Gaming
  session, B: 1 Compiling session"). The choice of the default change is question 4.
- Class: clear fix (the check exists for this case; its input is wrong).

### LE-04 Minor | Sensors & coverage | The corrected collector cost is 0.3 ms/s above the DEC-81 mean; the background Advice evaluation makes up a third of it

- Measured (LE-01 correction, export of 21:31-22:20Z, no window connected): mean 15.3 ms/s, median 9.8 ms/s, p95
  11.4 ms/s, against the V5 limits of 15 ms/s mean and 20 ms/s p95 (DEC-81). Seconds above 100 ms/s: 21, in six bursts of
  3-4 s at 0.86-1.03 s/s, every 10 min from the previous evaluation (one of them 6 s after an inventory change). Perfy health: "Advice evaluation: last took 3.5 s (slowest
  part: cross scan, 2.4 s)" (`r9-sens-02`). Contribution: about 5.5 ms/s.
- Impact: the budget holds only without the background evaluation; LD-04's re-measure (after the relabel) is done.
- Fix: a product choice (question 2): cheaper cross scan, or a longer cadence while no window is connected.
- Class: question (accepting 15.3 ms/s or changing the evaluation cadence is a budget decision).

### LE-06 Minor | Now (Processes) | The system handle count is cut: "Handles 170…"

- Frames: `r1-now-10` (22:30:35Z) "Handles 170…", `r9-now-09` "181…", `r9-now-10` "182…" (170 000-182 000 handles);
  also at the development PC's own geometry, `r10-now-08` "175…" (1484 pt).
- Cause: `crates/perfy/src/ui/widgets/live.rs:53` sizes every `Unit::Count` column for "9 999". Same class as LC-10
  (BC-2001).
- Fix: size `proc.handles` and `proc.threads` for 7 digits (as `HIGH_RATES` does for rates), or measure the value; a
  kittest with 250 000 handles.
- Class: clear fix.

### LE-07 Minor | Now (Processes, 1000 pt layout) | The two process tables touch: "I/OImage", "0.0 MB/ssvchost.exe"

- Frames: `r9-now-09`, `r9-now-10` (1.6 px/pt): the I/O column of the left table ends where the right table's image
  column starts. At 1600 px (`r1-now-10`) and at the development PC's maximized window (`r10-now-08`, 1484 pt) there is a gap.
- Cause: `crates/perfy/src/ui/pages/now/cards.rs:2626`: two tables (`ui.columns(2, ..)`) when
  `ui.available_width() > 700.0`, without measuring the table width (22-character image column, CPU, Private and I/O,
  spacing).
- Fix: compute the width of two tables plus a gap from `ProcessWidths`; a kittest at 1000 pt.
- Class: clear fix.

### LE-08 Minor | Advice (Local AI), report | The VRAM evidence names Defender, xtask and test binaries as holding 14 GiB

- Report line 284: "peak dedicated VRAM by main process: <inference server> 14.3 GiB in 2 sessions; gallery-....exe
  14.2 GiB in 1 session; MsMpEng.exe 14.1 GiB in 2 sessions; xtask.exe 14.1 GiB in 1 session; perfy_collector-....exe
  14.1 GiB in 3 sessions; 4 more" (evidence of AI.vram, collapsed on the page).
- Cause: `crates/perfy-collector/src/advice_cmd.rs:164-215` takes the adapter's `gpu.vram.dedicated` peak per session
  and files it under the session's main process (by CPU time; its own comment says "adapter level");
  `perfy-analyze/src/advice/workload_history.rs:325-353` words it "by main process".
- Fix: for AI sessions, use the inference process (`gpu.proc.*`) as the main process and its own memory; word the
  adapter figure as "VRAM in use on the GPU during sessions whose busiest program was X".
- Class: clear fix (an evidence line's source and wording; the advice is unchanged).

### LE-09 Minor | Bottlenecks, Advice (Local AI) | #83 follow-up: the GPU-only inference seconds stored before the fix read OTHER because their process rows were thinned; new seconds are not affected (inferred)

- Export 2026-10-16T09:52:15Z-09:54:39Z (version 7; the #83 calibration run, GPU 96-98 % busy, 145 s): 122 s OTHER
  (LIMITED, GPU dominant, tag power), 21 s AI, 2 s unlabelled (09:52:40Z-09:52:41Z). Every labelled second on the 10 s
  UTC grid reads AI (13 of 13); off the grid, 8 of 130. From 09:54:40Z to 09:55:04Z, 22 of 25 s read AI. The series
  `gpu.proc.first.pid` names the same process (one PID, 9.45 GiB local) in all 145 s.
- Cause: before the #83 fix the live idle gate stored these seconds as IDLE, and IDLE process sections are stored only
  on the 10 s UTC grid (`docs/design/storage.md:178-183`, `procs::keeps`). Rule 4 of the workload tagger needs process
  rows (the top VRAM or CPU process must be an inference runtime, `perfy-analyze/src/workload.rs:569-596`); without
  rows the relabel falls through to OTHER. The gate now reads `GpuSignals::busy()`, the highest of `gpu.util`,
  `gpu.util.3d` and `gpu.util.compute` (`pipeline.rs:1196-1200`, `signals.rs:205-213`), PDH series bound at start
  (not affected by LE-02), so new GPU-only inference seconds are ACTIVE and keep their rows *(inferred: no local AI
  session since the install)*.
- Impact: local AI time of 2026-10-16 is undercounted ("Early advice: based on 47 min 08 s of local AI; firmer after
  about 13 min 00 s more", `r2-adv-03`; sessions read "(1 min 11 s as Local AI)" and similar, `r9-ai-01`).
- Fix: none for new data; check at the next local AI run that its seconds read AI. Whether the relabel should give a
  thinned second the rows of the nearest kept section of the same process is question 6.
- Class: question (the stored history can be completed only by changing the relabel's inputs, a design choice).

### LE-10 Minor | Sessions & events, Bottlenecks | A "Limited by: CPU (single thread)" episode is listed for a GPU-bound game whose every second excluded that resource

- Frame `r3-sess-game-01`: episode "Limited by: CPU (single thread), medium confidence (54 %) · [times] · 2 min
  10 s · sustained · Workload: Gaming · Tags: background thread at full load" beside the GPU episode; Explain of
  the same second shows "Also on: CPU (single thread)" (`r8-t04`). Export: `label.role.cpu_1t` = excluded in 96 of 96 s;
  trace "CPU (single thread): raw 1.000 ... excluded by frame timing (GPU-bound frames)".
- Cause: by design: episodes are runs of raw S >= .4 while the resource is ON (`docs/design/analytics.md:445-447`;
  fixture F3b expects "CPU_1T ON but excluded by frame timing"); `feed_run` (`perfy-analyze/src/pipeline.rs:1011-1044`)
  has no exclusion check.
- Impact: a second limiter shown for a game that was GPU-limited in 98 % of its seconds.
- Fix: a product choice (question 3).
- Class: question (the design forms the episode; whether it should is a product decision).

### LE-11 Minor | Measurements, Now | Default charts list devices the service no longer reads; the removed integrated GPU is named by its raw PCI id

- Frames: default Measurements charts: "GPU temperatures" lists "GPU <integrated GPU's PCI ids>: Edge temperature" with "no data"
  (`r2-meas-03`); "Disk throughput" lists "<USB stick 1>: Read" and "Write", "<USB stick 2>: Write", "Msft Virtual
  Disk: Read" and "Write" with "no data" (`r2-meas-05`, `r2-meas-06`). Now: "GPU <integrated GPU's PCI ids>: no activity data" under
  the GPU card (`r1-now-03`, `r9-now-03`, `r10-now-02`) and the absent drives as weak lines (`r10-now-05`). Inventory:
  `gpu.count` 1 since 2026-10-16.
- Cause: the Now lines are LC-01's design (BC-2000: a device without readings since the connection is one weak line,
  `crates/perfy/src/ui/pages/now/cards.rs:917-935` and `1070-1100`, `Model::not_collected` at `model.rs:1241-1262`);
  LC-01 shows absent drives the same way, it does not leave them out. The default charts do not apply
  `Model::not_collected` (`pages/history/defaults.rs`, `compose.rs`), so they chart every catalogue series of their
  metrics, gone devices included. The GPU's heading falls back to the entity key when the current inventory has no
  name for it.
- Fix: leave not-collected series out of the default charts; name a gone GPU from the last inventory snapshot that
  listed it (for example "AMD Radeon(TM) Graphics, not present"); kittests with a gone GPU and a gone drive.
- Class: clear fix (the existing LC-01 rule applied to the default charts).

### LE-12 Minor | Measurements | "At cursor" reads "no data" at many cursor positions of a 15-minute range although every second has a sample (LD-11, second half)

- Frames: `r2-meas-02` (cursor 23:26:51 local): "CPU package 0: Load no data", "CCD 0 (V-Cache): Load no data", "CPU
  package 0: Tctl, Ryzen Master SDK no data", "CPU CCD 0 (V-Cache): Temperature no data", with the cursor line drawn
  in every chart; `r2-meas-03` one second later (23:26:52): Tctl "95.0 °C", CCD 0 "89.9 °C". No gap in that range. At
  the development PC's geometry (`r10-meas-02`, cursor 00:38:14): "<graphics card name>: Load" and "VRAM used" read "no data"
  beside their Min, Mean and Max.
- Cause: `crates/perfy/src/ui/pages/history/legend.rs:178-212` (`at_cursor`) maps the cursor time to one pixel column
  and answers "no data" when that column holds no sample; `chart.rs:954-969` (`column_at`) uses the same exact lookup.
  The query asks for one column per physical pixel of the plot (`query.rs:39-47`), so the 900 samples of a 15-minute
  range leave about a quarter of the columns empty at 1600 px and about 60 % at the development PC's maximized window at 115 %
  (about 2 400 px).
- Fix: take the nearest column with a sample within one sample period; "no data" only inside a gap or beyond it. The
  first half of LD-11 is fixed: the line and the label now agree, and the cursor stays after the pointer leaves so
  that "What limited this?" can be clicked (`r3-meas-gone2s`, `r3-meas-gone6s`, `r3-meas-clicked`).
- Class: clear fix.

### LE-24 Minor | All pages (connection) | At connection the live values wait for the status refresh: under disk load the window shows "Service busy" and "the service is connected but sends no values"

- Frames: `r10-now-01` (23:44:23Z, 11 s after the Hello): top bar "Service busy" and "Waiting for the classifier";
  "The service is busy (a query timed out) · Next attempt in 4 s", "The Perfy service is busy: it did not answer this
  request 3 times in a row"; Now: "No sample after 10 s: the service is connected but sends no values". Values from
  `r10-now-02` (23:44:25Z). The C: SSD was 100 % active (`r10-now-04`, the other tracks' builds). `r1-settings-01`
  (22:30:11Z, 7 s after connecting): the same busy notice and "Database size –". Seen in 2 of the 10 launches
  against the service.
- Cause: `crates/perfy/src/ui/source/session.rs:398-420` (`open`): after `connect` the session reports `Connected`,
  runs the blocking status refresh (catalogue, status, diagnostics, inventory, top processes: `refresh_all`, lines
  444-463; the diagnostics reply reads the stored totals, `perfy-collector/src/ipc/handlers.rs:148`) and subscribes to
  the live pushes only after it (line 407); a refresh that times out returns before the subscription, so no live value
  arrives until a later round completes.
- Impact: under load (a build, a game loading from disk) the window opens on an empty Now page whose text blames the
  service's data; a robustness and clarity issue, no stored data affected.
- Fix: subscribe right after the Hello, before or independently of the first refresh; word the Now line for the busy
  state ("The service is busy; the values follow once it answers"). Test: a source whose diagnostics time out still
  delivers live pushes.
- Class: clear fix (the order of requests; nothing to choose).

### LE-25 Minor | Export | `perfy export` loses the low tag bits of every second that has a local-AI tag

- Evidence: `cli/ai-1016.csv`: 594 `label.tags` rows end in "?" ("commit_high+offload+vram_taken+?", value written as
  36507230000), every second of #84 among them; the game export has none.
- Cause: `crates/perfy/src/cli/export.rs:151-160` reads the tag bitset from the f32 value of the series query ("f32
  keeps 24 significant bits: lower bits of a large bitset may be lost") and appends "?". Every local-AI tag (offload
  31, prefill 32, generate 33, wrong_gpu 34, vram_taken 35, kv_growth 36) and the Intel limits are bits 24 and above
  (`perfy-analyze/src/label.rs:99-145`), so the low tags of an AI second (power 16, thermal 17, stutter 18,
  bg_spinner 8 ...) are unreliable in the export. The window's Timeline is not affected: its reply carries tag names
  (`docs/design/ipc.md:326`). The limitation is not in storage.md §12.
- Fix: export `label.tags` exactly (the stored integer as text, or the tag names from the service as the Timeline
  does). Test: an AI second with power and offload exports both.
- Class: clear fix (fidelity of an existing export; a query or wire change gets the usual review).

### LE-13 Polish | Now (Processes) | Hashed image names get two ellipses: "perfy_collector-fa9d65d2…...…"

- Frames: `r1-now-10`, `r9-now-09`. `timeline::image_name` cuts the hex run, then `TextWrapMode::Truncate`
  (`cards.rs:2726`) cuts again. Fix: shorten the stem so the result fits the 22-character column. Class: clear fix.

### LE-14 Polish | Now (GPU) | Process ids are digit-grouped: "Largest GPU memory user (PID) 2 732", "19 188"

- Frames `r9-now-03`, `r10-now-02`. Cause: `crates/perfy/src/ui/format.rs:142-145` formats only `frame.pid` as an
  identifier; `gpu.proc.first.pid` and `gpu.proc.second.pid` fall through to the grouped count. Fix: treat every
  `*.pid` metric as `frame.pid`. Class: clear fix.

### LE-15 Polish | Advice, Components | Two "Inventory taken" times

- Frames: Components "Inventory taken 2026-10-31 [time 1]" (`r9-comp-01`), Advice "Inventory taken 2026-10-31
  [time 2]" (`r9-adv-01`; the partial re-read at each evaluation). Fix: "Inventory of [time 1]; power plan, V-Cache
  service, pagefile and PATH read again at [time 2]". Class: clear fix.

### LE-16 Polish | Advice | "Inputs read (16)" lists 16 lines and "... and 2 more"; UTC stamps with microseconds on a local-time page

- Frame `r3-adv-open-01`: "inventory snapshot of 2026-10-31T[time].562131Z", "665 inventory change events since
  2025-09-26T[time].473973Z". Fix: count all inputs in the header; local times to the second. Class: clear fix.

### LE-17 Polish | Bottlenecks (Explain) | The classifier trace shows about 4 of its 58 lines at a time and names the network adapter by a GUID fragment

- Frames `r6-trace-02`, `r7-t00` to `r7-t12`, `r8-t00` to `r8-t10`: the trace area is about 4 lines high and is read by
  scrolling inside it; its resource line ends "Network 0 = " and a shortened interface GUID.
- Fix: give the trace the page's height (or its own panel); name the adapter ("Wi-Fi"). Class: clear fix.

### LE-18 Polish | Compare | 0.0 % limiter shares are listed; a temperature change is given in percent

- Frame `r3-cmp-result-01`: "GPU <graphics card name> 0.0 %, CPU (single thread) 25.2 %, Disk D: ... 0.0 %"; "GPU
  temperature -19.3 °C (-42.1 %)". Fix: omit 0.0 % shares (LD-01's suggestion); no percentage for °C differences.
  Class: clear fix.

### LE-19 Polish | Sessions & events, Now | Small energy costs read "about 0.00 EUR"

- Frames: `r3-sess-game-01` "Energy (estimated): 12 Wh, about 0.00 EUR"; `r9-now-01` "Today 3 Wh, about 0.00 EUR".
  Fix: "less than 0.01 EUR", or one more decimal below 0.10. Class: clear fix.

### LE-20 Polish | Sessions & events, Bottlenecks | One display unplug writes 9 events, 7 of them "... -> not recorded"

- Frames `r3-sess-game-01`, `r9-ai-01` (512 events in 30 days): "Change: Display 2 vrr: not advertised -> not
  recorded", "Display 2 name: LS32R75 -> not recorded", and 5 more lines for the same unplug, plus "Display 1 refresh
  rates" and "Displays: 2 -> 1". Fix: one event "Display 2 removed (LS32R75, 3840 x 2160, 60 Hz)"; "removed" instead
  of "not recorded". Class: clear fix.

### LE-21 Polish | Sensors & coverage | "Collector CPU below 0.01 % of the machine since it started" counts the 12-day sleep

- Frames `r2-sens-01`, `r9-sens-01`; the cost card below shows 2.6 % (LE-01). Cause: `crates/perfy/src/ui/pages/health.rs:204-210`
  divides the process CPU time by `uptime_us`, an `Instant` duration that includes the sleep
  (`perfy-collector/src/ipc/handlers.rs:156`), and by the 32 logical processors. Fix: compute over the awake time, or
  show the cost card's figure only. Class: clear fix.

### LE-22 Polish | Advice, report, top bar, Bottlenecks | One state, two names: "Unconstrained" and "Not limited"

- Frames: Advice "States: Unconstrained 57.7 %, Limited 42.3 %" (`r2-adv-02`); top bar and Bottlenecks "Not limited"
  (`r4-tl-custom`). Cause: `glossary.rs:671` (state name) against `glossary.rs:734` (DEC-128's live wording, which
  covers the top bar and Now only); `perfy-analyze/src/explain.rs:226`. Fix: question 5. Class: question (DEC-128 does
  not settle the other places).

### LE-23 Polish | Components (Storage) | Two identical health lines without the drive's name

- Frame `r2-comp-08`: "No warning, and no growth of the error counters in the last 15 minutes" twice; the drive's name
  is only in the accessible name (`crates/perfy/src/ui/pages/components.rs:262-276`). Fix: start the visible text with
  the drive ("C: <SSD model>: no warning, ..."). Class: clear fix.

### LE-26 Polish | Now (Board, fans and cooler) | The Duty dash of fans without a duty reading sits next to the speed, not under "Duty"

- Frames `r1-now-08`, `r1-now-09`, `r9-now-09`, `r10-now-06`: "CPU_FAN1 no fan detected" with its dash under Duty,
  "PUMP_SYS1 1 560 rpm 98 %", but "SYS_FAN2 1 562 rpm –" with the dash at the start of the Duty column.
- Cause: `crates/perfy/src/ui/pages/now/cards.rs:756-758`: a fan without a duty series gets a plain `ui.label(DASH)`,
  while the other cells are right-aligned in the column width (`widgets::live::cell`). Fix: draw it in
  `widgets::live::cell(ui, width, ..)`. Class: clear fix.

### LE-27 Polish | Advice (Local AI), report | "14 sessions on 8 days, 2026-10-06 to 2026-10-31" while the 14 sessions are all on 2026-10-16

- Report and Advice evidence: "data period: 47 min of local AI use in 14 sessions on 8 days, 2026-10-06 to
  2026-10-31"; Sessions & events, Local AI, 30 days: 14 sessions, all on 2026-10-16 (`r9-ai-01`). On 2026-10-31 two
  seconds read AI (21:32:08Z-21:32:09Z, `crit/wl-1031.csv`), no AI ran.
- Cause: `crates/perfy-analyze/src/advice/workload_history.rs:199-236` counts the days with any AI-labelled second and
  takes the range from them, while the session count comes from the sessions. Fix: take the days and the range from the
  sessions ("14 sessions on 1 day, 2026-10-16"), or name the labelled days separately. Class: clear fix.

### LE-28 Polish | All pages (disconnected) | Four wordings of the disconnected state; Now shows only its title

- Frames `r12-now`, `r12-meas`, `r12-tl`, `r12-adv`, `r12-sens` (banner "The Perfy service is not running" on every
  page, as designed): Now shows its title and nothing else; Measurements "Not connected: Measurements needs the
  service"; Bottlenecks and Sessions "Waiting for the connection to the service"; Advice "Loading the advice from the
  service" (`crates/perfy/src/ui/pages/advice.rs:1176-1182`, shown whenever no advice is held); Sensors & coverage "0 of
  8 components supported; not checked now: CPU, GPU, ..." (`crates/perfy/src/ui/support.rs:191-215` counts
  "supported" even when nothing was checked). Every page renders (AGENTS.md §15 holds).
- Fix: one line per page in the disconnected state ("Not connected: <page> needs the service"), Now included; no
  "0 of 8 supported" when nothing was checked. Class: clear fix.

### LE-29 Polish | Top bar, Sessions & events | "Times in UTC+01:00" while the times of dates before 2026-10-25 are shown in UTC+02:00

- Frame `r9-ai-01`: top bar "Times in UTC+01:00"; the session of 2026-10-16 at 09:44:50Z reads "11:44:50", and the
  sleep of 2026-10-19 also reads two hours ahead of UTC. By design (UIR-42, UIR-D17: the top bar names the current offset,
  `crates/perfy/src/ui/glossary.rs:642-649`); the first reading converted the 2026-10-19 times with UTC+01:00 because of
  this label.
- Fix: question 7. Class: question (UIR-D17 is a recorded UI decision).

## Earlier findings

Fixed: LD-01 (the Compare result fits at 1600 px and at 1000 pt, column B visible, `r3-cmp-result-01`, `r9-cmp-01`);
LD-09 for Network ("Wi-Fi and 4 adapters not connected", `r2-sens-01`). Not observed: LD-06. Persisting: LD-07 (the
Network tile shows one spike, `r3-now-gpuhover`), LD-09 for Storage (the USB stick is listed first and not marked,
Components "unknown medium"), LD-10 ("CCD 0 (V-Ca" and the overview dates drawn on the bars, `r3-meas-*`,
`r10-meas-01`). Partly fixed: LD-11 (line and label agree; the value lookup persists as LE-12). Re-measured: LD-04
(LE-01, LE-04). Not checkable: LD-05 (the relabel had finished; no notice is shown, which is correct). Not re-checked:
LD-02, LD-03, LD-08.

The busy notice of run 1 ("The service is busy (a query timed out)", "Database size –", 22:30:11Z) came back in r10
under the same disk load; its cause is LE-24.

By design, noted for context: the Power tile's split is the mean of the last 5 s (DEC-145), so its Graphics line can
differ from the GPU tile's current board power in the same frame (`r1-now-01`). Now's weak lines for devices without
readings are LC-01's design (LE-11).

## Fixes that need no product decision

1. LE-01: calibrate the TSC per awake interval in `self_cost.rs` and the frame-timing provider; test with a QPC jump.
2. LE-02: extend the live classifier's binding when series are registered after start; test with a late agent;
   correct the trace's reason text. Relabel of the stored seconds: question 1.
3. LE-03: match GPUs by device id in D1's Resizable BAR check; absent is "not compared"; regression test from the
   2026-10-16 inventory history.
4. LE-05: compare the units' workload mix in Compare; warn when the units' workloads differ.
5. LE-24: subscribe to the live pushes right after the Hello; word Now's busy state.
6. LE-06, LE-07: size count columns for their range; measure the two-table width; kittests at 250 000 handles and
   1000 pt.
7. LE-08: AI sessions' main process from `gpu.proc.*`; reword the adapter VRAM evidence.
8. LE-11: leave not-collected series out of the default charts; name a gone GPU from the inventory.
9. LE-12: nearest-sample lookup for "At cursor" (and `column_at`).
10. LE-25: export `label.tags` exactly.
11. Polish by page: LE-13, LE-14, LE-26 (Now), LE-15, LE-16, LE-27 (Advice), LE-17 (Bottlenecks), LE-18 (Compare),
    LE-19, LE-20 (Sessions & events), LE-21 (Sensors & coverage), LE-23 (Components), LE-28 (all pages,
    disconnected); LD-07 and LD-10 with them.

## Open questions

1. LE-02: the labels stored since the install lack the agent's GPU inputs. Options: A raise the classifier version with
   the fix, so the background relabel recomputes the stored seconds (cost: one relabel, as after 0.1.448's install); B
   leave them; only new seconds are right. Recommendation: A.
2. LE-04: the background Advice evaluation (every 10 min, 3-4 s near one core) takes about 5.5 ms/s of the 15 ms/s
   budget. Options: A keep it as it is and accept 15.3 ms/s; B evaluate every 30 min while no window is connected, and
   at once when a window opens; C keep the 10-minute cadence and make the cross scan incremental (2.4 s of the 3.5 s).
   Recommendation: C, then B if C does not bring the mean under 12 ms/s.
3. LE-10: a resource excluded by frame timing in every second still forms a "Limited by" episode. Options: A no episode
   from excluded seconds; B keep the episode, worded "at its limit, not limiting (GPU-bound frames)". Recommendation: A.
4. LE-05: whether connecting or unplugging a display counts as a performance-relevant change for Compare's default.
   Options: A rank it below BIOS, driver, service and hardware changes; B keep it as it is. Recommendation: A.
5. LE-22: one name for the state. Options: A "Not limited" everywhere (Advice, report, Compare); B "Unconstrained"
   everywhere. Recommendation: A (the top bar and Bottlenecks already use it).
6. LE-09: the #83 seconds of 2026-10-16 whose process rows were thinned. Options: A leave them (only those seconds are
   undercounted; new seconds keep their rows, to be checked at the next local AI run); B let the relabel give a thinned
   second the rows of the nearest kept section of the same process (same PID and creation time), which changes what
   the relabel reads for such seconds. Recommendation: A.
7. LE-29: the top bar names the current offset while older times use their date's offset. Options: A keep it as it is
   (UIR-D17); B show the offset next to the times of a list or range that crosses a daylight-saving change; C keep the
   pages and say in the top bar's hover text that each time uses the offset of its date. Recommendation: C.

## Critique

Second reading, 2026-10-31T23:25Z-2026-11-01T00:05Z: every Major and Minor finding checked against its frames, the exports and
the code at 1a8e76f3; two new runs (r10, r12) and the unread frames added. What changed:

- Corrected: the UTC times of 2026-10-19 were one hour late (that date is in summer time): collector process
  start, sleep and agent start (CIM and the page's per-date offsets). LE-01's model numbers follow:
  291.6 h / 4.41 h = 66.1 at 23:09Z (65.6 measured), 142 after the wake; the quiet window's corrected mean, median and
  p95 are 15.3, 9.8 and 11.4 ms/s (LE-04, check d).
- LE-01: the 60 s stored mean is dominated by burst seconds (median 722 ms/s); the doctor line is read in the code,
  not observed; the frame-timing provider has no `on_event` at all; bug-class search done.
- LE-02: the cause is confirmed in the code (not reproduced in a test): `Sink::register_series` forwards later series
  to the store only. A service restart does not help, the same gap covers PawnIO series and devices that appear later,
  and the Sources sample counts show the 20.8 min delay; the fix is made concrete.
- LE-05: raised from Minor to Major (a false "Comparable" verdict under the default settings).
- LE-09: counts corrected (122 OTHER, 21 AI, 2 unlabelled; not "128 s OTHER, AI only 09:54:50Z-09:55:04Z"); cause
  located (process rows thinned on IDLE seconds before the fix); new seconds not affected (inferred); now a question.
- LE-11: "leave out absent GPUs as LC-01 does for drives" was inaccurate (LC-01 shows them as weak lines); the defect is
  in the default charts, which also list absent drives, and in the raw-id name.
- LE-12: the query asks one column per physical pixel, so "no data" is more frequent at the development PC's own geometry.
- Sharpened causes with file and line: LE-14, LE-21, LE-22, LE-23; LE-06, LE-07, LE-12 checked at the development PC's geometry.
- New: LE-24 (live values behind the status refresh; the run-1 busy notice reproduced in r10), LE-25 (export tag
  bits), LE-26 (fan Duty dash), LE-27 (AI data period), LE-28 (disconnected wording), LE-29 (offset label).
- Coverage added: r10, the development PC's own view (2560 x 1350 px, text 115 %, its Measurements view); r12, the
  disconnected state; Components parts 9-12, Bottlenecks Details (`r5-tl-details-*`), Settings at 1600 px. Sensors
  parts 5-16 and Compare parts 2-16 repeat earlier parts. The light theme was left out: Windows apps are set to dark,
  so "auto" is dark.
- Re-verified without change: LE-03, LE-06, LE-07, LE-08, LE-10, LE-13, LE-18, LE-20, LE-23, check b, #84 of check c.
  Not re-verified: LE-15, LE-16, LE-17 (the GUID fragment), LE-19, `r9-sens-04`'s values.
- Classification: each finding now ends with "Class: clear fix" or "Class: question" and a reason; seven questions
  (two added: 6 and 7).
