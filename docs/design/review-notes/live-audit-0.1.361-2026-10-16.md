# Live UI audit of 0.1.361, 2026-10-16

Live audit of Perfy 0.1.361 (d181459) through the real window, captured off screen against the installed
service. The 0.1.358 and 0.1.361 changes work on live data: Now tile areas, Storage tile, calm removable-drive lines,
Measurements and Bottlenecks (renamed, linked), Hardware support card, Components, CPU card headings, Advice and About.
One Major finding (Compare result hides column B at the default window size), 4 Minor and 6 Polish.

Status: findings LD-01 to LD-11. Integrated on main: LD-01 (7be06099), LD-02 (a5f50aaf), LD-03 (08434e1f) and
LD-05 (with this note). Open: LD-04 (re-measure) and the polish LD-06 to LD-11 (LD-06, LD-08, LD-09 and LD-11
written, unbuilt, in the wt/n27-ld worktree's pending folder).

As of: 2026-10-16 (captures 05:58Z-06:33Z; export cross-checks over 05:15Z-06:30Z UTC)

## Scope and method

- Build: detached worktree of d1814595 (the 0.1.361 package commit), removed afterwards, with
  `PERFY_PRODUCT_VERSION=0.1.361`, `PERFY_BUILD_COMMIT=d181459`, `CARGO_BUILD_JOBS=16`, a `CARGO_TARGET_DIR` outside the
  repository and `cargo build --release --locked --offline -p perfy --example livecap`. The window reports "Perfy 0.1.361
  (d181459), build 0.1.361+d181459, protocol 6" and the service the same build, so the service accepted it. Page names
  Measurements and Bottlenecks needed no change (the `Page` variants kept their names).
- Tool: `livecap` from the earlier audit (source read in full first), rewritten in the worktree as a script runner
  (never committed): commands `page`, `wait`, `shot`, `sweep`, `move`, `click`, `gone`, `wheel`, `top`, `zoom`, `save`.
  It creates the window inactive, at the bottom of the z-order, off screen at (3200, 100) pt, 1600x1000 px at scale
  1.5, drops real input, injects its own pointer events (one event batch per frame, press and release in separate
  frames), saves frames through `ViewportCommand::Screenshot` and writes only PNG files and its log. Dark theme
  from a scratch `ui.toml`, `APPDATA` in a scratch folder. A scratch power setting (80 PLUS Gold, 1 000 W) was used
  for runs 2 onward. "Save the report" was not clicked (it writes to the Documents folder, not to `APPDATA`).
- Runs (about 21 launches, 05:58Z-06:33Z): all pages swept at 1600 px (run 1); Now hovers, Bottlenecks Details and
  Explain, Measurements cursor and "What limited this?", Compare dropdown and result (also at 3000 px), Advice All
  view and Inputs, the changelog, and Now at a 1000 px layout (zoom 1.6). Frames were read as images; pixel checks
  were scripted (Python, Pillow, numpy) on the five tile areas.
- Tile stability method: the area height per pixel column of each tile, frames 1 s to 50 s apart, best integer shift,
  text regions masked. Result in the 0.1.358 table below.
- Cross-checks: `perfy.exe export` (CSV, redaction on) for `cpu.*`, `disk.*` and `disk.busy`, and `perfy.exe report
  --out <scratch>` at 05:56Z and 06:32Z.
- Agent: running (processes since 07:53 local, session 1). Sensors & coverage reads "An agent serves this session
  (GPU sensors, cooler, Game Mode and the foreground application)"; GPU (ADLX), Kraken, Game Mode and foreground
  values are present. Not started or touched.
- Not reviewed frame by frame: Measurements frames 07 to 16 (page bottom repeats), Sessions beyond the first screen,
  Settings beyond Units, Connection and About, a 1000 px layout of pages other than Now (one frame each of Bottlenecks,
  Sensors, Compare, Components and Advice was captured, not read).
- Not reached: an alert in the badge, Connecting, service-down banner, the Hardware support "Save the report" action.

## 0.1.358 and 0.1.361 changes on live data

| Change | Result |
|---|---|
| Tile background area | CPU, GPU, Memory, Storage, Network and Power tiles draw a filled area from the tile bottom over the full tile width (306 px for 5 min, about 1.02 px per second), in a grey lighter than the tile. Area heights match the data: the Storage tile shows a full-height block for the 90 s with disk.busy above 95 % (export: 90 of 318 s above 95 % between 05:53:00Z and 05:58:20Z, from 05:56:04Z to 05:57:31Z). Correct. |
| Zero-based stepped scale | Every area starts at the tile bottom (zero). CPU and Storage are 0-100 %. The Network tile scale is set by one spike (see LD-07). |
| Text readable, not cut | Brighter tile text is readable over the area in all tiles at 1600 px and at the 1000 px layout (zoom 1.6): no ellipsis, secondary lines wrap ("CCD 0 (V-Cache) 29.8 %, CCD 1 38.9 %", "Active time . C: WD_BLACK SN850X 4000GB (NVMe)", "Received 3 kbit/s . sent 15 kbit/s"). LC-09 fixed. |
| Power tile PSU loss line | "CPU 118 W, Graphics 18 W, Rest of PC 60 W, PSU loss 22 W" against "218 W" (also 108 W = 40+17+40+11, 153 W = 78+16+44+15, 219 W = 120+17+60+22). Two of six frames differ by 1 W through rounding (LD-06). LC-11 fixed. The hover states "DC load 196 W ... Efficiency 90.1 % at 21 % of 1 000 W (80 PLUS Gold)". |
| Value stability | Frames 1 s apart: the area at column x equals the previous frame's column x+1 (shift 1 px), mean absolute difference 0.00-0.08 grey levels, 0.01-0.06 % of unmasked pixels differ by more than 10 levels (CPU, GPU, Memory, Storage, Network, Power). Frames 8 s apart (shift 8 px) and 49 s apart (shift 52 px): 0.04-0.54 % and 0.00-0.78 % of pixels differ. Past values only slide left. The Power tile after 49 s differs in 41 % of pixels because its stepped scale moved from 108 W to 153 W (the area is re-scaled, by design). |
| Storage tile drive | "Active time . C: WD_BLACK SN850X 4000GB (NVMe)" in every one of about 40 frames from 05:58Z to 06:30Z. Export, 15 min mean disk.busy: SSD 0.147-0.270, HDD 0.052 until 06:10Z and 0.0002 from 06:15Z, USB stick 0.0001. No switch between drives. |
| Removable drives | Disks card: the three drives without samples read as one neutral line each: "USB stick: no activity data", "Generic Flash Disk: no activity data", "Msft Virtual Disk: no activity data" (frame now-07). LC-01 fixed. The plugged Kingston stick (E:) keeps its block. See LD-02 for a remaining amber case. |
| Measurements | Name and label correct. "Show in Measurements" from Bottlenecks opens a 10 min range centred on the selected second (selected 08:16:14 local, range 08:11:14-08:21:14) with the cursor line and its time label in both charts, "Cursor: 08:16:14" and "At cursor 33.0 %" (frame w1-meas). "What limited this?" opens Bottlenecks on the cursor second (08:17:18) with the Explain panel and a 41 min 48 s range (w2-whatlimited). |
| Bottlenecks | "Details: off" button (frame r9-a), "Details: on" shows 14 resource lanes (r3-tl-details-on); "Shade by confidence" unchecked by default; both toggles written to the scratch `ui.toml` as `[timeline] details, shade` after `save_view`. Workload lane uses gold (Compiling) and green (General use) with a "Workload:" legend row (LC-17 fixed). Explain has "Show in Measurements" and "Open in Sessions & events". |
| Hardware support card | First card: "8 of 8 components supported", eight green rows, the sentence "...attach the report that "Save the report" writes to your Documents folder..." and a "Save the report" button (not clicked). Network row names adapters (LC-18 partly fixed, LD-09). |
| Compare default | "Change: X3D service (amd3dvcacheSvc) stopped -> running, 2026-10-15 21:05:26" (a performance-relevant change, device named, no raw ids). The list below it starts with that change, then network adapter and disk count changes. LC-05 fixed. The result view has LD-01. |
| Components | Unconnected board inputs hidden under "Unidentified inputs (not checked)"; no "0.0 C" rows. Columns fit: "Memory: Page faults" Max "1 617 446 /s" with a gap before the next column. LC-02 and LC-10 fixed. |
| CPU card | Columns "Load | Max 15 min | Busiest CPU | Eff. clock | Temp | Cores power | Parked"; clocks "146 / 768 MHz"; rows "Busiest thread" and "Tctl 56.8 C of 95.0 C (38.2 C headroom)". The Tctl hover names the source ("Shown: Ryzen Master SDK", "Board sensors (PawnIO): 82.9 C"), the limit, and says "A CCD can read a few degrees above Tctl: both are as the CPU reports them". The "Max 15 min" hover reads "The highest Load of the last 15 minutes; the hover text of the Load gives the minimum and mean". LC-14 and LC-16 fixed. |
| Advice | Badge "Advice (3)" = "To act on (3)" = `perfy report` summary "3 items to act on (0 alerts)" at 05:56Z (D12, GAME.cpu1t, BUILD.link) and at 06:32Z (D12, GAME.display, BUILD.link). Item titles carry no rule ids ("Evidence of Main thread limits the game (5)", "Notes of Single-threaded link phase (1)"). GAME.cpu1t has the step "1. Lower the settings that load the game's main thread: view distance, crowd and traffic density, simulation and physics detail." The Inputs paragraph reads "labels: 70 % of the labelled seconds of the last 30 days follow the current rules (version 6); Perfy relabels the others from the stored measurements, newest first" at 06:16Z (report: 5 % at 05:56Z); the line is gone at 06:27Z (complete). See LD-05. LC-08 fixed. |
| Settings > About | Newest entry "0.1.361 - 2026-10-16", then 0.1.358, 0.1.352; no Unreleased section. Version lines "Perfy 0.1.361 (d181459), build 0.1.361+d181459, protocol 6". |

Value cross-checks (frame against the stored second): CPU tile at 08:05:12 local (37.8 %, CCD 0 42.8 %, CCD 1 32.9 %,
Tctl 91.9 C) against export 06:05:11Z (package 40.1 %, CCD 0 45.3 %, CCD 1 34.9 %, Tctl 92.8 C from the SDK and 94.4 C
from PawnIO): the same range within one second of variation. HDD temperature 34 C, 0 reallocated, 0 pending, 0
uncorrectable, CRC 746 on Now against the export (34, 0, 0, 0, 746). SSD 45 C, wear 1 %, fill 87.4-87.8 % against
`disk.temp` 44-45, `disk.wear` 0.01, `disk.fill` 0.875. Memory total 61.4 GiB on Now, Components and Advice (LC-07 fixed).
The 15-minute tile statistics did not match the export (LD-03).

## Findings

### LD-01 Major | Compare | The result table is wider than the window; column B and the Statistics frame run off the right edge

- Frames: shots14 `c-result.png` (1600x1000 px), against `shots15 c-wide.png` (3000x900 px).
- What is wrong: after "Compare the windows" with the default change and 24 h each side, the Statistics grid is
  sized by its longest cell, the "Limiter shares" text of column A ("GPU AMD Radeon RX 9070 18.0 %, CPU (single thread)
  11.2 %, CPU (all cores) 5.1 %, Disk D: WDC WD80EAZZ-00BKLB0 (HDD) 0.0 %, Disk C: ... 0.0 %, Commit charge 0.1 %, Memory
  0.1 %"). At 1600 px (the capture window, 1067 x 667 pt at scale 1.5, close to a default window) the column B ("B, 13 units (95 % CI)")
  starts beyond the right edge: none of its values is visible. At 3000 px column B starts at x = 1634 px and is itself
  cut. The page scroll area is vertical only (`app.rs:896` `ScrollArea::vertical()`).
- Impact: the page's purpose is the A-against-B comparison; at the usual window size half of it cannot be read.
  Wrong result display under a normal condition.
- Suggested fix: wrap the "Limiter shares" cells (or list one limiter per line), omit 0.0 % shares, cap column widths,
  and add a kittest at 1067 pt with a six-limiter value. Search the other grids for the same class (an unwrapped cell
  that defines the column width).

### LD-02 Minor | Now, Disks card | A healthy HDD shows five amber "no reading for 36 s from SATA health (SMART)" rows when the window opens between slow samples

- Frames: shots1 `now-06.png` (run 1, 05:58:20Z); not present in shots10 `r10-now-06.png` (run 10, 06:15Z).
- What is wrong: the SATA health series (temperature, reallocated, pending, uncorrectable, CRC) are polled every 10
  minutes (export: samples at 05:30, 05:40, 05:50 and 06:00:00Z). A window opened 8 minutes after the last sample has
  no value for them in its first seconds, and the card writes "no reading for 36 s from SATA health (SMART)" in the
  warning colour, the age being the age of the connection. At 06:15Z the last sample (06:10Z) was inside the window's
  start-up data and the rows showed 34 C, 0, 0, 0, 746.
- Impact: false warning (same class as LC-01) for up to 10 minutes after every window start; the Sensors page lists the
  source as Ok.
- Suggested fix: age the message from the series' own cadence (not "since the connection"), or show "next reading
  within 10 min" in the neutral colour while the age is under twice the cadence.

### LD-03 Minor | Now | The "15 min" statistics of tooltips and of the "Max 15 min" column cover about 10 minutes in a freshly opened window

- Frames: shots2 `r2-hov-cpu.png` (tooltip "15 min: min 0.6 %, max 100.0 %, mean 26.7 %, last at 08:05:12"), window opened
  at 06:04:51Z.
- Evidence: `perfy export --metric cpu.busy` for 05:50:12Z-06:05:12Z (897 samples of the package): min 0.1 %, max 100.0 %,
  mean 21.7 %. The last 600 samples (05:55:12Z-06:05:11Z): min 0.6 %, max 100.0 %, mean 29.8 %; the last 420: 0.6 %,
  87.2 %, 18.7 %. The tooltip's min 0.6 % and mean 26.7 % lie between the 600 s and 897 s windows, so the ring held
  about 10-11 min *(inferred: the ring is seeded with about 10 min of stored data)*. The 0.1.352 audit saw the same
  ("0.2 %, 86.5 % over 10 min").
- Impact: a label that states 15 min over a shorter window for the first 5 minutes of a window's life; the CPU card's
  "Max 15 min" and the Tctl hover "15 min: min 53.4 C, max 95.3 C" carry the same label.
- Suggested fix: seed the ring with 15 minutes, or print the covered span ("10 min: ...") until the ring is full.

### LD-04 Minor | Sensors & coverage | Collector CPU above the 15 ms/s budget while the relabel runs

- Frame: shots1 `sensors-04.png` (05:59-06:00Z): "Collector CPU now 11.8 ms/s, Mean 15 min 71.8 ms/s, p95 246.1 ms/s, Of one
  core 1.2 %, Memory 137 MiB, budget 15 ms/s" (amber), with the new line "Of which up to 49.2 ms/s for the relabel after a
  classifier upgrade (mean, 15 min)".
- What is wrong: the mean minus the relabel share is 22.6 ms/s, still above the V5 limit of 15 ms/s mean. The window
  was measured during the relabel, an Advice evaluation (3.9 s), `perfy report` and this audit's History queries, so
  the figure is not a steady state *(unverified)*. The budget text still stands in the Memory column (LC-20 persists).
- Suggested fix: re-measure after the relabel has finished and 1 h without UI activity; move the budget note under
  the CPU columns.

### LD-05 Minor | Advice | The relabel progress is only inside the collapsed "Inputs read (16)"; the advice changed when the relabel finished

- Frames: shots1 `advice-01.png` (05:58Z, "Gaming 56 sessions, 14 h 50 min ... States: Limited 80.4 %, Unconstrained 16.5 %, Capped
  3.1 %", item "Main thread limits the game") against shots21 `y-adv-01.png` (06:33Z, "47 sessions, 15 h 07 min ... Limited
  52.2 %, Capped 39.4 %, Unconstrained 8.5 %", item "Frame rate is capped" with a purchase advice for a display of at least 120 Hz
  with VRR).
- What is wrong: while 5-70 % of the 30 days followed the current rules, the page showed advice that differs from the
  advice after the relabel (GAME.cpu1t replaced by GAME.display; session count 56 to 47), and the only hint is the line
  "labels: 70 % ... follow the current rules" inside a collapsed section. The badge count stayed 3.
- Impact: a purchase-class item appeared only after the relabel; a reader acting on the early result would have followed
  advice that the same data later replaced.
- Suggested fix: one line next to "Computed N min ago": "Relabelling the stored seconds: 70 % done, advice may change"
  while the relabel runs; mark items of an incomplete relabel "Early".

### LD-06 Polish | Now | Power tile lines sum to the headline within 1 W, not always exactly

- Frames: shots2 `r2-hov-cpu.png` (238 W; 136 + 19 + 60 + 24 = 239) and shots12 `s-now-b.png` (127 W; 50 + 23 + 40 + 13 = 126).
  Four other frames sum exactly.
- Fix: round the PSU loss line as headline minus the rounded parts (largest-remainder rounding).

### LD-07 Polish | Now | The Network tile area is empty apart from one spike

- Frames: shots13 `e0.png` to `e50.png`, `r2-hov-gpu.png`. The scale is set by the largest value of the 5 minutes (a
  burst of about 4 Mbit/s *(inferred from the scale)*) so the 2-3 kbit/s baseline is below 1 px; the tile shows a single needle.
- Fix: a logarithmic or percentile-capped scale for rate tiles, or the same area with the spike clipped and marked.

### LD-08 Polish | Bottlenecks | A lane label is cut with an ellipsis

- Frame: shots3 `r3-tl-details-on.png`: "Disk D: WD80EAAZ-2CX1..." in the lane label column. Fix: widen the column to the
  longest label or wrap it.

### LD-09 Polish | Sensors & coverage | Hardware support: Network lists five adapter aliases, Storage does not mark the removable drive

- Frame: shots1 `sensors-01.png`: Network "Wi-Fi 3, Wi-Fi 2, Wi-Fi 4, Wi-Fi, Ethernet"; Storage "SanDisk Ultra USB 3.0, WDC WD80EAZZ-00BKLB0,
  WD_BLACK SN850X 4000GB". The adapter changes in Compare ("Network adapters 5 -> 4 and 3 minor changes") suggest that
  the extra aliases are leftovers *(inferred)*. Fix: list the adapters in use first, collapse the rest ("and 3 others"),
  and tag removable drives ("SanDisk Ultra USB 3.0 (removable)").

### LD-10 Polish | Measurements | Heat map row label cut, overview dates over the bars (LC-21 persists)

- Frames: shots19 `w1-meas.png`: "CCD 0 (V-Ca" at the left edge of the heat map; the overview's dates "2026-10-04 16:11:54"
  and "2026-10-16 08:29:05" are drawn on the grey bars. Fix as in LC-21.

### LD-11 Polish | Measurements | A cursor set by a click shows "Cursor: hh:mm:ss" without a line and "At cursor" reads "-" once the pointer leaves

- Frames: shots19 `w2-pinned.png` (click at 08:17:18, pointer gone: text "Cursor: 08:17:18", no line, "At cursor -") against
  `w1-meas.png` (cursor set by "Show in Measurements": line, time label and "At cursor 33.0 %"). shots17 `u1-meas.png`
  shows the same state after "Show in Measurements" when the injected pointer was released over the plot
  ("Cursor: 08:09:48" at the pointer's x, not the selected 08:14:35), reproduced once; the tool sends press and release
  in separate frames, so a real click may differ *(unverified)*.
- Fix: draw the line for every cursor the label names, or clear the label with the pointer.

## Fixes confirmed in this run

Fixed: LC-01, LC-02, LC-05, LC-07 (61.4 GiB on Now, Components and Advice), LC-08, LC-09, LC-10, LC-11, LC-14, LC-16,
LC-17. LC-06 does not show: the X3D service reads "running" on Components and Advice has no D5 item (the stale-snapshot
case itself was not tested). Persisting: LC-20 (LD-04) and LC-21 (LD-10). Not re-checked: LC-03, LC-04, LC-12, LC-13,
LC-15, LC-19.

## Actions

1. LD-01: wrap or cap the Compare grid cells, with a kittest at 1067 pt.
2. LD-02: age "no reading" messages by series cadence.
3. LD-03: seed the 15-minute ring with 15 minutes or label the covered span.
4. LD-05: show the relabel progress at the top of Advice.
5. LD-04: re-measure the collector cost after the relabel (V5).
6. Polish LD-06 to LD-11 by page.

## Open question

- Whether `livecap` (script runner) should be kept as a scratch tool. Recommendation: keep it scratch; the audit needs it
  a few times a week and the `App::page` field is already public.
