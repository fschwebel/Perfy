# W7 Critic: objections to the advice reliability workshop (W1-W6)

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W7: the critic's verification and objections. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

Summary: 39 claims of W1-W6 were checked against the code at 7bfc3a5f (HEAD where marked) and the cited documents:
24 confirmed, 9 confirmed with a qualification, 5 wrong or contradicted by the cards' own evidence, 1 not verifiable
read-only. The largest gaps: following one item's step sustains or reverses another item (four chains verified),
the window prints estimates as "Upper bound of the gain", F06 cannot be observed on the reference PC (its display
offers 60 Hz only) and the planned fix reads the wrong display, and purchases on a PC with two discrete GPUs are
sized against the first card. W6's plan can find defects on one PC; it cannot support "High" or error rates. A
two-week first phase with existing tools (about 6 h of owner time, 7 agent-days) is proposed at the end.

Status: workshop part W7 (critic), read-only, 2026-11-22. Code read at 7bfc3a5f with `git show`; HEAD (items 395-399)
read where marked. Nothing built or run. Arithmetic is shown where an objection rests on it.

Abbreviations: ADV = `crates/perfy-analyze/src/advice/`; WR = ADV `workload_rules.rs`; RT = ADV `rules_tests.rs`;
RunA = `docs/dev/runs/M10-calibration-runA-2026-10-16.md`; other paths are under `crates/` unless they start with
`docs/`. Severity per docs/dev/report-style.md §6.

## 1. Claims verified

