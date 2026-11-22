# W6 Validation plan for the Advice

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W6: the validation plan as first proposed. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

Summary: the Advice can be checked against known answers on the development PC for 29 of its 51 items, for 12 more
under conditions (a headset, a vendor BIOS release, a System-log reader, a weak Wi-Fi position, an SMR disk, an opened
case, Defender's share of a build), and for 10 only synthetically. The plan: 37 scenarios and a healthy week judged by
an oracle written without reading the rule code, kept as committed regression tests built from recorded windows; about
24 h of PC time and 20 h of the owner's time over about 9 weeks. 24 defects were verified in the code (9 Major); three
must be fixed before the scenarios they would distort (W6-F04, F06, F11) and PROGRESS item 148 resolved before the
power-limit runs; the others serve as failing tests or do not depend on this PC.

Status: workshop part W6, read-only, 2026-11-22. Code read at main 7bfc3a5f; nothing built or run. Durations and
efforts are estimates (about ±50 %), not measurements.

## Scope and method

- Inputs: workshop parts W1-W5 (scratchpad); docs/dev/testing.md §3, §5, §7, §12, §15; the run records
  M10-calibration-runA-2026-10-16.md and calibration-2026-10-14-game.md; `xtask/src/calibrate.rs`;
  `crates/perfy-replay`; `crates/perfy-collector/src/{recompute,relabel,advice_cmd,host}.rs`; `scripts/dev/scenarios.ps1`;
  the traces README; AGENTS.md §3, §6, §8, §12.
- Every defect in section 1 was re-read in the code; two card statements were corrected and one narrowed (marked);
  none was dropped.
- The reference PC as the repository records it: Ryzen 9 9950X3D (V-Cache on one of two CCDs), Radeon card PCI
  1002:7550 with 16 GiB and a 304 W limit, 2 × 32 GB DDR5-6000 EXPO kit, MSI X870E board,
  NVMe system SSD, HDD D: WD80EAAZ, Wi-Fi 6E (advisor.md §3, as of 2026-10-03), a 60 Hz display (calibration-2026-10-14-game.md:3-4); the readings of the Ryzen Master SDK fail beside AMD Software (PROGRESS item 148).

## 1. Defects (verified 2026-11-22)

Severity per docs/dev/report-style.md §6. "Before validation" says whether the scenarios can run before the fix:
**fix first** (the scenario would only measure the defect, or other scenarios would be distorted), **failing test**
(run the scenario before the fix to record the failure, then after it), **independent** (no scenario on this PC
depends on it). Paths without a crate are in `crates/perfy-analyze/src/` or its `advice/` folder (no file name
occurs in both).

- **W6-F01 (Major; W1 D4) D4's advised page-file size leaves the typical peak at or above its own 90 % trigger.**
  Evidence: the trigger is typical peak / limit ≥ 0.9 (advice/rules.rs:2068, 2173); initial size =
  ⌈max(1.25 × (P − R), 4 GiB)⌉ GiB, at most the RAM (2246, 2297-2298); a custom page file is always "advisable"
  (2291-2293) and one at least that large removes the page-file step (2479-2490). P / (R + 1.25 (P − R)) ≥ 0.9 holds
  whenever P ≤ 1.8 R, the same bound as the cap at 2246-2247, so every sized case keeps the trigger met. Computed (not
  run): R 66.09 GB, P 81.94 GB → 19 GiB, 94.7 %; with R = 32 GiB and P = 1.1, 1.3, 1.5, 1.7 R → 95.1, 92.4, 92.3, 90.7 %.
  After the user follows the step, D4 stays a Warning with only the WSL or model steps, or none. The test
  rules_tests.rs:1408-1412 asserts the absence of "fixed pagefile", which no action text contains (only the comment at
  rules.rs:37). Before validation: failing test (VS-21); fix before the healthy week.
- **W6-F02 (Major; W1 D7 corrected, W4-12, W4-25) D7 and X.network cannot tell a weak link from a line limit.** `wan_bps`
  is set by no non-test code: `classifier_config` builds the app map only (perfy-collector/src/analytics.rs:147-167),
  and the derived default is None (inventory.rs:374-385); `wan_bound` needs it (tags.rs:1189). mapper.rs:739-740 set
  `learned_p999_bps` and `phy_median_7d_bps` to None, so capacity is 0.6 × PHY (score.rs:987-1003), NET is ON from 51 %
  of the PHY rate, and the PHY-drop arm of `wifi_degraded` cannot fire. D7's advised branch reads only weak-link
  episodes (rules.rs:3277-3293); its "came from the Internet connection" summary (3313-3316) is unreachable.
  Correction: W1 says capacity falls back to the learned P99.9; that value is never set. Before validation: failing
  test (VS-15).
- **W6-F03 (Major; W1 D14) D14 compares PL1 with base power where Intel's default is PL1 = PL2 = maximum turbo power.**
  advice/cpus.rs:353-366 uses the default profile, else base power for PL1; the 12900K, 245K, 265K and 285K rows have
  none (cpus.rs:750, 757-759); D14 fires above the figure + 0.5 W (cpu_rules.rs:799-806); cpu_rules_tests.rs:806-821
  asserts Advised for a 12900K at 241/241 W, the configuration W1's sources give as Intel's default (TechPowerUp,
  Igor's Lab; 285K: Tom's Hardware; secondary). The board already at default keeps the item forever. Independent.
- **W6-F04 (Major; W1 D2 watch, corrected) The stability watch never runs and D4 cannot read refused allocations.**
  perfy-collector/src/advice_cmd.rs:1822 passes `system_log: None`; advice/watch.rs:567 shows no watch without a log.
  A control the plan requires is absent (advisor.md §5). Correction: W1's "the steps imply a watch" does not hold:
  D2's step says that Perfy cannot read the System log yet and names the events to look for (rules.rs:1297-1303).
  Before validation: fix first for VS-35; independent of the rest.
- **W6-F05 (Minor; W1 D5, D11, D13) Keys read by rules and written by no code.** `power.mode` (cpu_rules.rs:446,
  workload_cpu.rs:160), `game_bar` (rules.rs:2798, 2887; item 395 open), `disk.<i>.nand` (ssd.rs:124); no writer in
  perfy-collect's inventory or perfy-agent (search). D13's Best-power-efficiency branch, GAME.ecores' power-mode step,
  D5's Game Bar check and D11's 65 % QLC threshold cannot fire; their tests feed the keys synthetically. Independent.
- **W6-F06 (Major; W2, W4-13) The refresh rate is the EDID preferred timing of display 0, not the rate Windows runs.**
  perfy-collect/src/inventory.rs:153-157 writes `display.<i>.mode` from `e.preferred`, the first detailed timing
  (perfy-collect/src/edid.rs:60-61); mapper.rs:918 and advice/workload_rules.rs:2201-2216 read it as the current
  refresh for CAPPED, quantisation, GAME.display, GAME.vsync, GAME.gpu and GAME.cpu1t, whose cap step
  (workload_rules.rs:3408-3416 via 2543-2556) can name a lower rate than the display runs. perfy-win/src/display.rs:168-286
  calls `QueryDisplayConfig` and reads `targetInfo` but not its refresh rate. Before validation: on day 0 check in
  Settings whether Windows runs the EDID preferred rate (5 min); if not, fix first.
- **W6-F07 (Minor; W2 GAME.gpupower, W4-18) GPU power and thermal tags have no source on NVIDIA and on AMD cards outside
  the prior.** perfy-agent/src/nvidia.rs:35-50 sends no power limit (clock event reasons are sent; no reader in
  perfy-analyze); one prior row, 1002:7550 (inventory.rs:174-178). Information items absent; W5 G-04 ranks the gap
  high. Independent; needs NVIDIA hardware (OD-03).
- **W6-F08 (Major; W3 X.memory) The RAM kit is sized from the larger of commit and in-use memory.**
  perfy-collector/src/workload_cmd.rs:1399-1405 (per-minute max of `mem.commit` and total − available); kit = 1.15 ×
  the typical daily peak (advice/workload_rules.rs:217, 5391-5440). On this PC commit reached 81.94 GB while 18.9-35.1 GB
  stayed available (advisor.md §3): a kit sized for reserved, not used, memory. Gated by MEM ON on 6 days.
  Independent; hold the size back meanwhile (section 6).
- **W6-F09 (Minor; W3 AI.membw corrected, W4-10) MEM_BW misses the one real partial offload by a wide margin, and rule
  (i) applies to any process.** score.rs:685-707 (one process ≥ 0.85 of dedicated VRAM, ≥ 4 saturated threads, GPU
  busy < 0.6), 710-727 (rule (ii): u_core ≥ 0.9). The S4c capture (perfy-analyze/tests/common/ai.rs:252-281): process
  10.9 GB of about 17 GB (0.64), u_core 0.75. ai.rs:237-245 takes the first discrete GPU when no AI second exists.
  Correction: W3's "84.9 % against 85 %" compares the adapter's share with a per-process threshold. AI.membw still
  fires through `offload`; the seconds read UNCONSTRAINED. Failing test (VS-10).
- **W6-F10 (Major; W4-04 refined) No CPU state can turn on in a band of total CPU use, nor CPU_1T with three saturated
  threads.** CPU_1T = ramp(t, .85, .97) × (1 − ramp(u, .6, .8)) × w, 0 when k > 2 (score.rs:513-526): ON (S̃ ≥ 0.6)
  needs u ≤ 0.68 at w = 1. CPU_ALL is ON at u ≥ 0.902, u_core ≥ 0.948, or u ≥ 0.7 with q ≥ 6.8 (score.rs:474-500).
  The band is 0.68 < u < 0.902 with u_core < 0.948 and no queue term (W4 omits the queue arm); a game with three or
  more saturated threads has no CPU_1T at any u. CPU-bound game seconds then read UNCONSTRAINED and GAME.cpu1t stays
  silent; likely on 6-8-core CPUs (inferred). Failing test (VS-19 with VS-28).
- **W6-F11 (Major; W4-06) Video-encode and copy engines count as GPU load.** PDH `gpu.util` is the busiest engine of
  any class (perfy-collect/src/providers/gpu.rs:21-25, 301-304); `busy()` = max(util, 3D, Compute) (signals.rs:264-272)
  feeds the GPU ramp (score.rs:770-781). analytics.md:307-310 states the opposite. A saturated encoder reads GPU-bound;
  in GAME seconds without a GPU-bound frame verdict GAME.gpu can reach its purchase. Failing test (VS-31); fix before VS-32.
- **W6-F12 (Major; W2, W3) GPU and VRAM purchases have no laptop test.** None in GAME.gpu
  (workload_rules.rs:3218-3231), GAME.vram (2424-2491), VR.gpu, AI.vram (4966-5054) or advice/workload_render.rs;
  X.nvme (6388) and the CPU purchase have one. A laptop's GPU is not replaceable in general *(inferred)*, so the
  advised card cannot be fitted. Independent (synthetic laptop).
- **W6-F13 (Minor; W2) GAME.gpu's purchase gate cannot decide.** Below 0.9 × refresh with GPU ≥ 0.5, min(1/(1 − x) ≥ 2,
  refresh/fps > 1.11) > 1.10 (workload_rules.rs:81, 90, 111, 3116-3117, 3218-3238): the "less than 10 %" note is
  unreachable when fps and refresh are known. Independent.
