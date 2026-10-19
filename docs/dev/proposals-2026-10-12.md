# Proposals for the user's decisions, 2026-10-12

Six proposals from the N1 night run (tracks P and p2) for the PROGRESS.md next steps 18, 20, 11, 1, 7 and 25. P2 (item 20) is
mainly a defect: the EXPO change is in Compare's list but is named "Memory module 1, Memory module 2, Network adapter
...", and the list is cut at the newest 256 events, so it will drop out in about 4 days. Each proposal gives the facts, the options
and one recommendation; nothing here is implemented.

Status: proposals, 2026-10-12 (main 01654ae; installed service 0.1.233). Waiting for the user's picks.

## Scope and method

- Code read at main 01654ae (citations are `path:line` at that commit), branches `wt/aibackend` and `wt/int18`
  read with `git show` and `git diff`, and `git merge-tree --write-tree` run against main (read only).
- P2 evidence: `perfy report` from 0.1.233 (non-elevated, redaction on), generated
  2026-10-12T17:28:52Z, data window 2026-09-12T17:28:51Z to 2026-10-12T17:28:51Z UTC. The report was saved in the
  session scratchpad, not in the repository.
- P3 and P5 sources: two notes in an earlier session's scratchpad
  (`%LOCALAPPDATA%\Temp\claude\<project>\99951ce7-...\scratchpad\`): `yellow-review.txt` (warning-colour review,
  2026-10-10, at 185fd5c) and `uiaudit5\findings.txt` (live audit of 0.1.228, 2026-10-10). They are not under
  `docs/`. The UI review documents under `docs/design/` do not contain Y-04, Y-05 or Y-10.
- Nothing was built or run except `perfy report` and git commands.

## Answers needed

| # | Question | Recommendation |
|---|---|---|
| P1 | How should History offer built-in graphs? | B: a view selector with an Overview and six views, each named by the question it answers |
| P2 | How should Compare rank and show changes? | A: settings first, named by field and value; device count changes next; agent facts and adapter churn hidden behind "Show minor changes"; the collector keeps every setting change within the 30 days |
| P3a | Y-04: chart colour 2 against the warning colour | (a) re-derive chart colour 2 until it passes a test against the warning colour |
| P3b | Y-05: the no-agent banner | (b) yellow on the Now banner only (it holds the Start button); the Sensors Agent card neutral |
| P3c | Y-10: headroom bar thresholds | (b) neutral bars for the CPU limits and VRAM; colour only for memory and commit |
| P4a | The `generate` rule without the compute bound | (a) keep the rule as built; S4 checks it |
| P4b | VRAM or MEM_BW as dominant on an AI spill | (c) VRAM dominant, with MEM_BW marked `caused_by=VRAM` |
| P4c | Raise CLASSIFIER_VERSION | (a) raise it to 2 in the integration commit |
| P5 | LB-01..LB-21 | no decision; the notes are found and summarised; one placement question from the audit is repeated |
| P6 | What the Components page shows, and from which data (item 25) | B: one section per component, headed by the inventory facts moved from Sensors, with live values and health; no wire change |

## P1 (item 18 HIST-GRAPHS): built-in graphs for History

**Question.** Which built-in graphs should History offer, and how should the user reach them?

**Facts.**

- History opens with 7 default charts: "CPU load", "CPU temperatures", "GPU temperatures", "Frame rate", "Memory",
  "Disk throughput" and "Network" (`crates/perfy/src/ui/pages/history/defaults.rs:16-28`). A chart whose group has no
  series is skipped (`history/mod.rs:206-219`).
- A page holds at most 10 charts (`history/mod.rs:147`, `MAX_CHARTS`). A chart takes at most two units; a third unit
  is refused (`docs/design/ui.md:166-169`).
- The charts are stored by series key (UIR-37). "Restore default charts" brings the defaults back
  (`history/mod.rs:223-235`).
- PPT, TDC, EDC and Tctl charts also draw their limits (`defaults.rs:30-36`). A chart with no data in the range draws
  one "no data" gap (BC-481).
- Stored metrics (`crates/perfy-model/src/metrics.rs:484-674`): CPU load, clocks, RAPL power, Ryzen Master values
  and limits (PPT, TDC, EDC, HTC, core and SoC voltage), CCD temperatures, board temperatures, voltages and fans,
  DIMM temperatures, Kraken coolant, pump and fan, memory and paging counters, GPU engines, VRAM, clocks,
  temperatures, power and fan, disk throughput, latency, queue and health, network rates and errors, Wi-Fi signal,
  per-second labels (`label.score.*`, `label.role.*`, `label.state`, `label.workload`) and frame timing.
  `gpu.vram.evicted` and `net.tcp.retransmits` are only planned (`metrics.rs:561`, `:623`). VRAM capacity is an
  inventory fact (`gpu.N.dedicated_bytes`), not a series.
- Raw data is kept 30 days, then 60 s and 1 h rollups (`docs/design/storage.md:394-433`).

**Proposed views.** Each view is named by its question. It uses only stored metrics and fits the two-unit rule.

| View | Charts (metrics; second unit after "+") | Why |
|---|---|---|
| What limited my machine? | `label.score.*` of CPU_ALL, CPU_1T, MEM, COMMIT, MEM_BW, GPU, VRAM, DISK, NET (one chart, 0-100 %) | the classifier's saturation scores over time; the limiter line on Now shows only the current second |
| Is it running hot? | `cpu.tctl` (with the HTC limit), `cpu.temp.ccd`, `gpu.temp.hotspot`, `gpu.temp.memory`, `mem.dimm.temp`, `disk.temp` (°C) | every die and device temperature on one axis |
| Is the cooling keeping up? | `cooler.temp.coolant` + `cooler.pump.speed`, `cooler.fan.speed`, `board.fan.speed` (°C + rpm); `cpu.power.package`, `gpu.power.board` (W) | coolant temperature against fan response and heat load |
| Is the CPU held back by its limits? | `cpu.ppt` (W); `cpu.tdc`, `cpu.edc` (A); each with its limit; `cpu.freq.actual` + `cpu.busy` (Hz + %) | shows whether clocks drop while a limit is reached |
| Is memory running out? | `mem.used`, `mem.commit`, `mem.commit.limit` + `mem.pages_input` (bytes + /s); `mem.standby`, `mem.compressed` (bytes) | commit close to its limit, and hard page-ins, show memory pressure |
| Do my games run smoothly? | `frame.fps` + `frame.time.p99` (/s + s); `frame.cpu.busy`, `frame.gpu.busy` (s); `gpu.util` + `gpu.vram.used` (% + bytes) | frame pacing, then whether the CPU or the GPU sets the frame time |

Two more candidates, left out to keep the set short: "Are the drives responsive?" (`disk.read.latency`,
`disk.write.latency` + `disk.busy`) and "Is the network link stable?" (`net.rx.errors`, `net.rx.discards` +
`net.wifi.rssi`).

**Options.**

| Option | What | Cost | Consequences |
|---|---|---|---|
| A | Replace the 7 defaults with the question charts (at most 10) | small: `DEFAULT_CHARTS` only | no generic overview; stored layouts unchanged |
| B | A "View" option row above the charts: "Overview" (today's 7 charts) and the six views. Choosing a view replaces the charts; any edit turns the view into "Custom", stored as today | medium: a view table in `defaults.rs`, one option row, the chosen view in the window preferences, one UI test per view (AccessKit chart titles, only catalogue metrics) | one click per question; the editing tools stay as they are |
| C | A menu "Add charts for a question" that appends a view's charts to the current ones | small to medium | views can be combined, but the 10-chart limit is reached fast (Overview 7 + any view) |
| D | No built-in views; document picker recipes in the help | none | nothing changes for the user |

**Recommendation: B.** Each question is answered with one click, and the current Overview and editing tools stay as
they are. Option A removes the overview. Option C runs into `MAX_CHARTS` after one view.

**Implementation.** Add `VIEWS: [(&str, &[ChartDef])]` in `history/defaults.rs`. The existing `set_defaults` path
builds the charts of a view: `preferred` gives one source per quantity, and `with_limits` adds the limits. Store the
chosen view name with the stored charts. Add a kittest per view: the chart titles are present, and a view whose
metrics have no series in the range shows the "no data" gap. Check every view metric against `METRICS` in a unit
test. A later decision, not needed now: whether a view also sets its own range (for example the last game session
for the games view).

## P2 (item 20 CMP-CHANGES): which changes Compare lists, and in what order

**Question.** Why does the Changes list seem to omit the EXPO change while it lists many BitLocker changes? Which
ranking rule should replace the current one?

**Findings (measured on 0.1.233, 2026-10-12).**

1. **The EXPO change is in the list, but its name does not say what changed (defect).** `perfy report` holds the
   change at 2026-10-10T20:30:20Z: `memory.0.configured_speed`, `memory.0.speed`, `memory.1.configured_speed` and
   `memory.1.speed`, all 4800 MT/s -> 6000 MT/s. D2 confirms "Memory runs at 6000 MT/s, its rated speed (EXPO)". The
   same second has 11 network events (`net.0..4.alias/entity`, and `net.count` 5 -> 2). The anchor name is built
   from the subjects only:
   - `glossary::event_rows` groups the keys by instance (`crates/perfy/src/ui/glossary.rs:182-207`).
   - The summary of an instance that changed is only its name, "Memory module 1" (`glossary.rs:259-261`,
     `pages/sensors.rs:1180-1193`).
   - `compare::anchors` joins at most 4 subjects and adds "and n more" (`pages/compare.rs:139-148`).

   The entry therefore reads about "Change: Memory module 1, Memory module 2, Network adapter 1, Network adapter 2
   and 4 more, <date>" *(inferred from the code and the events; not seen on screen)*. Neither "speed" nor "EXPO"
   appears in it.
2. **The list is cut at the newest 256 events (latent defect).** The collector sends the events of the Advice
   window, oldest first, and drops all but the newest `MAX_EVENTS` = 256
   (`crates/perfy-collector/src/ipc/advice_wire.rs:194-248`, `crates/perfy-wire/src/advice.rs:46`). The window is 30
   days (`workload_cmd.rs:37`, `advice_wire.rs:295`). The report's table holds exactly 256 events, from
   2026-10-06T06:12:50Z to 2026-10-11T07:57:43Z, so earlier changes in the window are already gone *(inferred from
   the count equal to the cap)*. 188 of the 256 events are older than the EXPO change. At the rate of that period
   (256 events in 5.1 days, about 50 per day), the EXPO change drops out of the list after about 188 more events,
   or about 4 days. The rate depends on reboots and agent restarts. The Timeline uses the same function
   (`timeline_wire.rs:386`).
3. **The list is mostly churn.** The 256 events form 36 change anchors (one per second) and 1 run:
   - 10 anchors hold only agent facts (BitLocker, Game Mode, `not_available.*`). They change each time the agent
     starts or stops.
   - 20 anchors are "meaningful" (`glossary::meaningful_change`, `glossary.rs:276-286`) only through `net.count` or
     `disk.count`, from adapters and a USB stick coming and going at boot.
   - 1 anchor changes only network instance fields.
   - 5 anchors hold a setting change: the X3D service (twice), the system maker, the BIOS update (2026-10-10T20:11:25Z)
     and EXPO.

   The list is not filtered: every anchor is shown, newest first (`compare.rs:661-666`). Only the default anchor
   skips anchors that are not meaningful (`compare.rs:157-166`).

So the EXPO change is not filtered out. It is hard to recognise because of its name (finding 1). The cap of finding 2
will make it disappear in about 4 days.

**Options for the ranking rule.**

| Option | What | Cost | Consequences |
|---|---|---|---|
| A | Three tiers. (1) Settings: BIOS, microcode, memory speed and timings, X3D, power plan, VBS and HVCI, GPU and driver, Windows build; named by field and value ("Memory speed 4800 -> 6000 MT/s, 2 modules"). (2) Devices added or removed: count changes that are not reverted within 10 min. (3) Minor: agent facts, adapter churn, count changes reverted within 10 min; hidden behind a "Show minor changes" check box, and grouped per day when shown ("14 minor changes on 2026-10-10") | medium: UI naming and tiers in `compare.rs` and `glossary.rs`, plus a collector change (below) | the important changes are on top and readable, and nothing is lost |
| B | Only meaningful anchors, newest first, named by field and value; a "Show all" check box | small (UI only) | boot churn of `net.count` and `disk.count` still fills the list (20 of 36 anchors today) |
| C | One row per day, naming the most important change of the day | medium | loses the exact second of a change, which Compare uses as its anchor |
| D | Keep the list; fix only the names (finding 1) | small | EXPO is readable, but still among 36 entries and still cut by the cap |

The cap (finding 2) needs a fix with any option. Two ways:

- (i) The collector keeps every tier-1 and tier-2 event of the window, then fills the list up to 256 with the newest
  minor events. No wire change. The classification moves from `glossary.rs` (UI) to a shared crate
  (`perfy-model`), so that the collector and the UI agree.
- (ii) Raise `MAX_EVENTS`. This is a wire limit change, and it only delays the problem.

**Recommendation: A, with cap fix (i).** It puts the settings that explain a performance change first and names them
by what changed. It also ensures that no setting change within the 30 days is lost. Option B leaves the boot churn
in the list. Option D leaves the cap in place.

**Implementation.**

- Collector: change `advice_wire::events` to (i). This is collector service code, so it needs a security review
  before it runs in the service.
- UI:
  - Rename instance changes by field and value in `glossary::change_row` and `compare::anchors`. This also fixes
    LB-04 (placeholders mixed into the "OS" row).
  - Add the tiers and the check box to `compare.rs`.
- Tests:
  - a store test that a setting change older than 256 minor events is still sent;
  - a UI test built from the 2026-10-10T20:30:20Z event set, which expects "Memory speed 4800 -> 6000 MT/s" in the
    anchor text;
  - a test that minor anchors are hidden by default.
- Bug class: "a capped list that drops by age instead of by importance". Search for it in every `MAX_*` list of
  `perfy-wire` that the collector truncates.

## P3 (item 11 COLOURS): Y-04, Y-05, Y-10

Source: `yellow-review.txt` (2026-10-10, at 185fd5c). The rule it applies (BC-480, `crates/perfy/src/ui/tone.rs:1-6`):
yellow for what the user should look at or can act on; weak for an expected or normal state; red for a real failure.
The sites below were re-checked at 01654ae.

### P3a Y-04: chart colour 2 is the warning colour's hue

**Facts.**

- Chart colour 2 is `#EDA408` (dark) and `#C88600` (light) (`crates/perfy/src/ui/palette.rs:41-48`, `:52-59`). The
  warning token is `#E8B84C` and `#9A6200` (`crates/perfy/src/ui/widgets.rs:354-360`).
- The review computed CIE Lab hues of 77° against 84° (dark) and 76° against 73° (light), and ΔE76 of 19.7 and 19.2.
  Both are below the palette's own `MIN_DELTA_E` = 20 (`palette.rs:26`).
- The palette tests keep the colours apart from the ok and error tokens only (`palette.rs:17`, `MIN_HUE_GAP`).
- Colour 2 is used for the CCD 1 line and swatch, every disk write and network send line, and the Build workload on
  the Timeline. LB-14 saw the same overlap on live data.

**Options.**

| Option | What | Cost | Consequences |
|---|---|---|---|
| (a) | Add the warning token to the palette's status-hue test (hue gap and ΔE ≥ 20, normal and simulated vision); re-derive colour 2 in both themes until it passes | small: one test, two constants | routine series stop reading as warnings; screenshots change |
| (b) | Keep the palette and move the warning token | small | the warning token moves towards the cividis top end of the heat strip (`heat_strip.rs:62-65`) |
| (c) | Keep both and document the overlap | none | the confusion stays |

**Recommendation: (a).** It removes the overlap and adds a test that prevents it from coming back. Option (b) moves
the overlap to the heat strip.

### P3b Y-05: the no-agent banner

**Facts.**

- At 185fd5c, "No agent in this session" was drawn in five ways. Since then, BC-480 has made the card lines and the
  Sensors rows of the agent sources weak: `tone::expected_absence` treats an agent source without an agent as an
  expected absence (`tone.rs:83-96`).
- Two yellow sites remain:
  - the Now banner, with a yellow frame and dot and the "Start Perfy agent" button (`pages/now/mod.rs:238-275`);
  - the Sensors Agent card, with a yellow dot (`pages/sensors.rs:284-290`) and its own start offer
    (`sensors.rs:542`).
- The session line on Now is neutral (`summary.rs:130`).

**Options.**

| Option | What | Consequences |
|---|---|---|
| (a) | Banner and Agent card neutral (default frame stroke, no dot); the button is the call to action | no yellow for a state that is often expected (before logon autostart, during development) |
| (b) | Yellow on the Now banner only, where the action is; the Agent card neutral with its button | one warning, at the place where the user can act; this follows the rule ("can act on it") |
| (c) | Keep both yellow | two warnings for one state |

**Recommendation: (b).** Under the BC-480 rule, a state with an action can be yellow. The banner is the one place
where the action is shown first, so yellow appears once. The review recommended (a). Option (b) keeps the cue on
the actionable item and removes the duplicate.

### P3c Y-10: headroom bar thresholds

**Facts.**

- Bars and sparklines turn yellow from 80 % and red from 95 % of a limit (`widgets.rs:162`, `:165`, `:196`; UIR-22).
- They are used for PPT, TDC, EDC and Tctl against HTC on the CPU card (`pages/now/cpu_card.rs:717`), and for
  memory, commit and VRAM against their totals (`pages/now/cards.rs:1105`).
- On Zen 4 and Zen 5, PPT or EDC at 95-100 % and Tctl near the 95 °C HTC limit are the designed all-core boost
  behaviour. The limiter line then says "CPU limited". Games commonly hold 80-95 % of VRAM *(documented in the
  review, not measured here)*.
- Under any heavy load these bars therefore show red. Memory and commit near their totals stay meaningful.

**Options.**

| Option | What | Consequences |
|---|---|---|
| (a) | Keep the bars; cap the colour of the CPU limits and VRAM at yellow; red only for memory and commit at 95 % (a per-metric `max_level` for `widgets::bar`) | heavy loads show yellow on every CPU limit |
| (b) | Neutral bars for the limits the CPU is designed to reach (PPT, TDC, EDC, HTC) and for VRAM; colour only for memory and commit. A full VRAM is reported by the classifier (`spill`, `vram_full` tags) | colour only where the user can act |
| (c) | Keep UIR-22 as it is | red under every heavy load |

**Recommendation: (b).** A CPU at its PPT limit under full load is working as designed, and VRAM held by a game
without a spill costs nothing. Yellow there would break the BC-480 rule (no action available). The classifier
already flags the real cases. The review recommended (a). Option (b) follows the rule that the page has used since
BC-480.

**Implementation (P3a-c).** Changes in `palette.rs` and its test; in `now/mod.rs` and `sensors.rs`; and a per-metric
level in `widgets::bar` and `Thresholds`, with the callers in `cpu_card.rs` and `cards.rs`. Update UIR-22 in
`docs/design/ui.md`. Add kittests: no warning colour on a CPU card at 100 % PPT; red on commit at 96 %; the Agent
card without a warning dot. The README screenshots change.

## P4 (item 1 AI-INT): the three open questions and the integration

**Branches.**

- `wt/aibackend`: 10 commits (AI.1, AI.2, AI.3, AI.5 and the R24-F01..F04 fixes), based on 42419d2.
- `wt/int18`: the same 10 commits, re-applied on 3d61b3f, plus `7d3bc9a BC-520 Restart a panicking provider ...`.
  Main already holds BC-520 as dae6e28, followed by 56c5a7f, 1b88808, 59e4f8a and 2758fcc (R28 follow-ups).

### P4a The `generate` rule without the compute bound

**Facts.**

- The design had `generate` = `mem_act ≥ 0.7` and `compute < 0.7`. AI.2 leaves out the compute bound: PDH engine
  utilisation counts a kernel that waits on memory as busy, so a model generating from VRAM keeps compute near 1
  and would never be `generate` (`docs/design/ai-inference.md:80-83` on `wt/int18`; commit af1b09b).
- `prefill` needs `compute ≥ 0.7` and `mem_act < 0.6`, so the two phases cannot hold in the same second.
- All thresholds are [P] until S4 (`ai-inference.md:67`).

**Options.**

| Option | What | Consequences |
|---|---|---|
| (a) | Keep the rule as built (`mem_act ≥ 0.7`, or MEM_BW on); S4 checks it | generation from VRAM is labelled; a compute-heavy phase with high memory activity also reads `generate` |
| (b) | Restore `compute < 0.7` | by the PDH argument, generation from VRAM is never labelled |
| (c) | A ratio rule (for example `mem_act ≥ compute - 0.1`) | a new [P] threshold without data |

**Recommendation: (a).** The documented PDH behaviour makes (b) miss the main case. S4 calibrates whichever rule is
kept, and (a) adds no threshold that has no data.

### P4b VRAM or MEM_BW as dominant on a spill

**Facts.**

- On an AI offload, VRAM is ON (spill `s ≥ .02`) and MEM_BW is ON (rule (i), S̃ = 1 while a rule holds).
- Ties within .05 resolve VRAM > ... > MEM_BW, and this order is marked provisional (`analytics.md` §7.1 and §14
  item 5 on `wt/int18`). The fixture test asserts `dominant == VRAM` with MEM_BW on, and the AI limiter is
  `Offload` (`crates/perfy-analyze/tests/ai_inference.rs:60-74` on `wt/int18`).
- The AI limiter text says "part of the model is in system RAM: the RAM part sets the speed (MEM_BW, inferred)"
  (`ai-inference.md:91`). The limiter line on Now and Timeline names VRAM.
- CPU_ALL and CPU_1T are already marked `caused_by=MEM_BW` when MEM_BW is ON (`analytics.md:398`).

**Options.**

| Option | What | Consequences |
|---|---|---|
| (a) | Keep it as built: VRAM dominant by the tie order, and the AI card adds the MEM_BW detail | the result depends on a provisional tie order; the limiter line and the AI card name different resources |
| (b) | MEM_BW dominant in the AI workload while `offload` holds | names the resource that sets the token rate; hides that the root cause is VRAM capacity, whose fixes come first (ai-inference.md §5) |
| (c) | VRAM dominant, and MEM_BW marked `caused_by=VRAM` while `offload` holds | a chain VRAM -> MEM_BW -> CPU that Explain can show; the dominant no longer depends on the tie order; a classifier rule change |

**Recommendation: (c).** The cause the user can fix is VRAM capacity (unload, a smaller quantisation, a shorter
context, closing VRAM holders), and those fixes come before EXPO in the AI advice. The `caused_by` mark records why
MEM_BW is ON instead of relying on a provisional tie order.

### P4c Raising CLASSIFIER_VERSION

**Facts.**

- `CLASSIFIER_VERSION` is 1, "raised when a rule change alters labels" (`crates/perfy-analyze/src/record.rs:24-25`
  on main and `wt/int18`).
- AI.1 gives per-process GPU memory to the spill input `s`, to MEM_BW rule (i) and to the AI rule's top VRAM
  consumer. Before AI.1 these inputs never held on stored or live data (`ai-inference.md:56-57`). AI.2 adds tags
  31-37. The labels of AI seconds, and of any second with a VRAM spill, therefore change.
- Compare reports "not comparable" when the classifier versions of the two windows differ
  (`crates/perfy-analyze/src/compare.rs:364-377`, `docs/design/advisor.md:708`).
- Stored labels are not recomputed. The label rollups record the versions (`storage.md:415`).
- `label.version` is a stored series, so a new value is not a storage format change.

**Options.**

| Option | What | Consequences |
|---|---|---|
| (a) | Raise it to 2 in the integration commit (and with P4b if that changes the rule) | Compare refuses windows that span the upgrade, as designed; rollups show both versions |
| (b) | Keep 1 because the tags are additive | windows across the upgrade compare spill seconds labelled by two different rule sets without a warning |
| (c) | Raise it to 2 and make Compare only warn when neither window has the changed workloads | precise, but needs a per-rule change list; more work |

**Recommendation: (a).** The rule in `record.rs:24` asks for it, and the Compare refusal is the protection it was
made for. Combine it with P4b, so that the version is raised once.

### P4d Integration effort

- `git merge-tree --write-tree main wt/int18` (main 01654ae): **6 conflicting files**.
  - Four come from int18's duplicate BC-520 commit 7d3bc9a (main changed the same code afterwards):
    `crates/perfy-collect/src/fault.rs` (add/add), `crates/perfy-collect/src/lib.rs`,
    `crates/perfy-collect/src/runtime.rs` and `crates/perfy-collect/src/runtime_fault_tests.rs` (add/add).
  - Two are documents: `docs/design/sensors.md` and `docs/dev/bug-classes.md`.
- `git merge-tree --write-tree main wt/aibackend`: **3 conflicting files, one hunk each**.
  - `docs/design/metrics.md`: generated from `METRICS`, so it is regenerated.
  - `docs/design/sensors.md`: one hunk.
  - `docs/dev/bug-classes.md`: append conflict; BC-470 and BC-471 are not used on main.
- Tag codes 31-37 do not collide: main ends at `AirLink = 30`.
- Recommended path: drop `wt/int18`. Cherry-pick the 10 `wt/aibackend` commits with `--no-commit` (BC-100) onto
  main and resolve the three document hunks. Run the gate. Add P4b and P4c as their own commits.
- The diff touches collector code (`perfy-collect` GPU provider, `workload_cmd`, `recompute`). It was reviewed as
  R24; the merged result needs a security review of the changed hunks before it runs in the service.
- Timing: the tag codes and the `gpu.proc.*` series are additive under the storage freeze (AI-D4,
  `ai-inference.md:139-147`), so the freeze (T4, tonight) does not block the integration.

## P5 (item 7 LB): live audit of 0.1.228

**Where.** `%LOCALAPPDATA%\Temp\claude\<project>\99951ce7-...\scratchpad\uiaudit5\findings.txt`
(as of 2026-10-10, capture 13:10:36Z-13:14:33Z UTC, window 1600 x 1000 px at 150 %, dark theme). 21 findings: 9
Minor, 12 Polish. No commit on main names an LB ID (`git log --oneline main | grep LB-`: none). Their state at
01654ae was not re-checked, except where noted.

| ID | Severity | Page | Finding (one line) |
|---|---|---|---|
| LB-01 | Minor | Now | The CPU card keeps its narrow form at 1600 px: `WideForm` remembers the first overflow, caused by the "sources differ" cell |
| LB-02 | Minor | History | Missing seconds of one series (agent, network) are neither counted as gaps nor break its line |
| LB-03 | Minor | History | Legend tables show about 2 rows and hide busy series; "active first" ranks D: before C: |
| LB-04 | Minor | Compare | The change anchor still names agent placeholders and more than 4 subjects (LA-14 on live data; see P2) |
| LB-05 | Minor | Now | Tctl "sources differ" 75 % of the time (median difference 5.0 °C between pawnio and rmsdk), with no action |
| LB-06 | Minor | Shell, Timeline | The workload label changes every 4.6 s on average (54 changes in 250 s); no hysteresis |
| LB-07 | Minor | Compare | The change selector and the Units chips run past the window at 1600 and 1000 px |
| LB-08 | Minor | Advice | Raw codes in the Build advice ("BUILD.link") |
| LB-09 | Minor | History | An empty Frame rate chart counts a gap shorter than the range, and its plot has no "No data" text |
| LB-10 | Polish | Advice | Two D5 cards, a red Alert for a configuration change, D4 with two decimals, mixed confidence case (item 3 covers the D5 part) |
| LB-11 | Polish | Now, Sensors | Half-width cards and ragged right edges |
| LB-12 | Polish | Timeline | Lane names cut, no swatch for "No workload", nested colons, one legend word wrapped alone |
| LB-13 | Polish | Sensors | Inventory: a SID in PATH, "unknown medium" for a USB stick, disks ordered E:, D:, C:, three page-file rows, unclear WSL line |
| LB-14 | Polish | Now, History, Timeline | The amber series colour is close to the warning colour (same as Y-04, P3a) |
| LB-15 | Polish | History | The busiest-thread dotted line draws vertical streaks |
| LB-16 | Polish | Now | Drive table Min and Max columns not aligned; headings name no window |
| LB-17 | Polish | Now, History, Settings | GPU clocks below 1 GHz shown as "0.04 GHz"; "0 bit/s"; mixed decimals in operation rates |
| LB-18 | Polish | Now | Two duty values for one pump (board header and Kraken), and a duty for a header with no fan |
| LB-19 | Polish | History | The navigator's date labels are drawn over the activity bars |
| LB-20 | Polish | Sensors | The source name wraps onto two lines |
| LB-21 | Polish | Now | The top-bar label text moves when the dominant-limiter dot appears |

Overlap with tonight's items (inferred from the descriptions): LB-03 is close to item 19 (HIST-ALIGN, the legend's
width); LB-04 and LB-07 to P2; LB-14 to P3a; LB-10 to item 3 (D5-RESOLVED).