| # | Claim (part) | Verdict | Evidence |
|---|---|---|---|
| V01 | D4's advised initial size leaves the typical peak at or above the 90 % trigger; after the step D4 stays an advised Warning without a page-file step (W6-F01, W1 D4) | Confirmed | ADV rules.rs:2068 (ratio at the limit of the peak), 2173, 2246-2247, 2291-2298, 2344 (`!(advisable && recurs)`), 2393-2394 (Advised, Warning), 2479-2490 (`fixed_enough` drops the step). P/(R + 1.25(P − R)) ≥ 0.9 ⟺ P ≤ 1.8 R; 81.94 / (66.09 + 20.40) = 94.7 % |
| V02 | The D4 test asserts the absence of words no text contains (W6-F15) | Confirmed | RT:1408-1412; "fixed pagefile" occurs only in rules.rs:37 (doc comment) and perfy-collector advice_cmd.rs:2852 (comment) |
| V03 | `wan_bps` is never set; learned and 7-day PHY values are None; C = 0.6 × PHY; NET ON from 0.51 × PHY (W6-F02) | Confirmed in code; consequence overstated (C-11) | perfy-collector analytics.rs:147-167; perfy-analyze inventory.rs:452, 471; mapper.rs:739-740; score.rs:987-1003; tags.rs:1163-1191 |
| V04 | NET capacity falls back to the learned P99.9 (W1 D7) | Wrong (as W6 states) | mapper.rs:739 sets `learned_p999_bps: None` |
| V05 | D14 compares PL1 with base power on the 12900K, 245K, 265K, 285K rows; a test asserts Advised at 241/241 W (W6-F03) | Confirmed in code; Intel's default for the 12900K (PL1 = PL2 = 241 W) consistent with TechPowerUp (secondary; Intel's document not read) | ADV cpus.rs:350-367, 750, 757-759; cpu_rules.rs:797-806; cpu_rules_tests.rs:806-821 |
| V06 | `system_log: None`; the watch is not shown without a log; D2's step names the events (W6-F04) | Confirmed | perfy-collector advice_cmd.rs:1822; ADV watch.rs:565-567; rules.rs:1297-1303 |
| V07 | "The steps imply a watch, certain today" (W1 D2) | Wrong (as W6 states) | rules.rs:1297-1303 says Perfy cannot read the System log yet |
| V08 | `display.N.mode` is the EDID first detailed timing; `QueryDisplayConfig` is read without its refresh; the classifier and GAME texts take display 0 (W2, W6-F06) | Confirmed | perfy-collect inventory.rs:153-157; edid.rs:60-61; perfy-win display.rs:168-286 (no refresh read; primary first, 261-270); mapper.rs:918; WR:2201-2216 |
| V09 | GAME.cpu1t can tell a display running above its EDID-preferred rate to cap at that rate (W2) | Confirmed by reading | WR:2543-2556, 3407-3416 |
| V10 | The reference PC has "a 60 Hz display" (W6 §0) | Confirmed: it offers 60, 59.95 and 30 Hz only; the consequence for F06 is not drawn (C-03) | perfy-analyze tests/fixtures/advice/after-bios-flash.txt:6-11; docs/design/review-notes/live-audit-0.1.448-2026-11-01.md:197, 396-397 |
| V11 | The RAM need is 1.15 × the daily peak of max(commit, in-use) (W6-F08, W3) | Confirmed in code; the example PC never met the item's gate (C-06) | perfy-collector workload_cmd.rs:1399-1405; WR:217, 5403-5404 |
| V12 | Neither CPU state can be ON for 0.68 < u < 0.902 with u_core < 0.948 and q < 6.8; k > 2 gives CPU_1T 0; the frame verdict only excludes (W6-F10, W4-04) | Confirmed | score.rs:474-526; label.rs:720-750 |
| V13 | PDH `gpu.util` is the busiest engine of any class and enters g (W6-F11, W4-06) | Confirmed; analytics.md:307-310 states the opposite | perfy-collect providers/gpu.rs:21-25, 301-307; perfy-analyze signals.rs:259-272; score.rs:770-781 |
| V14 | No laptop test in the GPU and VRAM purchases (W6-F12) | Confirmed | laptop checks in WR only at 6134-6220 (X.cooling) and 6388 (X.nvme); none in ADV workload_render.rs |
| V15 | GAME.gpu's purchase gate cannot block a purchase when fps and refresh are known (W6-F13) | Confirmed | WR:3116-3129, 3216-3238 |
| V16 | S4c: the process held 10.9 of 17 GB (0.64), u_core 0.75 (W6-F09 correction of W3) | Confirmed; W3's "84.9 % against 85 %" is wrong | perfy-analyze tests/common/ai.rs:253-283 |
| V17 | `game_bar`, `power.mode`, `disk.N.nand` have no writer (W6-F05, W1 D5) | Confirmed at 7bfc3a5f; at HEAD the Game Bar installation is written (item 395), not its version | HEAD perfy-agent sources.rs:47-59, main.rs:133; no writer of the other two at HEAD (search) |
| V18 | One misplaced X3D second turns "placed" into advice (W6-F14) | Confirmed | WR:3348-3350 |
| V19 | X.power says "the power limit, not the cooling" for seconds also at the thermal limit, which X.cooling leaves out (W6-F17) | Confirmed | ADV workload_cpu.rs:588-597; WR:1310-1319 |
| V20 | The WSL cap is half the RAM whatever `.wslconfig` says (W6-F19) | Confirmed | mapper.rs:1617-1618 |
| V21 | VR seconds have no frame view; ties within 0.05 go by rank (W6-F20) | Confirmed | pipeline.rs:679-684; label.rs:351-352, 411-429 |
| V22 | No code calls `GetFirmwareType`; D3 says the boot mode is not reported (W6-F22) | Confirmed | search of `crates/` (no match); rules.rs:1834-1837 |
| V23 | NVML sends no power limit; one GPU prior row (W6-F07, W4-18) | Confirmed | perfy-agent nvidia.rs:35-50; perfy-analyze inventory.rs:174-178 |
| V24 | The Broker feature is Level 1000, off unless chosen (W6-F16, W4) | Confirmed | docs/design/architecture.md:1083 |
| V25 | boards.tsv: ASUS 661, MSI 348, Colorful 280, Maxsun 231, Supermicro 38, EVGA 12, NZXT 11; "current" ends 120 days after 2026-10-06, on 2027-02-03 (W1 D1) | Confirmed | perfy-analyze data/boards.tsv (count by vendor); ADV facts.rs:21 |
| V26 | The busiest thread goes to the row with the most CPU, not its owner (W4-04) | Confirmed | mapper.rs:14-18, 2002-2020 |
| V27 | BUILD.cpu detection High (W3) | Contradicted by the card's evidence: CPU_ALL dominant 28.6 % against ≥ 60 % expected | RunA:46-53 |
| V28 | X items take the mean label confidence of all labelled seconds; "Perfy is confident: the readings behind this were clear." (W3, W6 §6) | Confirmed | WR:5521-5528; ADV words.rs:145 |
| V29 | W5 counts: 38 D, 42 P, 26 M, 17 N of 123 | Confirmed arithmetic (per-area tally of §1-§14 equals §15); D is design-level (C-12) | W5 tables |
| V30 | Steam survey: Intel 52.6 % of CPUs, NVIDIA for all 15 most common GPUs (W5 G-04) | Confirmed as a repository citation only | docs/design/compatibility.md:25-26 |
| V31 | SMART 5, 197, 198 and the NVMe health fields are stored (W5 G-02, W6 §7) | Confirmed | perfy-model metrics.rs:628-640; perfy-collect providers/disk_health.rs |
| V32 | The store keeps 30 days of classifier input and the relabel recomputes it; the pipe serves the latest tick's process rows only (W6 §2.1) | Confirmed; the pipe also serves Timeline (labels, episodes, sessions, events of a range) and Advice at a time, which W6 does not use (C-09) | docs/design/analytics.md:697; perfy-collector relabel.rs:1-10; perfy-wire ui.rs:634-642 |
| V33 | A second PresentMon session beside Perfy's; Testlimit `-m`; diskspd `-w0` (W6 §3) | Not verifiable read-only (W6 marks them) | — |
| V34 | 24 h of PC time and 20 h of owner time (W6 §8.1) | Confirmed as sums (23.8 h; 20 h); VS-37's day-0 setup is not included (C-14) | W6 §3.1-3.4, §8.1 |
| V35 | NVMe throughput capacity and the pagefile disk are never set on live data (W4 key fact 4) | Confirmed | mapper.rs:727-729 |
| V36 | The `s` arm alone sets VRAM ON with spill while dedicated memory is not full (W2 GAME.vram) | Confirmed | score.rs:846-889 |
| V37 | The AR-06 fix works only when the EDID prefers the mode Windows runs (W2) | Confirmed; the review behind it took `display.0.mode` for the current mode | docs/design/review-notes/advice-review-0.2.4-2026-11-14.md:33 |
| V38 | X.power advice High (W3) | Contradicted by V19 and by W3's own "wrong cause, possible" | ADV workload_cpu.rs:588-597 |
| V39 | COMMIT "no positive observed" (W4-09) | Contradicted: X.commit fired on 12 % of 47 min of AI use | docs/design/review-notes/live-audit-0.1.798-2026-11-03.md:183-186 |

