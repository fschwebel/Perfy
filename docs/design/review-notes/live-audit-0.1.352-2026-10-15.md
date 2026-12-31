# Live UI audit of 0.1.352, 2026-10-15

Live audit of Perfy 0.1.352 (1fac191) through the real window, captured off screen against the installed
service. The 0.1.352 changes (CCD labels, Hardware support card, advice badge, tile charts, About, power cost,
Reconnect) look right on live data. One Major finding (false warnings for empty or virtual drives on Now), 9 Minor and
11 Polish.

Status: LC-01, LC-02, LC-05 to LC-11 and LC-14 to LC-19 fixed in 0.1.358 (PROGRESS next step 73); LC-12 and LC-13
were left to the tile rework; open: LC-03, LC-04 and LC-21 (History, next step 75) and the LC-20 re-measure.

As of: 2026-10-15 (capture 18:08:58Z-18:26:00Z; data window of the cross-checks 17:49Z-18:26Z UTC)

## Scope and method

- Build: detached worktree of 1fac191 (the 0.1.352 package commit), removed afterwards. The example `livecap` (source
  from the earlier audit's scratchpad, read in full first: it creates the window, drives pages through `App::page`,
  saves frames through `ViewportCommand::Screenshot`, drops real input, and writes only PNG files and its own log) went
  into `crates\perfy\examples\livecap.rs` of that worktree. The UI API had not changed. Additions, worktree only,
  never committed: pages Sessions and Components in the page list, the extras `reconnect`, `reconnect-now`,
  `changelog` and `hover` (the last one injects pointer positions into the tool's own input), `--skip-s`, and
  `App::send` made `pub` so that the tool can send the same `Command::Reconnect` as the Settings button. Build:
  `cargo build --release --locked --offline -p perfy --example livecap` with `CARGO_BUILD_JOBS=16`,
  `PERFY_PRODUCT_VERSION=0.1.352` and `PERFY_BUILD_COMMIT=1fac191`. About reads "This window Perfy 0.1.352 (1fac191),
  build 0.1.352+1fac191, protocol 6" and "Service ... build 0.1.352+1fac191, protocol 6".
- Runs (off screen at (3200, 100) pt, 1600x1000 px at scale 1.5, dark theme from a scratch `ui.toml`, `APPDATA` in a
  scratch folder; no focus event except one `WindowFocused(true)` at 18:10:00Z during run 1, with correct frames):
  - Run 1, 18:08:58Z: all pages at 1600 px (L-) and at 1000 px layout (S-), then Reconnect on Settings (R-settings-*).
    Frames in `target\live-audit-0.1.352\shots`.
  - Run 2, 18:13:39Z: Now, Sessions, Components, Advice at 1600 px, Reconnect on Now, the changelog on Settings
    (C-settings-*), five hover points on the tiles (H-now-*). Frames in `shots2`.
  - Run 3, 18:16:14Z: Now, History, Sessions with a scratch power setting (80 PLUS Gold, 1 000 W, 0.25 per kWh, unit
    empty), Reconnect on Now (R-now-*). Frames in `shots3`. Run 4, 18:22Z, hover points on the power tile (`shots4`).
    Run 5, 18:25Z, Now under load (`shots5`).
  - Contact sheets: `target\live-audit-0.1.352\sheet-reconnect-now.png`, `sheet-reconnect-settings.png`,
    `sheet-hover.png`, `sheet-hover2.png`.
- Agent: running before the first run (`perfy-agent` parent and child processes since the logon, session 1).
  Sensors & coverage reads "An agent serves this session"; GPU (ADLX), the AIO cooler, Game Mode and foreground values are
  present. Agent-fed values are therefore judged as live.
- Cross-checks: `perfy.exe export` (CSV, redaction on) for `cpu.*`, `gpu.*`, `mem.*`, `disk.*` over 17:49Z-18:26Z, and
  `perfy.exe report` twice (18:05Z and 18:14Z). Values on frames were compared with the stored second nearest to the
  frame time.
- Not reviewed frame by frame: L-history-07 to 16 (repeats of the page bottom; MD5 differs only through live data),
  S frames other than S-now-01/02, S-sensors-01, S-advice-01, S-compare-01 and S-timeline-01, Sessions beyond the first
  screen.
- Not reached: Connecting, service-down banner, an alert in the badge (no alert is active).

## 0.1.352 changes on live data

| Change | Result |
|---|---|
| CCD labels | "CCD 0 (V-Cache)" and "CCD 1" on the CPU tile, the CCD table of the CPU card, History legends and heat map, Components (rows, cache, cores). "Hybrid cores no". No "P-core" or "E-core" in any frame outside the changelog text. Correct. |
| Hardware support card | First card of Sensors & coverage. Text: "8 of 8 components supported". Rows, each with a green dot and "Supported": CPU (the processor's name), GPU (the AMD Radeon card), Memory (2 modules, DDR5), Board sensors (vendor and board model), Cooler (the AIO cooler), Storage (the three drives), Network (no detail text), Frame timing (PresentMon). Footer: how to open an issue, the report command `"C:\Program Files\Perfy\perfy.exe" report --out perfy-report.md` and a "Copy the command" button. Now shows no support line in 11 frames. Correct for a fully supported machine. |
| Badge and "To act on (n)" | Side bar "Advice (4)" in the normal colour (no alert). Advice page: "Show: To act on (4) / All (18)", "Setup checks: 16 checks, 2 to act on" (D12, D5), plus GAME.cpu1t and BUILD.link. `perfy report` (18:05Z and 18:14Z): "4 items to act on (0 alerts): D12, D5, GAME.cpu1t, BUILD.link". All four agree. |
| Tile charts | Every tile with a series shows "15 min" and "now". Hover shows the point (time, value, bucket min and max), the target ("Show the CPU card"), and the 15-minute min, max, mean and last time. CPU tile 15-minute figures (min 0.2 %, max 86.5 %) match the export (0.2 %, 86.5 % over 10 min). See LC-12 and LC-13 for two defects. |
| About | Version lines, data folder, retention and database size; "Changelog" button; the newest entry is "0.1.352 - 2026-10-15". No empty Unreleased section. Correct. |
| Power cost with currency | With the scratch setting: "229 W", "Today 3.14 kWh, about 0.79 EUR" (3.14 x 0.25 = 0.785), later "3.16 kWh, about 0.79 EUR". The unit is EUR with an empty unit field, as Settings says. Tile "CPU 127 W" against the export's `cpu.power.package` 5 s mean of 125.0 W at the same second. Correct. |
| Reconnect | Run 1 (Settings) and run 3 (Now): the top bar reads "Waiting for the classifier" in one frame, the Now page reads "Waiting for current data", then normal values 0.3 s later. "label stale (N s)" appears in no frame. Correct. See LC-15 for the transient layout. |

Cross-checks of values (frame against the stored second): CPU card at 18:13:57Z (Load 0.9 %, PPT 39.3 W, TDC 3.7 A,
EDC 24.0 A, core voltage 1.080 V, CCD temperatures 40.4 and 41.1 C, cores power 1.6 W) against stored 38-42 W, 2.9-5.9 A,
15-61.5 A, 1.079-1.091 V, 40.75 and 41.1 C, 1.5-1.9 W. GPU board power 24.0 W at 18:09:13Z against stored 24 W; GPU
temperatures and memory temperature against `gpu.temp*`. Maximum CCD temperatures (82.6 and 87.5 C) against the export
(82.62 and 87.50 C). Tctl maximum 87.4 C (PawnIO) and 86.1 C (Ryzen Master SDK) against the export (87.38 and 86.12 C).
Memory total 61.4 GiB against `mem.total` 65 938 653 000 B (61.41 GiB). No mismatch found.

## Findings

### LC-01 Major | Now | Empty or virtual drives show about 24 warning lines "no reading for N s"

- Frames: shots2 L-now-07 (two USB sticks) and L-now-08 (a USB stick, Msft Virtual Disk).
- What is wrong: three "disks" that never deliver a sample (card-reader slots and a virtual disk, no drive letter) get a
  full block of 8 rows each in the Disks card. Every value reads "-" followed by an amber "no reading for 25 s from GPU
  and disk counters" (27 s in the next frame; the number is the age of the connection and grows for as long as the
  window stays open). On a normal machine this reads as a failing source. The Sensors page lists the source as Ok.
- Evidence: `perfy export --metric disk.busy` over 23 h (2026-10-14T19:17Z to 2026-10-15T18:17Z) returns three
  entities only (the system SSD, the HDD and the USB stick), 82 531 rows each. Code at 1fac191:
  `crates/perfy/src/ui/pages/now/cards.rs:216-231` and `:264-294`: a series in the catalogue without a sample since the
  connection reads "no reading for <time since the connection> from <source>".
- Impact: false warning, in the warning colour, 24 rows on a page whose other content is all green. Also the
  "GPU and disk counters" source name is given for a disk.
- Suggested fix: a drive entity with no sample since the catalogue says it exists is absent media: draw one line under
  the drive's heading ("no media or not reporting") in the neutral colour, or hide the block. Add a kittest with a
  catalogue entry that never receives a sample.

### LC-02 Minor | Components | Unconnected board inputs shown as 0.0 degrees C and unlabelled voltages

- Frames: shots2 L-components-01 and L-components-02.
- What is wrong: "Board temp4" to "Board temp15" (10 rows) read "0.0 C" in Value, Min and Max. "Board vin13" reads
  "0.000 V". Further unlabelled inputs ("Board vin5", "vin6", "vin7", "vin10", "vin14", "vin15") show values (0.344 V,
  0.712 V, 1.544 V, 0.688 V, 3.324 V) with no name. Now hides the same inputs behind "Unidentified inputs (not
  checked)" and says inputs that are not connected are hidden.
