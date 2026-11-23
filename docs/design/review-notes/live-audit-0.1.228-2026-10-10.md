# Live UI audit of 0.1.228, 2026-10-10

Findings LB-01 to LB-21 of the live audit of 0.1.228 (next step 7). Copied from a session scratchpad on 2026-10-12 so it survives scratchpad cleanup; text unchanged except user paths.

Status: source notes, kept as written.

```text
Live UI audit on the installed service, 0.1.228 (LB)

Summary: the capture worked. A UI built from dc6795b with PERFY_PRODUCT_VERSION=0.1.228 and PERFY_BUILD_COMMIT=dc6795b
connected to the installed service (About: "This window Perfy 0.1.228 (dc6795b), build 0.1.228+dc6795b, protocol 3";
"Service ... build 0.1.228+dc6795b"). The agent was connected for the whole run. Network data flows again (LA-01
fixed). No Major finding. 21 findings: 9 Minor, 12 Polish. The most severe ones are: LB-01 (the CPU card is drawn in
its narrow form at 1600 px), LB-02 (History neither counts nor breaks the gaps of a single series), LB-03 (History
legend tables still show 2 rows) and LB-04 (LA-14 is not fixed on live data).

As of: 2026-10-10 (capture 13:10:36Z-13:14:33Z; data window of the cross-checks 12:56Z-13:14:40Z UTC)

Scope and method
- Build: worktree %USERPROFILE%\git\Perfy-wt-livecap2 (detached dc6795b, removed afterwards). The example
  scratchpad\uiaudit4\livecap.rs.txt went into crates\perfy\examples\livecap.rs without API changes. Two additions:
  a log line for WindowFocused events and one for close requests. Build command: `cargo build --release --locked
  --offline -p perfy --example livecap` with CARGO_TARGET_DIR=%USERPROFILE%\git\Perfy-wt-livecap-target,
  CARGO_BUILD_JOBS=12, PERFY_PRODUCT_VERSION=0.1.228 and PERFY_BUILD_COMMIT=dc6795b. These are the values that
  xtask/src/msi.rs Stamp::new sets: the version, and the first 7 hexadecimal digits of HEAD. The installed
  `perfy --version` prints "perfy 0.1.228 (dc6795b)".
- Agent: connected before the run. perfy-agent processes ran from 13:05:24Z. `perfy export gpu.*` returned adlx rows
  up to 13:07:26Z. Sensors & coverage reads "Perfy agent Ok", and "An agent serves this session" (L-sensors-01/02).
- Runs:
  - Run 1, 13:07:46Z. The window was on screen at (1480, 700) pt and the session was unlocked. The run ended after
    1 s with exit 0 and no frame. Cause unknown (the close-request log did not exist yet).
  - Diagnostic run, 13:08:37Z, Now page only, same position. The window received WindowFocused(true) at 13:08:41Z,
    4 s after it opened. Cause unknown: a click on the visible window, or activation by Windows.
  - All later runs placed the window off screen at (3200, 100) pt; the virtual screen is 2560 x 1440 pt. A test run
    on Settings (13:09:54Z) had no focus event, and its frames were correct.
  - Reviewed run: 13:10:36Z-13:14:33Z, off screen, no focus event, exit 0. Window 1600x1000 px at 150 % scale,
    dark theme from a scratch prefs file, APPDATA set to scratchpad\uiaudit5\appdata.
  - Frames: 94 in shots\. L-*.png have a 1600 px layout. S-*.png use zoom 1.6, which gives a 1000 px layout.
    L-history-06 to L-history-16 repeat the bottom of the page.
- Review: every L frame. S frames: now 01-04, 08 and 12; history 03; timeline 01-02; compare 01; advice 01; sensors
  03; settings via L.
- Cross-checks: `C:\Program Files\Perfy\perfy.exe export` (CSV files in scratchpad\uiaudit5\export\): gpu.*,
  gpu.temp.*, net.*, net.rx, cpu.tctl and label.*. `perfy report` was used for the change events, and the code at
  dc6795b was read.
- Not reached in this run (every source Ok and delivering): the "no reading" reasons, expected-absence lines, warning
  lines, the stale label, Connecting, and the service-down banner. The banner is not shown: the top bar reads
  "Service running" with a green dot on every frame, which is correct.

Findings (ordered by severity, then ID)

LB-01 Minor | Now | The CPU card uses its narrow form in a 1600 px window
- What: at 1600 px (1067 pt), the CPU card's limit rows have no headroom bar. Each share stands alone, far from its
  value ("PPT 88.6 W / 200.0 W ... 44 %"). The CCD table has only Load, Max CPU, Eff. clock and Temp: the 15-minute
  maximum, cores power and parked columns are missing. At the same width the Memory card draws its bars. The share
  column moves from x = 768 px to x = 911 px when "sources differ" appears on the Tctl row.
- Evidence: L-now-01 (shares at 911 px, with "sources differ"), L-now-02 (768 px, without it, no bars), L-now-03 and
  L-now-04 (Memory bars).
- Likely cause (inferred): widgets.rs:34-58. WideForm keeps the first width at which the wide form overflowed
  (narrow_from) for the whole session and never measures again at that width. In pages/now/cpu_card.rs:391-411, the
  measured block includes the "sources differ" cell (cpu_card.rs:750), so one frame with the mark can switch the card
  to the narrow form for good. Not verified by a test.
- Fix: keep the "sources differ" mark out of the measured row (put it under the value or in the hover text), and
  clear narrow_from when the content width or the offered width changes. Add a kittest at 1067 pt that expects the
  bars.

LB-02 Minor | History | Missing seconds of one series are not counted as gaps, and its line bridges them
- What: every chart reads "Gaps in range: 2 no data (6 s)", which is the service restart at the upgrade.
  - GPU temperatures draws straight segments from about 15:04:20 to 15:05:25 local. The agent series have no samples
    there.
  - Network has no sample before 15:04:27 local, about 8 min of the 15 min range. Its plot is shaded there, but its
    gap line also says 6 s.
- Evidence:
  - L-history-03 (GPU temperatures) and L-history-05 (Network).
  - Export gpu.temp.hotspot and gpu.temp.memory (adlx), 12:56Z-13:12Z: one gap of 63 s from 13:04:22Z.
  - Export net.rx, same window: first row at 13:04:27Z. The earlier rows are missing because of the LA-01 stall in
    0.1.220.
- Location: pages/history/legend.rs and gaps (the gap set comes from the query envelopes of the page and of the
  answer); pages/history/chart.rs (a line is broken only at those gaps).
- Fix: break a series' line where it has no sample for more than 2 of its intervals. Add each series' missing spans
  to its chart's gap line, for example "1 no data from the agent (63 s)".

LB-03 Minor | History | Legend tables show 2 rows and hide the busy series (LA-10 persists)
- What: the legend tables are about 2 rows high, with a cut third row:
  - GPU temperatures shows 2 of its 4 series; the pink and green lines have no visible name.
  - CPU temperatures shows 2 of 3.
  - Disk throughput shows only the D: rows (HDD, max 19.7 MB/s). The rows of C:, which holds the 2 264 MB/s spike,
    are hidden.
  - The PA-09 change (8 rows, active entities first) does not show in the live window.
- Evidence: L-history-02 (CPU temperatures), L-history-03 (GPU temperatures), L-history-05 (Disk throughput),
  S-history-03. Now: C: max write 2 264.2 MB/s, D: max read 19.7 MB/s (L-now-05).
- Location: pages/history/legend.rs:383-415. The ScrollArea gets max_height(table_height) for 8 rows, but the
  rendered height is about 2 rows. Cause not determined; a candidate is the nested ScrollArea being limited by the
  available height of the page's own ScrollArea. active_first (legend.rs:309-323) counts D: as active because its
  values are not zero, and keeps D: before C:.
- Fix: give the legend ScrollArea min_scrolled_height(table_height) or allocate its height explicitly. Order the
  entities by their maximum or mean value instead of "not zero". Add a kittest that renders a 4-series legend inside
  the page's scroll area and expects 4 rows visible.

LB-04 Minor | Compare | The change anchor still names the agent placeholders and more than 4 subjects (LA-14 not fixed
on live data)
- What: the default change reads "Change: BitLocker C:, BitLocker D:, Game Mode, BitLocker (read by the Perfy agent),
  Game Mode (read by the Perfy agent), System maker, Syste...". The text runs past the window at both widths.
- Evidence: L-compare-01 and S-compare-01. `perfy report`, events at 2026-10-09T19:47:11Z: bitlocker.c, bitlocker.d
  and game_mode go to (absent), not_available.bitlocker and not_available.game_mode appear, and
  system.manufacturer and system.product appear.
- Cause (inferred from the code and the events): pages/compare.rs:96-137 drops a subject only when all of its row's
  keys are not_available.* placeholders. glossary::event_rows groups the keys by subject (sensors::key_subject).
  bitlocker.*, game_mode and not_available.* share the "OS" subject, so they form one row with mixed keys. That row
  is kept, and its summary lists every field. The same grouping explains the more than 4 names under
  ANCHOR_SUBJECTS = 4. The unit test in 857673f uses a fixture in which the placeholders form a row of their own.
- Fix: filter the placeholder keys per key (per part) before the row summary is built, and cap the names at 4,
  counted as fields rather than rows. Add a test with the live event set above.

LB-05 Minor (yellow) | Now | "sources differ" on Tctl most of the time, with no action (LA-04 persists)
- What: the Tctl row shows "sources differ" in the warning colour at idle and under load, with no action stated.
- Evidence: L-now-01 and S-now-03 (at 50.3 C, idle). Export cpu.tctl 13:10:30Z-13:14:40Z: 250 paired seconds, 187
  of them (75 %) differ by more than 2 C. Absolute difference: median 5.0 C, p90 12.0 C, max 18.1 C. Mean signed
  difference (pawnio - rmsdk): +5.57 C.
- Location: sources.rs (2 C tolerance), pages/now/cards.rs (differ_mark), pages/now/cpu_card.rs:750.
- Fix: as in LA-04. Compare means over a window (for example 10 s) with a tolerance that covers the measured bias, or
  show a neutral "2 sources" with both values in the hover text. This also removes the width jump of LB-01.

LB-06 Minor | Shell, Timeline | The workload label changes every 4.6 s on average (LA-11 persists)
- What: the top bar alternates between "Idle", "Other · Unconstrained", "Other · CPU (single thread) limited" and
  "Build · ...". The confidence also changes (high, medium and low within 20 s).
- Evidence: L-now-01 to L-now-09 (top bar). Export label.state 13:10:30Z-13:14:40Z: 250 rows, 54 changes. Timeline
  1 h: "Runs (816; text equivalent of the lanes)" (L-timeline-02).
- Location: perfy-analyze classifier (no hysteresis, inferred); app.rs:812-840.
- Fix: as in LA-11. Add hysteresis in the classifier, or a minimum display time in the UI.

LB-07 Minor | Compare | The change selector and the Units chips run past the window (LA-09 partly persists)
- What: the selector text is cut at the window edge at 1600 px and at 1000 px. At 1000 px the Units row shows
  "All sessions ... AI sessions"; "Virtual machine sessions", "Media sessions" and "Other sessions" are off screen.
  There is no horizontal scroll. Now and Advice fit at 1000 px (fixed).
- Evidence: L-compare-01 and S-compare-01.
- Location: pages/compare.rs:650-665. ComboBox::width(ANCHOR_WIDTH.min(...)) sets the width of the box, but the
  selected text is not truncated (inferred). The Units row is a horizontal layout that does not wrap.
- Fix: truncate the selected text (a RichText in a Label with truncate, or a shortened text with the full one in the
  hover text). Use horizontal_wrapped for the Units row.

LB-08 Minor | Advice | Raw codes in the Build advice (LA-15 persists)
- What: "· BUILD.link", "Evidence of BUILD.link (2)", "One thread limited BUILD in 26.4 % of its seconds".
- Evidence: L-advice-03 and L-advice-04.
- Location: perfy-analyze advice rule texts; pages/advice.rs (the id after the title).
- Fix: as in LA-15.

LB-09 Minor | History | Empty Frame rate chart: the gap is shorter than the range
- What: the Frame rate chart, which has no sample, reads "Gaps in range: 1 no data (14 min 51 s)" (L-history-03) and
  "(14 min 49 s)" (L-history-04) in a 15 min 00 s range. The 0-based axis "0 fps / 0.5 fps / 1 fps" is correct
  (LA-02 fixed). The plot itself carries no "No data in this range" text.
- Evidence: L-history-03 and L-history-04.
- Location: gaps::chart_lacking uses the answer's range, which is older than the page's live range (inferred from the
  commit message of ea4f55e).
- Fix: count the empty chart over the page range, and write "No data in this range" inside the plot.

LB-10 Polish | Advice | Two D5 cards, a red Alert for a configuration change, and number format (LA-18, LA-19
persist)
- What: "Alert X3D configuration changed · D5 change alerts" (red triangle) and "Advised X3D configuration · D5"
  both ask the user to restore the amd3dvcacheSvc service. D4 reads "peak 240.21 GiB with 61.55 GiB of RAM". Card
  headers write "confidence Medium" and "Confidence High", while the top bar writes "confidence high".
- Evidence: L-advice-01, L-advice-02 and L-advice-03.
- Fix: one D5 card with the change as its first line, in the warning colour unless the change is confirmed as
  unintended. Use one decimal in D4. Write the confidence in lower case.

LB-11 Polish | Now, Sensors & coverage | Half-width cards and ragged right edges (LA-22 persists)
- What: the "Board, fans and cooler" card ends at x = 797 px and the right half of the row is empty (L-now-07,
  L-now-08). Storage ends at 639 px and Collector process at 552 px (L-sensors-03). Perfy health, Agent and Vendor
  runtimes end at 1 478, 1 131 and 1 555 px (L-sensors-01).
- Fix: as in LA-22.

LB-12 Polish | Timeline | Lane names, legend and summary (LA-23 persists, plus one new item)
- What:
  - Lane names are cut: "Disk D: <HDD model>..." and "Disk C: <SSD model>..." at 1600 px; "CPU (single
    th...", "Background t..." and "CPU at its tem..." at 1000 px.
  - The legend has no swatch for "No workload", although the summary counts it ("No workload 26 %").
  - The summary nests colons within semicolons.
  - New: at 1600 px the last legend word, "Off" of "Resource lanes", wraps alone onto a second line.
- Evidence: L-timeline-01, S-timeline-01 and S-timeline-02.
- Fix: as in LA-23. Keep each swatch together with its word (one wrapped item per swatch and word).

LB-13 Polish | Sensors & coverage | Inventory values and order
- What:
  - PATH entry 2 shows the SID "S-1-5-80-32382773..." (LA-24 part persists).
  - Disk 1 reads "<USB stick model>, unknown medium, volumes E:"; Now calls the same stick "E: <USB stick model>".
  - The inventory lists the disks as E:, D:, C:, while Now and History use C:, D:, E:.
  - Three rows cover one topic: "Page file setting: managed by Windows on all drives", "Page files:
    C:\pagefile.sys" and "Page file: automatic".
  - "WSL configuration: no user profile" does not say what was checked.
- Evidence: L-sensors-04, L-sensors-05 and L-sensors-06.
- Location: pages/sensors.rs (inventory rows); key ordering of disk.N.
- Fix: name the service account (or move the SID to the hover text); write "USB" for the stick; order the disks by
  drive letter; merge the page-file rows; write "not read: the service has no user profile".

LB-14 Polish (yellow) | Now, History, Timeline | The amber category colour is close to the warning colour (LA-25
persists)
- What: the CCD 1 swatch (L-now-02, S-now-03), the CCD 1 load line (L-history-01) and the Build swatch
  (L-timeline-01) use the amber series colour next to neutral text. The top colour of the heat strip is yellow.
- Fix: as in LA-25.

LB-15 Polish | History | The busiest-thread dotted line draws vertical streaks (LA-28 persists)
- Evidence: L-history-01 (System: Busiest thread, dotted, 1.6 % to 100 %).
- Fix: as in LA-28.

LB-16 Polish | Now | Drive tables: Min and Max columns are not aligned, and the headings name no window (LA-21 part)
- What: the Value column now starts at 657 px for C:, D: and E: (fixed). Min starts at 747 px for C: and at 758 px for
  D: and E:; Max starts at 838 px and 849 px. The headings still read "Min" and "Max", without "15 min".
- Evidence: L-now-05 and L-now-06.
- Location: pages/now/cards.rs (entity blocks; only the label column width is shared).
- Fix: share every column width across the blocks of a card, and write "Min (15 min)" and "Max (15 min)".

LB-17 Polish | Now, History, Settings | Units outside the Settings list and GPU clocks below 1 GHz
- What:
  - The graphics card reads "Clock 0.04 GHz" and "Memory clock 0.04 GHz" (L-now-02), "0.05 GHz" and "0.12 GHz"
    (S-now-04).
  - History writes "0 bit/s" (L-history-05). Settings lists "kbit/s, Mbit/s, Gbit/s" for network throughput and
    "GHz (MHz in the per-core table)" for clocks.
  - Operation rates mix "3.0 /s", "0.0 /s" and "933 /s" in one column (L-now-04).
- Evidence: export gpu.clock of the graphics card (adlx) 13:10:30Z-13:14:40Z: 250 rows, min 0, median 48 MHz, max 110 MHz.
- Fix: write MHz below 1 GHz and say so in Settings; add "bit/s below 1 kbit/s" to the Settings list; write
  operation rates as integers (one decimal below 10 /s at most).

LB-18 Polish | Now | Two duty values for one pump, and a duty without a fan
- What: the fan table shows "PUMP_SYS1 1 560 rpm, Duty 96 %". The cooler block shows "Pump 1 560 rpm, Pump duty
  35 %". "CPU_FAN1 no fan detected" shows "Duty 100 %". Nothing says which duty drives the pump. That the AIO cooler sets
  its own pump speed and ignores the header output is inferred *(unverified)*.
- Evidence: L-now-08 and L-now-09.
- Location: pages/now/cards.rs (board fan table and cooler block).
- Fix: show the header duty as "board output" (in the hover text or as the column heading), and write "–" for the
  duty of a header with no fan detected.

LB-19 Polish | History | The overview's date labels are drawn over the bars
- What: "2026-10-04 16:11:08" and "2026-10-10 15:11:13" sit on the grey activity bars of the overview, with low
  contrast.
- Evidence: L-history-01.
- Location: pages/history (overview navigator).
- Fix: draw the labels under the strip, or on a background plate.

LB-20 Polish | Sensors & coverage | The source name wraps onto two lines
- What: "Frame timing (PresentMon)" and "· presentmon" take two lines at 1600 px, while the Feeds column has space.
- Evidence: L-sensors-02 and L-sensors-03.
- Fix: put the source id in the hover text, or widen the Source column to its longest name.

LB-21 Polish | Now | Top bar: the label text moves when a dominant limiter appears
- What: a neutral dot appears before "... CPU (single thread) limited ..." and disappears for "Unconstrained" and
  "Idle". The text shifts by about 25 px every few seconds (see LB-06), and nothing says what the dot means.
- Evidence: L-now-01 (no dot) and L-now-02 (dot). Code: app.rs:829-832.
- Fix: keep the dot's space reserved, or drop the dot (the text already says "limited").

Fixes confirmed in this run (0.1.228, dc6795b)
- LA-01: network data flows again. Now shows "Wi-Fi Received 12 kbit/s, Sent 17 kbit/s, Receive link speed 1.44
  Gbit/s, Wi-Fi signal -55 dBm" (L-now-06, L-now-07). The tile reads "5 kbit/s, Received 5 kbit/s · sent 4 kbit/s"
  (L-now-01). History draws the Network chart from 15:04:27 local. Export net.* 13:00Z-13:08Z: 9 series, rows up to
  13:07:31Z. The "no reading" wording itself was not reached (every source delivered).
- LA-02: an empty chart has a 0-based axis and one gap over the range (see LB-09 for the length).
- LA-03: Frame timing is one plain line ("no capture running: a capture starts when a game is in the foreground"),
  and there are no "no sample yet" rows (L-now-04).
- LA-08: "Early signals (Low)" is in neutral text (L-advice-03, L-advice-04).
- LA-09: partly fixed. Now and Advice fit at 1000 px (S-now-01 to S-now-12, S-advice-01). Compare does not (LB-07).
- LA-12: the column reads "Reads".
- LA-13: emi is Ok in this run; the new wording was not reached.
- LA-16: the legend reads "CPU package 0: Tctl, Ryzen Master SDK"; no raw source id appears in a row state.
- LA-20: "Standby cache lifetime 4 h 00 min or more" (L-now-03).
- LA-21: partly fixed (Value column aligned; see LB-16).
- LA-24: partly fixed. "1.10 V", "Display 1 LS32R75, 3840 × 2160 ..." without the monitor id, "Power plan Balanced"
  (L-sensors-04 to L-sensors-06). The SID and "unknown medium" remain (LB-13).
- LA-27: the overview and the charts use one gap count ("Gaps in range: 2 no data (6 s)").
- LA-29: "ms, µs below 1 ms, s from 1 s, min and s from 1 min, h and min from 1 h, d and h from 1 d" (L-settings-01).
- Also seen: BC-375 names the device in the limiters ("GPU <graphics card name> 56.1 %", L-advice-03). The Limiter
  line is on Now. All 18 sources are Ok, and the "Reads" counts are plausible: 467 for the per-second sources at an
  uptime of 7 min 43 s (L-sensors-02). Drive letters and device names appear on Now, History, Timeline and Sensors.
  The agent-fed rows are present: GPU via ADLX, the AIO cooler (coolant 38.9 C, pump 1 560 rpm), board sensors via PawnIO,
  CCD and DIMM temperatures.

Not fixed and not visible in this run (state not reached): LA-05 (the Tctl bar is not drawn in the narrow form; the
code is unchanged: widgets.rs:151-157, warning from 80 %), LA-06, LA-07, LA-17 and LA-26.

Actions
1. LB-01 and LB-05: Tctl "sources differ" (windowed comparison), and a WideForm that measures again, with a kittest
   at 1067 pt.
2. LB-03: History legend height inside the page scroll area, and ordering by value; check with a kittest of a
   4-series legend.
3. LB-02 and LB-09: per-series gaps on History (break lines, count the agent's and the network's missing spans).
4. LB-04: filter the placeholder keys per key in compare::anchors; add a test from the 2026-10-09T19:47:11Z event set.
5. LB-07: truncate the Compare selector text and wrap the Units row.
6. LB-06: classifier hysteresis (LA-11).
7. The Polish items by page: LB-10 to LB-21.
8. livecap: keep the window off screen by default (--pos outside the virtual screen) and log focus events. Stop
   History when the scroll offset no longer changes; 11 frames repeat now.

Open question
- Window placement for future live captures. Options: (a) off screen, as in this run; (b) on screen at the bottom of
  the z-order, as in uiaudit4; (c) on screen with the session locked. Recommendation: (a), because the window is
  neither visible nor clickable, cannot take focus from a click, and gave correct frames here.
```