## 2. Objections, ranked by consequence

### C-01 Following one item's step sustains or reverses another item

- Target: W1-W3 cards (no interaction is examined); W6 §1, §3.6, §6.
- Objection: no part checks what the page shows after the user applies a step. Four chains, verified by reading:
  1. D4 to X.commit. After the advised custom size, D4 stays an advised Warning without a page-file step (V01).
     While D4 is advised, X.commit says "Apply the page file fix of the Commit pressure check" and lists D4 as a
     prerequisite (WR:5922-5928): it points to a step D4 no longer shows. X.memory says "Apply the fixes of the
     Commit pressure check" in the same state (WR:5664-5672).
  2. GAME.display to GAME.cpu1t (with F06). A user who sets 144 Hz as advised keeps `display.0.mode` at the EDID
     preferred 60 Hz. GAME.display keeps "Set the refresh rate to 144 Hz ... and runs at 60 Hz" (WR:2690-2706, at
     the refresh since 144 ≥ 0.95 × 60), and a CPU-bound game above 63 fps gets "Cap the frame rate at the display's
     60 Hz" (WR:2543-2556, 3407-3416). The page then contradicts itself.
  3. SoC alert to D2. After the alert's "run the memory at JEDEC" step, D2 advises the profile again; the excess
     appears only in a note (rules.rs:1436-1449). The step is replaced only after a stability-watch alert
     (rules.rs:1315-1331), which never runs (V06).
  4. D12 to the post-BIOS check. The integrated GPU turned off within 14 days of a flash gives "if you did not turn
     them off on purpose, turn them on again" (watch.rs:328-340); the check does not read D12. This sequence
     was seen (W1 D1 and D12).