- Impact: 0.0 C is an absurd reading for a PC temperature; a reader may take it for a failed sensor.
- Suggested fix: apply on Components the same rule as on Now (hide inputs without a label or with a constant 0, or
  collapse them under "Unidentified inputs").

### LC-03 Minor | History | Legend tables still show 2 rows and hide the busiest series (LB-03 persists)

- Frames: shots3 L-history-02 (CPU temperatures: 2 rows of 3, "CCD 1" hidden), L-history-03 (GPU temperatures: 2 of 4,
  the pink memory and green hotspot lines have no visible name), L-history-05 (Disk throughput: only the D: rows
  visible, the orange C: line with the 2 GB/s-class peaks has no row).
- Fix: as in LB-03 (explicit height for the legend scroll area, order by maximum or mean).

### LC-04 Minor | History | Gap lines count 4 s while agent series miss 36 s; empty chart gap shorter than the range (LB-02 and LB-09 persist)

- Frames: shots3 L-history-03 to L-history-05.
- What: every chart reads "Gaps in range: 1 no data (4 s)". The export shows 4 s of missing data for the collector
  series at 18:04:49Z (service start) but 36 s for `gpu.temp.hotspot` and `gpu.temp.memory` (adlx; first sample 18:05:25Z).
  The lines are now broken at that gap (an improvement over LB-02), but the text under the GPU chart still says 4 s.
  The Frame rate chart reads "1 no data (14 min 52 s)" and in a later frame "(14 min 50 s)" for a range of 15 min 00 s.