- **W6-F14 (Minor; W2) One misplaced X3D episode in 30 days turns "placed" into advice** (`mis == 0.0`,
  workload_rules.rs:3348-3350). Covered by VS-28.
- **W6-F15 (Minor; W1) Tests that assert a defect or nothing:** rules_tests.rs:1408-1412 (F01) and
  cpu_rules_tests.rs:806-821 (F03). Replace with oracle tests (section 2).
- **W6-F16 (Minor; W4-14, W4-15) CPU limit items are silent without the Broker and the SDK.** The Broker feature is
  Level 1000, off unless chosen (docs/design/architecture.md:1083); Tctl, PPT, SoC voltage and PawnIO reach
  the classifier only through it (tags.rs:658-686); the SDK fails at every read beside AMD Software (item 148). X.cooling,
  X.power (except the plateau rule), D2's SoC alert and D14 then show nothing, which reads as "no problem". Blocks the
  PPT part of VS-20 and the SoC check until item 148 is resolved; Tctl through PawnIO remains usable.
- **W6-F17 (Minor; W3 X.power) Seconds at both the power and the thermal limit count as power-limited, worded "not the
  cooling".** MEASURED_POWER_LIMITS removes them from X.cooling (workload_rules.rs:1310-1319); texts at
  workload_cpu.rs:589-597; run A S7: `ppt_limit` 21 s, `thermal_limit` 118 of 118 s. Covered by VS-20.
- **W6-F18 (Minor; W3 X.cooling)** AMD CPUs before Zen 4 and CPUs outside the table are treated as not boosting to
  their limit by design (workload_cpu.rs:459-472), so they get cooling advice and a purchase. Synthetic.
- **W6-F19 (Minor; W4-24)** The WSL cap is half the RAM whatever `.wslconfig` sets (mapper.rs:1617-1618). VS-04.
- **W6-F20 (Minor; W4-02)** VR seconds get no frame verdict (pipeline.rs:679-684); within the 0.05 tie window
  (label.rs:352, 410-430) CPU_1T wins over GPU, so a GPU-bound headset game can read CPU_1T. VS-32.
- **W6-F21 (Minor; W2)** VR.gpu keeps the assumed 1.5× tier speed-up (GPU_TIER_SPEEDUP, workload_rules.rs:235-236)
  that DEC-204 removed from GAME.gpu. Independent.
- **W6-F22 (Minor; W1 D3)** D3 says the boot mode is not reported to Perfy (rules.rs:1834-1837); Windows reports it
  (`GetFirmwareType`, Microsoft Learn); no code calls it (search). Independent.
- **W6-F23 (Minor; W2 GAME.display)** The headroom H is one median per workload over all games
  (workload_rules.rs:491-492), so the "at most N fps" bound mixes light and heavy games. VS-26 with two games.
- **W6-F24 (Info)** Documents that misstate the test base: testing.md §5 lists F1-F11 as recorded from S1-S7, all are
  synthetic (perfy-analyze/tests/fixtures.rs:3-5); the traces README names `perfy export --trace`, which testing.md §5
  says does not exist (no CLI has it).

Dropped from the cards: none; two statements corrected (W6-F02, W6-F09) and one narrowed (W6-F04).

## 2. An oracle that is not the code

### 2.1 What the tests check today