- Evidence: as cited; the one existing test of a followed step asserts nothing (V02).
- Severity: Major (wrong advice after the user follows Perfy's own step).
- Proposed change: a "follow the advice" test set in perfy-analyze: for each advised item with a fixture, apply its
  step to the inventory (and to the telemetry where the step changes it), evaluate again, and assert that the item
  clears or reaches a stated state and that no other item reverses the step. The four chains go in first as
  failing tests (W6 P0; no hardware).

### C-02 The window prints estimates as upper bounds

- Target: W6 §4.2 and §6 ("keep" list); the gain types of W2 and W3.
- Objection: every `item.ceiling` is shown as "Upper bound of the gain: ..." (perfy/src/ui/pages/advice.rs:783-790).
  Several ceilings are estimates by their own text: VR.gpu's assumed 1.5× tier (WR:3676-3683), AI.membw's placement
  figures (WR:4716-4717), AI.bandwidth's "Estimated limit: about N tokens per second" (WR:4873-4887), GAME.gpupower's
  "about 1-3 %" taken from another card's review (ADV workload_gpu.rs:108-115). W6 §6 keeps GAME.gpupower and removes
  some figures, but not the label. No text tells the user that thresholds are provisional: a search of words.rs and
  pages/advice* for "provisional", "calibrat" and "not validated" finds nothing.
- Severity: Major (a stated bound on a purchase or a step that is not a bound).
- Proposed change: a gain kind on the item (bound, estimate, measured), printed as "Upper bound", "Estimate" or
  "Measured here"; estimates without a source go to the notes. Add to W6-N01.

### C-03 F06 cannot be observed on the reference PC, and the planned fix reads the wrong display

- Target: W6-F06, W6-N08, §3.3, §3.6 (GAME.display, GAME.vsync, GAME.cpu1t), §6.
- Objection:
  1. The reference display offers 60, 59.95 and 30 Hz only (V10). W6's day-0 check ("does Windows run the EDID
     preferred rate") always passes, and every branch above 60 Hz (set-refresh, the VRR guard of GAME.vsync, a cap at
     144) is unreachable here. W6's "29 items checkable" counts items, not these branches.
  2. W6-N08 reads the active refresh "per display", but the rules read `display.0` (mapper.rs:918; WR:2201-2216), the
     primary display (perfy-win display.rs:261-270). A game on a second display keeps the wrong period. A second
     4K 60 Hz display was connected on 2026-11-01 (live-audit-0.1.448:396-397).
  3. W6 §6 removes GAME.display's set-refresh step. The step is right in the case it was written for, a monitor left
     at a lower rate (W5 DSP1, Common); only the assertion "runs at N Hz" is unreliable.
- Severity: Major (the harmful step of W2 point 1 stays unvalidated; a fix that reads the primary display leaves the
  two-display case wrong).
- Proposed change: borrow a high-refresh VRR monitor for one sitting and run VS-25 and VS-26 on it, plus one run with
  the game on the second display; W6-N08 reads the refresh of the display that shows the game (the agent knows the
  foreground window) and falls back to display 0 with a note. Until then, word the set-refresh step as a check
  ("if Windows runs it at N Hz, set ...") instead of removing it; remove GAME.cpu1t's cap step as W6 proposes.

### C-04 Two discrete GPUs: purchases and estimates use the first card

- Target: W2, W3; W6 §3.5 (no multi-GPU class).
- Objection: `discrete_gpu()` returns the first discrete GPU by index (WR:1641-1652). At HEAD it gives the installed
  VRAM of GAME.vram (WR:3102), AI.membw (4618), AI.vram (4948), AI.vramtaken (5121) and RENDER.vram
  (workload_render.rs:312), and the GPU fact for bandwidth estimates (1673-1680). Item 396 names, in the device
  lines of the same items, the GPU with the most limiting or ON seconds (commit 0aef4659). On a PC whose second card
  runs the model or the game, an item can name card B and size against card A *(effect not run)*. The only
  two-GPU advice test pairs a discrete GPU with an integrated one (perfy-analyze tests/workload_advice.rs:1872-1891).
- Severity: Major (possible wrong purchase size; likelihood possible: AI users with two cards, a spare card kept
  for displays).
- Proposed change: size and estimate against the item's device; synthetic two-discrete-GPU fixtures for GAME.vram,
  AI.vram and AI.vramtaken; add "two discrete GPUs" and "two displays" rows to W6 §3.5.

### C-05 Confidence grades contradicted by the cards' own evidence

- Target: W3 BUILD.cpu, X.power, X.memory, X.commit; W1 D12, D1 post-BIOS; W4-09.
- Objection:
  - BUILD.cpu detection High: the only real build gave CPU_ALL dominant 28.6 % against ≥ 60 % expected (V27); W4-05
    rates CPU_ALL Medium for builds. Should be Medium.
  - X.power advice High: W3 itself lists "wrong cause, possible", and V19 confirms the text "not the cooling" for
    seconds at both limits; in run A S7 every second was at the thermal limit. Should be Medium (Low on AMD without
    the SDK).
  - X.memory detection High: the item was never observed, its stress filter misses a stress test inside WSL (W3), and
    the MEM thresholds were never exercised on an 8-16 GB PC (W4-08). Should be Medium.
  - D12 advice High: the card says the reclaimed RAM "matters only when RAM runs short". Should be Medium.
  - D1 post-BIOS advice High: the card lists a deliberate change read as a reset with a risky step, and C-01 item 4
    applies. Should be Medium.
  - X.commit: W3 High, W4-09 Medium "no positive"; a positive exists (V39). One value should be chosen.
  - Across the cards, "advice" grades mostly rate reversibility ("reversible", "information only", "harmless"), not
    whether the step removes the condition; W6 §6's "keep" list uses the same reason.
