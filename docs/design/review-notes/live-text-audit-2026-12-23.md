# Live text audit, 2026-12-23

43 verified findings in the window's text, none Major: 6 Minor, 34 Low and 3 Info. The Minor ones are false or
misleading statements and counts, the most visible "Hardware sensors service not installed" while that service runs
(A-02, R-B-04); the others are A-01, A-03, R-B-01 and R-B-02. Every page was read as text through UI Automation, with
no image (the screen was locked), so layout, colours and clipping were not checked.

As of: 2026-12-23 (window and console host built from main at a53b9a14, about 20 minutes of live data; the window's
code and the other code files cited are unchanged at 2c6e8047)

Status: open. Items 618 to 622 (2026-12-28) fixed the six Minor findings (A-01, A-02 with R-B-04, A-03, R-B-01 and
R-B-02), and item 619 also R-B-05 (question Q2: option B, decided 2026-12-28). Item 623 (2026-12-28) fixed the Low and
Info findings that need no decision, then the renames of question Q3 (decided 2026-12-28): A-10 with R-B-06, A-16, A-17
with R-B-21, R-B-09 and R-B-18, and on 2026-12-29 the four others that change a rule or a text: A-08, A-19, R-B-15 and
R-B-24. Only A-06 is open: it is decided and waits for the next classifier version (next step 689). Next
steps in section 7, questions in section 8.

## 1. Scope and method

- Setup, on the development PC: `perfy.exe` and `perfy-collector` built from main at a53b9a14 (`dev` profile). The
  window connected to a console host started as
  `perfy-collector --console --data-dir <scratch folder> --source native --pipe perfy-dev-<pid>-<hex>`: native
  sources, no `--broker-pipe` (so no source of the hardware sensors service), no `--frame-target` and no Perfy agent.
  The host collected about 20 minutes of data into a new store. The installed hardware sensors service kept running
  (`Get-Service -Name 'Perfy*'`).
- Capture: with the screen locked, the window drew no frame and every image capture was blank. Each of the ten pages
  was opened through its side-bar button in the dark theme, and its UI Automation tree (AccessKit) was written to
  text; on Bottlenecks, the Explain panel of one second was unfolded.
- Cross-checks from the host: `client status`, `client diagnostics`, `query now`, a per-second `query timeline` of 20
  minutes and `query explain` of the same second; also `Get-Service -Name 'Perfy*'` and
  `Get-Process -Name perfy-agent` (read-only, filtered).
- Review: one reviewer read Now, Measurements and Bottlenecks (A-01 to A-19), another the seven other pages (R-B-01 to
  R-B-24), against the host's data and the code; a verifier checked each finding in the code: 40 confirmed, 3 changed
  (R-B-03 and R-B-05 lowered from Minor to Low, R-B-15's cause corrected), none rejected. Only R-B-24 comes from an
  item whose window changes this audit covers (item 570, which kept the text on purpose); the others are older.
- Not checked: layout, colours, contrast, clipping and the drawing of the charts (items 548 and 582); hover texts;
  which option of a radio group is selected (the dump does not show it); the light theme; the History overview
  (closed); the expanded rows of Components and Advice, and Advice's Details (the inputs paragraphs of items 557,
  558, 575, 584 and 587).
- Conventions: Minor and Info as in [report-style.md](../../dev/report-style.md#6-findings-and-severity); Low, between
  them, marks a smaller clarity, consistency or accessibility issue. `ui/` stands for `crates/perfy/src/ui/`; other
  crates are named. Quotes leave out the hardware models (`<model>`) and the times of day (`<time>`).

## 2. Findings

Ordered by severity, then by ID; sections 3 to 5 give each finding's page, text, evidence and proposed fix.

| ID | Severity | Page | Summary |
|---|---|---|---|
| A-01 | Minor | Bottlenecks, Measurements | A range asked at the live edge ends in a false "Not recorded" gap |
| A-02 | Minor | Now, Explain | "Hardware sensors service not installed" while that service runs |
| A-03 | Minor | Now | The power tile's hint hides why it has no estimate (the GPU's board power) |
| R-B-01 | Minor | About | A false "no reading" warning on the Windows System log source |
| R-B-02 | Minor | About | The sources summary leaves 2 of its 21 sources unexplained |
| R-B-04 | Minor | Components | The running hardware sensors service called not installed (as A-02) |
| A-04 | Low | Now | The no-agent banner says the GPU sensors are not read; load, temperature and VRAM are |
| A-05 | Low | Now | "Start Perfy agent" starts the installed service's agent, not the console host's |
| A-06 | Low | Bottlenecks | An idle disk's missing latency lowers the classifier's coverage and confidence |
| A-07 | Low | Bottlenecks | The Visible period's shares are of the labelled time, not of the range shown |
| A-08 | Low | Bottlenecks, Measurements | Two rounding rules: 101 % on one page, 100 % and a 0 % row on the other |
| A-09 | Low | Bottlenecks | The Explain trace names drives by index and model, not by letter |
| A-10 | Low | Now | The notice says "Board sensors" where Components says "BIOS and board" |
| A-11 | Low | Now | The frame timing reason shows a raw option, without what to do |
| A-12 | Low | All pages | The top bar calls a console host "Service running" |
| A-13 | Low | Now | The power tile shows a 1-minute top beside "No estimate" |
| A-14 | Low | Now | The tiles' chart descriptions give the scale twice, the Frames tile in two units |
| A-15 | Low | Now | The CCD effective clock cell does not say that it shows a mean and a maximum |
| A-16 | Low | Measurements | "Whole history" reads like a range choice, not an overview toggle |
| A-17 | Low | Now, Components, Explain | Three names and two reading lists for the Ryzen Master SDK source |
| A-18 | Low | Now, Measurements, Bottlenecks | Unnamed scroll bars; one value named "Workload" and "Limiter" |
| R-B-03 | Low | About, Settings | About's retention row says "rollups" where Settings says "summaries" |
| R-B-05 | Low | Components | "Modify for Perfy in Settings > Apps adds it." gives no steps |
| R-B-06 | Low | Components, Now | One component under several names; "Cooler support" in the Cooling row |
| R-B-07 | Low | Advice | Accessible names carry the rule id "D15", which the page never shows |
| R-B-08 | Low | About | An Advice evaluation of 0.02 s reads "0.0 s" |
| R-B-09 | Low | About | Working set on one card, private bytes under "Memory" on the other |
| R-B-10 | Low | Sessions & events | "No event in this period" over 7 days of a store minutes old |
| R-B-11 | Low | Settings | The power intro asks for a Rated power box that is not shown yet |
| R-B-12 | Low | About | "Start Perfy agent" offered for a console host, which that agent cannot serve |
| R-B-13 | Low | Top bar, About, Settings | A console host called "the service", with a process check it did not get |
| R-B-14 | Low | About | The no-agent line says the GPU sensors are not read (as A-04) |
| R-B-15 | Low | Components | Collapsed "Not checked" rows give no reason |
| R-B-16 | Low | Components | The OS row shows the registry's edition id, "Professional 26H2" |
| R-B-17 | Low | Settings, Sessions & events | Single-choice rows built as toggle buttons and as radio groups |
| R-B-18 | Low | Compare | "Units:" means sessions; the instruction does not say to press the button |
| R-B-19 | Low | About | Internal terms: frames dropped, process rows, queue full, --data-dir |
| R-B-20 | Low | About | An unnamed text box; "Health window" names the settings file's state |
| R-B-21 | Low | Components, Explain | The Ryzen Master SDK source under two names on Explain's path (as A-17) |
| R-B-22 | Low | About | The NVIDIA library counts as needing the agent on a PC without an NVIDIA GPU |
| A-19 | Info | Bottlenecks | The Explain trace's notation has no key on screen |
| R-B-23 | Info | About, Components | The Frame timing reason says the same thing twice, under two host names |
| R-B-24 | Info | Advice | "None from 2026-12-23 to 2026-12-23" for a single day |