**Open question from the audit (repeated, not decided).** Window placement for future live captures: (a) off screen,
as in that run; (b) on screen at the bottom of the z-order; (c) on screen with the session locked. The audit
recommended (a): the window cannot be clicked or take focus, and it gave correct frames.

## P6 (item 25 COMPONENTS-PAGE): content and data source of the Components page

Written by track p2 on 2026-10-13, code read at main 2476109 (citations `path:line` at that commit). The brief
called it P5; P5 was already taken by the LB notes.

**Question.** What should the Components page show, from which data, and does it stay a page at all?

**Facts.**

- The page is in the side bar but not built: `Page::is_available` excludes it (`crates/perfy/src/ui/app.rs:63-66`),
  and `pages/mod.rs:27` draws nothing for it.
- `docs/design/ui.md` §10 open item 5: no milestone in the plan, but VR-06 puts it in the README screenshots
  (proposed: M5, cooling part in M9). Open item 8: no data source beyond the catalogue, so it is shown disabled.
  The content listed in §3.6 (`ui.md:257-260`): per-core heatmap and CCD split, GPU, memory configured against rated
  ("4800 MT/s against DDR5-6000 CL30"), storage per drive (health, temperatures, SMART, CRC count), network (PHY
  rate, RSSI), cooling (Kraken, board fans).