- Severity: Major (the grades feed W6 §6's keep list and OD-05's shown confidence).
- Proposed change: correct the six grades; replace the advice grade by two attributes, harm if wrong (none, low,
  cost, risk) and evidence that the step works (vendor document, measured here, none); W6 §6 decides on both.

### C-06 W6 severities depart from report-style §6

- Target: W6 §1.
- Objection: §6 defines Minor as "no direct path to harm, data loss or wrong advice". Six W6 Minor findings give wrong
  advice when they occur: F14 (X3D steps on one misplaced second), F17 (wrong cause stated), F18 (cooler purchase on
  CPUs outside the table or before Zen 4), F19 (a `.wslconfig` memory line when the file already sets one), F21
  (assumed 1.5× ceiling beside a purchase), F23 (a frame bound mixing games). Accepting a Major finding is the
  owner's decision (§6); rated Minor, they bypass it. F08 is rated Major on this PC's commit of 81.94 GB with
  18.9-35.1 GB available, but the item needs MEM ON on 6 days, which this PC never met (V11). When MEM is ON,
  in-use memory is capped near the RAM (total − available at 93-95 % or more), so it cannot size the need either;
  which measure errs more is not known.
- Severity: Major (rating, not code).
- Proposed change: rate F14, F17, F18, F19, F21 and F23 Major with "low harm" stated; F08 "Major, size error not
  measured"; keep W6 §6's hold of the kit size either way.

### C-07 The oracle is independent of the implementation, not of the design

- Target: W6 §2.2, §2.3, OD-02.
- Objection:
  1. GPU-bound truth "PresentMon GPU busy ≥ 0.9 × frame time" is Perfy's own frame verdict on the same source
     (label.rs:713, `FRAME_BOUND` 0.9; 731-733). Only the 720p arm is independent.
  2. The rule-purpose list comes from advisor.md, the design the code implements; a design error passes (for example
     analytics.md:307-310 on encoder saturation; −67 dBm as weak).
  3. Expected item states (advised, information, early signal) follow [P] evidence minimums and recurrence that the
     author may not read; the author either reads them or cannot set the states.
  4. Deny rules on `crates/**` and `**/golden/**` leave docs/design readable, with every threshold; only the
     worktree option separates.
  5. The expectations of §3.6-§3.7 were written by a code-reading agent and are not excluded from the author's inputs.
- Severity: Major (an oracle that shares a rule with the code confirms it).
- Proposed change: the oracle judges the condition (every positive with an intervention arm), the dominant resource
  and tags, and whether the remedy removes the condition; item states stay product policy, tested by unit tests;
  worktree separation only; W1-W6 and W6 §3.6-§3.7 excluded from the author's inputs.

### C-08 The sample sizes support defect discovery on one PC, not error rates or "High"

- Target: W6 §4.3, §5, P5, OD-05.
- Objection:
  1. With no disagreement in n cases, the 95 % upper bound of the error rate is 1 − 0.05^(1/n): 78 % for Medium's
     1 + 1 cases, 39 % for High's 3 + 3, 63 % for 3 positives alone.
  2. Repeated windows on one PC, one game and one driver are not independent samples of users' PCs; "a class holds
     for the platform (AMD desktop with Broker)" generalises one PC to a platform.
  3. Seconds of a window are correlated (5 s centred median and hysteresis, pipeline.rs:241-257); the unit of the
     label-confidence metric should be the window (a few dozen in the corpus), not the second.
  4. §3.6 gives most items one positive run, so High is out of reach in P2; P5's "holds lifted at Medium" is the
     rule that applies, and it lifts a purchase hold on one positive and one negative.
  5. The healthy week counts an item not shown as passed even when its workload did not reach its evidence minimum.
