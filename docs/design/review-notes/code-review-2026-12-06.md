# Code review of 2026-12-06 (item 447)

Summary: a review of the whole workspace for bugs, inaccuracies and unclear user-visible text, with a live audit of
the window's text, found 46 issues to fix and fixed them, each with a regression test where one could be written. Two
showed on this PC's live data, both in the store: after most wakes from sleep Sessions & events listed a false
backward "clock step" of several hours, and a monitor's return after standby was never recorded. 14 decisions
(section 4) and 9 next steps (section 3) remain, each with one recommendation and a PROGRESS row; the security review
of the service side (R447) found no Critical or Major issue, and its Minor and Low points are fixed.

Status: review note, 2026-12-06, on 0.2.1074 (e1c7d6b3) and main from 4bb6eb25.
The decisions of section 4 (448 to 461) and the next steps of section 3 (462 to 470) are all done.

## 1. Scope and method

- Code: every crate of the workspace, about 384 000 lines of non-test source, split into five sets read by review
  agents (window; analyzer; providers, Win32 and agent; collector and model; broker, store, wire, IPC, replay,
  xtask), then five follow-up agents for the files the first pass skimmed. Each finding was checked in the code
  before a fix; a clear-cut fix has a regression test that fails without it, where one could be written.
- Live audit: the text of every page of a scratch copy of the 0.2.1074 window, connected to the installed
  service, read through UI Automation (no screenshot of personal data is kept), and `perfy report` of the same
  machine.
- Not covered: hover texts that only appear under the pointer (read in the code, not live); xtask was skimmed.

## 2. Findings fixed

| ID | Where | What was wrong | Class | Commit |
|---|---|---|---|---|
| L-01 | perfy-store writer | After 6 of 7 wakes in one week, Sessions & events listed "Clock step: a sample time went back by 6 h 03 min; samples were refused until the clock caught up": a lane's tick taken just before the sleep, refused after the sleep's hours were sealed, recorded as a backward step | BC-3250 | f7c75fc3 |
| L-02 | perfy-store inventory | The return of the only display after a monitor standby was never recorded: seven "Display ... removed" in one week, no "added" | BC-3251 | d6e0691d |
| D-01 | perfy-agent GPU sources | After a failed read and a refused reopen, the GPU declaration stayed in force: the collector wrote the GPUs' series stale every second while the source was Unavailable | BC-3252 | e5b4f99b |
| B-02 to B2-09 | perfy-analyze texts | Explain's workload names (Game, Build); X.memory's board maximum in GB beside GiB; "≥ 120 Hz with VRR"; "frame timing arrives with M8"; the headroom trend note's "GPU's idle share"; a stopped fan "reported" by the card; "memory it holds" for two VMs | BC-3254, BC-06 | 7778ac4f |
| A-02 to A2-17 | perfy window texts | Counts of one in the plural ("1 days", "entrys"); About's history size shown as the default while unknown; Compare's p50/p1; "Ready queue"; "High (0.76)"; "see Sensors & coverage"; ui.toml keys in notes; Compare's "No change event ... choose an anchor"; "not implemented yet" for an unknown command; four wrong doc comments | BC-3259, BC-3260, BC-3254 | 6d66f3ed |
| A2-04, A-13, C-05 | window, collector | Panics on hostile input: Explain's trace slice inside a multi-byte character; overflowing sums of stored tag seconds and of module sizes | BC-3253, BC-66 | 390d8783 |
| C2-01 | collector D13 | A laptop's time on battery and on AC counted the 5 s samples as seconds: a fifth of the real time | BC-3255 | 31ff42c4 |
| C2-04 | collector X.nvme | The peak temperature read the 32 oldest throttling episodes | - | f60cc1c9 |
| C2-03 | window power tile | A laptop's rest of the PC always read "(idle)" | BC-3256 | 69159763 |
| E-02, E-03, E-04, D2-05, C-07 | broker, runtime, replay, settings | Doc comments that stated the opposite of the code | - | 6ca0fc30 |
| D3-01 | perfy-win netpath | The network-path guard accepted `\\.\C:\..\UNC\...` and paths with blanks | BC-3257 | cad929c9 |
| D3-03, D2-06 | perfy-win messages | The Event Log mismatch named the wrong file; a linked log file read "already exists" | - | 2279bde9 |
| D2-01 | perfy-collect inventory | A Microsoft Entra ID account's SID written into the PATH facts and D8's steps | BC-3258 | ce4c8e82 |
| A-08 | perfy export | A failed export left a partial file | - | c115f248 |
| A-07 | window Save the report | Saved into `%USERPROFILE%\Documents`, missing when OneDrive moved Documents | - | 001476a7 |
| C-06, C2-05, D-04 | collector texts | "raw data is kept 30 days"; stale lists in the help (RENDER, compare, D1-D9); EMI detail without DRAM | - | 2279bde9 |
| A2-06, A2-05 | window | "stale: no sample for 754 s"; times without dates on ranges of several days | BC-3254 | ec2e42c6 |
| C-03 | collector doctor | The p95 CPU budget printed but not checked | - | ea9dc7fd |
| D2-04 | agent | A panicked source's status waited up to 5 s for the next heartbeat | - | 7e2d8429 |