- The UI review plan has it as UIR-44 (`docs/design/ui-review-2026-10-06.md:880`, size M-L): a memory slot table
  (rated, configured, status sentence, stability watch from Advice D2) and the CPU section of §3.1 (CCD table,
  heat strip in the History layout on the live 15-minute ring, `ui-review-2026-10-06.md:178`). It solves UIF-16
  task T3 (EXPO stability) and UIF-66 (rated and configured memory speeds not paired, `:104`). UIF-15 (`:53`)
  criticises disabled side-bar entries.
- Data Perfy already has, all on the existing wire (Catalog, Inventory, subscriptions, `QuerySeries`):
  - Inventory: the Sensors page groups it by component, "BIOS and board", CPU, Memory, GPU, Display, Storage,
    Network, OS, Other (`crates/perfy/src/ui/pages/sensors.rs:810-836`, `inventory_groups` at `:1255`, the
    Inventory card at `:761`).
  - Memory: SMBIOS `memory.<i>.{locator,bank,type,size,speed,configured_speed,configured_voltage,manufacturer,
    part_number}` and `memory.slot.<j>.{locator,bank,populated}` (`crates/perfy-collect/src/inventory_platform.rs:141-143`).
    The rated profile comes from the part number (`perfy_analyze::advice::part::decode`,
    `crates/perfy-analyze/src/advice/part.rs:188`), which advice D2 already uses (`advice/rules.rs:505-547`); the
    window crate already depends on `perfy-analyze`. DIMM temperatures `mem.dimm.temp` (`crates/perfy-model/src/metrics.rs:520`).
    Perfy does not read SPD or EXPO data (AGENTS.md §6, DEC-107), so the rated latency (CL30) is known only when
    the part-number decoder gives it.
  - CPU: the topology and aggregates of `crates/perfy/src/ui/cpu_view.rs:1-9` (written for Now, History and
    Components) and the heat strip used by Now and History (`pages/now/cpu_card.rs`, `pages/history/cpu.rs`).
  - Storage: the drive health series `disk.temp`, `disk.wear`, `disk.spare`, `disk.critical_warning`,
    `disk.media_errors`, `disk.unsafe_shutdowns`, `disk.reallocated`, `disk.pending`, `disk.uncorrectable`,
    `disk.crc_errors` (`metrics.rs:599-612`); Now already lists the lifetime counters (`pages/now/cards.rs:1872-1879`).
  - Network: `net.link.rx`, `net.link.tx`, `net.wifi.rssi` (`metrics.rs:620-622`).
  - Cooling: board fans `board.fan.speed` and `board.fan.duty` from the broker's NCT6687D reads (`metrics.rs:518-519`),
    and the Kraken `cooler.*` series from the agent (`metrics.rs:522-526`; `crates/perfy-agent/src/cooler.rs:53`,
    `crates/perfy-collector/src/agent_cooler.rs:27`). Now draws them in its board and cooler card
    (`pages/now/cards.rs:550-568`).