- Severity: Major (a "High" on the page would read as a reliability the evidence does not give).
- Proposed change: user-facing wording by evidence ("compared with a known answer: N cases on 1 PC") instead of
  High, Medium, Low; exact binomial intervals per item in the run record; purchase holds stay until a second PC
  (OD-03) agrees; the healthy-week report marks each item "exercised" or "not exercised".

### C-09 The plan delays all ground truth behind a harness; existing tools suffice for a first phase

- Target: W6 §2.5, §8.1 P1, OD-08, OD-10, §3.1-§3.4.
- Objection: P1 (14 agent-days, a wire change with its security review, a staged install, the System-log reader)
  comes before any scenario. For a phase shorter than the 30-day retention the existing path gives the same
  comparison: scenario marks and `perfy export` CSV with labels (docs/dev/testing.md:503-517), the pipe's Timeline
  and Advice requests (V32), and the relabel of stored seconds after a classifier change (relabel.rs:1-10).
  Committed fixtures are needed for regression only for windows that showed a defect, and console-host recordings
  (OD-08 c) serve every window that needs no Broker data, which is the default install's configuration. F04 is a
  new feature (W6 §7: 3-4 d and a review) that only VS-35 needs.
- Could be dropped or deferred: VS-02's sccache runs and VS-03 (the effect of a compiler cache or a linker is the
  tool's claim; rust-lld was measured once, PROGRESS row 270); VS-13 reduced to one load log (KV size at load);
  VS-14's repetition on 3 days (recurrence is arithmetic covered by unit tests); VS-33, VS-34, VS-36; N06's rewrite
  (`calibrate`'s expectations can take the oracle file).
- Cost: P0-P5 cost about 3.5 times the owner time and 5 times the agent effort of containment plus the phase of
  section 3, and end at Medium on one PC (C-08 item 4).
- Severity: Major (decision on the plan).
- Proposed change: section 3; W6-N03 and N04 after it, for the windows that showed defects; F04 moved to the
  coverage track (W6 §7 rank 2).

### C-10 Configurations that users run and the plan does not exercise

- Target: W6 §3, §5, OD-03.
- Objection:
  - Default install: the Broker is off (V24). The healthy week runs with it, so the default path (the plateau rule,
    X.cooling, X.power, D2's SoC alert and D14 without input) gets no false-alarm data.
  - Small RAM: MEM ON needs available memory at about 5-7 % of the RAM (W4-08); every memory scenario runs on 64 GB.
  - High refresh, VRR, two displays: C-03. Two discrete GPUs: C-04.
  - NVIDIA: all 15 most common GPUs of the survey the project cites (V30); W6 relies on volunteers.
- Severity: Major (validation of a configuration few users have).
- Proposed change: two or three days of the healthy week with the PerfyBroker service stopped; VS-05 and VS-21 with
  the RAM limited to 16 GB (System Configuration, Boot, Maximum memory, or BCDEdit `truncatememory`: Microsoft Learn,
  not re-read); OD-03 option (e): a used NVIDIA card in the reference PC, one variable changed.

### C-11 Two consequences stated beyond the evidence

- Target: W6-F02 (W1 D7, W4-12, W4-25), W6-F08.
- Objection: F02's code facts hold (V03). With C = 0.6 × PHY, NET ON needs ramp(u, .70, .95) ≥ 0.6, so
  throughput ≥ 0.85 × 0.6 × PHY = 0.51 × PHY. An Internet-limited transfer reaches NET ON only when the line uses
  at least half the PHY rate, where the radio is close to its usable rate *(the usable share of the PHY rate is
  unverified)*. The verified effects are false negatives (the PHY-drop arm cannot fire; light traffic never ON) and
  an unreachable summary; a false "weak link" from a line limit is possible on fast lines, not likely. F08: C-06.
- Severity: Minor.
- Proposed change: rank F02 below F01, F06 and F11 and describe it as a missed-detection defect; keep the D7 hold
  (information costs nothing).

### C-12 W5: "D" is design-level, and the ranking rests mostly on inference

- Target: W5 §15-§16; W6 §7.
- Objection: entries mapped D whose code path is defective or never exercised: DSP1 and DSP3 (F06), NET1 (F02,
  W4-25), CPU7 (F10), GPU2 (spill onset without evidence, W4-07), AI4 (the KV cache is allocated at load, W3), AI7
  (an unload step inside D4 and GAME.vram, not a detection), STO3 (D11 detection Low, NAND key not written), CPU6
  (group means, never run on Intel), FW7 (needs the SDK, failing since 2026-11-05). With code checks D falls from 38
  to 28 or fewer. By the first tag of each commonness cell, 71 of 123 entries rest on [inf], 48 on [doc], 4 on [unv];
  all 47 sources are search excerpts, secondary, "as cited" or not re-read (W5 source list).
- Severity: Minor.
- Proposed change: split D into "D (code checked)" and "D (design)"; label the W5 §16 and W6 §7 rankings as
  judgement; read one full source for the commonness of each of the top five gaps.

### C-13 Coverage ranking: the largest platform gap can never leave "information"

- Target: W6 §7, OD-03, OD-12.
- Objection: G-04 (NVIDIA and Intel limit sources) concerns most users (V30), reads series already stored (NVML clock
  event reasons, nvidia.rs:45) and costs 1-2 d. Under W6's rule "information until Medium", a rule that cannot be
  exercised on this PC stays information without end. G-01 sits in P1 as a defect fix (F04) although it is the
  feature of rank 2.
- Severity: Minor.
- Proposed change: rank G-04 with G-01 and G-02 and tie it to the OD-03 hardware decision; move F04 to the coverage
  track.

### C-14 Order of steps inside W6

- Target: W6 §1, §5, §8.1.
- Objection: F11 is "failing test (VS-31)" in §1 but fixed in P1 before P2's VS-31 (OD-10 b). F06 is "fix first only
  if the day-0 check fails" (it cannot fail here, C-03) but fixed in P1 unconditionally. The healthy week (P4) comes
  after the P3 fixes it should provide negatives for, while the store already holds 30 days of ordinary use (V32).
  VS-37's day 0 (newest BIOS, a memory stress test passing, current drivers) is not in the 2 h owner estimate.
- Severity: Minor.
- Proposed change: record F11's failing state with a synthetic trace that sets the overall utilisation (F13b lacks
  it, W4-06); review the stored 30 days now (section 3, W7-N04); add the day-0 time to the estimate.

### C-15 Data and code that age

- Target: W1 weakest point 1; W6 P0, §4.3; W6-F05.
- Objection: boards.tsv is as of 2026-10-06 and stops confirming "current" on 2027-02-03 (V25); the Intel table is
  offline knowledge; the SMR list holds 9 models; the OEM tool minimums are as of 2026-10-06. W6 checks them once in
  P0, with no refresh date. A validation class has no expiry when a rule's thresholds, its classifier inputs or its
  facts change; the classifier went from version 6 to 16 after run A (W4 §E). W6 read 7bfc3a5f: at HEAD the Game Bar
  installation is read (V17), so F05's Game Bar part and W1's D5 card are out of date; its version, which AMD's guide
  names (W5 C4), is still not read.
- Severity: Minor.
- Proposed change: a dated facts-refresh item before 2027-02-03; a class returns to "not compared" when the rule or
  its inputs change outside the committed oracle fixtures; re-baseline W6 on HEAD.

### C-16 Laptops on battery

- Target: W6 §6, §3.5.
- Objection: a Battery Boost cap at 30 fps reads CAPPED, and GAME.display then advises raising the cap (W5 R2); GAME
  items do not separate battery seconds (W5 G-08). W6 §6 holds only the purchases on laptops (F12).
- Severity: Minor (possible; wrong step on laptops gaming on battery).
- Proposed change: on a laptop, GAME.display's cap step only for capped seconds on AC power, otherwise a note; a
  synthetic laptop-on-battery fixture in §3.5.

### C-17 W6 §6 (meanwhile): missing changes and one hold too broad

- Target: W6 §6, OD-01.
- Objection and proposed change:
  - Missing: D2's warranty sentence (W5 C2; X.power's PBO note has one); no "turn Re-Size BAR off again" step on
    Intel Arc, which needs it on (W5 C5); the gain kind (C-02); the four chains (C-01); "not checked on this PC" on
    the Advice page itself, where the reader looks, not only on Sensors & coverage.
  - Too broad: D4 Warning to information in every case. With the page file off, the commit limit is the RAM and
    "turn it on" is right; hold only the size branch, or fix F01 by sizing the initial size so that the typical peak
    stays below the trigger (I > P/0.9 − R plus a margin: at least 24 GiB instead of 19 GiB in W6's example).
  - D14: fill the 12900K and Core Ultra 200S rows from Intel's documents (P0's document check) rather than remove
    them.
  - GAME.display's set-refresh step: C-03 item 3.
  - Agreed without change: GPU and VRAM purchases off on laptops; GAME.vram, RENDER.vram, X.memory and AI sizes
    dropped; GAME.cpu1t's cap step removed; VR.gpu's ceiling removed; X.power's wording; the certainty sentence.