## 3. Minor findings

### A-01 The live edge of a range counts as a "Not recorded" gap (Minor)

- Page: Bottlenecks; Measurements' lanes read the same Timeline answer.
- Shows: for a 15-minute range whose end was the live edge when it was asked (Follow live was off at the dump),
  "3 episodes · Not recorded: 2 gaps (3 min 30 s)", with workload headings that add up to 690 s; for the same range,
  Measurements gives "Gaps in range: 1 no data (3 min 26 s)".
- Evidence: the host's per-second timeline, read after the dumps, labels 694 s of the range, every second from the
  host's start to the range's end. The 206 s before the host started and the range's last 4 s, not labelled yet when
  the range was asked (a label comes about 3 s after its second), make the 3 min 30 s. `ui/pages/timeline.rs`
  `period_block` and `gap_parts` count as a gap every part of the reply's range that no run covers, and the gap's
  hover (`gap_text`) reads "Not recorded: no data from the Perfy service (not running, asleep, recording stopped or
  without sensors)", false for those seconds. `ui/pages/history/range.rs` `ending` ends a followed range at now, the
  collector answers exactly the range asked (perfy-collector `ipc/timeline_wire.rs` `reply`), perfy-wire
  `TimelineReply` has no labelled-up-to time, and the Timeline cache (`ui/pages/timeline/cache.rs`) asks an answered
  key again only on Refresh, so a frozen range keeps the gap. With Follow live on, every answer ends with such a gap.
- Fix: give the window the classifier's latest labelled second (in the Timeline reply, or from the live label
  series); treat the range after it as not labelled yet (no hatching, not counted in "Not recorded"); ask a cached
  answer once more if its range ended after that second when it was answered. Test: a reply whose runs stop 3 s
  before its end.

### A-02 "Hardware sensors service not installed" while that service runs (Minor)

- Page: Now, and Explain, which sends the reader to Components (the same defect there: R-B-04).
- Shows: "Ryzen Master SDK: Hardware sensors service not installed" for "Tctl, PPT, TDC, EDC and voltages", and
  "Board sensors (PawnIO): Hardware sensors service not installed" for the CCD temperatures, the DIMM temperatures
  and the board's temperatures, voltages and fans. Explain's line 54: "missing source: Ryzen Master SDK (Perfy's
  hardware sensors service was not installed, or Perfy could not reach it; Components says its current state)".
- Evidence: `Get-Service -Name 'Perfy*'` showed the hardware sensors service (PerfyBroker) Running, start type
  Automatic. The console host ran without `--broker-pipe`, and its status listed neither `rmsdk` nor `pawnio`:
  perfy-collector `main.rs` adds the broker's sources to a console host only with `--broker-pipe`, while it lists
  `presentmon` with a reason when `--frame-target` is missing (#181). The window infers "not installed" from the
  missing entry alone: `ui/source_names.rs` `unlisted` returns `BrokerNotInstalled`, and `ui/pages/now/cards.rs`
  `absence_reason` then shows `BROKER_NOT_INSTALLED`. The installed service drops both entries the same way when its
  query of the service manager fails (perfy-collector `service.rs` `production`, `broker_client.rs`
  `service_providers`), so the text can also be false beside an installed service.
- Fix: the console host lists `rmsdk` and `pawnio` as unavailable with its own reason, as #181 does for PresentMon
  ("this console host reads the hardware sensors service only when started with --broker-pipe <name>"); when the
  query of the service manager fails, the service lists them as unavailable ("could not be queried"); "not
  installed" stays for the service manager's not-installed answer only. Now, Components and Explain word the console
  case without the Settings > Apps step. Test: on a console endpoint, no text says "not installed".

### A-03 The power tile hides why it has no estimate (Minor)

- Page: Now, Power (estimated) tile.
- Shows: "No estimate" and the hint "Choose your power supply in Settings"; the tile opens Settings, Power supply.
- Evidence: the estimate is missing because nothing reads the GPU's board power without the Perfy agent (`adlx` and
  `nvml` unavailable, no `gpu.*` power series in `query now`): `ui/power.rs` `sources` counts the discrete GPU
  without power, and perfy-model `power.rs` `estimate` refuses an estimate with a missing GPU input.
  `ui/pages/now/power_tile.rs` `tile_with` adds a Reason line, then, while no supply is chosen (the default),
  replaces every line with `NOT_SET_HINT` and moves the reason to the hover (item 220). The hidden reason
  (`ui/power.rs` `missing_reason`) is "the board power of <GPU> is not read (the Perfy agent reads it through the AMD
  or NVIDIA graphics driver; About, Sources shows their state)". Choosing a supply still gives no estimate. Every PC
  whose GPU board power is not read (no agent, or a GPU without a vendor library) shows this while no supply is
  chosen.
- Fix: while there is no estimate, keep the Reason line in the tile, with the power-supply hint after it or in the
  hover; show the hint alone only beside an estimate (question Q1). Test: with no agent and no supply chosen, the
  tile's visible lines name the missing GPU board power.
- Status: fixed by item 620 (2026-12-28, option B of Q1 with a short line): without an estimate the tile shows
  "No estimate" and why in one short line ("Needs the Perfy agent" here; `ui/power.rs` `short_reason`), the full
  reason in the hover text, then the power-supply hint while no supply is chosen; beside an estimate the hint stays
  as item 220 shows it. A card of a vendor the agent does not read (an Intel card) reads "GPU power not read" also
  without an agent. Tests: `crates/perfy/tests/ui_power.rs`
  `without_the_agent_the_tile_says_the_gpu_power_needs_it_in_both_themes` and the three tests after it.