- Fix: add each series' own missing spans to its chart's gap line ("no data from the agent (36 s)") and count an empty
  chart over the page range.

### LC-05 Minor | Compare | The default change names network aliases and raw ids, and is cut off (LB-04 and LB-07 partly persist)

- Frame: shots L-compare-01.
- What: the selected change reads "Change: Network alias Wi-Fi -> Wi-Fi 4, Network entity net/{90d4b67a...} ->
  net/{6ac814cb...}, Network alias Ethernet -> Wi-Fi, Netwo...". It is the newest change, but a rename of interfaces
  is not a performance change. Raw `net/{GUID}` ids appear. The text is cut at the box edge (the ComboBox shows an
  ellipsis; the full text is not visible).
- Fix: rank changes that can affect performance first (power plan, driver, BIOS, memory profile) and keep alias and
  entity renames out of the default anchor; render ids as the device name or leave them out.

### LC-06 Minor | Advice, Components | The V-Cache service state is a snapshot up to an hour old and is stated as current

- Frames: shots2 L-advice-01 (D5 "Start the amd3dvcacheSvc service"), L-components-03 ("X3D driver state running",
  "X3D service (amd3dvcacheSvc) stopped").
- What: the inventory is taken at start, resume and hourly (inventory taken 20:04:52 local). At 20:10:09 local the
  service process was created (`Get-Service amd3dvcacheSvc` = Running, probed 2026-10-15 20:25 local), yet the
  Advice page (computed 20:05:07, refreshed in later frames) still advises starting it, the report (18:14Z) says
  "stopped", and Components says "stopped" with a bare timestamp "2026-10-15 20:04:52" under its title that does not
  say it is the inventory time. The badge keeps counting D5 until the next snapshot. How the service started is not
  known *(unverified)*; the change log of the report shows it stopped three times in 6 days (2026-10-09T19:09:20Z,
  2026-10-10T19:55:44Z start, 2026-10-14T23:36:30Z).
- Fix: re-read the service state when the advice is refreshed, or write "as of 20:04" in the D5 text and on Components
  ("Inventory taken ...").

### LC-07 Minor | Advice | D12 says "Windows can use 61.6 GiB"; Now and Components say 61.4 GiB

