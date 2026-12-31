# Live UI audit of 0.1.798, 2026-11-03

Live audit of Perfy 0.1.798 (bcd5293) through the real window, captured off screen against the installed
service, with report, hardware report and export cross-checks, read a second time. No Major finding. The 0.1.798
changes work on this PC: Know your PC with its ranking, lessons and Advice "Why?", the Hardware support card, the
relabel notice. 6 Minor, 7 Polish. Of LE-01 to LE-29: 21 fixed, 5 still present, 3 not checkable.

Status: LV-01 to LV-13 fixed (commits of 2026-11-03 and 2026-11-04 named LV-nn); second reading done (section Second
reading). Fixes that need no product decision and two questions at the end.

As of: 2026-11-03 (captures 2026-11-03T08:11:45Z-08:15:15Z, 08:21:01Z-08:32:14Z; reports 08:09:43Z; exports
08:10Z-08:35Z, data windows 2026-10-16T09:57:58Z-09:59:55Z, 2026-11-02 from the wake to 2026-11-03T08:12:30Z UTC; code at
bcd52932)

## Scope and method

- Build: the worktree `Perfy-wt-audit798`, detached at bcd52932 (the 0.1.798 package commit), its own target folder,
  `PERFY_PRODUCT_VERSION=0.1.798`, `PERFY_BUILD_COMMIT=bcd5293`, `CARGO_BUILD_JOBS=8`,
  `cargo build --release --locked --offline -p perfy --example livecap` (1 min 11 s). The `livecap` source of the
  0.1.448 audit was found in the scratch folder (`n31/audit/livecap/main.rs`) and compiled unchanged against bcd52932;
  it was copied into `crates/perfy/examples/livecap/` for the build only and removed; `git status` of the worktree is
  clean. The tool logged the service's Hello in every connected run: "window 0.1.798 (bcd5293); service proto 6 build
  0.1.798+bcd5293; pipe Perfy.Ui.v1"; Settings, About shows the same builds and "owned by NT SERVICE\Perfy, served by
  the Perfy service's process" (`r1-set-02`).
- Tool: as in the 0.1.448 audit (same `App`, `SystemClock`, `TimeZone::system()`, `PrefsStore::user_default()`, a
  `Local` that refuses the agent start, "Save the report" and "Show in folder"; window inactive, bottom of the
  z-order, no taskbar button, at (3200, 100) pt; real input dropped). `APPDATA` pointed at a scratch folder whose
  `ui.toml` sets the dark theme, decimal point, text 100 % and the development PC's power setting. Nothing was clicked that saves, starts or opens anything; the service was not stopped, restarted or
  reconfigured; nothing ran elevated.
- Runs (6 launches, scratch folders `audit798/shots/r1` to `r6`): r1 every page swept at 1600 x 1000 px, 1.5 px/pt
  (1067 pt); r2 a Know your PC lesson and Advice's "Why?"; r3 every page at 960 x 1000 px, 1.5 px/pt (640 pt, the
  window's minimum width `MIN_WINDOW_SIZE`); r4 a Compare run, a game session, Explain, the top bar hover, a lesson at
  640 pt; r5 the classifier trace and a 4 s top bar hover; r6 the disconnected state through an unserved
  `perfy-test-<uuid>` pipe. Frames were read as images, directly or as contact sheets (Pillow).
- Cross-checks: `perfy.exe report --out` (08:09:43Z, 44 782 bytes, redaction on, `cli/report.md`); `report --hardware
  --out` (08:09:43Z, 9 927 bytes, `cli/hw.md`); `perfy.exe export` (CSV, redaction on): `label.workload` and
  `frame.fps` 2026-11-02T08:10Z-2026-11-03T08:10Z (42 897 rows); `cpu.tctl` 07:57:30Z-08:12:30Z; every series
  08:01:20Z-08:01:40Z (5 692 rows, 440 series); `label.tags`, `label.version`, `gpu.power.*` for 10 min of a game
  of 2026-11-02; `label.tags` 2026-10-16T09:57:58Z-09:59:55Z; `self.cpu.time` for 31 min after the wake of 2026-11-02.