### R-B-01 A false warning on the Windows System log source (Minor)

- Page: About, Sources; Components shows the same line.
- Shows: the Windows System log source (`eventlog`), status Ok, 3 reads, with the reason line "Listed as working, but
  Perfy has stored no reading from it."; its status dot takes the attention tone (read in the code: the dump holds
  no colours).
- Evidence: the host's diagnostics give "provider eventlog: ok, 3 call(s) with values", and Advice's D15 uses the
  events read from this log. The source stores events, not series (perfy-collector `system_log.rs`).
  `ui/pages/sensors.rs` `silent` flags every Ok source without a catalogue series and exempts only the GPU vendor
  libraries; it drives the reason line (`OK_WITHOUT_SERIES`), the dot (`source_colour`) and Components' line
  (`ui/pages/components/reads.rs`). perfy-model `source_names.rs` `EVENT_SOURCES` lists the sources that store
  events, and `silent` does not read it. Every installation shows it, since item 409 (2026-11-23).
- Fix: exempt `EVENT_SOURCES` in `sensors::silent`, or judge an event source by its stored events. Test: every
  `EVENT_SOURCES` id with an Ok status gets no reason line and no attention dot.

### R-B-02 The sources summary leaves two sources unexplained (Minor)

- Page: About, Sources.
- Shows: "14 of 21 sources Ok; 1 has no device on this computer; 5 need the agent" over 22 rows. Two rows, Battery
  and ACPI thermal zones (`pdh-tz`), say "The device or data source is not present on this computer", and Frame
  timing (PresentMon) is Off: 14 + 5 leaves 2 of the 21 unexplained.
- Evidence: `ui/support.rs` `DEVICE_SOURCES` and `NO_HARDWARE_SOURCES` lack `pdh-tz` (the lists date from DEC-167,
  2026-11-03; the source came with item 241, 2026-11-13), so `no_device` is false for it and `ui/pages/sensors.rs`
  `sources_summary` counts it among the 21 as not Ok; no clause names an Off source. `ui/support.rs`
  `thermal_zones` treats a PC without a thermal zone as normal ("most desktops"). The hardware report makes the same
  count and lists `pdh-tz` as not ok (`crates/perfy/src/cli/hwreport.rs` `render`).
- Fix: add `pdh-tz` to `NO_HARDWARE_SOURCES` (counted apart without becoming `Got::Absent`) and an "is off" clause,
  so that the parts add up: "14 of 20 sources Ok; 2 have no device on this computer; 1 is off; 5 need the agent".
  Extend the DEC-167 tests of the summary and of the hardware report with a not-present `pdh-tz`.

### R-B-04 Components says the running hardware sensors service is not installed (Minor)

- Page: Components (the same defect on Now: A-02).
- Shows: three rows say "Perfy's hardware sensors service is not installed" and end "Modify for Perfy in Settings >
  Apps adds it.": BIOS and board ("Temperatures, voltages and fans: not read."), CPU ("PPT, TDC, EDC, the HTC limit
  and core voltages: not read.", read "through it and AMD's Ryzen Master Monitoring SDK") and Memory ("DIMM
  temperatures: not read.").
- Evidence: as A-02. `ui/support.rs` `got` turns an unlisted broker source into `BROKER_MISSING` or
  `BROKER_MISSING_FOR_RMSDK` through `source_names::unlisted`; the doc of `BROKER_MISSING` states the assumption that
  the service lists these sources whenever the broker service is installed. Explain's line 54 hedges ("was not
  installed, or Perfy could not reach it", item 546) and sends the reader to Components, which then states "not
  installed". Frame timing already has a console-host wording (#181).
- Fix: as A-02, or `BROKER_MISSING` only for the installed service's endpoint (`ui/pages/about.rs` `data_folder`
  already tells the endpoints apart). Test: on a console endpoint, no text says "not installed".

## 4. Low findings

### A-04 The no-agent banner says the GPU sensors are not read (Low)

- Page: Now (the same text on About: R-B-14).
- Shows: "No Perfy agent in this session: the GPU sensors, the cooler, the foreground application, Game Mode and
  BitLocker are not read." The GPU card below shows the GPU's load and dedicated VRAM ("source GPU and disk counters
  Ok") and its temperature ("source GPU kernel interface Ok"); only "GPU power, clocks and fan" and "GPU memory
  controller load" say "Needs the Perfy agent".
- Evidence: `ui/pages/now/mod.rs` `NO_AGENT` (item 469), also used on About and in the reports;
  `ui/agent_session.rs` `OTHER_NO_AGENT_BANNER` (item 565) repeats the phrase for another session.
- Fix: "No Perfy agent in this session: the GPU's power, clocks and fan, the cooler, the foreground application,
  Game Mode and BitLocker are not read.", and the same change in `OTHER_NO_AGENT_BANNER`.

### A-05 "Start Perfy agent" in a console-host window starts the installed service's agent (Low)

- Page: Now (the same on About: R-B-12); developer-only, since only debug builds connect to a console host.
- Shows: the button "Start Perfy agent" beside the no-agent banner.
- Evidence: `ui/local.rs` (`AGENT_EXE`, `AGENT_START_ARGS` = `--supervise --replace`, `start_agent`) starts the
  installed `perfy-agent.exe` without `--pipe`; without `--pipe` the agent serves the installed service, and
  `--replace` closes an agent already running in the session (perfy-agent `args.rs` `USAGE`). `ui/app.rs`
  `start_agent` then says "the service lists it within a few seconds", and `settle_agent_start` "is not listed by
  the service after N s"; neither can come true for a console endpoint, which `ui/source/pipe.rs` identifies. Read in
  the code: no agent ran during the review.
- Fix: for a console endpoint, hide the button and give the command that starts an agent for this host
  (`perfy-agent --supervise --pipe <console pipe>`), or start the agent with `--pipe <console pipe>`.

### A-06 An idle disk lowers the classifier's coverage and confidence (Low)