- Frames: shots2 L-advice-01 and shots S-advice-01 (61.6 GiB); shots2 L-now-02 tile and Components "Memory: Total" (61.4 GiB).
- Evidence: `mem.total` is 66 093 842 000 B (61.55 GiB) on 2026-10-06 and 2026-10-10 and 65 938 653 000 B (61.41 GiB)
  on 2026-10-11 and 2026-10-13, 2026-10-15. The advice uses a value from its 30-day window (inferred: the largest);
  the report evidence reads "mem.total: 61.6 GiB visible to Windows".
- Fix: use the latest value, or the minimum, of the window, and say which.

### LC-08 Minor | Advice | Raw rule ids in titles of the collapsible parts (LB-08 persists)

- Frames: shots2 L-advice-01 to L-advice-03: "After: D5", "Evidence of GAME.cpu1t (5)", "Notes of GAME.cpu1t (1)",
  "Evidence of BUILD.link (3)", "Notes of BUILD.link (1)", "Evidence of D12 (7)".
- Fix: use the item's title ("Evidence of Main thread limits the game") and "After: X3D configuration".

### LC-09 Minor | Now | Tile text is truncated with an ellipsis that removes data

- Frames: shots3 L-now-01 (1600 px): CPU tile "CCD 0 (V-Cache) 35.0 %, CCD 1..." loses the CCD 1 value; S-now-01 and
  S-now-02 (1000 px layout): "CCD 0 (V-Cac...", "Hotspot 41.0...", "VRAM 4.1 / 1..." (the total is cut), "Power
  (estim...", "Active time . D: <HDD mod...", "Received 25 kbit/s . se...". The Memory tile wraps instead of cutting.
- Fix: wrap the secondary lines (as Memory does) or shorten the content ("CCD 0 35 %, CCD 1 21 %"); put the full text
  in the hover text.

### LC-10 Minor | Components | Number columns are too narrow

- Frames: shots2 L-components-06 and L-components-07: "Memory: Page faults" Max reads "1 533 79..." (a value cut);
  "System: System calls" reads "26 160 /s 1 036 092 /s" with no gap between Min and Max.
- Fix: size the columns from the widest value of the table.

### LC-11 Polish | Now | Power tile split does not sum to the headline

- Frame: shots4 H-now-00: "275 W", "CPU 165 W", "Graphics 23 W", "Rest of PC 60 W" (sum 248 W). The hover explains: DC
  load 248 W, efficiency 90.3 % at 24 % of 1 000 W, so 248 / 0.903 = 275 W at the wall. The tile does not say that
  the split is the DC side.
- Fix: label the split "DC:" or add a "PSU loss 27 W" line.

### LC-12 Polish | Now | "15 min ... now" labels on tiles without a chart

- Frames: shots L-now-01 and shots3 R-now-01: the Frames tile ("No capture") and the Power tile ("Not set") draw the
  labels with an empty area between them. In every tile the label "15 min" sits at the tile's left edge, while the
  line starts about 75 px further right.
- Fix: draw the labels only with a chart, and place "15 min" at the line's start.

### LC-13 Polish | Now | Tile hover names the bucket's start time with the bucket's maximum

- Frame: shots2 H-now-04: "20:13:17: 14.2 %; min 0.9 %, max 14.2 %". The export has 14.2 % at 18:13:24Z (20:13:24
  local) and 0.9 % within the 8 s from 18:13:17Z. The time given is the bucket's start, the value is its maximum.
- Fix: show "20:13:17-20:13:24: min 0.9 %, max 14.2 %" or the time of the value.

### LC-14 Polish | Now | CCD table headings and clock units

- Frames: shots5 L-now-02: columns "Load | Max | Max CPU | Eff. clock | Temp | Cores power | Parked". "Max" (15 minute
  maximum of the CCD) and "Max CPU" (busiest logical processor of the CCD, inferred) are not distinguishable and name
  no window. "Eff. clock 0.20 / 1.16 GHz" and "0.07 / 0.23 GHz" while the row above reads "Effective clock 227 MHz max";
  Settings says "MHz below 1 GHz".
- Fix: "Max (15 min)" and "Busiest thread"; MHz below 1 GHz in the table.

### LC-15 Polish | Now | First second after Reconnect: "No estimate", layout jump, badge count lost

- Frame: shots3 R-now-01 (sheet-reconnect-now.png). During one frame the Power tile reads "No estimate / The CPU power
  has no value" (the data is not there yet), the Session line wraps to two lines ("Game Mode waiting for data",
  "Interactive waiting for data") which moves the tiles down, and the side bar shows "Advice" without "(4)". The next
  frame (0.2 s later) is normal.
- Fix: while the window waits for current data, write "waiting for data" in the Power tile and keep the last badge count.

### LC-16 Polish | Now | Tctl below the hottest CCD in the same card