- Advice goldens are the code's output, rewritten with `PERFY_BLESS=1` (testing.md §4). Workload goldens come from a
  hand-written week (`this_machine_week`, perfy-analyze/tests/workload_advice.rs:181). Classifier fixtures F1-F22 are
  synthetic seconds with expected outputs from analytics.md §13: a design oracle, not a hardware one.
- One recorded trace is committed (90 s, used for replay and query goldens, not for labels or advice).
  `query_advice.rs` fills a store with synthetic values; the 8-day replay of workload_cmd_tests.rs:29-60 is built from
  synthetic fixtures.
- `cargo xtask calibrate --accept` checks run B against run A within 10 points (calibrate.rs:1-11): repeatability, not
  correctness. Run A's exports are gone and its raw data is past the 30-day retention (analytics.md:697).
- A trace holds series and process rows, no inventory, events or agent facts (perfy-replay/src/trace.rs:1-40), and a
  replay runs no inventory thread (perfy-collector/src/host.rs:481): a replay classifies without disk classes, GPU
  kinds, display refresh or CCD layout.
- Only the console host records traces (`--record`, `--lossless`), and it has no Broker data (architecture.md §5). The
  pipe serves the latest tick's process rows only (perfy-wire/src/ui.rs:639-640). A window of the installed service
  therefore cannot leave it with its process rows today.
- The store holds a complete classifier input for 30 days: the relabel recomputes stored seconds from stored
  measurements (perfy-collector/src/relabel.rs:1-10, recompute.rs:1-16).

### 2.2 Roles

- **Oracle author**: the owner, or an agent session that does not read `crates/`, any `golden/` folder,
  `xtask/src/calibrate.rs`, the score formulas of analytics.md §5-§7 or the [P] values of advisor.md. Allowed: the
  scenario procedure; a rule-purpose list (one line per item: the condition it stands for and the remedy, without
  thresholds), extracted once from advisor.md §3 and §6.2 and checked by the owner; vendor and Microsoft documents;
  instrument outputs. For an agent, the separation is a worktree that holds only `docs/oracle-inputs/`, or deny rules
  on `crates/**` and `**/golden/**` in that session's settings (OD-02).
- **Implementer**: changes code; never edits an oracle file in the commit that changes the code it judges.
- **Adjudicator**: the owner, for disagreements that are not settled by an instrument reading or a source.

### 2.3 Content of an oracle file