- Page: Bottlenecks, Explain (the classifier's trace).
- Shows: "Disk 0: raw 0.000, S~ 0.000, off, coverage 0.60, onsets 0" and "missing: latency" for the hard disk,
  which neither read nor wrote over the range (Measurements: 0.0 MB/s), then "confidence: coverage 0.91, margin
  0.60, f 1.0, cap - -> 0.91" and the verdict "Not limited, high confidence (91 %)".
- Evidence: perfy-analyze `mapper.rs` gives the disk no latency in a second without operations, and `score.rs` adds
  the latency's weight (0.4, analytics.md section 9) to the coverage only when it has a value. The trace's 11
  coverages add up to 10.01 (mean 0.91); with this disk at 1.00 the mean is 0.946, and a Not limited second's
  confidence equals its coverage: about 95 % instead of 91 %. Every idle disk lowers every second this way; the High
  class does not change. Now words the same state as idle ("no reads in the last second", BC-302), and analytics.md
  already leaves PresentMon out of the denominator outside GAME.
- Fix: in a second without disk operations, count the latency as available or leave its weight out of the
  denominator; this changes analytics.md section 9 and the classifier version (decision first). Test: an idle
  disk's coverage.

### A-07 The Visible period's shares are of the labelled time (Low)

- Page: Bottlenecks.
- Shows: "Visible period (15 min 00 s)" over "General use · 6 min 51 s (60 %)", "Compiling · 3 min 38 s (32 %)" and
  "No workload · 1 min 01 s (9 %)"; 6 min 51 s is 46 % of 15 min.
- Evidence: `ui/pages/timeline.rs` `period_block` takes the labelled seconds (690 s, 11 min 30 s) as the whole of its
  shares (`pct`). Measurements states its base ("Limited by, over 10 min 29 s of activity in the range shown:");
  ui.md's text for the Visible period states none.
- Fix: state the base, for example "Visible period (15 min 00 s, 11 min 30 s labelled)" or "General use · 6 min
  51 s (60 % of the labelled time)".

### A-08 Two rounding rules for the same shares (Low)

- Page: Bottlenecks and Measurements.
- Shows: Bottlenecks' workloads add up to 101 % (60 + 32 + 9), and the General use rows ("Not limited · 87 %",
  "Limited by CPU (single thread) · 13 %") leave out the 2 s limited by the NVMe drive; Measurements' legend adds up
  to 100 % (80/20/0) and lists that drive at "0 %".
- Evidence: the shares are 411, 218 and 61 of 690 s (59.6, 31.6 and 8.8 %), and the drive has 2 of General use's
  411 s (0.49 %). Bottlenecks rounds each share alone and leaves out a share that rounds to 0 %
  (`ui/pages/timeline.rs` `period_block`, its `shown` test; ui.md section 3.3); Measurements uses largest remainders
  and lists every share (`ui/pages/history/context.rs` `percents`; ui.md section 3.2). Each page follows its rule.
- Fix: one rule on both pages: largest remainders, so that each list adds up to 100 %, and "under 1 %" for a share
  above 0 that rounds to 0; this changes ui.md (decision first).

### A-09 The Explain trace names drives by index and model (Low)

- Page: Bottlenecks, Explain trace.
- Shows: "resources: GPU 0 = <model>, Disk 0 = <model>, Disk 1 = <model>, Network 0 = Wi-Fi, Network 1 = Ethernet".
  Elsewhere the window names drives by letter, model and type ("D: <model> (HDD)", "C: <model> (NVMe)"); Disk 0 is
  D: and Disk 1 is C:, so the indexes run opposite to the letters.
- Evidence: `ui/pages/timeline.rs` `trace_fold` rewrites only the adapters (`adapter_names`) and the times
  (`trace_local`) of the collector's trace.
- Fix: rewrite the drives as the adapters are: "Disk 0 = D: <model> (HDD), Disk 1 = C: <model> (NVMe)".

### A-10 Now's notice and Components name the board component differently (Low)

- Page: Now, Hardware support notice (the same defect on Components: R-B-06).
- Shows: "Hardware support: CPU partial, Memory partial, Board sensors partial. Some readings are missing or
  unchecked on this computer; Components says which and why.", while Components titles that row "BIOS and board".
  "Board sensors partial" also suggests that some board sensors are read; every board reading on Now says it is not.
- Evidence: `ui/support.rs` `Component::title` ("Board sensors"), used by `notice` and by the node names
  (`ui/pages/support.rs` `device_name`); `ui/pages/components.rs` `section` ("BIOS and board"). The row is Partial
  because its PawnIO line is missing (`ui/support.rs` `board`).
- Fix: one name per component everywhere: the Components title in the notice ("BIOS and board partial"), or renamed
  sections (decision first, with R-B-06).

### A-11 The frame timing reason shows a raw option (Low)

- Page: Now, the Frames tile and the Frame timing card; developer-only (console host). Overlaps R-B-23.
- Shows: "Frame timing (PresentMon): no --frame-target given". Components and About say "This collector captures
  frames only for a process given with --frame-target.", and the host's status detail is a third form.
- Evidence: `ui/pages/now/cards.rs` `reason_phrase` (#181); `ui/source_names.rs` `source_reason_sentence_in`. None
  of the texts says who restarts what or what follows.
- Fix: one sentence on every page: "This console host captures frames only for a process given with --frame-target
  <process ID>: restart it with that option, and frames will show from the next second.", the delay stated only with
  a test that ties it to the code.

### A-12 The top bar calls a console host "Service running" (Low)

- Page: the top bar of every page (the same defect, with About's and Settings' rows: R-B-13); developer-only.
- Shows: "Service running (pipe perfy-dev-<pid>-<hex>; service build 0.1.0, this window 0.1.0; the pipe's owner and
  the service's process were checked before connecting)".
- Evidence: `ui/app.rs` `top_bar_status` writes `format!("Service {state}")` for every connection, and
  `connection_details` adds the sentence whenever there is an endpoint. For a console host, perfy-ipc `client.rs`
  `ServerCheck::console_host` checks only the owner (`ServerPid::Any`), and About says "owned by the current user".
- Fix: for a console endpoint, "Console host running", with the check worded for it; the pipe name in the hover.

### A-13 The power tile shows a top that it refuses to estimate (Low)

- Page: Now, Power (estimated) tile.
- Shows: the corner "max 247.9 W" beside "No estimate"; the chart description repeats it as the scale, "the highest
  1-minute average since the processor or graphics card last changed".
- Evidence: `ui/pages/now/tops.rs` `power_group` keeps only the cards with a power series, so the record is the
  CPU's power alone, and `tops.rs` `power` turns it into a wall estimate without GPU power, which the live tile
  refuses (`ui/pages/now/power_tile.rs` `tile_with`).
- Fix: no corner top while the tile has no estimate, or a record computed only from the inputs the live estimate
  has.

### A-14 The tiles' chart descriptions give the scale twice (Low)

- Page: Now, summary tiles (accessible values).
- Shows: "last 5 minutes, scale 0 to 500 MB/s. Chart scale: 0 to 500 MB/s, a round number above the last 5
  minutes"; the Frames tile: "scale 0 to 120 fps. Chart scale: 0 to 120 Hz, the highest refresh rate the display
  that shows the game advertises, at least 120 Hz".
- Evidence: `ui/widgets/tile.rs` `begin` joins `chart_description` and the tile's `scale_note`, which
  `ui/pages/now/tops.rs` `with_top` writes in the corner's unit (Hz for Frames).
- Fix: one sentence in the chart's unit, for example "last 5 minutes, scale 0 to 120 fps (the highest refresh rate
  the display advertises, at least 120 Hz)".