- Severity: Minor.

### C-18 Non-English Windows (no objection to the cards)

- Target: brief item 3.
- Observation: the readings checked are locale-independent: PDH counters by English name (perfy-win pdh.rs:3, 522),
  power plans mapped from GUIDs to fixed names (perfy-collect inventory_platform.rs:517-527), D8 by SID. The advice
  texts name English menu paths; the future System-log reader (W6-N07) must match provider and event ID, never
  message text.
- Severity: Info.

## 3. Proposed smaller first phase

Aim: remove the high-harm outputs now, then obtain independent ground truth for the classifier states and tags that
feed the remaining GAME, AI and commit items, spending the owner's hours only where the owner is needed (playing,
reboots, adjudication).

| Step | Content | Owner | Agent | PC |
|---|---|---|---|---|
| W7-N01 | Decisions: OD-01 (b) amended by C-17; OD-02 (b) with a worktree; OD-05 evidence wording (C-08); OD-08 (c) for this phase | 0.5 h | — | — |
| W7-N02 | Containment: W6 §6 as amended (C-02, C-03 item 3, C-17); F12 through `is_laptop`; F15's tests replaced | — | 2 d | gates |
| W7-N03 | Follow-the-advice tests (C-01): the four chains as failing tests, then F01's size and X.commit's chained step fixed | — | 1.5 d | gates |
| W7-N04 | Stored-period review: the current Advice and the labels of recent known sessions through the pipe's Advice and Timeline requests; the owner marks each item expected, false, or true and not foreseen | 1 h | 0.5 d | — |
| W7-N05 | Oracle files for 12 windows by a separate session in an oracle-only worktree, under C-07's rules | 0.5 h (review) | 1 d | — |
| W7-N06 | Agent-run windows with scenario marks and `perfy export`: VS-01, VS-07, VS-08 to VS-12 (owner picks models), VS-31; VS-21 at 95 % and 85 %, then at D4's size (the owner sets the page file and reboots twice) | 0.7 h | 0.5 d | 3.5 h |
| W7-N07 | One sitting with a PresentMon CSV: VS-24, VS-25, VS-26 (one game), VS-27, VS-28 ticked and unticked, VS-30; if a high-refresh VRR monitor can be borrowed at no cost, VS-25 and VS-26 on it and one run on the second display (+40 min) | 2.5 h | — | 2.5 h |
| W7-N08 | Readout: agreement per window and per state or tag from the export and the Timeline; disagreements classified (W6 §2.4); the F06 and F11 fixes checked on the same windows by the relabel within 30 days; decision on W6 P1-P5 | 0.5 h | 1.5 d | — |