- Machine state: the service had run for 30 minutes, with PawnIO
  enabled. Other workflow tracks built and tested Rust code during the captures (package load up
  to 100 %, top processes `perfy_collector-<hash>.exe` test binaries, `r3-now-09`). Display 2560 x 1440 at 150 %;
  Windows apps dark.
- Not reached: the Hardware support "Why?" (every row is Supported or None, and `support::explains` gives a "Why?"
  only to a limited, Off, missing or unchecked row); the CP2-08A IntelMSR line (AMD CPU); the Windows build line
  (`nt-proc` ok); a drive without a health source (both drives have one); a two-core-type AMD CPU; a game, a local AI
  session or a sleep since the install; the light theme.

## Checks asked for this release

| Check | Result |
|---|---|
| Know your PC | "For your PC" lists 5 lessons marked "Advice points here" and "What Perfy measures..." (`r1-learn-01`); they match the 6 items to act on (both AI items share one lesson). "All topics": 6 for other hardware hidden behind "Show all topics". A lesson ("Boost, power and temperature limits", `r2-lboost-01`) quotes this PC's values (stock PPT 200 W, limit 95 °C, the same as Now's "PPT /200.0 W", "Tctl ... of 95.0 °C"), has "More detail", its sources line and "Advice checks this on your PC". Advice's "Why?" on "Frame rate is capped" opens "Refresh rate, VRR, vsync and frame caps" with "The highest refresh rate your display lists is 60 Hz" (`r2-whygame-01`). At 640 pt the lists and the lesson wrap within the width (`r3-learn-01`, `r4-nlesson-01`); the top bar overlap of LV-04 applies. Disconnected: "Not connected: Know your PC needs the service for the topics about this PC's hardware; the general topics show below" (`r6-learn`). |
| Hardware support card | "8 of 9 components supported; not on this computer: Battery"; Battery "None", "This computer has no battery." (`r1-sens-01`, report `hw.md` the same). Storage names both drives; no drive line (both have health). Vendor runtimes: "NVIDIA runtime nvml.dll: not installed (no NVIDIA display driver)" (`r1-sens-02`, `hw.md`). IntelMSR and Windows build lines: not applicable on this PC (see Not reached). |
| Sensors & coverage | Sources "20 of 21 sources Ok" (battery Unavailable, "no system battery"; #122). Drive bus in words on Components: "NVMe SSD, NVMe bus", "HDD, SATA bus" (`r1-comp-08`). |
| Frame-rate gap fix | Not checkable: no GAME second since the install (last GAME second on 2026-11-02, under 0.1.760). For reference, the four game runs of 2026-11-02 stored isolated 0 fps seconds: 16 of 2 513, 11 of 1 100, 24 of 2 800, 17 of 119 (`cli/wl-24h.csv`), the defect the fix addresses. |
| Tctl and the classifier 9 relabel | Running. Advice: "Perfy is updating older data to the current rules: 44 % done; advice may change when it ends" (08:14Z, `r1-adv-01`), 51 % at 08:24Z (`r3-adv-01`); the report: "classifier version: 8, 9", "44 % of the labelled seconds of the last 30 days follow the current rules (version 9)". Cost card: "Of which up to 44.5 ms/s for the relabel after a classifier upgrade (mean, 15 min)"; collector 15.3-39.3 ms/s now, mean 54-64 ms/s, p95 234-241 ms/s, amber budget (`r1-sens-04`, `r3-sens-05`; no progress on that line: #125). Both `cpu.tctl` series are stored every second (896 s each, 07:57:30Z-08:12:30Z); PawnIO minus SDK: median +1.6 °C, range -4.3 to +22.4 °C. |
| AMD core labels | This CPU has one core type: Now and Components say "CCD 0 (V-Cache)", "CCD 1"; Components lists "Core group kind, CCD 0 (V-Cache): CCD" (`r3-comp-02`). The "Core group" wording for two core types is not checkable here. |
| Off notice after the PawnIO re-enable | No stale line: Board sensors "Supported", source `pawnio` "Ok" with 1 439-2 036 reads (`r1-sens-03`, `r3-sens-05`), `hw.md` "ok", 1 145 reads; no Off or error line on Sensors & coverage, Now or Advice. "PawnIO device: closed to this account (only administrators can open it)" is the window's own check as the signed-in user (`r1-sens-02`). |

Value cross-checks: Advice "Advice (6)" and "To act on (6)" against the report summary "6 items to act on (0
alerts)". Gaming "<n> sessions, <h> on <d> days", "States: Limited 52.7 %, Capped 41.2 %, Unconstrained 6.1 %"
against the report (the same sessions, hours and shares). Local AI "<n> sessions, <h> on <d> days" against the
report "14 sessions on 1 day, 2026-10-16". HDD CRC <n> (Now, Components) against D6 "<n>, unchanged since 2026-10-04".

## Findings

### LV-01 Minor | Now, Components | The HDD shows an amber "Wear – no value · SATA health (SMART)" line

- Frames: Now, D: <HDD model> (HDD): "Wear – no value · SATA health (SMART)" in amber (`r1-now-06`,
  `r3-now-06`); Components live values "D: <HDD model> (HDD): Wear – – –" (`r1-comp-09`).
- Cause: `crates/perfy-collect/src/providers/disk_health.rs:83-90`: `ATA_METRICS` lists `disk.wear` for every ATA
  disk, and 0.1.798 reads it from the ATA statistics page of SATA SSDs only ("the wear of SATA SSDs is read from their
  statistics", CHANGELOG 0.1.798). An HDD has no wear figure, so the series is described and never written, and Now
  marks a described series without a value as a source problem.
- Impact: a warning-coloured line on every desktop with a SATA hard disk, pointing at a source that works.
- Fix: describe `disk.wear` for an ATA disk only when the device offers the statistic (or when its class is SSD); a
  test with an HDD inventory expects no wear series. Bug-class search: series described per protocol instead of per
  device capability (the NVMe list, `disk.throttle.time`).
- Class: clear fix.

### LV-02 Minor | Sessions & events, Bottlenecks, Compare | The upgrade is recorded as the change "Batteries: not recorded -> 0", and Compare picks it as its default change

- Frames: Events "2026-11-03 08:44:33 Change: Batteries: not recorded -> 0" at the top of Sessions & events
  (`r4-sess-game-03`) and as the only event of Bottlenecks' hour (`r1-tl-01`); Compare's default "Change: Batteries not
  recorded -> 0, 2026-11-03 08:44:33" (`r1-cmp-01`). 08:44:33 local is the first inventory snapshot of 0.1.798
  (07:44:33Z, `hw.md`).
- Cause *(inferred from the frames and the CHANGELOG)*: 0.1.798 records battery facts for the first time (LAP-02);
  the change detection compares the new snapshot with one taken by 0.1.760, which had no battery key, and writes the
  new key as a change. Nothing on the PC changed.
- Impact: every user of 0.1.798 gets a false hardware change at the upgrade, and Compare's default compares before and
  after it. The same will happen with every inventory key a later version adds.
- Fix: question 1.
- Class: question (whether a key a new version records is a change is a product decision).

### LV-03 Minor | Bottlenecks, Advice (stored labels) | Seconds whose collection is missing are stored as IDLE with confidence 0 instead of left unlabelled

- Export 08:01:20Z-08:01:40Z: 330 samples per second before and after; 08:01:28Z 237, 08:01:29Z-08:01:31Z 54-62
  (only `emi`, `nvme`, `power` and `analytics`; no `pdh-cpu`, `pdh`, `nt-proc` or process rows). The stored labels of
  08:01:29Z-08:01:31Z read `label.state` IDLE, confidence 0, every role off, version 9; the seconds around them are
  LIMITED or UNCONSTRAINED. Measurements shows "Gaps in range: 1 no data (5 s)" for the same seconds (`r1-meas-02`).
  The machine was under build load.
- Cause *(read in the code, not reproduced in a test)*: `crates/perfy-analyze/src/pipeline.rs:1182-1240`
  (`idle_gate`): a missing input is pushed as `false` ("<name>: missing"), and a second is ACTIVE only if one input is
  true, so a second without CPU, GPU, disk and network inputs is IDLE. `docs/design/analytics.md` line 20: "A missing
  signal lowers coverage and confidence; it never ... counts as zero".
- Impact: a collection stall reads as an idle PC in the stored labels: Bottlenecks' idle share, sessions that split at
  such a gap, and process rows kept only on the 10 s grid for IDLE seconds (the mechanism of LE-09).
- Fix: when the gate's own inputs (CPU busy and the process section) are both missing, store no label for the second
  (a gap, as a dropped second is today); test: a second with only `emi` samples is unlabelled, not IDLE. Bug-class
  search: other gates that read a missing input as false.
- Class: clear fix (restores the stated rule for missing inputs).

### LV-04 Minor | Top bar, all pages at 640 pt | The confidence overlaps "Times in UTC+01:00"

- Frames: every r3 frame (960 px at 1.5 px/pt = 640 pt, the minimum window width): "Medium confi" and "Times in
  UTC+01:00" drawn on top of each other (`r3-now-01`, `r3-learn-01`); with "Limited by: CPU (all cores)" the overlap
  covers most of both texts (`r4-nlesson-01`).
- Cause: the right-aligned offset label is drawn without reserving its width from the left-hand status texts.
- Fix: lay the top bar out right to left (offset first), and shorten or drop the confidence when the rest does not fit;
  a kittest at 640 pt with the longest "Limited by" text.
- Class: clear fix.

### LV-05 Minor | Components, Sensors & coverage, Sessions & events at 640 pt | Tables and cards are wider than the page and are cut at its right edge

- Frames (640 pt): Components Storage live values: every name is cut to "C: <SSD model…" or "D: <HDD model…" and the Max
  column is outside the page (`r3-comp-09`, `r3-comp-10`); the CPU table names are cut to "CPU CCD 0 (V-Cache): …"
  for 15 rows (`r3-comp-03`); OS PATH lines are cut (`r3-comp-12`). Sensors & coverage, Perfy's own cost: the columns
  "Of the whole CPU", "Memory" and "budget 15 ms/s" are outside the page and the relabel and broker lines are cut
  mid-word (`r3-sens-05`, `r3-sens-06`). Sessions & events: session rows end mid-word without an ellipsis ("(1 min 04 s
  as Compil", `r3-sess-01`). At 1067 pt all of them fit (`r1-comp-08`, `r1-sens-04`, `r1-sess-01`).
- Cause *(inferred)*: these tables use fixed column widths sized for the longest name, and the cards take the width of
  their content rather than of the page; 0.1.760's narrow-window fixes (LE-06, LE-07) covered Now only.
- Impact: at the minimum window width the user cannot tell which drive metric a row shows, and the budget of the cost
  card is not visible.
- Fix: question 2 for the layout; kittests at 640 pt for these three cards and the session list.
- Class: question (how a table gives way at a narrow width is a UI choice).

### LV-06 Minor | Components | "L2 cache, CCD 0: 1 MiB" is the first core's L2, shown as the CCD's

- Frame `r3-comp-02` and `r1-comp-02`: "L2 cache, CCD 0 (V-Cache) 1 MiB", "L3 cache, CCD 0 (V-Cache) 96 MiB"; each
  CCD of this CPU has 8 cores with 1 MiB of L2 each (8 MiB per CCD).
- Cause: `crates/perfy-collect/src/inventory_platform.rs:418` documents `.l2_bytes` as "the level-2 cache of the
  group's first core"; `crates/perfy/src/ui/pages/sensors.rs:1663` labels it "L2 cache" beside the group's L3, which
  is the group's total.
- Fix: label it "L2 cache per core" (and per cluster for an E-core cluster, as the doc comment says); check the Know
  your PC slot that reads it (`learn/slots_more.rs:236`).
- Class: clear fix (a wrong figure as read).

### LV-07 Polish | Compare | The "Not comparable" reason uses workload codes and repeats its opening

- Frame `r4-cmp-01`: "Workload mix differs: GAME is 82 % of the labelled time on A against 0 % on B. Workload mix
  differs: BUILD is 8 % ...". The page names workloads "Gaming" and "Compiling" elsewhere. Fix: "Workload mix differs:
  Gaming 82 % on A against 0 % on B, Compiling 8 % against 69 %". Class: clear fix.

### LV-08 Polish | Report, hardware report | The GPU named by its PCI id, state codes, a source listed twice, a source count that differs from the window

- `cli/report.md`: "Limiters ...: GPU <PCI ids> 42.4 %", "VRAM <PCI ids> 81.3 %" (lines 213, 255, 276, 314) where the
  window says "GPU <graphics card name>" (`r1-adv-01`); D1 note "The graphics adapter <integrated GPU's PCI ids> was listed before";
  "States: LIMITED 52.7 %, CAPPED 41.2 %, UNCONSTRAINED 6.1 %" where the window says "Limited, Capped,
  Unconstrained"; the appendix lists "pdh: ok" twice. `cli/hw.md`: "22 sources listed, 1 not ok", with an `analytics`
  row "not in the status", 0 reads, where Sensors & coverage says "20 of 21 sources Ok". Fix: name devices and states
  as the window does; one line per source; leave `analytics` out of the count or say why it has no status. Class:
  clear fix.

### LV-09 Polish | Now (GPU) | Process ids get Min and Max columns

- Frame `r1-now-03`: "Second GPU memory user (PID) 2892 | 2892 | 38128". A minimum of process ids has no meaning. Fix:
  no Min and Max for `*.pid` rows (as LE-14 treats them as identifiers). Class: clear fix.

### LV-10 Polish | Now (CPU) | "Tctl 95.0 °C of 95.0 °C (0.0 °C over)" at the limit

- Frame `r3-now-02`; other frames read "(1.6 °C headroom)" (`r4-tz-hover`). Fix: "at the limit" for a difference
  below 0.05 °C, "over" only above it. Class: clear fix.

### LV-11 Polish | Advice | "Rank 2 of 2 in Gaming" with the first item hidden; Cross-workload shows Rank 2 before Rank 1

- Frames `r1-adv-01`: Gaming under "To act on" shows one item, "Rank 2 of 2 in Gaming" (the rank-1 item,
  GAME.gpupower, is "ok" and only under "All"); `r1-adv-05`: "Rank 2 of 2 across workloads" (X.commit) above "Rank 1 of
  2 across workloads" (X.power). The order follows cost class, then score (report "Order:" line); the rank follows the
  score. Fix: rank among the items shown, or order by the rank shown. Class: clear fix.

### LV-12 Polish | Advice (X.commit) | The finding quotes local AI time while its data period is all use

- Frame `r1-adv-04`: "nearly reached in 12 % of 47 min of local AI use over 1 day ..." and below it "Based on 150 h of
  use on 19 days, 2026-10-04 to 2026-11-03". Fix: name the workload in both lines, or state the share over the 150 h.
  Class: clear fix.

### LV-13 Polish | Sensors & coverage (disconnected) | "these states come from the last status the service sent" when none was sent

- Frame `r6-sens`: "Not connected: these states come from the last status the service sent" above nine rows "Not
  known yet: waiting for the service's status". Fix: say only the second when no status was ever received. Class:
  clear fix.

## Re-check of the 0.1.448 findings

| ID | Result | Evidence |
|---|---|---|
| LE-01 | Fixed | No sleep since the 0.1.798 install; after the wake of 2026-11-02 (0.1.760) stored `self.cpu.time` in the 30 min after it: mean 17.6 ms/s, median 11.1 ms/s, p95 15.6 ms/s (`cli/self-wake.csv`), no factor. |
| LE-02 | Fixed | 10 min of a game of 2026-11-02: 40 seconds at or above 0.97 x `gpu.power.limit`, 40 tagged power (`label.version` 9, relabelled); report GAME.gpupower "board power at its limit 54 % of gaming time". Live 0.1.798 labels of a game: not checkable (no game since the install). |
| LE-03 | Fixed | Report "0 alerts"; D1 post-BIOS "No regression ... The graphics adapter <integrated GPU's PCI ids> ... was not compared". |
| LE-04 | Not checkable | The relabel runs (cost card mean 54-64 ms/s, of which up to 45 ms/s relabel). Advice evaluation "last took 7.6 s (slowest part: cross scan, 3.8 s)" and 4.6 s (2.4 s) (`r1-sens-01`, `r3-sens-01`), during the relabel. Re-measure after it ends. |
| LE-05 | Fixed | Compare default, 24 h each side: "Not comparable. Workload mix differs: GAME is 82 % ... on A against 0 % on B" (`r4-cmp-01`). |
| LE-06 | Fixed | "Handles 217 680" in full at 640 pt (`r3-now-09`). |
| LE-07 | Fixed | Two tables with a gap at 1067 pt (`r1-now-09`); one table at 640 pt (`r3-now-09`). 1000 pt not re-run. |
| LE-08 | Fixed | Report AI.vram: "peak dedicated VRAM of the AI process during the sessions (its own memory): <inference server> 10.6 GiB in 14 sessions". |
| LE-09 | Not checkable | Decided A (leave); no local AI session since the install to check new seconds. |
| LE-10 | Not checkable | Decided A; not re-checked: the 2026-10-31 game session was not expanded, and the games of 2026-11-02 were CPU-limited. |
| LE-11 | Still present (part) | Default charts list only read devices (`r1-meas-03`: GPU temperatures of the discrete card only; Disk throughput C: and D: only). Now still names the removed GPU by its id: "AMD GPU <integrated GPU's PCI ids> (not present): no activity data" (`r1-now-03`, `r3-now-04`). |
| LE-12 | Fixed | "At cursor" values in every chart at six cursor positions (`r1-meas-02` to `-07`); "no data" only for the frame rate, which has no sample in the range. |
| LE-13 | Fixed | "perfy_collector-a686a7….exe", one ellipsis (`r3-now-09`). |
| LE-14 | Fixed | "Largest GPU memory user (PID) 2732" (`r3-now-04`). Min and Max of PIDs: LV-09. |
| LE-15 | Fixed | Advice: "Inventory of 2026-11-03 08:44:33; power plan, V-Cache service, page file and PATH read again at 2026-11-03 09:04:55" (`r1-adv-01`). |
| LE-16 | Fixed | "Inputs read (18)"; local stamps to the second on the page (`r1-adv-01`). The report keeps UTC stamps with microseconds ("2026-11-03T07:44:33.219284Z"). |
| LE-17 | Still present | The trace (now collapsed, "Classifier trace (53 lines, local time)") shows 4 lines at a time when opened, and its resource line ends "Network 0 = " and a shortened interface GUID (`r5-trace-01`). |
| LE-18 | Fixed | Limiter shares without 0.0 % entries; "CPU temperature (Tctl) +12.7 °C", no percentage (`r4-cmp-02`). |
| LE-19 | Fixed | "Energy (estimated): 7 Wh, less than 0.01 EUR" (`r4-sess-game-01`). |
| LE-20 | Still present | One display unplug still lists 9 events, 7 of them "... -> not recorded" (`r4-sess-game-03`); decision U34 A (group per device on the page) is not implemented. |
| LE-21 | Fixed | "Collector CPU 0.1 % of the machine over the last 2 min 46 s" (`r1-sens-01`). |
| LE-22 | Still present | Advice "Unconstrained 6.1 %" (`r1-adv-01`), report "UNCONSTRAINED", top bar and Bottlenecks "Not limited" (`r1-tl-01`); decision U27 A is not implemented (`crates/perfy/src/ui/glossary.rs:917` against `:980`). |
| LE-23 | Fixed | "C: <SSD model> (NVMe): no warning, ..." and "D: <HDD model> (HDD): ..." (`r1-comp-08`). |
| LE-24 | Fixed | Not reproduced in 5 connected launches under build load: values on the first Now frame, 16 s after the Hello (`r1-now-01`). |
| LE-25 | Fixed | `label.tags` of 2026-10-16T09:57:58Z-09:59:55Z: 117 rows, none ending in "?" ("thread_pool+commit_high+offload+prefill+vram_taken"). |
| LE-26 | Fixed | The Duty dash under "Duty" for every fan without a duty (`r1-now-09`). |
| LE-27 | Fixed | "47 min of local AI use in 14 sessions on 1 day, 2026-10-16" (`r1-adv-03`, report). |
| LE-28 | Fixed | One wording on every page: "Not connected: <page> needs the service", Now included; Hardware support "Not checked" (`r6-now` to `r6-learn`). |
| LE-29 | Still present | Hovering "Times in UTC+01:00" for 4 s shows no text (`r5-tz-hover`); decision U27 C is not implemented (`app.rs` adds no hover text to the label). |

Counts: 21 fixed, 5 still present (LE-11 in part, LE-17, LE-20, LE-22, LE-29), 3 not checkable (LE-04, LE-09, LE-10).

## Second reading

Every finding was checked again against its frames, the exports and the code at bcd52932. Dropped:

- A Gaming episode of 2026-11-02 that starts 16 s before its session (`r4-sess-game-01`):
  episodes are runs of the limiter's score, sessions runs of the workload (`docs/design/analytics.md` §8, session
  rules near line 586); by design.
- The two Tctl series differ by up to 22.4 °C in one second: two sources with different sampling; since classifier 9
  the SDK's value is used when present (commit 497d4e57). Not a defect of the window.
- An editor's image twice in Now's process tables (`r1-now-09`): two processes of one image in one list split into two
  columns.
- AI.vram's "27.0 GiB of the AI process in VRAM and in system memory through the GPU" next to a 16 GiB card: the
  wording names both memories; whether the cited `gpu.proc.first.local` holds both was not checked in the code
  *(unverified)*, so it is not reported.
- "PawnIO device: closed to this account" on the Vendor runtimes card: the expected result of the window's check as a
  non-administrator.

Changed: LV-02 from a clear fix to a question (the choice of what an added key means); LV-05 to a question (layout);
LV-06 raised from Polish to Minor (a wrong figure, not wording). LV-03's cause is read in the code and supported by the
export; it was not reproduced in a test.

## Fixes that need no product decision

1. LV-01: describe ATA wear only for drives that report it; test with an HDD.
2. LV-03: leave a second unlabelled when the idle gate's own inputs are missing; test with an `emi`-only second.
3. LV-04: reserve the offset label's width in the top bar; kittest at 640 pt.
4. LV-06: "L2 cache per core"; check the Know your PC slot.
5. LE-11 (Now part): name a gone GPU from the last inventory snapshot that listed it.
6. LE-17, LE-20, LE-22, LE-29: implement the recorded decisions and fixes (trace height and adapter name; U34 A; U27
   A; U27 C).
7. Polish: LV-07 (Compare), LV-08 (reports), LV-09, LV-10 (Now), LV-11, LV-12 (Advice), LV-13 (Sensors & coverage).
8. LE-04: re-measure the collector's mean and the evaluation time once the classifier 9 relabel has ended.

## Open questions

1. LV-02: a key that a new Perfy version records for the first time ("Batteries: not recorded -> 0" at the 0.1.798
   upgrade). Options: A no change event when the earlier snapshot was taken by a version that did not record the key
   (the new value is a baseline); B keep the event, worded "first recorded", and never take it as Compare's default
   change; C keep it as it is. Recommendation: A.
2. LV-05: tables wider than a 640 pt page. Options: A each table scrolls sideways inside its card; B below a width the
   Min and Max columns are dropped and names keep their full text, and the cost card puts its columns in two rows; C
   keep the 640 pt minimum but raise it to the width the widest card needs. Recommendation: B.