- Nothing on the list needs a new collector source, wire request or store change. A rated-latency or SMART history
  beyond the stored series would need one, with a security review of the collector and wire diff.

**Options.**

| Option | What | Cost | Consequences |
|---|---|---|---|
| A | A new `pages/components.rs` with one section per component (CPU, Memory, GPU, Storage, Network, Cooling): the inventory facts of that group, the current values and the 15-minute statistics of its series, health counters for drives, and the memory slot table (rated from the part number against configured, with the D2 sentence). The Sensors Inventory card stays as it is | M-L (UIR-44): UI only; kittests per section, the "below rated speed" test of UIR-44, the fault tests of AGENTS.md §15 (no inventory, no series, absurd values) | the inventory facts are shown twice, on Sensors and on Components |
| B | As A, but the Inventory card moves from Sensors to Components: each section starts with that group's facts, and "BIOS and board", Display, OS and Other get their own sections. Sensors keeps the sources, coverage and Perfy health | M-L, plus moving the Sensors inventory tests (`crates/perfy/tests/ui_sensors.rs`) to the new page | one place for "what is in this PC", one for "what Perfy can read"; Sensors becomes shorter; LB-13 (inventory polish) is fixed in the new page |
| C | A smaller page: only the memory slot table and the per-drive health table, the two views no page shows today; cooling and CPU stay on Now | S-M | solves UIF-66 and task T3; the page is thin and ui.md §3.6 is cut down |
| D | No page: remove the side-bar entry (as UIF-15 asks for unbuilt pages), and pair rated and configured memory speeds in the Sensors inventory | S | VR-06 loses the Components screenshot; ui.md §3.6 and UIR-44 are withdrawn |