### A-15 The CCD effective clock cell does not say what its two numbers are (Low)

- Page: Now, CPU card.
- Shows: "296 / 1 061 MHz" under the accessible name "CPU CCD 0: Effective clock" (shortened); only the column
  header "Eff. clock" has a hover ("Effective clock: mean / maximum over the CCD's cores"), which a screen reader
  does not reach.
- Evidence: `ui/pages/now/cpu_card.rs`: the header's hover in the CCD table's column list, and `ccd_table`, which
  names the cell "<CCD>: Effective clock".
- Fix: name the cell "<CCD>: Effective clock, mean / maximum", or give the value as "mean 296 MHz, max 1 061 MHz".

### A-16 "Whole history" reads like a range choice (Low)

- Page: Measurements.
- Shows: a toggle button "Whole history" (Off) after the range presets, which include "All".
- Evidence: `ui/widgets/range_bar.rs` `OVERVIEW`; only its hover (`OVERVIEW_HINT`) says that it shows the whole
  stored history in a strip under the row. The overview was closed in the dump.
- Fix: the label and accessible name "Whole history overview" or "Show history overview" (decision first).

### A-17 Three names for the Ryzen Master SDK source (Low)

- Page: Now, Components and Explain (the same defect: R-B-21).
- Shows: Now: "Tctl, PPT, TDC, EDC and voltages: Ryzen Master SDK: ..."; Explain: "missing source: Ryzen Master SDK
  (...)"; Components: "PPT, TDC, EDC, the HTC limit and core voltages: not read. ... AMD's Ryzen Master Monitoring
  SDK".
- Evidence: About and Explain use the display name (perfy-model `source_names.rs`); Components uses the product name
  (`ui/source_names.rs` `component`, `ui/support.rs` `BROKER_MISSING_FOR_RMSDK`) with its own list (`RMSDK_READS`),
  and the turned-off sentence a third form (`ui/source_names.rs` `turned_off_sentence`).
- Fix: one name, "Ryzen Master SDK" as in Explain and About's source table (the product name once if needed), and
  one list of what it reads (decision first, with R-B-21).

### A-18 Unnamed scroll bars, and one value under two names (Low)

- Page: Now, Measurements and Bottlenecks (the About and Know your PC dumps show the same unnamed scroll bar).
- Shows: the page scroll bars and the Explain trace's scroll bar have empty accessible names (ScrollBar ""); the
  value "No workload   Not limited (idle)" is named "Workload" in the top bar and "Limiter" on Now.
- Evidence: `ui/pages/timeline.rs` `trace_fold`: the trace's `ScrollArea` sets no name, and egui may offer no way to
  name its scroll bars (not checked: the fix may need an egui change); `ui/app.rs` `limiter_line` names the top
  bar's node "Workload", `ui/pages/now/summary.rs` names Now's "Limiter".
- Fix: name the trace's scroll area "Explain trace" and the page scroll "Page"; one name for both nodes, such as
  "Workload and limiter".

### R-B-03 About's retention row says "rollups" (Low, lowered from Minor)

- Page: About (against Settings).
- Shows: About's Retention row: "1 year + summaries forever: raw samples 30 days, 1-minute rollups 365 days, hourly
  rollups, events and sessions kept; inventory snapshots are kept"; Settings, for the same choice: "per-second data
  1 month, minute summaries 1 year, hourly summaries and events kept".
- Evidence: DEC-198 names the tiers per-second data, minute summaries, hourly summaries and events. About uses
  `ui/pages/recording.rs` `tiers_text`, Settings `bounded_text` and `forever_text`; `ui/pages/about.rs` `RETENTION`,
  shown for older services, also says "rollups" and "label rollups". Both texts are true: the verifier lowered the
  severity because the defect is an internal term and an inconsistency, not a wrong value.
- Fix: build About's row from `bounded_text` and `forever_text`, reword `RETENTION` the same way, and test that both
  pages name the same tiers for every choice.

### R-B-05 The remedy sentence gives no steps (Low, lowered from Minor)

- Page: Components.
- Shows: the three rows of R-B-04 end with "Modify for Perfy in Settings > Apps adds it."
- Evidence: the sentence names no actor, no steps and nothing that follows (class (a) of the
  [UI wording audit](ui-wording-audit-2026-12-09.md)); About offers Installation, Change components ("Opens Perfy's
  setup with administrator approval: add or remove the hardware sensors service and Frame timing, repair or remove
  Perfy."), which it does not mention. The same sentence ends `BROKER_FOR_PAWNIO`, `BROKER_FOR_RMSDK`,
  `BROKER_MISSING`, `BROKER_MISSING_FOR_RMSDK` and `PRESENTMON_MISSING` (`ui/support.rs`); `ui/source_names.rs`
  `REPAIR_PERFY` shows the step-by-step form used elsewhere. Verifier's correction: for a standard user, the
  maintenance page disables Change components and says to use Perfy's window (DEC-194 item 10), so the Settings
  route is a detour, not a dead end.
- Fix: for example "To add it, press Change components on About, under Installation, and tick the hardware sensors
  service; Windows will ask for administrator approval.", then what will happen and when, a delay stated only with a
  test that ties it to the code (question Q2).
- Status: fixed by item 619 (option B of Q2, decided 2026-12-28). The five texts give About, Installation, Change
  components, the setup's box and button, and what follows (the setup restarts Perfy's service; the readings then
  appear on their own, or the line says why they cannot be read). A service not installed first asks for the
  line's own prerequisite, PawnIO or the Ryzen Master SDK, since the setup shows its box when either is found. No
  delay is stated: the time to the first reading includes the helpers' start, which no
  constant bounds. `REPAIR_PERFY` keeps Settings > Apps: a standard account repairs there without an administrator.

### R-B-06 One component under several names (Low)

- Page: Components (against Now; the same defect as A-10).
- Shows: the row titled "BIOS and board" holds nodes named "Board sensors support" and "Board sensors hardware"; the
  Cooling row's chip is named "Cooler support"; Now's notice says "Board sensors partial".
- Evidence: `ui/support.rs` `Component::title` ("Board sensors", "Cooler"), used by `notice` and by the accessible
  names (`ui/pages/support.rs` `device_name`); `ui/pages/components.rs` `section` ("BIOS and board", "Cooling").
- Fix: one name per component everywhere (the section titles in Now's notice and in the node names, or renamed
  sections), and a test that each component Now's notice names is a Components row title (decision first, with
  A-10).