- Frame: shots5 L-now-02: "Tctl 64.5 C of 95.0 C (30.5 C headroom)" and CCD 1 "Temp 69.4 C". The export at 18:25:20Z-18:25:27Z:
  Tctl from the Ryzen Master SDK 64-78 C, Tctl from PawnIO 74-79 C, CCD 1 66-83 C. The card shows the SDK value, which
  trails the PawnIO values (mean signed difference PawnIO minus SDK +3.8 C over 18:12Z-18:22Z, 66 % of seconds above
  2 C). The "sources differ" mark of LB-05 no longer appears (Tctl difference 4 C at the frame time).
- Fix: show the maximum of the sources for the headroom, or name the source ("Tctl, Ryzen Master SDK").

### LC-17 Polish | Timeline | The Workload lane has no legend

- Frame: shots L-timeline-01. The legend names the Limited-by colours, the State hatches and the Resource lanes; the first
  lane "Workload" uses grey levels that no legend row explains, and the summary lists "No workload", "General use",
  "Compiling" with no swatch.
- Fix: add a "Workload:" legend row with swatches.

### LC-18 Polish | Sensors & coverage | Hardware support: the Network row has no detail

- Frame: shots L-sensors-01. Every other row names the device; Network reads "Supported" alone. The Storage row lists a
  USB stick next to the SSD and HDD.
- Fix: name the adapter kind (for example "Wi-Fi") and mark removable drives.

### LC-19 Polish | Components | Three rows for one page file setting (LB-13 persists)

- Frame: shots2 L-components-06: "Page file setting managed by Windows on all drives", "Page files C:\pagefile.sys",
  "Page file automatic".
- Fix: merge into one row.

### LC-20 Polish | Sensors & coverage | Own cost: the budget note stands in the Memory column; the mean exceeds it

- Frame: shots L-sensors-04. "Collector ... CPU now 12.5 ms/s, Mean 15 min 27.6 ms/s, p95 89.3 ms/s, Of one core 1.2 %,
  Of the whole CPU 0.04 %, Memory 85 MiB, budget 15 ms/s" (amber). The budget text follows the Memory value although it
  is a CPU budget. The mean is above the budget, measured 6 min after the service started, with an advice evaluation
  of 3.9 s and this audit's History queries running (so the figure is not a steady state, *(unverified)*).
- Fix: put the budget under the CPU columns; re-measure after an hour without UI activity (V5 limit 15 ms/s mean).

### LC-21 Polish | History | Heat map row label cut, overview dates over the bars (LB-19 persists)

- Frames: shots3 L-history-01: heat map row "CCD 0 (V-Ca / cores 0-7" is cut at the left edge of the plot; the
  overview's dates "2026-10-04 16:11:34" and "2026-10-15 20:16:54" are drawn on the grey bars.
- Fix: widen the label column ("CCD 0 (V-Cache)"); draw the dates under the strip.

## Fixes confirmed in this run

- LB-01 (CPU card in the narrow form at 1600 px): the card is wide, with limit bars and the full CCD table, at idle and
  under load (shots2 L-now-02, shots5 L-now-02).
- LB-05 (Tctl "sources differ" at idle): no mark in any frame, including a frame with a 4 C difference (see LC-16).
- LB-02 (lines bridging an agent gap): the lines are broken at the gap (the gap text remains, LC-04).
- LB-17 (units): "bit/s below 1 kbit/s" now in Settings; GPU clocks read "218 MHz", "421 MHz", "0 MHz".
- LB-16: Drive tables share one Value column; headings still carry no window.
- Reconnect, LA-01 and LB-20: no "label stale", no "no sample yet" rows; Frame timing reads "no capture running: a capture
  starts when a game is in the foreground"; source names read on one line at 1600 px.

## Actions

1. LC-01: absent media rows (Now, Disks card), with a kittest.
2. LC-02: apply Now's unconnected-input rule on Components.
3. LC-06 and LC-07: state the age of inventory facts in the advice text; use one memory value.
4. LC-03, LC-04, LC-09, LC-10: the History legend height, per-series gaps, tile truncation and Components column widths
   (the same classes as LB-03, LB-02 and LB-01).
5. LC-05 and LC-08: default change ranking and ids in the Compare and Advice texts.
6. The Polish items LC-11 to LC-21 by page.
7. livecap: fold the extras (reconnect, hover, changelog, Sessions and Components) into the committed tool, if the user
   wants it kept.

## Open question

- Whether the livecap tool should be committed under `crates/perfy/examples/` (it needs `App::send` public) or stay a
  scratch tool. Recommendation: keep it scratch; the audit needs it twice a week at most and the visibility change
  is outside the UI's own API.