Totals: about 5.7 h of owner time (6.4 h with the borrowed monitor), 7 agent-days plus gates, 6 h of PC time, two
weeks. W6 P0-P5: 20 h, 35 agent-days, 24 h, 9 weeks.

What it gives: every purchase, warning and harmful step of W6 §6 (as amended) contained before any measurement; a
first false-alarm list from 30 days of real use; per-window truth with an intervention arm (resolution, cap, model
size, page-file size) for GPU, CPU_1T, CAPPED, `vsync_quantised`, VRAM and `spill`, `offload`, `vram_taken`, MEM_BW,
COMMIT, the GPU power tag, `x3d_misplaced` and encoder load (F11); F01 shown on hardware; a measured basis for the
decision on W6's later phases. A proposed exit rule: if the dominant resource and the named tags agree with the
oracle in at least 10 of the 12 windows, continue with W6 P2's BIOS day and P4; otherwise fix the classifier first
and repeat W7-N06 and N07.

What it leaves out: the BIOS-day scenarios (VS-16 to VS-20, VS-22, VS-23), builds, renders, network, VR, the fault
week, the System-log reader and the trace harness. No purchase hold is lifted on this phase's results (C-08).

## Sources outside the repository

- TechPowerUp, "Intel Core i9-12900K Alder Lake Tested at Various Power Limits" (search result, 2026-11-22): stock
  PL1 = PL2 = 241 W; secondary, Intel's document not read.
- Microsoft Learn, BCDEdit `/set` (`truncatememory`) and System Configuration's Maximum memory: not re-read.

No instruction-like text was found in the repository files, the workshop parts or the search results read for this
part.