### R-B-07 Advice's accessible names carry the rule id (Low)

- Page: Advice.
- Shows: the item "Crashes and restarts" has nodes named "D15 state", "D15 finding" and "D15 cost"; the page never
  shows "D15".
- Evidence: `ui/pages/advice/row.rs` (the naming scheme in its module doc, `format!("{id} state")`, the finding and
  the cost).
- Fix: names from the item's title ("Crashes and restarts: state", "...: finding", "...: cost"); if tests need the
  id, AccessKit's `author_id` (the UI Automation AutomationId) carries it, not the name.

### R-B-08 An evaluation of 0.02 s reads "0.0 s" (Low)

- Page: About, Perfy health.
- Shows: "Advice evaluation: last took 0.0 s (slowest part: catalogue, inventory and changes, 0.0 s)"; the host's
  diagnostics give 0.02 s for the same evaluation.
- Evidence: the `secs` closure of `ui/pages/health.rs` writes seconds with one decimal. Settings' Duration rule reads
  "ms, µs below 1 ms, s from 1 s", and `ui/format.rs` already scales `Unit::Second` to µs, ms or s.
- Fix: the total and the part in the seconds scale ("20 ms"), and a slowest part named only from 1 ms.

### R-B-09 Two memory measures and two CPU-share wordings for the collector (Low)

- Page: About.
- Shows: Perfy health: "Collector CPU 0.03 % of the machine over the last 16 min 40 s, working set 49 MiB"; Perfy's
  own cost: 26 MiB under the column "Memory", beside the column "Of the whole CPU".
- Evidence: the host's `query now`: working set 49.0 MiB, private bytes 26.0 MiB. `ui/pages/health.rs` `show` (the
  working set); `ui/pages/sensors.rs` `own_cost` (the private bytes under "Memory").
- Fix: the column "Private memory" (or the working set on both cards), and one wording for the CPU share (decision
  first).

### R-B-10 "No event in this period" over 7 days of a store minutes old (Low)

- Page: Sessions & events.
- Shows: "Range: 2026-12-16 <time> to 2026-12-23 <time>" and, under "Events (0)", "No event in this period"; the
  store began minutes before the range's end, on 2026-12-23.
- Evidence: `ui/pages/sessions.rs` `range_text` and `events_part` never read the history's span. Item 570 fixed
  BC-3528 for Advice only (`ui/pages/advice.rs` `events_period_start`); the class's search pattern ("None from|in
  the last 30 days|from {} to {}") does not match "in this period", so its search missed this instance, and item 554
  kept the sentence.
- Fix: start the sentence at the store's first data, as `events_period_start` does ("No event since Perfy started
  recording, 2026-12-23 <time>"); record the instance under BC-3528 and widen the class's search pattern, which then
  also finds the page's "No workload session in this period" (`ui/pages/sessions.rs`), a second text to check.

### R-B-11 The power supply intro asks for a box that is not there yet (Low)

- Page: Settings.
- Shows: "Once you give its certification (80 PLUS or Cybenetics ETA) and rated power here, Now, Measurements and
  Sessions show an estimate ...", while no Rated power box shows until a certification is chosen; the side bar calls
  that page "Sessions & events"; "show" is in the present tense for what will follow, as in History's "The sizes
  show once the service has measured a day of recording on this PC."; the price box's hint "none" reads like a value.
- Evidence: `ui/pages/settings.rs` `POWER_INTRO`, `power_card` (the Rated power box only for `PsuChoice::Certified`)
  and the price hint; `ui/pages/recording.rs` `basis_text`; the old page name also in `ui/pages/sessions.rs` `WHAT`
  ("The Sessions page").
- Fix: "Choose its certification below; a Rated power box will then appear. Now, Measurements and Sessions & events
  will then show an estimate ..."; "The sizes will show once ..."; the price hint "for example 0.25".

### R-B-12 About offers an agent that cannot serve this console host (Low)

- Page: About (the same defect on Now: A-05); developer-only.
- Shows: "Start Perfy agent" twice, under the no-agent line and on the Perfy agent source row, whose reason is "The
  Perfy agent is not running in this session."
- Evidence: the offer (the `offer_start` condition in `ui/pages/sensors.rs` `sources`) checks the session (item
  565), not the endpoint; the start path is A-05's. The console host serves the agent's messages on its own pipe
  (perfy-collector `main.rs`). The reason was true during the review (no `perfy-agent` process) and would be false
  for this window whenever the installed agent runs.
- Fix: for a console endpoint, start the agent with `--pipe <console pipe>` from the window's own build folder, or
  offer no button and say how to start one; the reason "No Perfy agent is connected to this console host".

### R-B-13 A console host called "the service", with a process check it did not get (Low)

- Page: the top bar, About and Settings (A-12 plus About's and Settings' rows); developer-only.
- Shows: the top bar's "the pipe's owner and the service's process were checked before connecting", while About's
  Server check row says "owned by the current user"; About's Service row "Perfy service, build 0.1.0, protocol 10"
  and Settings' History intro "the Perfy service", while About's Data folder row says "The console host's
  --data-dir (the pipe does not report it)".
- Evidence: `ui/app.rs` `connection_details`; perfy-ipc `client.rs` `ServerCheck::console_host` (`ServerPid::Any`);
  `ui/pages/about.rs` `connection` (Server check), `service_version` (Service row) and `data_folder`.
- Fix: the sentence built from the endpoint's check ("the pipe's owner (the current user) was checked before
  connecting" for a console host), and "console host" in the top bar and in About's Service row when the endpoint is
  not the installed service.

### R-B-14 About's no-agent line says the GPU sensors are not read (Low)

- Page: About (the same text as A-04).
- Shows: "No Perfy agent in this session: the GPU sensors, ... are not read", while the same page lists the GPU
  kernel interface (GPU temperature) and the GPU and disk counters (GPU load) as Ok, and Components shows the GPU's
  "Load 0.1 %".
- Evidence: `ui/pages/now/mod.rs` `NO_AGENT`; `ui/agent_session.rs` `OTHER_NO_AGENT_BANNER` has the same wording.
- Fix: name what the agent adds: "the graphics card's clocks, power, fan and hotspot (the GPU vendor libraries), the
  AIO cooler, the foreground application, Game Mode and BitLocker are not read" (one text with A-04).

### R-B-15 Collapsed "Not checked" rows give no reason (Low, cause corrected)

- Page: Components.
- Shows: GPU and Cooling read "Not checked" (summary: "not checked now: GPU, Cooling") with no reason line in the
  collapsed row.