## 3. Next steps found, not done

Clear fixes that need more than this session gave them (a test harness, a measurement, a field across the wire);
each has a PROGRESS row.

| # | Finding | Why not done |
|---|---|---|
| 462 RESUME-INVENTORY | The installed service takes no inventory snapshot after a resume (only the console host's power notices request one), while sensors.md section 12 says "at resume"; the next snapshot comes from a device notice or the hourly one. Fix: `runtime::start` hands the inventory trigger to the host, `HostCommand::Resume` requests a snapshot. | Needs a service-layout test of the inventory thread, which no test starts today. |
| 463 STRESS-DEFICIT | "All-core clock lost, temperature not read" subtracts the stress tools' seconds from CPU_ALL ON and the thermal limit, not from the clock deficit, so a Cinebench run's clock loss counts on one side only (H1-04). | Needs a per-day stress clock-deficit count from the collector (`workload_cmd` cross days). |
| 464 TIME-STEP-ONCE | A wall-clock step is reported twice while a revived fast provider runs on its own lane (the `repeated` filter applies only without a fast lane). | The simple filter would also drop a genuine second step of the same size within the hour; needs a revived-lane test. |
| 465 PAGEFILE-OPTIONAL | The memory provider adds the paging-file counter as mandatory: on a PC without a page file the whole `pdh-mem` source may be Unavailable, or `mem.pagefile.usage` a source error every second *(unverified)*. | Needs a measurement on a PC or VM without a page file. |
| 466 TWO-DISPLAYS | GAME's "set the refresh rate to N Hz, the monitor advertises up to N Hz" may compare the rate of the display showing the game with the primary display's advertised rates *(unverified)*. | Needs a two-display fixture. |
| 467 EXPLAIN-ADLX-INTEL | Explain prints "missing source: ADLX (the Perfy agent is not running in this session)" on a PC with Intel graphics only while the agent runs. | Small; found late. |
| 468 MEAN-ROLLUP-MARK | Measurements' Mean may average only the last bucket of each rollup column without the "≈" mark of the raw tier *(unverified)*. | Needs a check of the tier a 7-day range is answered from. |
| 469 NO-AGENT-WORDING | "No agent" is worded three ways (advice report, hardware report, Components), and the advice report's "ADLX inputs are missing" is wrong on an NVIDIA PC. | Wording across three reports; found late. |
| 470 VISIBLE-PERIOD-SHARES | Bottlenecks' Visible period lists at most 3 shares per workload and drops the others without counting them (ui.md says one row per share above 0 %); the session line does the same. | Layout change with screenshots. |

## 4. Decisions

Each decision has a PROGRESS row (448 to 461); the recommended option is marked.

| # | Problem (example) | Options | Recommendation |
|---|---|---|---|
| 448 MONITOR-STANDBY | Since the fix of BC-3251, a monitor that turns off at night (DisplayPort deep standby leaves Windows' display list) gives "Display ... removed" and "Display ... added" in Sessions & events, Compare's change list and the report: seven pairs in the week audited. Compare's default change is then the monitor. | A: keep recording both (no code). B: a display list that becomes empty is no change: the inventory keeps the last display facts until a display is listed again (a desktop is never without a display; a laptop's lid closed is the same case). C: record a removal only after the display has been away for 10 min. | B: cheap, removes all the noise; a real unplugging of the only display shows when another is plugged. **Decided 2026-12-06: B** (row 448). |
| 449 CHANGE-LINE-LABELS | A device change line lists the old values without names: "Display <maker code> removed: <model>, 3840x2160 60.00 Hz, 60.00, 59.95, 30.00 Hz, 30-75 Hz, not advertised, 1.4". | A: name each value ("refresh rates 60.00, 59.95, 30.00 Hz; range 30-75 Hz; variable refresh not advertised; EDID 1.4"). B: the device's name and main value in the line, the rest in the hover text. C: as is. | A: one table of field names, every family gains. |
| 450 D2-EXPO-INTEL | D2 tells an Intel PC with an EXPO-only kit (Corsair ...Z30, G.Skill -TZ5N) "Enable the EXPO profile in the BIOS", under the title "Memory profile (XMP)"; most Intel boards offer XMP only. | A: on Intel with an EXPO-only kit, the hand-set speed step of mixed kits ("Set the memory speed by hand to 6000 MT/s, timings and voltage on Auto"), with one sentence that the kit's profile is AMD's. B: "the memory profile your board offers for this kit". | A: a step that works on any board. **Decided 2026-12-06: A** (row 450). |
| 451 HW-REPORT-NO-SERVICE | `perfy report --hardware` exits with one sentence when the service cannot be reached, and the window's Save refuses while disconnected, while Copy renders the report; compatibility.md section 5 says every section is written with a sentence when it could not be read. A test pins the exit. | A: write the report with each section "not read: the service is not reachable" and exit 0; Save writes the same text as Copy. B: keep the refusal and correct compatibility.md. | A: a tester whose service fails on unsupported hardware still gets the runtimes, files and chip IDs. **Decided 2026-12-06: A** (row 451). |
| 452 PAWNIO-BUS-FAILURES | In the broker's PawnIO helper one failure counter serves every bus: a bus whose module call fails every cycle (Super I/O after a driver change) while SMN works never ends the helper, and the source flips between Unavailable and Running every second for as long as the broker runs. | A: one counter per bus; end the helper when one bus fails its limit (the supervisor's backoff applies). B: after N failures, mark that bus absent until the next start or resume, send its groups without values, keep the other buses reading. C: as is. | B: keeps failure isolation (AGENTS.md section 15) and stops the flapping. Broker code: diff review and gate before it runs. **Decided 2026-12-06: B** (row 452, review R452). |
| 453 COMPARE-STRADDLE | Compare counts a session that crosses the boundary between A and B as a unit of both sides, with the same numbers: a 3 h game around an annotation compares with itself. | A: leave such a session out and name it in a warning. B: give it to the side that holds most of its seconds. C: clip the unit to each window (the stored fps percentiles cannot be clipped). | A: a session that straddles a change cannot tell before from after. **Decided 2026-12-06: A** (row 453). |
| 454 NVME-THROTTLE-TIME | X.nvme gives the drive's busy time as its throttling time: a 12-min install with 4 s of throttling reads "slowed itself once for 12 min", which also meets the recurrence. | A: the collector passes the throttle-time sums (`disk.throttle.time`) per episode, the text states them. B: reword ("during 1 period of disk activity of 12 min in which it throttled"). | A: the item then states what advisor.md says it states. **Decided 2026-12-06: A** (row 454), with the recurrence on the counted time and its own wording for a tag from the temperature alone. |
| 455 GPU-COOLING-SHARE | X.gpucooling divides tag seconds that are not gated on the GPU being busy by the GPU's busy seconds: "100 % of the 1.0 h it was busy" and "3.0 h of 1.0 h". | A: divide by the workload's time. B: gate the tags on ON in the classifier (version raise and relabel). | A: no classifier change. **Decided 2026-12-06: A** (row 455). |
| 456 CHASSIS-NAMES | Common chassis types are written as codes ("type 0x07" for a tower) on Components, and the portable forms 0x08, 0x0B and 0x0E escape the laptop test of Advice while the lessons count them as laptops. | A: name 0x04, 0x06, 0x07 as desktops and 0x08, 0x0B, 0x0E as portables, and count the portables as laptops everywhere. B: map the codes to words on Components only. | A. **Decided 2026-12-06: A** (row 456). |
| 457 BROKER-NAME | The optional component is "broker" on Now, "Perfy broker service" on About, "Hardware sensors service" on Now when not installed and in setup, "hardware broker" in Know your PC. | A: "hardware sensors service" everywhere (setup's and the README's word). B: "broker" everywhere. | A. **Decided 2026-12-06: A** (row 457). |
| 458 WORDING-SET | Smaller wording choices, one batch: (a) the legends' "Idle" beside "Not limited (idle)" (DEC-128); (b) "none" and "No workload" for one second; (c) About's "Of one core", a share of one logical processor; (d) the lanes legend's "unconstrained" (LE-22); (e) "Limited by: CPU 13 %" in session rows; (f) Compare's "95 % bootstrap intervals over units"; (g) frame caps in Hz; (h) "6 of 8 components supported; not on this computer: Battery, Cooler"; (i) "at most 10 charts" counting the lanes; (j) lessons quoting page-file words Components no longer shows; (k) "retried about every 20 minutes" (the retries come about once an hour); (l) doctor's private-bytes budget in MB beside MiB; (m) the AI tag notes in decimal GB. | A: apply the recommended wording of each (a) "Not limited (idle)"; (b) "No workload"; (c) "Of one logical processor"; (d) "no second with work"; (e) "13 % of the time"; (f) "95 % confidence intervals"; (g) "N frames per second, below the display's N Hz"; (h) "All 6 components of this PC are supported"; (i) count charts only; (j) the shown words; (k) "retried a few times about once an hour"; (l) 95.4 MiB; (m) GiB. B: pick per item. | A. **Decided 2026-12-06: A** (row 458). |
| 459 INTEL-VIEWS | Measurements' "Is it running hot?" has no Intel CPU temperature, and "Is the CPU held back by its limits?" charts AMD's PPT, TDC and EDC only. | A: add `cpu.temp.package`, `cpu.temp.core` (and the board and coolant temperatures), and a package power chart with PL1 and PL2. B: as is. | A: charts without series are left out, so AMD PCs are unchanged. **Decided 2026-12-06: A** (row 459). |
| 460 BITLOCKER-PER-VOLUME | One fixed volume that fails the shell property read loses the BitLocker state of every volume, the system volume included. | A: a failing volume reads "not known", the others keep their state. B: a result per volume with its reason (a message type change). | A. **Decided 2026-12-06: A** (row 460). |
| 461 FRAMETIMING-LAST-ROWS | The frames of a capture's last second, handed over after the child stopped (a game switch, a PresentMon exit), are dropped without a count. | A: write them with the old target. B: drop and count them. | B. **Decided 2026-12-06: B** (row 461). |

## 5. Security review and findings left as designed

- The diff of the service, agent and Win32 changes was reviewed before packaging (AGENTS.md section 6):
  [R447-review-2026-12-06.md](../../security/audits/R447-review-2026-12-06.md); its F1 (the Documents folder on a
  network share), F2 (an allow-list of SIDs), F3 (path components ending in a dot or a blank) and F6 are fixed in the
  commits of A-07, D2-01, D3-01 and D3-03; a follow-up check of those fixes found R447-F2a (D8 gave no removal step
  for an account the inventory leaves unnamed), fixed with four smaller points in eb109033.
- Left as designed: an SSD's active time row reads "Requests outstanding" with a percentage (DEC-182); the stale
  declaration of the agent during a reopen (R447-F5); a forward-then-back clock step around a seal (R447-F4).
- The agents' reports are not kept in the repository; every finding they made is in sections 2 to 4 or above.