**Recommendation: B.** All its data is on the wire, so it needs no collector or wire change and no security review,
and it does not affect the soak release of the service (the page is in `perfy.exe` only). Moving the inventory
avoids showing the same facts on two pages and gives each page one question. Option A duplicates the inventory.
Option C leaves the cooling and CPU parts of §3.6 undone. Option D drops a planned README screenshot and the T3
task view.

**Implementation.**

- `crates/perfy/src/ui/pages/components.rs` (new), `Page::Components` made available (`app.rs:65`), the draw call in
  `pages/mod.rs:27`, the side-bar keyboard order. Sections in the order of `sensors::GROUPS`, with the inventory rows
  of `inventory_groups` at the top of each.
- Memory: a slot table from `memory.slot.*` and `memory.<i>.*`, the rated profile from `part::decode`, and the D2
  sentence ("below rated speed" when configured < rated). The stability watch of D2 is linked from Advice, not
  recomputed.
- CPU: the CCD table and the History-layout heat strip of `cpu_view.rs` on the live 15-minute ring.
- Storage, Network, Cooling: current value and 15-minute minimum and maximum per series, the drive health counters
  with the fault flags of `LIFETIME_COUNTS`.
- Sensors: remove the Inventory card; keep `inventory_key_name` and `inventory_groups` as shared helpers.
- Tests: a kittest per section through AccessKit; rated 6000 against configured 4800 reads "below rated speed";
  the page draws with no connection, no inventory, unknown keys and NaN values; the moved inventory tests.
- Docs: ui.md §3.6 and §10 items 5 and 8 resolved; UIR-44 marked; a README screenshot (VR-06).

## Actions

1. The user picks P1, P2, P3a-c, P4a-c and P6 (table "Answers needed").
2. After the picks, the orchestrator records the decisions (DEC numbers) and queues the implementation items.
3. P2's cap fix (i) and the AI integration (P4d) each need a security review of the collector diff before they run
   in the service.
4. LB-01..LB-21 can be scheduled from the table above. The open question on capture placement waits for the user.