- Evidence: `ui/pages/components.rs` `reason` returns a line only for Partial, Not supported and Off. Verifier's
  correction: the expanded row (`ui/pages/components/reads.rs` `body`, not dumped) lists every support line, and the
  agent's absence is a passing reason (`NoAgentInSession`), so its sentence appears there; ui.md section 3.8.1 ("Not
  checked ... the Sources table shows the fault") makes the collapsed form deliberate.
- Fix: under a Not checked row, its passing line, as Off rows show their off line, for example "Clocks, power and
  fan: not read now. The Perfy agent is not running in this session; Start Perfy agent on About starts it.", worded
  for the session (R-B-12); this changes ui.md (decision first).

### R-B-16 The OS row shows the registry's edition id (Low)

- Page: Components.
- Shows: "Professional 26H2", not the name Windows shows ("Windows 11 Pro", version 26H2); a Home edition would read
  "Core 26H2".
- Evidence: `ui/pages/components.rs` `device` joins `os.edition` and `os.version`; perfy-collect
  `inventory_platform.rs` `os_items` stores `EditionID` and `DisplayVersion` and does not read `ProductName`, which
  says "Windows 10" on Windows 11.
- Fix: map the edition id to Windows' product name (Professional to Pro, Core to Home, ...) and take "Windows 11"
  from the build number: "Windows 11 Pro, version 26H2".

### R-B-17 Single-choice rows built two ways (Low)

- Page: Settings (also Sessions & events).
- Shows: Colour mode and Numbers are toggle buttons, each its own Tab stop; Text size and Accent colour, in the same
  card, are radio groups (one Tab stop, arrow keys). Sessions & events' Range and Workload rows are toggle buttons,
  Compare's rows radio groups.
- Evidence: `ui/pages/settings.rs` `show` uses `selectable_value` for the first two and `option_row`
  (`ui/widgets/option_row.rs`) for the others; UIR-36 made option rows one Tab stop each, exposed as a radio group.
- Fix: `option_row` for Colour mode and Numbers, and for the Sessions & events rows unless they are shared with the
  range bar.

### R-B-18 Compare's "Units:" and an instruction without its action (Low)

- Page: Compare.
- Shows: the caption "Units:" over "All sessions" and "Compiling sessions" (Settings uses "Units" for measurement
  units); "Choose the windows and the units, then Compare the windows", which says neither to press the button nor
  what will appear; the intro's "(perfy run)" without saying that it is a command.
- Evidence: `ui/pages/compare.rs`: the caption of the `option_row`, `units` ("4 units"), the sentence and the intro
  (`show`); the full command appears only in `run_hint`.
- Fix: the caption "Sessions:"; "Choose the windows and the sessions, then press Compare the windows; the
  statistics will show here."; "... or labelled runs (made with the perfy run command) ..." (decision first for the
  caption).

### R-B-19 Internal terms on About (Low)

- Page: About.
- Shows: "Frames dropped" and "No live frame dropped on this connection" (pipe messages, not the frames of Frame
  timing); the cost note's "process rows"; "seconds skipped (queue full)" and "foreground reports refused"; "The
  console host's --data-dir (the pipe does not report it)".
- Evidence: `ui/pages/about.rs` (the Diagnostics row, `dropped_frames`, `data_folder`); `ui/pages/sensors.rs`
  `COST_NOTE`; `ui/pages/health.rs` `counter_lines`.
- Fix: "Live updates the window skipped: none on this connection"; "... the service stores CPU time and memory only
  for each second's busiest processes ..."; "seconds left out because the analysis fell behind"; "The data folder
  the console host was started with (the console host does not report it)".

### R-B-20 An unnamed text box and a misnamed node (Low)

- Page: About.
- Shows: the developer pipe text box (debug builds only) has no accessible name (Edit ""); the node that holds
  "Configuration Ok" is named "Health window", though it shows the state of the service's settings file.
- Evidence: `ui/pages/about.rs` `connection` adds the field without `.labelled_by(caption.id)`, which UIR-36 asked
  for and the window's other text boxes have; `ui/pages/health.rs` `show` names the node and fills it from
  `status.config_error`.
- Fix: `.labelled_by(caption.id)` on the field, and the node name "Service settings file".

### R-B-21 Explain and Components name the Ryzen Master SDK source differently (Low)

- Page: Components (against Explain; the same defect as A-17).
- Shows: Explain's line 54 names the source "Ryzen Master SDK" and sends the reader to Components, which says "AMD's
  Ryzen Master Monitoring SDK"; the turned-off sentence uses a third form.
- Evidence: as A-17; item 546 aligned Explain with About.
- Fix: one name in all three places (the display name, followed once by the product name if needed).

### R-B-22 The NVIDIA library counts as needing the agent without an NVIDIA GPU (Low)

- Page: About.
- Shows: the NVIDIA GPU (NVML) source reads "The Perfy agent is not running in this session." and counts in "5 need
  the agent", while the inventory's only GPU is not an NVIDIA one (its PCI vendor ID); a started agent would find
  nothing for it to read (inferred).
- Evidence: `ui/pages/sensors.rs` `sources_summary` counts every `NoAgentInSession`; `ui/support.rs`
  `unused_gpu_library` (DEC-248) serves only the CLI reports (`crates/perfy/src/cli/hwreport.rs` and `report.rs`),
  and only for Ok or no-device states.
- Fix: check the vendor before the agent: count and word such a library as "no GPU of this vendor" (no device),
  whatever its status.

## 5. Info findings

### A-19 The Explain trace's notation has no key on screen (Info)

- Page: Bottlenecks, Explain trace.
- Shows: the unfolded trace (58 lines; lines 4 to 58 the same as the CLI's) uses [PAL], [P], [MS], [G], S~, u_core,
  C_obs, rb, "k = 0, w = 0.5" and "top thread 0" with no key; line 1 says "300 s of warm-up" next to the Warm-up
  row's "5 min 00 s".
- Evidence: the fold's hover gives only the line count and the start of the recompute (`ui/pages/timeline.rs`
  `trace_fold`); the tags are defined in analytics.md section 1 only. Line 1 comes from the collector's trace, the
  Warm-up row from the window. Showing the raw trace is a design choice (ui.md section 3.3).
- Fix: a key in the fold's hover or as one line above the trace: "[PAL] PAL thresholds, [MS] Microsoft
  documentation, [G] Gregg's USE method, [P] Perfy default; S~ smoothed score; ramp a..b gives 0 at a and 1 at b"
  (decision first).

### R-B-23 The Frame timing reason says the same thing twice (Info)

- Page: About and Components; developer-only (console host). Overlaps A-11.
- Shows: "This collector captures frames only for a process given with --frame-target. Technical detail: the
  console host captures frames only with --frame-target <pid>": two names for the host, and no step to restart it
  with the option. The Off state is correctly neutral.
- Evidence: `ui/source_names.rs` `source_reason_sentence_in`, then `source_names::with_detail` (called from
  `ui/pages/sensors.rs`).