One TOML file per scenario under `tests/oracle/` (read with the repository's TOML subset), written and committed before
the run:

1. **Condition truth**: the instrument readings that confirm the induced condition and the intervention that removes
   it. Example, GPU-bound: PresentMon GPU busy ≥ 0.9 × frame time in ≥ 80 % of seconds, and fps at 720p ≥ 1.3 × fps at
   4K. Without the confirmation the run is invalid.
2. **Expected labels**: state, dominant resource and tags, each with a minimum share of the window and a maximum share
   for named wrong labels.
3. **Expected items** for a declared composition of recorded windows over days: rule ID; state (advised, information,
   early signal, absent); facts the text must contain (the active refresh rate, a size range, the drive); statements
   it must not contain (a purchase, a refresh rate other than the active one, a game installed elsewhere).
4. **Figures**: the measured before-and-after value and its pass rule (section 4.2).
5. **Class**: clear positive, clear negative (with the margin stated in physical terms, for example "commit at 85 %:
   about 10 GB of the limit free"), or grey zone. Grey-zone runs are recorded as calibration points, not scored.
6. Author, date, sources with retrieval dates. No game title, diary entry or personal time (AGENTS.md §8): game windows
   name generic images after scrubbing.

### 2.4 Resolving a disagreement

1. Validity: the instrument did not confirm the condition → the run is invalid and repeated.
2. Perfy wrong (input, threshold, logic or text) → a finding with ID and severity, the bug-class search of AGENTS.md §4,
   a fix; the oracle test goes from failing to passing in the fix commit.
3. Oracle wrong → the author corrects it with a source or an instrument reading, the owner approves, the change is a
   separate commit that states the source. "Perfy shows otherwise" is never a reason.
4. Product policy (which share should count, whether an information item is worth showing) → owner decision with
   options and one recommendation.
5. Grey zone → a calibration point for the [P] value concerned.

Each disagreement gets one row in the phase's run record (`docs/dev/runs/VAL-<phase>.md`): scenario, item, oracle,
Perfy, resolution class, evidence, commit.

### 2.5 From scenario to committed regression test

1. Export the scenario window from the installed service as a trace with process rows, and its inventory snapshot as a
   fixture (needs W6-N03); scrub with `perfy-replay scrub` and leakcheck; cut to the 3-5 min core of the window. The
   committed e2e fixture holds 18 series at 1.3 KB/s (116 115 B / 90 s), so a 1 MB trace of 30-60 series covers about
   3-5 min (estimate).
2. Commit the trace, the inventory fixture, the oracle file and the README row together, before any fix they judge.
3. A default-tier test replays the trace with the inventory fixture into a `TestDir` store under a manual clock (the
   replay path plus inventory injection, W6-N04), runs the classifier, sessions, episodes and the rollup job, composes
   the weeks the oracle declares (the week builder of workload_cmd_tests.rs fed with recorded seconds), evaluates the
   Advice (`advice_cmd::evaluate`) and compares labels and items with the oracle.
4. `PERFY_BLESS` never writes oracle files. The existing goldens stay as text-change detectors and testing.md says so.
5. A default-tier check lists each item and state without an oracle positive and negative; such items carry the
   unvalidated class (section 4.3).

Limit: a composed week is recorded in its content and synthetic in its arrangement (which day, how often); the oracle
file declares the arrangement.

## 3. Scenario corpus

Rules: no stress test writes to an SSD (DEC-108); Perfy writes no hardware (DEC-107); the owner makes the BIOS, AMD
Software, Ryzen Master, services and System Properties changes; scripted elevated changes go in one staged batch per
phase (AGENTS.md §6). Exports must happen within 30 days of a run (raw retention). Instruments: HWiNFO CSV with
`cargo xtask compare-hwinfo` (V7; three pairs to add, W6-N05), PresentMon CSV captured separately (same source as
Perfy, independent logic; a second ETW session beside Perfy's *(unverified)*), GPU-Z, CPU-Z and HWiNFO SPD, msinfo32,
Event Viewer, runtime logs (llama.cpp prints offloaded layers and tokens per second *(wording unverified)*), diskspd,
iperf3, the game's built-in benchmark, BIOS photos.
Every positive has an intervention that removes the condition, so its truth does not rest on Perfy's readings.

### 3.1 Agent-run (owner approves, not at the PC)

| ID | Procedure | PC / owner | Risk |
|---|---|---|---|
| VS-01 | Idle 10 min, user away (S1) | 15 min / 0 | none |
| VS-02 | Clean `cargo build --release` of the workspace into a fresh target, twice back to back (≥ 2 min), with `--timings`; a one-line incremental rebuild; sccache cold, warm and incremental (dev-only tool); optional Defender performance recording of one build (owner's admin shell) | 1.5 h / 10 min | none |
| VS-03 | rust-lld and debug `line-tables-only` A/B on the same builds (BUILD.link figures) | 30 min / 0 | none |
| VS-04 | `perfy run -- wsl.exe make -j` of a C tree, `free -m` in the guest every 10 s; default cap, then `.wslconfig memory=4GB` | 1 h / 5 min | low |
| VS-05 | Memory stress in WSL (`stress-ng --vm --vm-keep`, S5) at available 3 %, 7 % and 12 %, 2 min each | 30 min / 0 | low: slow desktop |
| VS-06 | 60 GiB sequential write to D: (S6), cap approved | 15 min / 2 min | low (HDD) |
| VS-07 | diskspd read-only (`-w0`, caching off, existing large files, no file creation; options *(unverified)*): 4 KiB random QD1 and QD32, 1 MiB sequential QD8, 60 s each; 10-min sequential read; NVMe SMART thermal fields before and after | 30 min / 0 | none |
| VS-08 | Model that fits in VRAM (llama-bench and a 2-min generation) | 20 min / owner picks models | none |
| VS-09 | Model plus context about 1.3 × VRAM, full offload requested, loaded after the start mark (run A Q3), ≥ 60 s generation | 20 min | low |
| VS-10 | Partial offload at two fixed GPU-layer counts, same model (S4c), layer split from the runtime log | 30 min | low |
| VS-11 | CPU-only generation at 4, 8 and 16 threads | 20 min | none |
| VS-12 | Browser holding 2-3 GB of VRAM, model 1-2 GB larger than the free VRAM; close the browser, reload | 20 min | none |
| VS-13 | llama-server `-c 32768`, 30 replies, process local memory per reply | 30 min | none |
| VS-14 | Blender Benchmark CPU and GPU, 10 min each on 3 days; `perfy run --workload render -- ffmpeg` libx264, 30 min; HandBrake hardware encode, 10 min; a GPU scene above 16 GiB | 3 h over 3 days / 0 | none |
| VS-15 | iperf3 60 s to a LAN host over Wi-Fi; a large Internet download at the line rate; a weak position if the owner can move the access point | 30 min / 15 min | none |

### 3.2 Owner at the PC: BIOS and settings (one day, in two sittings)

| ID | Procedure | PC / owner | Risk |
|---|---|---|---|
| VS-16 | EXPO off (JEDEC), then on: per state an inventory refresh, a memory bandwidth benchmark (tool chosen by the owner), llama.cpp CPU-only tokens per second, a 720p CPU-bound game run, one build | 1.5 h / 1.5 h | low; a failed training falls back or needs a CMOS clear *(unverified for this board)* |
| VS-17 | Re-Size BAR off, then on: GPU-Z field, D3 verdict, two built-in game benchmarks per state | 1 h / 1 h | low |
| VS-18 | Integrated GPU on (UMA 2 GiB) for the day: ≥ 1 h of ordinary use, llama.cpp Vulkan on the iGPU 10 min, a CPU runtime with its UI open; off in the evening | 1.5 h / 15 min | low |
| VS-19 | Fewer cores: BIOS core control to 6 cores on the V-Cache CCD (option names vary by board *(unverified)*), or `numproc` in the staged batch; VS-28's game and one build | 45 min / 45 min | low |
| VS-20 | All-core stress 2 min (S7) and a 20-min build at default fans, maximum fans, and a reduced CPU fan curve (never below a stated minimum duty); then PPT at about 60 % of stock (BIOS or Ryzen Master); HWiNFO logging | 2 h / 1.5 h | low-moderate: Tctl at its designed limit (W4-14 sources), runs ≤ 20 min |
| VS-21 | Custom 4 GiB page file (reboot); Testlimit-style commit without touching (`-m` *(unverified)*) to 95 % then 85 % of the limit, 2 min each; set D4's advised size (reboot), repeat 95 %; system-managed, repeat; restore | 1 h / 30 min | moderate: other programs can be refused memory; save work |
| VS-22 | High performance plan; V-Cache service stopped; a copy of Balanced; Balanced with the service: one game 5 min each, CCD1 parked share recorded | 30 min / 30 min | none |
| VS-23 | D8: test folder writable by Authenticated Users in the machine PATH (staged batch), refresh, apply D8's steps, refresh | 15 min / 10 min | low |

### 3.3 Owner at the PC: games (two sessions on two days, about 2.5 h each)

| ID | Procedure | Risk |
|---|---|---|
| VS-24 | GPU-bound: benchmark or fixed route at 4K maximum, uncapped, vsync off, 10 min; the same at 720p lowest, 10 min | none |
| VS-25 | vsync on at settings giving 45-55 fps uncapped, 10 min; vsync on at settings above 60 fps, 5 min | none |
| VS-26 | Caps: in-game 60 fps, driver 60 fps (FRTC or Chill), in-game 50 fps (not in the target list), uncapped; 5 min each, two games | none |
| VS-27 | 4K maximum textures with an 8-10 GB model held in Ollama, 10 min; the same without the model; a light game | stutter |
| VS-28 | CPU-bound: 720p lowest, uncapped, Game Bar "remember this is a game" ticked, 10 min; unticked, 10 min; repeated in VS-19 | none |
| VS-29 | A game installed on D: with a level load, 10 min; an SSD-installed game while 30 GB are copied to D:, 10 min | none |
| VS-30 | VS-24's 4K run at power slider 0 %, +10 %, −10 % (AMD Software), 5 min each | low |
| VS-31 | A GPU stress tool in a window, 5 min; OBS recording with the hardware encoder at maximum bitrate of a light 3D scene, 5 min; 4K60 video in a browser, 5 min | low |

PC time and owner time are the same in these sessions: 5 h in all.

### 3.4 Optional and long runs

| ID | Procedure | PC / owner | Condition |
|---|---|---|---|
| VS-32 | VR evening: Link cable; Air Link with the PC on Wi-Fi; Air Link with the PC on Ethernet; encode bitrate at maximum; render resolution 150 % then 80 %; runtime overlay recorded; 10 min each | 1.5 h / 1.5 h | a headset (OD-07) |
| VS-33 | One DIMM removed (single channel), boot, inventory | 30 min / 30 min | opening the case (OD-13) |
| VS-34 | The next BIOS release for the board: BIOS pages photographed before and after the flash | 1 h / 1 h | a release exists |
| VS-35 | Stability watch after W6-F04: the System log since the EXPO change read by the new reader; the GPU bugcheck 0x116 on record (W5 GPU10) as a near-miss; an EXPO off/on cycle watched 14 days | 14 days passive / 0 | the reader exists |
| VS-36 | Fault week: integrated GPU on and unused, custom 4 GiB page file with a daily 2-min commit test; the Advice page as shipped | 7 days / 5 min a day | after VS-37 |
| VS-37 | Healthy week (section 5) | 7 days / about 2 h | run record |

### 3.5 Synthetic only

| Class | Items | Method | Limit |
|---|---|---|---|
| Intel hybrid and Intel limits | D13, D14, GAME.ecores, X.vrm, X.power (Intel), D1 Intel microcode; `ecore_misplaced`, PL1/PL2/current/PROCHOT tags | inventories and traces built from Intel documents by the oracle author; a volunteer Intel PC with HWiNFO and a WPR trace (OD-03) | MSR bit semantics and P/E placement on real hardware unverified |
| NVIDIA | GAME.gpupower via NVML (after W6-F07), AI.bandwidth (NVML memory activity), GPU utilisation semantics, D3 on cards without ReBAR | NVML series shaped from the NVML API reference; volunteer; or a paid cloud session for NVML only (OD-03) | NVML utilisation is a kernel-time share (NVML API reference, as cited in W3); no game or display in the cloud |
| Laptops | all purchases (W6-F12), battery, D9 soldered memory, X.cooling laptop texts | redacted volunteer inventories; chassis facts | power sources and OEM profiles not exercised |
| OEM systems, other boards | D10, OEM D1, D9 locators, D1 boards | volunteer inventories and `Win32_PhysicalMemory` locators with slot photos (W1) | SMBIOS strings only |
| Other memory | D2 DOCP/XMP on DDR4, four modules | inventory fixtures from volunteer SPD reads | — |
| Disks | D6 CRC rises, X.nvme counters, X.hdd cliff if D: is CMR, D11 long writes | ScenarioBuilder traces with a stated reason | drive-managed SMR cache sizes unverified |
| Unsafe on purpose | D2 SoC above 1.30 V, CPU at a sustained thermal fault | ScenarioBuilder (F8 style) | none checked on hardware |

### 3.6 Item coverage (+ fires, − must stay quiet)

"VS-37" is the healthy week; "syn" is synthetic; ground truth is the observation that decides.

| Item | + | − healthy | − near-miss | Ground truth |
|---|---|---|---|---|
| D1 | advice of 2026-10-10 (historical); syn | VS-37 | syn: BIOS newer than the facts | vendor support page; BIOS screen; AMD-SB-7033 row |
| D1 post-BIOS | VS-34 | VS-37 | syn: a setting changed on purpose | BIOS photos before and after |
| D2 | VS-16 off | VS-16 on | syn: undecoded kit, four modules | SPD profile vs configured speed |
| D2 SoC | syn | VS-16 on + VS-05 (item 148) | syn: short excess | HWiNFO SoC voltage |
| D2 watch | VS-35 | VS-35 | VS-35: 0x116 is not a memory event | Event Viewer |
| D3 | VS-17 off | VS-17 on | syn: card without support | GPU-Z, BIOS |
| D4 | VS-21 95 % | VS-37 | VS-21 85 %; after D4's size it must clear | committed vs limit |
| D5 | VS-22 | VS-22 | VS-22 copy of Balanced | CCD1 parked share in a game |
| D6 | syn | VS-37 | syn: one rise | attribute 199 history |
| D7 | VS-15 weak position | VS-37 | VS-15 line-limited download | iperf3 LAN vs speed test, RSSI |
| D8 | VS-23 | VS-23 after steps | VS-23 admin-only parent | icacls |
| D9 | VS-33 | VS-37 | syn: unknown locator | manual slot table, channels |
| D10 | syn | syn | syn: tool below minimum | installed versions |
| D11 | OD-06 | syn | VS-37 (91 %, Low branch) | post-cache write speed |
| D12 | VS-18 | VS-37 (n/a) | syn: used on 2 days | BIOS UMA, msinfo32 |
| D13, D14 | syn | syn | D14: board at Intel default | Intel documents, Settings |
| GAME.display | VS-26 50 fps | VS-24 | VS-26 60 fps near the GPU limit | uncapped fps, Windows refresh |
| GAME.vsync | VS-25 below 60 | VS-24 | VS-25 above 60 | frame times at n × 16.7 ms |
| GAME.vram | VS-27 with model | VS-27 without | VS-27 light game | dedicated and shared per process |
| GAME.gpu | VS-24 4K | VS-28 | VS-24 at ≥ 0.9 × refresh | fps at 720p vs 4K |
| GAME.cpu1t | VS-28 | VS-24 | VS-26 50 fps spin cap | fps unchanged at lower resolution |
| GAME.disk | VS-29 D: game | VS-24 | VS-29 SSD game during copy | install drive, per-process reads |
| GAME.ecores | syn | syn | syn: main thread on a P-core | WPR thread placement |
| GAME.gpupower | VS-30 0 % | VS-26 | VS-30 +10 % (the tag must follow the measured cap) | board power vs limit, fps |
| VR.encoder, VR.gpu, VR.airlink, VR.gpupower | VS-32 | VS-32 cable / 80 % / Ethernet | VS-32 encoder-bound, Wi-Fi upload on cable | runtime overlay, adapter |
| RENDER.cpu, .gpu, .vram | VS-14 | VS-14 | VS-14 hardware encode | device setting, render times, Blender memory |
| BUILD.defender | VS-02 if Defender's share reaches it | VS-02 incremental | syn: scheduled scan | Defender performance report |
| BUILD.link | VS-02 | VS-02 variant without a long serial phase | VS-02 with a busy language server | `--timings` |
| BUILD.cpu | VS-02 cold | VS-02 incremental | VS-02 with sccache | build times, cache stats |
| BUILD.vmcap | VS-04 4 GB | VS-04 default | VS-04 page cache only | `free -m` in the guest |
| AI.membw | VS-10 | VS-08 | VS-11 4 threads | layer split, tokens/s |
| AI.vram | VS-09 | VS-08 | VS-10 deliberate offload | runtime allocation total |
| AI.bandwidth | VS-08 | VS-10 | — | llama-bench vs estimate |
| AI.wronggpu | VS-18 | VS-08 | VS-18 CPU runtime with UI | runtime device log |
| AI.vramtaken | VS-12 | VS-12 closed | VS-08 others > 1 GB, model fits | layer split after reload |
| AI.kvgrowth | syn | VS-13 | — | KV size in the load log |
| AI.cpusplit | VS-11 16 threads | VS-10 8 threads | — | `-t` sweep |
| X.memory | VS-05 3 % (composed) | VS-37 | VS-05 12 % | available, hard faults, in-use peak |
| X.commit | VS-21 (composed) | VS-37 | VS-21 85 % | committed vs limit |
| X.cooling | VS-20 reduced fans | VS-20 maximum fans | VS-20 default (designed boost) | effective clock, Tctl, build time |
| X.nvme | syn | VS-07 | — | SMART TMT counters |
| X.hdd | VS-06 if SMR | VS-06 if CMR | syn: two writers | maker's SMR list |
| X.network | VS-15 weak | VS-37 | VS-15 line limit | iperf3, RSSI |
| X.power | VS-20 PPT 60 % | VS-20 default fans | all-core stress on half the threads | HWiNFO PPT %, Tctl |
| X.vrm | syn | syn | — | limit reasons |

### 3.7 Classifier states, tags and workloads

| State or tag | + | − | Near-miss (must stay quiet) |
|---|---|---|---|
| IDLE | VS-01 | every load | background single thread (`bg_spinner`) in VS-01 |
| CPU_1T | VS-28, VS-02 link phase | VS-24 (GPU-bound frames) | VS-26 50 fps spin cap; VS-19+VS-28 must read a CPU state (W6-F10) |
| CPU_ALL | VS-02, VS-20 | VS-10 | all-core stress on half the threads (run A §6) |
| GPU | VS-24, VS-08 | VS-28 | VS-31 encoder and stress-tool windows (W6-F11) |
| VRAM, spill, vram_full | VS-27, VS-09 | VS-08 | VS-10 host buffers (#84) |
| MEM, paging | VS-05 3 % | VS-37 | VS-05 12 % |
| COMMIT | VS-21 95 % | VS-37 | VS-21 85 % |
| MEM_BW | VS-11 16 threads, VS-10 | VS-08 | syn: a CPU-heavy game holding ≥ 85 % of VRAM (rule (i)) |
| DISK (HDD), stutter_disk | VS-06, VS-29 | VS-24 | VS-29 SSD game during the copy |
| DISK (NVMe) | VS-07 QD32 | VS-01 | VS-07 sequential read at rated speed |
| NET, wifi_degraded, wan_bound | VS-15 | VS-01 | VS-15 line-limited download |
| CAPPED, headroom | VS-25, VS-26 | VS-24 | VS-26 driver cap and 50 fps cap |
| vsync_quantised | VS-25 below 60 | VS-24 | VS-25 above 60 |
| thermal_limit, clock_deficit | VS-20 reduced fans | VS-20 maximum fans | VS-20 default fans |
| ppt_limit, probable_power_limit | VS-20 PPT | VS-01 | VS-20 default fans (thermal-bound) |
| x3d_misplaced | VS-28 unticked | VS-28 ticked | VS-22 High performance |
| ecore_misplaced, ccd_split_game | syn | syn | syn |
| GPU power, GPU thermal | VS-30 | VS-26 | VS-30 +10 % |
| offload, vram_taken, kv_growth, cpu_split, wrong_gpu | VS-10, VS-12, syn, VS-11, VS-18 | VS-08 | VS-08 host-visible buffers |
| generate, prefill, vram_bw | VS-08 | VS-01 | VS-10 |
| encoder_bound | VS-32, VS-31 OBS | VS-24 | VS-31 4K60 decode (VCN shares the class) |
| smr_cliff, nvme_thermal | VS-06 if SMR, syn | VS-06, VS-07 | — |
| vm_at_cap | VS-04 4 GB | VS-04 default | VS-04 page cache |
| air_link | VS-32 | VS-32 Ethernet | VS-32 cable with a Wi-Fi upload |
| render_cpu, render_gpu, render_hwenc | VS-14 | VS-24 | syn: a 3D editor outside the seed lists (W4-01 GAME false positive) |
| Workloads | GAME VS-24-31, BUILD VS-02, AI VS-08-13, RENDER VS-14, VR VS-32, VM VS-04 without `perfy run`, MEDIA VS-31 video | OTHER in VS-37 | GPU stress tool must not be GAME (VS-31) |
| Label confidence | every window: share of seconds whose dominant matches the condition, per class | | |

## 4. Ground truth and metrics

### 4.1 Definitions

- **Setup check** (inventory state): correct when its state (advised, ok, insufficient evidence, not applicable)
  matches the state the oracle derives from the ground-truth source. False positive: advised or warning while the
  source shows no problem. False negative: ok while the source shows the problem. Insufficient evidence is neither; it
  is counted as coverage (share of scenarios and PCs on which the check concluded).
- **Telemetry item**: correct when its state for the composed week matches the oracle (advised, information, early
  signal or absent) and its text contains the oracle's facts. False positive: advised, or information that asserts
  the finding, in a week whose ground truth lacks the condition. False negative: absent, or a weaker state, when the
  condition was induced and the documented evidence minimum was met. Wrong advice: right detection, with a step that
  the intervention shows does not help, a figure that fails section 4.2, or a statement the oracle forbids.
- **Classifier**: per window, the share of seconds in the expected state, dominant resource or tag against the oracle's
  minimum; the share of named wrong labels against its maximum. Negative windows count false-positive seconds.
- **Label confidence**: per confidence class, the share of seconds whose dominant resource matches the induced
  condition, over all corpus windows (W4-02's proposal).

Per-item cases the definitions above do not settle (the oracle applies these rules):

- D1: insufficient evidence on a board without facts is coverage, not a false negative; an Info "update" for a BIOS
  older than a release without a listed fix is a policy question (W5 C3), recorded and not scored.
- D4 and X.commit: a system-managed page file that Windows enlarged, with no refused allocation, makes information
  correct and a Warning a false positive; after the advised size is applied, a remaining Warning is wrong advice.
- D6 and X.hdd: SMR membership is decided by the maker's published list only; a model absent from it is unknown.
- D11: a slower long write whose source was slower (download, HDD copy) is a false positive; the oracle records the
  source.
- GAME.display: a cap the user set on purpose is a true detection; its raise-cap step is acceptable only as an option.
- GAME.disk and GAME.vram: naming a game installed on the SSD, or a holder that held under 2 GiB during the spill
  seconds, is wrong advice even when the detection is true.
- X.cooling: a Zen 4 or Zen 5 CPU at Tctl's limit with a clock loss under the stated share is correct as information
  and a false positive as advice.
- X.power: a second at both limits is correct only when the text names both.
- AI.vram: a title that says the model is larger than VRAM while its weights fit and the context drives the need is a
  wording false positive.
- BUILD.vmcap: a false positive when the guest's used memory (`free -m` without buff/cache) stays below the cap.

### 4.2 Gain and ceiling sentences: before-and-after on this PC

| Sentence | Item | Change | Measure | Pass rule |
|---|---|---|---|---|
| Bandwidth ratio (+25 % from 4800 to 6000 MT/s) | D2; AI.membw profile bound | VS-16 | bandwidth benchmark; CPU tokens/s; 720p fps; build time | measured bandwidth gain ≤ stated; workload gains recorded against it |
| No figure; "turn it off if a game runs worse" | D3 | VS-17 | fps of two titles | recorded; step kept or reworded |
| Up to F × g fps | GAME.display | VS-26 cap removed | uncapped fps, same scene | measured ≤ bound; useful if the bound's gain ≤ 2 × measured gain + 5 points |
| Up to min(1/(1 − x), refresh/fps) | GAME.gpu | VS-24 720p as the lighter-GPU-work stand-in | fps | measured ≤ bound |
| About 1-3 % more fps | GAME.gpupower | VS-30 +10 % | fps | within 0-5 % |
| 1/(1 − loss) | X.cooling | VS-20 maximum fans | effective clock, build time | measured ≤ bound |
| 1/((1 − x) + x/k) | BUILD.cpu, RENDER.cpu | VS-19 reversed: 6 to 16 cores | build and render time | measured ≤ bound |
| Saves at most the single-thread time | BUILD.link | VS-03 | build time | measured saving ≤ stated |
| Page-file size | D4 | VS-21 | the item's state | the Warning clears |
| Reservation size | D12 | VS-18 off | msinfo32 usable RAM | within 0.1 GiB |
| Token-rate estimates | AI.membw, AI.bandwidth | VS-08, VS-10, VS-16 | llama-bench tokens/s | direction as stated; within ±50 % (proposed) |
| VRAM class, RAM kit | AI.vram, GAME.vram, X.memory | VS-09, VS-27, VS-05 | runtime total; process peak; in-use peak | size ≥ need at the recorded context, and not from commit |

### 4.3 Acceptance level per confidence class

The class an item may show is the lower of its label confidence and its validation class, per platform (OD-05):

| Class | Detection | Advice | False alarms |
|---|---|---|---|
| High | readings within tolerance of an external instrument where one exists (V7 pair, GPU-Z, vendor page); ≥ 3 induced positives and ≥ 3 negatives (≥ 1 near-miss) agree with the oracle, over ≥ 2 days; every branch the item can show has an oracle fixture | applying the step on this PC removes the finding at the next evaluation, or vendor documentation where it cannot be applied; every figure passes 4.2 | none in the healthy week, none in volunteer weeks |
| Medium | ≥ 1 induced positive and ≥ 1 near-miss negative on a real PC agree; other branches by synthetic oracle fixtures | step from vendor or Microsoft documentation; unchecked figures labelled estimates | no false advised or warning item; ≤ 1 false information item, fixed |
| Low (unvalidated) | below Medium | — | shown as information only, with "not yet compared with a known answer on a real PC"; no warning, no purchase |

A class holds for the platform whose PCs produced the evidence (AMD desktop with Broker here); others start Low. These
counts express an evidence level, not an error rate: with no disagreement in n independent cases the 95 % upper bound of
the error rate is about 3/n (rule of three; Hanley and Lippman-Hand, JAMA 1983), so a claim of at most 10 % needs
about 30 agreeing cases per item.

## 5. False alarms on a healthy PC (VS-37)

1. **Configuration, day 0**, each point confirmed by an instrument and photographed or logged locally: BIOS at the
   vendor's newest release; EXPO on and stable (a memory stress test chosen by the owner passes); Re-Size BAR on
   (GPU-Z); X3D setup per AMD's guide (Balanced, chipset driver, Game Bar current); page file system-managed; machine
   PATH folders admin-only (icacls); integrated GPU off; drivers and Windows current. The SSD's 91 % fill and the HDD's
   stable CRC count are known conditions: the oracle lists them as expected items, not false alarms.
2. **Oracle before the week**: the expected state of every setup check and the expected information items (D6
   watching; D11 Low branch unless space is freed; X.commit or D4 information if commit pressure appears; X.power
   information).
3. **Use**: 7 days of the owner's normal use with the service and Broker; no scenario runs; a diary of activity types
   kept locally and never committed (AGENTS.md §8); one capture of the Advice page per day (local) to measure churn.
4. **Adjudication on day 7**: each item shown is expected, a false alarm, or a true finding not foreseen (counted as
   true after an instrument check); each text is checked against the oracle facts.
5. **Pass**: no false advised or warning item and no false purchase; at most one false information item per 10 items
   shown, each fixed or reworded; no item changes state more than once without a configuration change; the share of
   setup checks that concluded is reported.
6. **Reuse**: the week stays in the store for 30 days; after each Advice or classifier change in that period the
   relabel and the Advice are compared with the adjudicated list (no owner time). Scrubbed 3-5 min windows (idle,
   browsing, a game, a build) become committed negative fixtures.
7. **Run record** `docs/dev/runs/VAL-healthy-<date>.md` (setup, start UTC, ETA 7 days, end criteria, stop procedure),
   ETA in the conversation, notification at the end (AGENTS.md §12). Repeat after the Phase 3 fixes and on volunteer
   PCs.

Limits: one PC and one week show false alarms present on this configuration, not their absence elsewhere; the
default install has no Broker, so the items of W6-F16 stay silent there (section 6).

## 6. Meanwhile

| Item or text | Action until validated | Reason |
|---|---|---|
| D4 advised (Warning) | information | W6-F01: the size does not clear the trigger |
| D7 advised | information | W6-F02: a line limit is not told apart |
| D14 on rows without a default profile | remove; information elsewhere | W6-F03; never run on Intel |
| D11 Low branch (fill alone) | information | no slowdown measured (W1) |
| GAME.display set-refresh step and "runs at N Hz" | remove | W6-F06 |
| GAME.cpu1t frame-cap step | remove | W6-F06: can cut a 144 Hz display to 60 fps |
| GPU and VRAM purchases on laptops | remove | W6-F12 |
| GAME.gpu purchase | information note | W6-F13; bound unchecked (VS-24) |
| GAME.vram, RENDER.vram purchases and sizes | remove; free steps kept | spill signal never calibrated (W4-07) |
| VR items | information; VR.gpu ceiling removed | never observed; W6-F20, W6-F21 |
| AI.vram size, AI.membw and AI.bandwidth token rates | drop the figures | estimates never compared (W3) |
| AI.kvgrowth | information | premise unverified for llama.cpp (W3) |
| X.memory RAM kit size | drop the size | W6-F08 |
| X.cooling purchase and 1/(1 − loss) | information | W6-F18; VS-20 pending |
| X.power "not the cooling" | "a power or temperature limit" when `thermal_limit` also held | W6-F17 |
| BUILD.vmcap `.wslconfig` size line | information | W6-F19; guest page cache (W3) |
| CPU purchase bound on hybrid CPUs | drop the figure | E-cores counted as full threads (W3) |
| GAME.ecores ceiling | information | never run on Intel |
| "Perfy is confident: the readings behind this were clear." (words.rs:145) | validation-class wording | a coverage index, not correctness (W4-02) |
| X.cooling without Broker, X.vrm on AMD, GAME.gpupower on NVIDIA | "not measured on this PC" on Sensors & coverage | silence reads as no problem (W6-F07, W6-F16) |
| D1, D3, D5, D6, D8, D9, D10, D12, post-BIOS, X.commit, X.nvme, X.hdd (purchase with the SMR fact only), BUILD.link, BUILD.defender, GAME.vsync, GAME.disk, GAME.gpupower, RENDER.gpu, AI.wronggpu, AI.vramtaken, AI.cpusplit, X.power, X.vrm | keep | deterministic readings, information only, or reversible free steps |

Branches that never show (W6-F05, the stability watch, D7's Internet summary) need no change for users; the coverage
check of 2.5 lists them as unreachable.

## 7. Coverage: W5 gaps worth new rules first

New rules follow the same process: oracle scenarios first, shown as information until Medium.

| Rank | Gap (W5) | Value | Reads today | Validation on this PC | Effort |
|---|---|---|---|---|---|
| 1 | G-02 drive health: rises of SMART 5, 197, 198; NVMe critical warning, spare below threshold, media errors, wear ≥ 100 % | data loss; Backblaze: SMART 5 > 0 on about 42 % of drives one day before failure (W5 S35) | stored | negatives on both drives; positives synthetic from the NVMe log definition (the drive's own flags) | 2 d |
| 2 | G-01 System-log reader: WHEA 18/19/47, Kernel-Power 41, BugCheck 1001, Display 4101, Resource-Exhaustion | crashes; unblocks the watch, D4 and a GPU-timeout item | no (W6-F04) | VS-35; the 0x116 on record | 3-4 d + review |
| 3 | G-13 free space on the Windows volume | common (W5 S2); blocks page-file growth that D4 relies on | stored (`disk.fill`) | negative on this PC; positive synthetic (filling the SSD is a write test, DEC-108) | 0.5 d |
| 4 | G-04 NVML clock reasons and power limit; Intel paths | most PCs by the Steam survey cited in compatibility.md:25 | reasons stored | synthetic; OD-03 hardware | 1-2 d |
| 5 | G-07, G-08 power plan, mode and Energy saver on every PC; AC source on laptops | common on laptops (W5, inferred) | stored | plan and saver on this PC; laptops synthetic | 1-2 d |
| 6 | G-12 PCIe link below capability under load | 2-3.5 % (games) to about 25 % (content work) on an RTX 5090 (W5 S42, secondary) | stored | negative here (GPU-Z); positive synthetic | 1 d |
| 7 | G-15 Ethernet at 100 Mbit/s | occasional | stored (`net.link`) | needs a cable; force 100 Mbit/s in the adapter settings | 0.5 d |
| 8 | G-05 GPU cooling (hotspot to edge gap, fan at 0 rpm under load) | common (inferred); 110 °C junction is within AMD's spec (W5 S25) | stored (AMD, NVML) | reduced GPU fan curve in AMD Software | 1-2 d |

Deferred: G-03 (per-adapter process GPU use not stored), G-06 (attribution of background load, high false-alarm
risk), G-09 (the cause is usually in the game), G-10 and G-14 (new readings), G-11 (maintenance of version facts).

## 8. Sequencing, effort and decisions

### 8.1 Phases

| Phase | Weeks | Content | PC | Owner | Agent |
|---|---|---|---|---|---|
| P0 Contain | 1 | decisions; section 6 changes; W6-F12, F13, F15, F21, F22; refresh check of W6-F06; document checks (D1 rows, Intel figures, SMR list, AMD-SB-7033) | gates | 1.5 h | 4 d |
| P1 Oracle and harness | 1-3 | W6-N02 to N06; W6-F04, F06, F11 fixes; oracle files for VS-01 to VS-37; staged install of the new build after a diff review | gates, 1 staged batch | 2 h review | 14 d |
| P2 Scenarios | 3-5 | 3.1 (2 days), 3.2 (1 day), 3.3 (2 sessions), VS-32 if chosen; exports within 30 days; staged batch VAL-SETUP (VS-23, `numproc` if chosen) | 24 h | 12 h | 4 d |
| P3 Adjudicate and fix | 5-7 | adjudication; fixes of W6-F01, F02, F03, F08, F09, F10 and new findings; fixtures committed failing first; staged install | gates, 1 staged batch | 2 h | 10 d |
| P4 Healthy week | 7-8 | VS-37; VS-36 after it if chosen | 7 days | 2 h | 1.5 d |
| P5 Classes | 9 | validation classes in advisor.md; holds lifted for items at Medium; oracle suite in `cargo xtask check --full`; VAL-RESTORE batch | gates | 0.5 h | 2 d |
| P6 Other hardware | when decided | volunteer inventories and exports; Intel or NVIDIA sessions; VS-33, VS-34, VS-35 | — | per session | 3 d |

Totals for P0-P5: about 9 weeks, 24 h of PC time plus the healthy week, about 20 h of the owner's time (12 h of it at
the PC in P2), about 35 agent-days. Parallel tracks (AGENTS.md §5) shorten the calendar, not the effort.

### 8.2 Next steps

- **W6-N01** Section 6 changes and the validation-class wording (P0).
- **W6-N02** Rule-purpose list without thresholds, for the oracle author (P1).
- **W6-N03** Pipe request for the stored process rows of a range and `perfy export --trace` with the inventory
  snapshot as a fixture file; wire change, so a security review before it runs as the service (P1).
- **W6-N04** Replay with an injected inventory snapshot; oracle reader and comparator; week composition from recorded
  windows; the coverage check of 2.5 (P1).
- **W6-N05** HWiNFO pairs for the SoC voltage, the effective core clock and the thermal-throttling flag (P1).
- **W6-N06** `calibrate --accept` against the oracle instead of run A; automatic trim by the instrument's window
  (M10A-F05) (P1).
- **W6-N07** System-log reader (W6-F04), with a check of the System channel's read access for the service account
  *(unverified; `wevtutil gl System`)* and the fault tests of AGENTS.md §15 (P1).
- **W6-N08** Active refresh rate per display from `QueryDisplayConfig` (W6-F06) (P1).
- **W6-N09** Encoder and copy engines out of the GPU score (W6-F11) (P1).
- **W6-N10** Testing.md and traces README corrections (W6-F24) (P0).
- **W6-N11** Item 148 (SDK) before the PPT part of VS-20 (P2).
- **W6-N12** Fixes of W6-F01, F02, F03, F08, F09, F10 with their oracle tests (P3).

### 8.3 Decisions for the owner

- **OD-01 Meanwhile.** (a) leave the Advice as it is; (b) apply section 6; (c) hide every item below Medium.
  Recommendation: (b): it removes the unvalidated purchases and warnings and keeps the readings visible; about 2
  agent-days.
- **OD-02 Oracle author.** (a) the owner; (b) a separate agent session without access to the code, the owner approves;
  (c) the coding agents. Recommendation: (b); (c) is not independent.
- **OD-03 Hardware beyond this PC.** (a) synthetic only; (b) volunteers send redacted inventories and 10-min exports;
  (c) borrow or buy an Intel PC or laptop with an NVIDIA card; (d) a paid cloud NVIDIA session (NVML only), approved per
  session. Recommendation: (b), with (c) if one can be borrowed at no cost.
- **OD-04 Acceptance criterion.** (a) run B within 10 points of run A; (b) agreement with the oracle, repeatability as a
  second check. Recommendation: (b): run A's data is gone and repeatability does not show correctness.
- **OD-05 Confidence shown.** (a) as now; (b) the lower of label confidence and validation class; (c) validation class
  only. Recommendation: (b).
- **OD-06 D11 and DEC-108.** (a) keep DEC-108, D11 stays information; (b) one exception: two 40 GB sequential writes at
  two fill levels. Recommendation: (a): the remedy (free space) is harmless, and freeing the SSD below 65 % costs the
  owner hours.
- **OD-07 VR.** (a) one evening with the owner's headset; (b) VR items stay information without purchase.
  Recommendation: (a) if a headset is at hand.
- **OD-08 Getting windows out of the service.** (a) W6-N03; (b) a staged copy of the database per phase; (c) console-host
  recordings beside the service (no Broker data). Recommendation: (a): non-elevated once reviewed.
- **OD-09 Trace size.** (a) keep 1 MB, trim to 3-5 min and compose weeks in code; (b) 5 MB for scenario traces;
  (c) traces outside the repository. Recommendation: (a).
- **OD-10 Fix order.** (a) all Major defects before any scenario; (b) W6-F04, F06, F11 first, the others as failing
  tests. Recommendation: (b): each scenario then records the defect it judges.
- **OD-11 CPU limits while the SDK fails.** (a) wait for item 148; (b) validate the thermal parts with PawnIO Tctl now,
  the PPT parts after item 148. Recommendation: (b).
- **OD-12 New rules.** (a) none until validation ends; (b) section 7 ranks 1-3 in parallel, oracle first; (c) all
  eight. Recommendation: (b).
- **OD-13 Scenarios with risk.** (a) all, VS-33 included; (b) VS-20 and VS-21 with the stated limits, VS-33 left out;
  (c) none of them (synthetic). Recommendation: (b).

## Sources outside the repository

- Microsoft Learn, "GetFirmwareType function (winbase.h)" (as cited in W1).
- Intel default power limits: TechPowerUp and Igor's Lab (Core i9-12900K), Tom's Hardware (Core Ultra 9 285K), as
  cited in W1 (secondary).
- Backblaze SMART statistics and the NVMe SMART log fields, as cited in W5 (S35, S36).
- J. A. Hanley, A. Lippman-Hand, "If nothing goes wrong, is everything all right?", JAMA 249(13), 1983 (rule of
  three); not re-read.
- Tool behaviour named in the procedures (Testlimit options, llama.cpp log lines, diskspd `-w0`, HWiNFO columns) is
  *(unverified)* until the first run.

No instruction-like text was found in the repository files read for this part.