- Fix: one sentence: "This console host captures frames only for the process given with --frame-target <pid> when
  it starts; restart it with that option to capture one.", without a detail that repeats it.

### R-B-24 "None from 2026-12-23 to 2026-12-23" (Info)

- Page: Advice, "Changes, annotations and runs".
- Shows: "None from 2026-12-23 to 2026-12-23": accurate for a store whose first data fall on the period's last date,
  and kept on purpose by item 570, but odd for a single day.
- Evidence: `ui/pages/advice.rs` `events` and `events_period_start` (item 570); PROGRESS row 570 records the case
  as accurate.
- Fix: when both dates are the same, "None on 2026-12-23 (Perfy has recorded since <time>)" (decision first).

## 6. What matched

Apart from the findings above, the reviewers found the pages in agreement with the host's data:

- Explain: the window's 58 trace lines match the CLI's Explain of the same second; lines 4 to 58 are identical
  (compared by a script), and lines 1 to 3 differ only by the window's conversions (local time, the adapters' names,
  the date). The verdict, workload and span match the host's timeline, and the 5 saturation rows plus "Not saturated
  (6)" cover the trace's 11 resources.
- Bottlenecks and Measurements: the Visible period rebuilt from the CLI timeline (General use 411 s, Compiling 218 s,
  no workload 61 s, 3 episodes) agrees apart from A-01, A-07 and A-08; the lanes' shares and the values at the cursor
  match the trace; the gap line's 3 min 26 s is the time from the range's start to the host's first sample.
- Now: the memory figures agree with each other and with `query now`; so do the drives' fill and free space, the
  link speeds, the GPU memory users, the process count, the CCD loads against the package load and the CPU's highest
  effective clock (tile and CCD table); an idle hard disk's latency is worded as idle, not as an error.
- Units: GiB and MiB for memory and VRAM; GB, MB and MB/s for storage; kbit/s and Gbit/s for network; °C, µs and ms.
- The seven other pages: the session row and the header's workload, Compare's default mode and windows, the
  inventory time and the Components summary's counts, the Advice count and D15's counts and 30-day span, the Know
  your PC tiles and topics (no finding there), the Settings units table and history choices (DEC-198's names), and
  About's versions, protocol, uptime, collector CPU, handles, threads, memory, database size and source reads. Battery
  and Frame timing show as absent or Off, not as errors, and no "Not read" text appears, as expected for a new store
  (items 531 and 594).

## 7. Actions

Next steps in [PROGRESS.md](../../dev/PROGRESS.md), from item 594:

- 618 LIVE-EDGE-GAP: A-01.
- 619 UNLISTED-BROKER-SOURCES: A-02, R-B-04 and R-B-05 (question Q2 for R-B-05).
- 620 POWER-TILE-REASON: A-03 (question Q1).
- 621 EVENT-SOURCE-SILENT: R-B-01.
- 622 SOURCES-SUMMARY-COUNT: R-B-02.
- 623 TEXT-AUDIT-LOW: the other 33 Low findings and the 3 Info findings, sections 4 and 5 (question Q3), apart from A-06
  (next step 689).

## 8. Open questions

**Q1 (620 POWER-TILE-REASON, A-03): what does the power tile show while it has no estimate and no power supply is
chosen?** Today the hint "Choose your power supply in Settings" replaces every line (item 220), and the cause, the
GPU's board power not read without the Perfy agent, is in the hover only.

- A. As today.
- B. The Reason line in the tile, the hint after it or, without room, in the hover; the hint alone only beside an
  estimate.

Recommendation: B: the visible step then matches the cause, and the supply is still asked for.

Decided on 2026-12-28: B, with a reason line of about 20 characters (it takes one row of the tile from a window
840 points wide) and the hint in the hover text after the full reason; done by item 620.

**Q2 (619 UNLISTED-BROKER-SOURCES, R-B-05): which route does the sentence give to add the hardware sensors service?**
Today "Modify for Perfy in Settings > Apps adds it.", without steps; for a standard user, that maintenance page
disables Change components and sends the user to Perfy's window (DEC-194 item 10).

- A. Settings > Apps, with its steps, as `REPAIR_PERFY` words its route.
- B. About, Installation, Change components: "To add it, press Change components on About, under Installation, and
  tick the hardware sensors service; Windows will ask for administrator approval.", then what will follow.

Recommendation: B: it is the route DEC-194 gives a standard user, and the reader stays in Perfy.

**Q3 (623 TEXT-AUDIT-LOW): what happens to the renames and rule changes among the Low and Info findings?** They are
A-06, A-08, A-10 with R-B-06, A-16, A-17 with R-B-21, A-19, R-B-09, R-B-15, R-B-18 and R-B-24. The other Low and Info
findings correct a false or inconsistent statement, apply a documented rule (the Duration unit, DEC-198, UIR-36,
BC-3528) or concern a console host only, and need no decision.

- A. Apply every proposal of sections 4 and 5 as written.
- B. Apply the renames as proposed (A-10 and R-B-06 with the Components titles, A-16, A-17 and R-B-21 with "Ryzen
  Master SDK", R-B-09, R-B-18), and decide one by one A-06, A-08, A-19, R-B-15 and R-B-24, which change the
  classifier, a rule of ui.md or a text kept on purpose.
- C. Review every proposal before any change.

Recommendation: B: the renames are local wording changes, while the five others change documented behaviour or a text
kept on purpose.

Decided 2026-12-28: B. Item 623 applied the renames: the components are named by their Components row titles
("BIOS and board", "Cooling") in Now's notice, the summary, the accessible names and the hardware report; the toggle is
"Whole history overview"; the source is "the Ryzen Master SDK" in every sentence (AMD's product name once, where the
reader has to install it) with the catalogue's list of what it reads on Now and Components, Tctl left out while PawnIO
reads it; About's cost card says "Private memory" and the health card's CPU share "of the whole CPU"; Compare's
caption is "Sessions:" with the sentence and intro as proposed; the runs mode, whose Sessions row is disabled, asks
for the label instead, and the result counts sessions, or runs for a label, where it counted units.

Decided 2026-12-29, one by one. A-08, A-19, R-B-15 and R-B-24 are done by item 623. A-08: one rule for every list of
shares (largest remainders, "under 1 %"), in tenths on Compare, on Advice and in the report. A-19: the key as proposed,
one line above the unfolded trace. R-B-15: one line that starts with "Not read now:", or "Partly read now:" beside a
current value, and gives the cause, without the list of measurements proposed. R-B-24: as proposed. A-06: in a second
without disk operations the missing latency will count as available, with the next classifier version
(next step 689), because the change alone would relabel the stored history for a few percent of shown
confidence.
