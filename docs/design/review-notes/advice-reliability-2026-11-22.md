# Advice reliability report

Summary: the Advice reports Perfy's readings reliably, but none of its 51 items has been compared with a known answer
on a real PC, and code reading at 0e42fc1b finds 30 defects (21 Major), among them a page-file size that never clears
its own warning and a frame-cap step that can cut a high-refresh display to 60 fps. Recommended: contain purchases,
figures and harmful steps now, then a two-week first validation phase (about 6 h of the owner's time) before W6's plan.
Decided (DEC-247): the wrong steps and figures are fixed or removed, and only the VRAM purchase of two items is held.

Status: final report of the advice reliability workshop (judge), 2026-11-22; section 7's decisions are recorded in
DEC-247, with RD-02, RD-03, RD-06 and RD-11 open. Where a ruling in this report corrects a workshop part (W1-W7), this
report prevails.

As of: 2026-11-22 (code at main 0e42fc1b; the workshop parts read 7bfc3a5f; evidence from the repository's run
records and review notes; nothing built, tested or run).

Inputs: [W1 setup checks](advice-reliability-2026-11-22/W1-setup-checks.md),
[W2 GAME, VR, RENDER](advice-reliability-2026-11-22/W2-game-vr-render.md),
[W3 BUILD, AI, X](advice-reliability-2026-11-22/W3-build-ai-x.md),
[W4 classifier](advice-reliability-2026-11-22/W4-classifier.md),
[W5 coverage](advice-reliability-2026-11-22/W5-coverage.md),
[W6 validation plan](advice-reliability-2026-11-22/W6-validation-plan.md),
[W7 critic](advice-reliability-2026-11-22/W7-critic.md).

Abbreviations: ADV = `crates/perfy-analyze/src/advice/`; WR = ADV `workload_rules.rs`; RunA =
`docs/dev/runs/M10-calibration-runA-2026-10-16.md`; "this PC" = the development PC (a 16-core AMD processor with
V-Cache on one of two CCDs, an AMD graphics card with 16 GiB, 64 GB DDR5, one NVMe SSD, one HDD, a display offering 60, 59.95
and 30 Hz; the Ryzen Master SDK fails beside AMD Software, PROGRESS item 148). File names without a
folder: advice files (rules*.rs, cpu_rules*.rs, cpus.rs, facts.rs, ssd.rs, watch.rs, words.rs, workload_*.rs) are in
ADV, the others (score.rs, label.rs, mapper.rs, pipeline.rs, signals.rs, tags.rs, workload.rs, inventory.rs) in
`crates/perfy-analyze/src/`; a crate name before a file means `crates/<crate>/src/`; `*.md` design documents are in
`docs/design/`, testing.md in `docs/dev/`; "live audit <version>" is
`docs/design/review-notes/live-audit-<version>-*.md`.

## 1. The answer

### 1.1 Per group

- **Overall.** Reliable as a record of what the PC reports (settings, counters, versions); not yet reliable as a
  diagnosis of the cause or as a buying guide. Final grades (1.2): detection High 3, Medium 24, Low 23, None 1; advice
  High 3, Medium 38, Low 10. No grade rests on a comparison with a known answer; the High grades rest on exact
  readings and documented steps.
- **Setup checks (D1-D14, post-BIOS check, stability watch, SoC alert; 17 items).** The strongest group: most read a
  setting, a counter or an access list exactly. Limits: the facts reach 7 board vendors, 3 PC makers and one AMD
  microcode family, and stop confirming a current BIOS on 2027-02-03 (REL-F29); D4's advised page-file size does not
  clear its own trigger (REL-F01); D14 compares PL1 with the wrong Intel figure (REL-F09); the stability watch cannot
  run (REL-F10); D7 cannot tell a weak link from a line limit (REL-F17). The owner can act on D1, D2, D3, D5, D6, D8,
  D9 and D12 as statements of the PC's settings; D4's size, D7 and D14 should not be acted on until fixed.
- **GAME, VR and RENDER (15 items).** Not validated. On this PC at 60 Hz the GPU-bound and capped states each agreed
  with one hand-trimmed benchmark window (RunA S3a, S3b, version 6); four of five real-data contacts found a defect
  (W2). The refresh rate is the monitor's preferred timing, not the rate Windows runs, so GAME.cpu1t can advise a
  60 fps cap on a 144 Hz display (REL-F02); GPU and VRAM purchases are offered on laptops (REL-F03); VR and RENDER
  never ran on a real session. The free steps are reasonable to try; the purchases, the gain figures and the frame-cap
  step are not reliable.
- **BUILD, AI and whole-PC (X) items (19 items).** The controlled data is one 42 s build (RunA S2) and about one hour
  of AI sessions, labelled by older classifier versions; six items have shown on real use without a known answer
  (BUILD.link, BUILD.vmcap, AI.vram, AI.vramtaken, X.commit, X.power: W3). Every size and bound behind a purchase
  (RAM kit, VRAM class, CPU and cooler bounds) is a proxy never compared with an outcome; the RAM kit is sized from
  commit, which reached 81.94 GB on this PC while 18.9-35.1 GB stayed available (advisor.md:54; REL-F06). X.commit
  inherits D4's defect; X.power names the power limit when the temperature limit also held (REL-F15); X.cooling,
  X.power and X.vrm show nothing on the default install, which has no Broker. The information items can be read as
  measurements; every size and purchase should be held.
- **Classifier (workload, states, tags, dominant limiter).** It decides which rule sees each second, so it bounds
  every workload item. Its one calibration (RunA, version 6) met 7 of 12 expectations and kept all 13 thresholds
  provisional; versions 7-16 followed and the run's data is gone (W4 key fact 6). Verified structural defects: encoder
  load counts as GPU load (REL-F05), CPU limits are missed in a band of total CPU use (REL-F11), VR seconds have no
  frame verdict (REL-F21), and the refresh source (REL-F02). The confidence class measures coverage and margin, not
  correctness (the S4c offload read High and wrong before #84, by reading, W4-02). Agreement with an independent oracle
  should be measured before harnesses are built or holds lifted.

### 1.2 Final grades per item

Grade rule. Detection: **High** = exact reading with no known false path, or agreement with an external reference
observed; **Medium** = direct readings with provisional thresholds or known false paths in stated conditions, observed
at least in part on a real PC; **Low** = inferred, never observed on its target hardware or workload, or a verified
defect in its common case; **None** = cannot fire on the installed product. Advice: **High** = the step removes the
condition by construction or by vendor documentation, with no unverified figure; **Medium** = a documented or standard
step whose benefit was not measured, or a figure that is an unverified bound or estimate; **Low** = a step or figure
wrong in a reachable case, or resting on an unverified premise. Harm if wrong: none (information), low (free and
reversible), cost (a purchase), risk (stability, data, or a performance loss).

| Item | Detection | Advice | Harm if wrong | Reasons (defects in §3) |
|---|---|---|---|---|
| D1 BIOS update | Medium | Medium | risk | exact where a fact exists; facts reach few vendors (REL-F29); Info update without a listed fix (RD-10) |
| D1 post-BIOS check | Medium | Medium | risk | a deliberate change reads as a reset (W1); REL-F23 |
| D2 memory profile | Medium | Medium | risk | rating from part numbers, never checked against SPD; REL-F27; watch absent (REL-F10) |
| D2 stability watch | None | Medium | risk | no System-log input (REL-F10) |
| D2 SoC voltage alert | Low | Medium | risk | SDK value never compared with HWiNFO; absent without the Broker; REL-F14 |
| D3 Resizable BAR | Medium | Medium | low | High for "BAR below VRAM"; cards without support advised; REL-F13, REL-F26 |
| D4 commit pressure | Medium | Low | risk | REL-F01 |
| D5 X3D setup | Medium | Medium | low | Game Bar installation read since item 395, its version not (REL-F25); parking never measured |
| D6 SATA link, SMR | High (CRC), Low (SMR) | Medium | low | SMR list of 9 models; contradictory SMR status of this PC's HDD (REL-F30) |
| D7 network link | Low | Medium | low | REL-F17 |
| D8 PATH folders | High | High | low | deterministic descriptor read; one real positive (live audit 0.1.228, as cited in W1) |
| D9 slot population | Medium (High on MSI AM5) | High (one channel), Medium (preferred slots) | low | other boards' locator forms unverified |
| D10 OEM update tool | Low | Medium | low | never run on OEM hardware |
| D11 SSD fill | Low | Medium | low | write source not recorded; QLC key never written (REL-F25) |
| D12 iGPU memory | Medium | Medium | low | the reclaimed RAM matters only when RAM runs short (C-05) |
| D13 hybrid setup | Medium | Low | low | `power.mode` never written (REL-F25); benefit unverified |
| D14 power limits | Low | Low | cost | REL-F09; never run on Intel hardware |
| GAME.display | Medium at 60 Hz, Low otherwise | Low | low | REL-F02, REL-F16, REL-F20 |
| GAME.vsync | Medium | Medium | cost | no real positive; display purchase when no VRR is advertised |
| GAME.vram | Low | Medium (steps), Low (size) | cost | spill onset without evidence; the spill arm alone sets VRAM ON (score.rs:846-889) |
| GAME.gpu | Medium | Medium; Low on laptops | cost | REL-F03, REL-F05, REL-F24 |
| GAME.cpu1t | Low | Low | risk | REL-F02, REL-F11, REL-F18; its one real contact was a false positive (DEC-150) |
| GAME.disk | Medium | Medium | low | DISK wins ties over GPU; background HDD reads count (W2) |
| GAME.ecores | Low | Low | low | never run on Intel; group means cannot place the main thread |
| GAME.gpupower | Medium (this card), None (NVIDIA) | Medium (information), Low (figure) | none | REL-F04 |
| VR.encoder | Low | Medium | low | never on a real stream; REL-F05 |
| VR.gpu | Low | Low | cost | REL-F12, REL-F21, REL-F03 |
| VR.airlink | Low | Medium | low | NET ON may not separate a constrained network (W2) |
| VR.gpupower | Low | Medium | none | VR never recorded |
| RENDER.cpu | Low | Medium | cost | RENDER workload never observed |
| RENDER.gpu | Low | High | none | information only |
| RENDER.vram | Low | Medium | cost | REL-F03 |
| BUILD.defender | Medium | Medium | low | Dev Drive leaves tools on C: scanned (Microsoft Learn, as cited in W3) |
| BUILD.link | Medium | Medium | low | Rust steps measured once (PROGRESS item 270) |
| BUILD.cpu | Medium | Low | cost | RunA S2 CPU_ALL 28.6 % against ≥ 60 %; cache step; bound overstates on hybrids |
| BUILD.vmcap | Medium (Windows build), Low (WSL build) | Medium; Low (cap size) | low | REL-F19 |
| AI.membw | Low | Medium (steps), Low (figures) | low | MEM_BW missed the one real partial offload (W6-F09); REL-F04 |
| AI.vram | Medium | Medium (steps), Low (size) | cost | REL-F07 |
| AI.bandwidth | Low | Medium (information), Low (figure) | none | memory-activity source differs by vendor |
| AI.wronggpu | Medium | Medium | low | never observed |
| AI.vramtaken | Medium | Medium | low | its one real case is now a correct negative (W3) |
| AI.kvgrowth | Low | Medium | low | premise unverified for llama.cpp runtimes |
| AI.cpusplit | Medium | Low | none | hint without a measured benefit |
| X.memory | Medium | Medium (steps), Low (kit) | cost | REL-F06; never observed |
| X.commit | High | Low | risk | direct counter with a real positive (live audit 0.1.798, LV-12); REL-F01 |
| X.cooling | Medium with the Broker, None without | Medium (steps), Low (purchase) | cost | REL-F08 |
| X.nvme | Low | Medium | low | thermal counters vary by drive |
| X.hdd | Low | Medium | cost | never observed |
| X.network | Low | Medium | low | REL-F17 |
| X.power | Low | Medium | none | REL-F15; SDK failing here; Intel paths never on hardware |
| X.vrm | Low (Intel), None (AMD) | Medium | low | never run on Intel hardware |

### 1.3 Classifier grades

| State, tag or function | Detection | Feeds | Reason |
|---|---|---|---|
| Workload detection | Medium (GAME, BUILD, AI on this PC); Low (VR, RENDER, MEDIA, VM, PCs without a discrete GPU) | every workload item | no GAME without a discrete GPU or with the game's own 3D use below 0.30 (workload.rs:1232-1276, 1378-1380); VR, RENDER, MEDIA and VM never observed (W4-01) |
| Dominant limiter, tie order, frame verdict | Medium | GAME.gpu, GAME.cpu1t, VR.gpu, BUILD.*, AI.vram | tie order [P]; the verdict only excludes (label.rs:720-750) |
| Confidence class | Low as a measure of correctness | every item's certainty line | coverage × margin index (label.rs:760-804) |
| IDLE | High | all | S1 97.3 % (RunA) |
| CPU_1T | Medium (many cores, with frames); Low (≤ 8 cores or no frames) | GAME.cpu1t, BUILD.link, GAME.ecores | REL-F11 |
| CPU_ALL | High (sustained), Medium (builds) | BUILD.cpu, RENDER.cpu, X.cooling, X.power | S7 100 %, S2 28.6 % (RunA) |
| GPU | High (this card, games with frames); Medium elsewhere | GAME.gpu, VR.gpu, AI.bandwidth | REL-F05 |
| VRAM, spill, vram_full | Medium (LLM offload); Low (games) | GAME.vram, AI.vram, RENDER.vram | spill onset P6 has no evidence (W4 §E) |
| MEM | High (severe), Medium (moderate) | X.memory, BUILD.vmcap | one S5 run on 64 GB; never exercised on 8-16 GB |
| COMMIT | High | X.commit, BUILD.vmcap | counter; real positive (live audit 0.1.798) |
| MEM_BW | Low | AI.membw, AI.bandwidth | missed the real partial offload (W6-F09) |
| DISK | High (HDD), Medium (NVMe, SSD) | GAME.disk, X.hdd, X.nvme | NVMe capacity term never set (mapper.rs:727-729) |
| NET | Medium (LAN), Low (line limits) | VR.airlink, X.network | REL-F17 |
| CAPPED, vsync_quantised | High at 60 Hz on this PC; Low at other rates | GAME.display, GAME.gpu, GAME.vsync | REL-F02 |
| thermal_limit, clock_deficit | High with the Broker; None without | X.cooling | Broker off by default (architecture.md:1083) |
| ppt_limit, probable_power_limit | Medium (AMD with Broker and SDK); Low otherwise | X.power | SDK failing here (item 148) |
| pl1, pl2, current, prochot | Low | X.power, X.vrm | never on Intel hardware |
| tdc, edc, wan_bound, retrans | None | X.cooling exclusion, X.network | inputs never filled (W4 key fact 4) |
| x3d_misplaced | Low | GAME.cpu1t | never observed; REL-F18 |
| ecore_misplaced, ccd_split_game | Low | GAME.ecores | synthetic only |
| GPU power, GPU thermal | High (this card); None (NVIDIA, AMD cards outside the prior) | GAME.gpupower, VR.gpupower | tag confirmed after #79 (live audit 0.1.798) |
| offload | Medium | AI.membw, AI tags | RunA S4, S4c |
| vram_taken, kv_growth, cpu_split, wrong_gpu, generate, vram_bw | Low | AI items | never observed, or synthetic |
| encoder_bound, stutter_disk, smr_cliff, nvme_thermal | Low | VR.encoder, GAME.disk, X.hdd, X.nvme | never observed |
| vm_at_cap | Medium (default cap); Low (with `memory=`) | BUILD.vmcap | REL-F19 |
| wifi_degraded, air_link | Low | D7, X.network, VR.airlink | need NET ON at ≥ 0.51 × PHY |
| render_cpu, render_gpu, render_hwenc | Low | RENDER items | synthetic only |

## 2. Method

- W1-W7 were read in full. Every objection of W7 and every claim W7 found wrong or qualified was checked here in the
  code at 0e42fc1b with git and file reads; the W6 defects were re-read at their current lines; the arithmetic was
  recomputed (D4 ratio, NET onset, CPU band, binomial bounds, W5 tallies).
- Changes since 7bfc3a5f (`git diff 7bfc3a5f..0e42fc1b`, 51 files): item 395 reads the Xbox Game Bar installation
  for D5; item 396 adds device lines to GPU, VRAM and disk items (ADV `workload_device.rs`) and moves WR lines
  1144-6312 by +12; items 397-399 change UI wording, add range checks of stored rates and record a review. Only the
  Game Bar part of W6-F05 is resolved. The cards cite 7bfc3a5f; this report cites 0e42fc1b.
- Not done: no build, test, program run or measurement; no web source re-read. Vendor statements are as cited in W1,
  W3 and W5, mostly secondary or search excerpts, and marked so.
- Severity per report-style §6: wrong advice in a reachable case is Major. Harm if wrong and likelihood (likely,
  possible, rare) rank defects within a severity.

## 3. Defects to fix

### 3.1 Ranked by consequence

"Before validation": what must happen before or during phase 1 (§5.2). Sources: W6-F (W6 §1), C- (W7), W5 C (W5 §17).

| ID | Item | Defect | Evidence (0e42fc1b) | Sev. | Harm; likelihood | Fix | Before validation |
|---|---|---|---|---|---|---|---|
| REL-F01 | D4, X.commit (W6-F01, C-01) | Initial size ⌈max(1.25 (P − R), 4 GiB)⌉, at most the RAM, leaves P / (R + I) ≥ 0.9 whenever P ≤ 1.8 R, the bound of the size cap; a custom file that large drops the page-file step, so after the step D4 stays an advised Warning without it, and X.commit still says "Apply the page file fix". This PC's figures: 19 GiB, 94.7 % | ADV rules.rs:2068, 2173, 2246, 2293, 2297-2298, 2344, 2393-2394, 2479-2490; WR:5934-5940; X.memory WR:5676-5684 (hedged); test rules_tests.rs:1408-1412 | Major | risk (after the step the typical peak still sits above 90 % of the limit, the Warning stays with no step, and higher peaks can reach the limit); certain when followed | I ≥ P/0.85 − R, at most the RAM; when a file that large exists and the trigger holds, say that a page-file size cannot clear it; X.commit chains only to a page-file step D4 shows | Fix in phase 1 (VP1-03) |
| REL-F02 | GAME.display, GAME.vsync, GAME.gpu, GAME.cpu1t, CAPPED (W6-F06, C-01, C-03) | "The refresh" is the EDID preferred timing of display 0 (the primary), not the rate Windows runs on the display that shows the game. On a 144 Hz monitor whose EDID prefers 60 Hz, GAME.cpu1t advises "Cap the frame rate at the display's 60 Hz" to a game at 100 fps; GAME.display says "runs at 60 Hz" and repeats its set-refresh step after the user followed it (if CAPPED still holds, unverified); the classifier's capped and vsync tests use the same period | perfy-collect inventory.rs:153-157 and edid.rs:60-61; perfy-win display.rs:168-286 (no refresh read; primary first at 261-270); mapper.rs:918; WR:2213-2228, 2553-2568, 2702-2718, 3419-3428 | Major | risk (40 % fewer frames in that example); possible (share of monitors whose EDID prefers 60 Hz unverified); not observable on this PC | RD-08 | Contain in phase 1 (§6); fix before any high-refresh run |
| REL-F03 | GAME.gpu, GAME.vram, VR.gpu, AI.vram, RENDER.vram (W6-F12) | GPU and VRAM purchases have no laptop test | WR:3241, 2436-2503, 3681, 4940-5066; workload_render.rs:319; laptop tests only at WR:6146-6232, 6396, workload_cpu.rs:287-329 | Major | cost; likely on laptops reaching the branch | shared `is_laptop` test: a note, no purchase | Contain in phase 1 |
| REL-F04 | items with a ceiling (C-02) | Every ceiling is printed "Upper bound of the gain", including estimates: VR.gpu's assumed 1.5× tier, AI.membw's "Estimated token-rate limits", AI.bandwidth's "Estimated limit", X.memory's token rate, GAME.gpupower's "about 1-3 %" from another card's review | perfy ui/pages/advice.rs:783-790; perfy cli/report.rs:128; WR:3687-3695, 4729 with 5094, 4885-4899, 5729; ADV workload_gpu.rs:108-115 | Major | cost; certain where shown | the kind (upper bound, estimate, measured here) in the text; a neutral UI label | Contain in phase 1 |
| REL-F05 | GPU state; GAME.gpu, VR.gpu, VR.encoder (W6-F11) | PDH `gpu.util` is the busiest engine of any class, Video Codec and Copy included, and enters g = max(overall, 3D, Compute): a saturated encoder reads GPU-bound, against analytics.md:309-310; fixture F13b sets no overall utilisation | perfy-collect providers/gpu.rs:21-25, 298-307; signals.rs:263-272; score.rs:770-781 | Major | cost (GPU purchase for an encoder limit), wrong cause; possible (recording, streaming, VR) | g without Video Codec and Copy; check what ADLX and NVML overall include (unverified) | Record failing (synthetic, then VS-31), fix and relabel in phase 1 |
| REL-F06 | X.memory (W6-F08, C-06) | RAM kit = 1.15 × the typical daily peak of max(commit, in-use): commit overstates the need, in-use is capped near the RAM when MEM is ON; which errs more is not measured. X.commit calls the same commit a free page-file matter (WR:5972) | perfy-collector workload_cmd.rs:1399-1405; WR:217, 5399-5420 | Major | cost; possible (needs MEM ON on 6 days, never met here) | hold the size; re-derive after VS-05 at 16 GB | Contain in phase 1 |
| REL-F07 | GAME.vram, AI.vram, AI.membw, AI.vramtaken, RENDER.vram (C-04) | With two discrete GPUs, sizes and estimates use the first discrete GPU by index, while item 396's device line names the GPU with the most limiting or ON seconds | WR:1653-1671, 1673-1681, 3102, 4618, 4948, 5121; workload_render.rs:312; ADV workload_device.rs:8-13, 95-114 | Major | cost; possible (two-card AI PCs); effect not run | size against the item's device; two-GPU fixtures | Independent (synthetic) |
| REL-F08 | X.cooling (W6-F18) | AMD before Zen 4 and CPUs outside the table count as not boosting to their limit: cooling advice and a cooler purchase | ADV workload_cpu.rs:462-472; WR:6246 | Major | cost; possible | information when the boost behaviour is unknown; purchase held | Contain in phase 1 |
| REL-F09 | D14 (W6-F03) | PL1 compared with base power on the 12900K, 245K, 265K and 285K rows, whose Intel default is PL1 = PL2 = maximum turbo power (TechPowerUp, Igor's Lab, Tom's Hardware as cited in W1; Intel's documents not read); a test asserts Advised at 241/241 W | ADV cpus.rs:350-367, 750, 757-759; cpu_rules.rs:797-806; cpu_rules_tests.rs:806-821 | Major | cost (a user may set PL1 to 125 W); possible (Intel with PawnIO) | rows filled from Intel's documents; meanwhile insufficient evidence on them | Contain in phase 1 |
| REL-F10 | D2 stability watch, D4 (W6-F04) | No System-log input: the watch never runs and D4 cannot read refused allocations; D2's step asks the user to check Event Viewer | perfy-collector advice_cmd.rs:1822; ADV watch.rs:565-567; rules.rs:1297-1302 | Major (a control of advisor.md §5 absent) | risk (EXPO kept on a PC that logs errors, W5 R4); certain | System-log reader matching provider and event ID only (G-01, RD-09) | Coverage track; before VS-35 |
| REL-F11 | CPU_1T, CPU_ALL; GAME.cpu1t, GAME.ecores (W6-F10) | No CPU state can be ON for 0.68 < u < 0.902 with u_core < 0.948 and q < 6.8; CPU_1T is 0 with three or more saturated threads; the frame verdict only excludes. CPU-bound games on 6-8-core CPUs read UNCONSTRAINED (inferred) | score.rs:472-526; label.rs:720-750 | Major | missed limits; likely on ≤ 8 cores (inferred; not reproducible on 32 logical processors) | promote CPU-bound frame verdicts; failing synthetic test first | Phase 2 (VS-19) |
| REL-F12 | VR.gpu (W6-F21) | Keeps the assumed 1.5× tier speed-up beside a GPU purchase; DEC-204 removed it from GAME.gpu | WR:235-236, 3681-3695 | Major | cost; rare (VR on 3 days) | remove the ceiling | Contain in phase 1 |
| REL-F13 | D3 (W5 C5) | "If a game runs worse with it, turn Re-Size BAR off again" also on Intel Arc, which Intel says needs it on (Intel support 000091128, 000092416 as cited in W5, excerpt) | ADV rules.rs:1830 | Major | risk (performance loss); rare | no rollback step on Intel Arc | Contain in phase 1 |
| REL-F14 | SoC alert, D2 (C-01) | The alert's "set the memory to JEDEC" step makes D2 advise the profile again; the excess shows only in D2's note; D2's step changes only after a watch alert, which never runs | ADV rules.rs:1568-1574, 1323-1331, 1436-1455 | Major | risk (SoC above 1.30 V again); rare (needs the SDK; AGESA 1.0.0.7b caps the voltage, W5 FW7) | D2 reads the alert's history and states the SoC limit in its profile step | Independent (VP1-03 test) |
| REL-F15 | X.power (W6-F17) | Seconds at both a power and the thermal limit count as power-limited and read "the power limit, not the cooling, set the clock"; X.cooling leaves them out | ADV workload_cpu.rs:588-597; WR:1322-1331; RunA S7 (`ppt_limit` 21 s, `thermal_limit` 118 of 118 s) | Major | low (information, wrong cause); likely on thermally bound desktops | "a power or temperature limit" when `thermal_limit` also held | Contain in phase 1 |
| REL-F16 | GAME.display (W6-F23) | The "at most N fps" bound uses one headroom median over all games | WR:491-492 | Major | low; likely with several games | per-game medians, or no figure | Contain (no figure) |
| REL-F17 | D7, X.network, NET (W6-F02, C-11) | No WAN rate; learned and 7-day PHY values None: capacity 0.6 × PHY, NET ON from 0.51 × PHY; the PHY-drop arm, `wan_bound` and D7's Internet summary cannot fire; a false weak-link from a line limit is possible in a narrow band | perfy-collector analytics.rs:147-167; inventory.rs:383-385; mapper.rs:739-740; score.rs:987-1003; tags.rs:1163-1191; ADV rules.rs:3291-3307, 3326-3330 | Major (designed control absent) | low; mostly missed detections | a WAN-rate setting or the learned capacity | Contain (D7 information); VS-15 in phase 2 |
| REL-F18 | GAME.cpu1t on X3D (W6-F14) | One misplaced second in 30 days turns "placed" into the Game Bar and D5 steps | WR:3360-3362 | Major | low; possible | a share threshold | After VS-28 (phase 1) |
| REL-F19 | BUILD.vmcap (W6-F19) | The cap is half the RAM whatever `.wslconfig` sets; the VM working set includes the guest page cache | mapper.rs:1617-1618 | Major | low; possible | read the configured cap | Contain (information) |
| REL-F20 | GAME.display on laptops (C-16) | No AC or battery input in GAME rules: a battery frame cap read as CAPPED gets "Raise the frame cap" | WR:2813-2819; laptop tests only at WR:6146-6232, 6396 | Major | low; possible (CAPPED for a driver battery cap unverified) | on a laptop, the step only for capped seconds on AC (G-08) | Independent (synthetic) |
| REL-F21 | VR seconds, VR.gpu (W6-F20) | No frame verdict in VR; ties within 0.05 go to CPU_1T before GPU | pipeline.rs:679-684; label.rs:337-352, 422 | Major | missed (a GPU-bound headset game reads CPU_1T); likely in VR | GPU before CPU_1T in VR ties, or a VR frame source | Before VS-32 |
| REL-F22 | every item (W4-02) | "Perfy is confident: the readings behind this were clear." comes from the mean label confidence, a coverage index | ADV words.rs:145; WR:5535-5540 | Minor | — | RD-04 | Contain |
| REL-F23 | post-BIOS check (C-01) | The iGPU turned off as D12 advises, within 14 days of a flash, reads "the flash may have turned them off"; the step is conditional | ADV watch.rs:328-340 | Minor | — | name D12 in the condition | Independent |
| REL-F24 | GAME.gpu (W6-F13) | The purchase gate cannot block when fps and refresh are known (the bound exceeds 1.11) | WR:3228-3250 | Minor | — | decide the gate after RD-08 | Independent |
| REL-F25 | D13, GAME.ecores, D11, D5 (W6-F05) | `power.mode` and `disk.<i>.nand` have no writer; the Game Bar version AMD's guide names (W5 C4, secondary) is not read | search of perfy-collect, perfy-collector, perfy-agent; ADV cpu_rules.rs:446, ssd.rs:124 | Minor | — | write the keys or drop the branches | Independent |
| REL-F26 | D3 (W6-F22) | Says the boot mode is not reported; `GetFirmwareType` reports it (Microsoft Learn, as cited in W1); no code calls it | ADV rules.rs:1836 | Minor | — | read it | Independent |
| REL-F27 | D2 (W5 C2) | No warranty sentence (AMD EXPO and Intel XMP pages, excerpts in W5); X.power's PBO note has one | ADV workload_cpu.rs:729 | Minor | — | add it | Contain |
| REL-F28 | tests (W6-F15) | Tests that assert a defect or nothing: D4 (rules_tests.rs:1408-1412), D14 (cpu_rules_tests.rs:806-821) | as stated | Minor | — | follow-the-advice and oracle tests | Phase 1 |
| REL-F29 | D1, D6, D9, D10, D14 (C-15) | `boards.tsv` (as of 2026-10-06) stops confirming "current" on 2027-02-03; Intel rows are offline knowledge; SMR list of 9 models; OEM minimums as of 2026-10-06 | ADV facts.rs:21; `crates/perfy-analyze/data/boards.tsv` | Minor | — | dated refresh before 2027-02-03 | Independent |
| REL-F30 | documents (W6-F24, W1 D6) | testing.md §5 calls F1-F11 recorded (they are synthetic); the traces README names a `perfy export --trace` that does not exist; advisor.md:56, 1553 call this PC's HDD SMR while facts.rs:478 tests it as CMR | as stated | Minor | — | correct; check the maker's list | Before VS-06 |

### 3.2 Rule interactions

The cards examined each rule alone. These interactions were verified by reading; VP1-03 turns each into a test that
applies the step to the inventory or telemetry, evaluates again, and asserts that the item clears or reaches a stated
state and that no other item reverses the step.

1. D4 to X.commit and X.memory (REL-F01): after D4's size is applied, X.commit points to a page-file fix that D4 no
   longer shows; X.memory's step is hedged ("where it lists them") and stays correct.
2. GAME.display to GAME.cpu1t (REL-F02): after "set 144 Hz", a CPU-bound game above 63 fps gets a 60 fps cap step.
3. SoC alert to D2 (REL-F14): the alert's JEDEC step is reversed by D2's profile step.
4. D12 to the post-BIOS check (REL-F23): turning the iGPU off as D12 advises reads as a possible reset.
5. D1 to D2 and D3 (RD-10): D3's step waits on "the BIOS update ... when it is advised" (ADV rules.rs:1827), also when
   D1's update is Info without a listed fix, which Gigabyte's guidance advises against (W5 C3, excerpt).
6. GAME.display to GAME.gpu (W2): with CAPPED at 30 % or more GAME.gpu is not evaluated, and GAME.display's note "the
   GPU is not what limits the frame rate" (WR:2699) can contradict GPU-limited seconds.
7. X.commit against X.memory (REL-F06): the same commit peak is a free page-file matter in X.commit and RAM need in
   X.memory's kit size.

## 4. Coverage

### 4.1 Counts

W5 catalogued 123 causes of poor or unstable performance from vendor and Microsoft documents before reading Perfy's
rules: detected (D) 38, partly (P) 42, measurable from stored readings (M) 26, not measurable (N) 17 (recounted here).
D is design-level: 10 D entries rest on a defective or never-exercised code path (DSP1, DSP3: REL-F02; NET1: REL-F17;
CPU7: REL-F11; GPU2: spill onset; AI4: KV cache allocated at load; AI7: a step, not a detection; STO3: D11 detection
Low; CPU6: never on Intel; FW7: SDK), so about 28 hold by code. Of the commonness ratings, 71 are inferred, 48
documented and 4 unverified, and every source was read as a search excerpt, a secondary report or a citation (W5
source list): the ranking below is judgement. Coverage follows this PC: background software, laptops and stability
have no detected entry; local AI has 7 of 9.

### 4.2 Gaps worth new rules first

New rules follow the same process: oracle first, information until compared (RD-07, RD-09).

| Rank | Gap (W5) | Why first | Reads today | Validation on this PC | Effort |
|---|---|---|---|---|---|
| 1 | G-02 drive health: rises of SMART 5, 197, 198; NVMe critical warning, spare below threshold, media errors, wear ≥ 100 % | data loss; Backblaze: SMART 5 > 0 on about 42 % of drives one day before failure (W5 S35, excerpt) | stored (perfy-model metrics.rs:628-640) | negatives on both drives; positives synthetic from the NVMe log fields | 2 d |
| 2 | G-01 System-log reader: WHEA 18, 19, 47, Kernel-Power 41, BugCheck 1001, Display 4101, Resource-Exhaustion | unblocks REL-F10, D4's refused allocations and a GPU-timeout item | not read | VS-35; the bugcheck 0x116 on record (W5 GPU10) | 3-4 d + review; service read access unverified |
| 3 | G-04 NVIDIA and Intel limit sources: NVML clock event reasons and power limit; Intel plateau and `clock_deficit` | NVIDIA for all 15 most common GPUs, Intel 52.6 % of CPUs (Steam survey as cited in compatibility.md:25-26) | reasons stored (perfy-agent nvidia.rs:35-50) | synthetic only; hardware per RD-06 | 1-2 d |
| 4 | G-13 free space of the Windows volume | common (W5 S2); blocks page-file growth D4 relies on | stored (`disk.fill`) | negative here; positive synthetic (DEC-108) | 0.5 d |
| 5 | G-07, G-08 power plan, mode and Energy saver on every PC; AC source on laptops (REL-F20) | common on laptops (inferred) | stored | plan and saver here; laptops synthetic | 1-2 d |
| 6 | G-12 PCIe link below capability under load | 2-3.5 % in games to about 25 % in content work on one card (W5 S42, secondary) | stored | negative here (GPU-Z); positive synthetic | 1 d |
| 7 | G-15 Ethernet at 100 Mbit/s | occasional (inferred) | stored (`net.link`) | cable forced to 100 Mbit/s | 0.5 d |
| 8 | G-05 GPU cooling (hotspot-to-edge gap, fan at 0 rpm under load) | common (inferred); must respect AMD's 110 °C junction statement (W5 S25) | stored (AMD, NVML) | reduced GPU fan curve | 1-2 d |

Deferred: G-03 (per-adapter process GPU use not stored), G-06 (background load, high false-alarm risk), G-09, G-10,
G-11, G-14.

### 4.3 Conflicts with vendor guidance (W5 §17; sources as excerpts or secondary)

| W5 | Perfy | Vendor guidance | Ruling |
|---|---|---|---|
| C1 | never advises turning off HVCI, VBS or Defender; their cost is not shown | Microsoft offers turning off Memory integrity for gaming, with a warning | keep the rule; the promised measured cost remains open |
| C2 | D2 advises EXPO or XMP without a warranty sentence | AMD and Intel state warranty limits | REL-F27 |
| C3 | D1's Info update precedes D2 and D3 | Gigabyte: do not flash without a problem | RD-10 |
| C4 | D5 says no AMD document was found; the Game Bar version is not read | AMD's 7000X3D guide (as reported): Game Mode, Game Bar 5.823.1271.0 or newer, chipset driver | cite the guide as reported; REL-F25 |
| C5 | D3: "turn Re-Size BAR off again if a game runs worse" | Intel: Arc needs it on | REL-F13 |
| C6 | D5 alerts on a plan other than Balanced | Microsoft suggests the Best performance mode (a mode, not a plan) | separate plan and mode in D5's text |
| C7 | D5 and D13 advise Game Mode on | an old workstation report of stutter with it | no change |

## 5. Validation plan as decided

### 5.1 Choice of the first phase

| Plan | Calendar | Owner | PC | Agent | Ends with |
|---|---|---|---|---|---|
| W6 P0-P5 | 9 weeks | about 20 h (12 h at the PC) | 24 h + a week | about 35 d | validation classes on one PC, at most "Medium" in substance (C-08) |
| W7 §3 | 2 weeks | about 5.7 h | about 6 h | about 7 d + gates | per-window agreement, a false-alarm list, a decision on W6's later phases |
| **Chosen: phase 1 below** (W7 §3 amended) | 2 weeks | about 6 h | about 5.5 h | about 9 d | as W7 §3, with the containment in use |

Reasons. (1) Owner time: the owner's hours are the scarce resource; phase 1 costs about a third of W6's P0-P5 and
spends them where only the owner can act (playing, adjudicating, reboots). (2) Risk of wrong advice meanwhile: both
plans contain first, but W6 fixes REL-F01 only in P3 (weeks 5-7); phase 1 fixes it and the rule chains in week 1.
(3) Decision value: W6's P1 builds a harness (14 agent-days, a wire change and a staged install) before any
measurement shows whether the classifier agrees with an independent oracle; phase 1 measures first, with existing
tools (`perfy mark`, `perfy run`, `perfy export`, `perfy report --at`, the pipe's Advice and Timeline requests,
perfy-wire ui.rs:633-642, and the relabel of stored seconds within the 30-day retention, perfy-collector
relabel.rs:1-10), and the result decides whether the harness is worth its cost. Amendments to W7 §3: VS-21 moves to
phase 2 (moderate risk, owner present); a diff review and a staged install are added, since perfy-analyze runs in
the collector service (AGENTS.md §6); REL-F05 is recorded failing and fixed inside the phase.

### 5.2 Phase 1 in detail

| Step | Content | Owner | PC | Agent |
|---|---|---|---|---|
| VP1-01 | Decisions RD-01 to RD-05 and RD-08 | 0.5 h | — | — |
| VP1-02 | Containment of §6; diff review per AGENTS.md §6 | — | gates | 3 d |
| VP1-03 | Follow-the-advice tests: the interactions of §3.2 as failing tests, then REL-F01 and the X.commit chain fixed; REL-F28's tests replaced | — | gates | 1.5 d |
| VP1-04 | Stored-period review on the build installed now (before VP1-08) | 1 h | — | 0.5 d |
| VP1-05 | Oracle files for 12 windows by a separate session (§5.4); owner review | 0.5 h | — | 1 d |
| VP1-06 | Agent-run windows | 0.5 h | 3 h | 0.5 d |
| VP1-07 | One owner sitting with a PresentMon CSV (optional borrowed high-refresh VRR monitor: +0.7 h) | 2.5 h | 2.5 h | — |
| VP1-08 | REL-F05 fix; one staged install of VP1-02, VP1-03 and VP1-08 | 0.25 h | — | 1 d |
| VP1-09 | Readout and decision on phase 2 | 0.5 h | — | 1.5 d |
| Total | two weeks | about 5.75 h (6.4 h) | about 5.5 h | about 9 d |

Procedures:

- VP1-04: `perfy report --at` at four dates of the last 30 days and the Timeline of known sessions; the owner marks
  each item shown expected, false, or true and not foreseen, and filters the Event Viewer System log for WHEA-Logger
  18, 19, 47, Kernel-Power 41 and BugCheck 1001 since EXPO was turned on and for Resource-Exhaustion-Detector events
  (the first real data for the watch and D4; 10 min). The marks stay local (AGENTS.md §8); only counts per item are
  committed.
- VP1-06 (W6 §3.1 procedures): first a 5-min check that a second PresentMon session runs beside Perfy's
  *(unverified)*; then VS-01 idle 10 min; VS-07 diskspd reads on the NVMe (no writes, DEC-108); VS-08 a model in VRAM;
  VS-09 a model of about 1.3 × VRAM; VS-10 a partial offload at two layer counts; VS-11 CPU-only generation at 4, 8
  and 16 threads; VS-12 a browser holding VRAM, then closed; VS-31 a GPU stress tool, an OBS hardware-encode recording
  and a 4K60 video, 5 min each. Each window between `perfy mark` start and stop, exported with `perfy export` within
  the 30-day retention.
- VP1-07: VS-24 (4K uncapped, then 720p, 10 min each), VS-25 (vsync on below and above 60 fps), VS-26 (in-game 60,
  driver 60, in-game 50, uncapped; one game), VS-27 (4K maximum textures with an 8-10 GB model held, then without),
  VS-28 (720p, the Game Bar game box ticked, then unticked), VS-30 (power slider 0, +10 %, −10 %).
- VP1-09: agreement per window and per state or tag from the export and the Timeline; disagreements classified (W6
  §2.4); the VS-31 window relabelled after VP1-08 to show REL-F05's fix on the same seconds.

What it settles: containment on this PC (§6); per-window truth with an intervention arm for GPU against CPU_1T
(resolution), CAPPED and `vsync_quantised` at 60 Hz (caps, vsync), VRAM and `spill` (model held), `offload`,
`vram_taken`, MEM_BW and `cpu_split` (layers, threads), `x3d_misplaced` (Game Bar box), the GPU power tag and
GAME.gpupower's 1-3 % (slider), encoder load (REL-F05), IDLE and NVMe DISK; a first false-alarm list from 30 days of
real use; whether W6's later phases are worth their cost. It leaves out: high-refresh and VRR branches (unless a
monitor is borrowed), the BIOS-day items, commit at a fixed page file, builds, renders, network, VR, Intel, NVIDIA,
laptops, small RAM and the default install. No hold is lifted (RD-05).

Exit rule: phase 2 starts when the dominant resource and the named tags agree with the oracle in at least 10 of the
12 windows and VP1-04 finds no false advised or warning item beyond REL-F01 to REL-F21; otherwise the classifier is
fixed first and VP1-06 and VP1-07 repeated. With 10 of 12 the one-sided 95 % lower bound of the agreement rate is
about 56 % (exact binomial): the rule decides where effort goes; it does not accept the classifier.

### 5.3 Later phases (outline)

- Phase 2 (about 7 h of the owner at the PC over two sittings, two weeks): VS-16 EXPO off and on, VS-17 Re-Size BAR,
  VS-18 iGPU, VS-19 six cores (REL-F11), VS-20 fan curves now with Tctl through PawnIO and the PPT part after item
  148, VS-21 after REL-F01's fix (owner present, work saved), VS-22 plan and service; agent-run VS-02 builds, VS-04
  WSL, VS-14 Blender and ffmpeg, VS-15 iperf3, VS-29 a game on the HDD; two or three days with the PerfyBroker
  service stopped (the default install); VS-05 and VS-21 with the RAM limited to 16 GB (System Configuration, Maximum
  memory; effect on the commit limit unverified).
- Phase 3: the harness (W6-N03, W6-N04; wire change and review) only for windows whose defects need a regression
  fixture beyond the 30-day relabel; the System-log reader (G-01) and VS-35; the healthy week VS-37 after the phase-2
  fixes, with each item marked exercised or not and the day-0 configuration time counted; the stored-period review
  repeated monthly.
- Phase 4: other hardware per RD-06 and RD-07; a VR evening (VS-32) if a headset is at hand; VS-34 at the next BIOS
  release for the board.

### 5.4 Oracle and its independence

- Author: a separate agent session in a git worktree that holds only `docs/oracle-inputs/` (RD-03): scenario
  procedures, a rule-purpose list (per item, the condition and the remedy, with no threshold and no item state), vendor
  and Microsoft documents, instrument outputs. Not available to it: `crates/`, golden files, `xtask/src/calibrate.rs`,
  `docs/design/`, W1-W7 and this report. Deny rules alone are not enough, since `docs/design/` holds every threshold.
- Truth comes from interventions and instruments, not from Perfy's rules: each positive has an arm that removes the
  condition (lower resolution, cap off, smaller model or fewer layers, larger page file, fan curve, PPT), and readings
  from tools outside Perfy's logic (a separately captured PresentMon CSV, GPU-Z, HWiNFO, runtime logs, Event Viewer,
  Task Manager). PresentMon GPU busy ≥ 0.9 × frame time is Perfy's own frame verdict (label.rs:713) and serves only
  as a cross-check.
- The oracle judges the condition, the dominant resource and tags per window (minimum and maximum shares), whether the
  remedy removed the condition, and figures against their pass rule (W6 §4.2). Item states (advised, information,
  early signal) are product policy, tested by unit tests and VP1-03.
- Oracle files are committed before the run they judge; an implementer never edits one in the commit that changes the
  code it judges; `PERFY_BLESS` never writes them; disagreements follow W6 §2.4. Oracle files name generic images, with
  no game title or time of the owner's activity (AGENTS.md §8).

### 5.5 Metrics and acceptance per level

- Unit of count: the window. The 5 s centred median and the hysteresis make seconds dependent (pipeline.rs:241-257).
- Per window: share of seconds in the expected dominant resource, state or tag against the oracle's minimum; share of
  named wrong labels against its maximum. Per item: condition detected or not; the step removes the condition (VP1-03,
  and on hardware where it applies); each figure within its pass rule. Per level: agreeing positive and negative cases
  with the exact one-sided 95 % bound of each error rate, in the run record.
- Levels (they replace W6's High, Medium, Low validation classes; wording per RD-04):

| Level | Detection | Advice | False alarms | Allowed on the page |
|---|---|---|---|---|
| Not compared | below "Compared once" | — | — | information only, "not yet compared with a known answer"; no warning, no purchase |
| Compared once (this PC) | ≥ 1 induced positive with an intervention arm and ≥ 1 near-miss negative agree with the oracle; other branches by synthetic oracle fixtures | the step removed the condition here, or comes from vendor or Microsoft documentation; unchecked figures labelled estimates | no false advised or warning item in the stored-period review | warnings and free steps; purchases held |
| Compared (two PCs) | ≥ 3 positives and ≥ 3 negatives (≥ 1 near-miss) over ≥ 2 days here; external readings within tolerance where an instrument exists; every shown branch with an oracle fixture; agreement on a second PC of the configuration class | every figure passes its rule | none in the healthy week here and in a week on the second PC | purchases (RD-05) |

- Since DEC-247 the levels gate nothing on the page: the column "Allowed on the page" is the proposal that RD-01 and
  RD-04 set aside. A level is recorded in the run records for the code version it was measured on.

### 5.6 Statistical limits of one PC

- With no disagreement in n independent cases, the one-sided 95 % upper bound of an error rate is 1 − 0.05^(1/n):
  95 % for n = 1, 63 % for 3, 39 % for 6, 26 % for 10, 9.5 % for 30 (the rule of three, 3/n, approximates it for
  large n). Positives bound the false-negative rate and negatives the false-positive rate separately, so one positive
  and one negative bound each at 95 %.
- Windows from one PC, one driver and a few games are not independent samples of users' PCs: the bounds hold for this
  configuration only. One PC can find defects (one disagreement is a finding) and show agreement here; it cannot give
  an error rate for other PCs. "Compared (two PCs)" is an evidence level, and the page states no accuracy.

## 6. Product changes before validation

The table is the proposal of RD-01 (b). As decided (DEC-247), the rows that correct a wrong step, figure or label
apply, with the hold of the GAME.vram and RENDER.vram purchases; the rows that only hold back or demote an output with
no known defect do not, and the certainty sentence stays (RD-04). PROGRESS records with items 403-405 which rows
applied. These changes are perfy-analyze code run by the collector service and one UI label: one diff review and one
install for this PC; users receive them in the next release.

| Item or text | Decision | Reason |
|---|---|---|
| D4 page-file size; X.commit chained step | Fix: initial size ≥ P/0.85 − R, at most the RAM; X.commit chains only to a page-file step D4 shows; the page-file-off branch stays a Warning | REL-F01 (C-17: demoting D4 would also demote the page-file-off case, where the step is right) |
| GAME.cpu1t frame-cap step | Remove until RD-08's fix | REL-F02 |
| GAME.display set-refresh step | Reword as a check: "If Windows runs the display below M Hz, set it to M Hz", without "runs at N Hz" | REL-F02 (C-03: the step is right for a monitor left at a lower rate) |
| GAME.display "at most N fps" | Remove the figure; keep the step | REL-F16 |
| GPU and VRAM purchases on laptops | Remove; a note instead | REL-F03 |
| GAME.gpu purchase | Hold as a note until VS-24 and REL-F05's fix | bound unchecked; encoder load |
| GAME.vram, RENDER.vram purchases and sizes | Hold; free steps kept | spill onset without evidence |
| VR items | Information; VR.gpu ceiling removed | REL-F12, REL-F21; never observed |
| AI.vram size; AI.membw and AI.bandwidth token figures | Remove the figures until VS-08 and VS-10 compare them | never compared |
| AI.kvgrowth | Information | premise unverified |
| X.memory RAM kit size | Remove the size | REL-F06 |
| X.cooling purchase and 1/(1 − loss) | Information; purchase held | REL-F08 |
| X.power wording | "a power or temperature limit" when `thermal_limit` also held | REL-F15 |
| BUILD.vmcap `.wslconfig` line | Information | REL-F19 |
| CPU purchase bound on hybrid CPUs | Remove the figure | E-cores counted as full threads (W3) |
| GAME.ecores ceiling | Information | never on Intel |
| D7 advised | Information | REL-F17 |
| D11 Low branch | Information | no slowdown measured |
| D14 on rows without a default profile | Insufficient evidence until the rows carry Intel's documented defaults | REL-F09 |
| D3 on Intel Arc | Remove the rollback step | REL-F13 |
| D2 | Add the warranty sentence | REL-F27 |
| Every ceiling | Label its kind: upper bound, estimate, measured here | REL-F04 |
| Certainty sentence | Replace per RD-04 | REL-F22 |
| X.cooling and X.power without the Broker, X.vrm on AMD, GAME.gpupower on NVIDIA, D2 SoC without the SDK | "Not measured on this PC" on the Advice page and on Sensors & coverage | an absent item reads as no problem (C-17) |
| D1, D1 post-BIOS, D3 (other vendors), D5, D6, D8, D9, D10, D12, X.commit (after REL-F01), X.nvme, X.hdd (purchase with the SMR fact only), BUILD.link, BUILD.defender, GAME.vsync, GAME.disk, GAME.gpupower (figure labelled an estimate), RENDER.gpu, AI.wronggpu, AI.vramtaken, AI.cpusplit, X.vrm | Keep | exact readings, information, or free reversible steps |

## 7. Decisions for the owner

Each decision states the problem, the options and the outcome. Decided on 2026-11-22 (DEC-247): RD-01, RD-04, RD-05,
RD-07, RD-08, RD-09, RD-10, RD-12 and RD-13. Open: RD-02, RD-03, RD-06 and RD-11.

**RD-01 What should the Advice show until it has been compared with known answers?**
Code reading found steps and figures that are wrong in real cases (section 3); other items were never compared with a
known answer but have no known defect. (a) Leave the Advice as it is. (b) Apply section 6 in full: fix the wrong
outputs and also hold back the purchases and figures never compared. (c) Hide every item graded below Medium, which
removes most of the page, correct information included. Decided: every step or figure that is wrong in a reachable
case is fixed, or removed where no correct version exists yet; nothing is held back only because it was never
compared. The one hold kept is the VRAM purchase and size of GAME.vram and RENDER.vram, whose VRAM limit can rest on
the spill onset alone, a threshold with no evidence (section 6).

**RD-02 How much validation on a real PC?**
No item has been checked against a known answer: the tests show that the code does what it was written to do, not
that a diagnosis is right. Validation puts this PC in known situations (a game limited by the graphics card, a model
too large for its VRAM) and checks the cause Perfy names. (a) W6's full plan: 9 weeks, about 20 h of the owner's
time, about 30 agent-days. (b) Phase 1 of section 5.2: two weeks, about 5 h of the owner's time (1 h marking past
advice right or wrong, a 2.5 h gaming sitting, approvals and the readout) and 3 h of PC time for agent-run windows,
about 4 agent-days; it ends with an agreement score, a false-alarm list and a decision on (a). (c) No validation
beyond the code fixes. Recommended: (b). Open.

**RD-03 Who writes the expected answers?**
Each test window needs its expected result written before it runs, for example "in this window the graphics card
limits the frame rate; at 720p it no longer does" (the oracle, section 5.4). An author who knows Perfy's thresholds
tends to write what the code does. (a) The owner: independent, about 4 h more. (b) A separate agent session that sees
the test procedures and vendor documents but not the code or the design documents; the owner approves each file
(about 30 min for 12 windows). (c) The coding agents: not independent. Recommended: (b). Open.

**RD-04 What certainty does each item show?**
(a) As now: High, Medium or Low from label confidence, and "Perfy is confident: ...". (b) The lower of label
confidence and validation level. (c) Evidence wording, such as "not yet compared with a known answer". Decided: (a).

**RD-05 When may a held purchase return?**
Settled by RD-01: only the VRAM hold remains; it lifts when a measurement supports the spill onset (VS-27).

**RD-06 How is hardware other than this PC covered?**
Only this PC (AMD processor and graphics) has produced real data; NVIDIA graphics and Intel processors are common
(compatibility.md) and several items never ran on them. (a) Synthetic fixtures only. (b) Real data at no cost:
redacted exports from volunteers' PCs, and hardware borrowed for a session (a high-refresh monitor, an NVIDIA card, an
Intel PC). (c) A used NVIDIA card bought for this PC, each purchase approved. Recommended: (b), then (c) if (b)
yields nothing within a month. Open.

**RD-07 What happens to rules that cannot be compared on this PC?**
Settled by RD-01: D10, D13, D14, X.vrm, GAME.ecores and the NVIDIA and laptop paths keep their state, with their known
defects fixed.

**RD-08 Which refresh rate do the rules read (REL-F02)?**
The rules read the monitor's preferred timing from its EDID, not the rate Windows runs; only the agent, in the
reader's session, can read the active rate. (a) The active rate of the primary display. (b) The active rate of the
display showing the foreground window, which is right when a game runs on a second display at another rate. (c) The
EDID value with conditional wording. Decided: (b).

**RD-09 Which checks of section 4.2 are added?**
Each closes a gap of W5's catalogue: drive health, the System-log reader (which also gives the D2 stability watch and
D4 their missing input), NVIDIA and Intel limit sources, free space on the Windows volume, power settings and the
power source, the PCIe link under load, Ethernet at 100 Mbit/s, GPU cooling. (a) None until validation ends. (b)
Ranks 1, 2 and 4. (c) All eight. Decided: (c).

**RD-10 Does D1 advise an update without a listed fix?**
When a newer BIOS exists, D1 gives an Info update step whether or not the release lists a fix that applies, and D2
and D3 ask for the update first. (a) Keep. (b) Information only, with the step and the BIOS-first order only for a
listed security or stability fix. (c) Remove the Info branch. Decided: (a): Perfy does not judge the content of a
vendor's release notes.

**RD-11 Which scenarios with risk may run?**
Three phase-2 scenarios put the PC in an abnormal state on purpose. VS-20: a lowered CPU fan curve (never below a
stated minimum), then the CPU power limit at about 60 %; the CPU reaches its designed temperature limit for at most
20 min at a time. VS-21: commit filled to 95 % and 85 % of the limit; other programs can be refused memory, so work is
saved first. VS-33: one DIMM removed; handling hardware and a memory retraining at boot. (a) All three. (b) VS-20
and VS-21 with the owner present and those limits; not VS-33. (c) None. Recommended: (b). Open.

**RD-12 How long does a validation level last?**
Settled by RD-01 and RD-04: levels gate nothing on the page and stay as evidence in the run records, each for the code
version it was measured on. The facts still get a dated refresh before 2027-02-03 (REL-F29).

**RD-13 Does D11 get an exception to DEC-108 (no SSD writes in stress tests)?**
(a) No. (b) One exception: 40 GB sequential writes at two fill levels. Decided: (a): freeing space is harmless,
whatever a measurement would show.

## 8. Rulings on the critic's objections

### 8.1 Objections

| ID | Ruling | Reason |
|---|---|---|
| C-01 | Accepted; chain 4 Minor | Chains 1-3 hold at 0e42fc1b: REL-F01, REL-F02 (the repeated set-refresh step needs CAPPED at the new rate, unverified), REL-F14 (rare). Chain 4's step is already conditional (watch.rs:328-340): REL-F23. Follow-the-advice tests adopted (VP1-03) |
| C-02 | Accepted | perfy ui/pages/advice.rs:783-790 and cli/report.rs:128 print every ceiling as an upper bound; five estimates verified (REL-F04) |
| C-03 | Accepted in part | Items 1 and 3 accepted. Item 2 accepted for the code (display 0 is the primary, perfy-win display.rs:261-270); the proposed run on the second display is rejected: that display was removed on 2026-10-31 and offered 60 Hz (live audit 0.1.448, LE-05), so it cannot show the defect |
| C-04 | Accepted | WR:1653-1671 against workload_device.rs:95-114; effect not run (REL-F07) |
| C-05 | Accepted; X.commit settled | The six corrections hold. X.commit: detection High (a counter with a real positive), advice Low (REL-F01). The advice grade states whether the step removes the condition; harm is its own column (§1.2) |
| C-06 | Accepted | report-style §6 rates wrong advice Major; W6-F14, F17, F18, F19, F21, F23 are REL-F18, F15, F08, F19, F12, F16 with harm stated; W6-F08 is REL-F06, size error not measured |
| C-07 | Accepted | FRAME_BOUND = 0.9 (label.rs:713) equals W6's GPU-bound truth; §5.4 takes truth from interventions, separates by worktree, leaves item states to unit tests and excludes W1-W7 |
| C-08 | Accepted, extended | Bounds recomputed; positives and negatives bound different error rates; the window is the unit (§5.6) |
| C-09 | Accepted with changes | Existing tools suffice within the 30-day retention (§5.1). VS-21 moved to phase 2; a diff review and a staged install added (AGENTS.md §6) |
| C-10 | Accepted in part | Broker-off days and 16 GB runs in phase 2; NVIDIA hardware is RD-06 |
| C-11 | Accepted | NET ON needs ≥ 0.51 × PHY (score.rs:987-1003, mapper.rs:739-740); REL-F17 ranked as missed detection, Major as an absent designed control |
| C-12 | Accepted | Tallies recounted (71, 48, 4); D about 28 by code (§4.1) |
| C-13 | Accepted in part | G-04 ranks third by value; its validation needs RD-06, so its items stay information (RD-07); the System-log reader moves to the coverage track |
| C-14 | Accepted | REL-F05 recorded failing first; the stored 30 days reviewed now (VP1-04); day-0 time counted in phase 3 |
| C-15 | Accepted | This report is based on 0e42fc1b; REL-F29 dated; level expiry is RD-12 |
| C-16 | Accepted; Major, low harm | No AC or battery input in GAME rules (WR search); CAPPED for a driver battery cap unverified (REL-F20) |
| C-17 | Accepted | All points are in §6 |
| C-18 | Accepted (Info) | The System-log reader matches provider and event ID, never message text |

### 8.2 Claims corrected

| Part | Claim | Correction | Evidence |
|---|---|---|---|
| W1 D7 | NET capacity falls back to the learned P99.9 | never set; capacity is 0.6 × PHY | mapper.rs:739 |
| W1 D2 | "the steps imply a watch, certain today" | the step says Perfy cannot read the System log yet | ADV rules.rs:1299-1302 |
| W1 D5, W6-F05 | the Game Bar is not read | its installation is read since item 395; its version is not | perfy-agent sources.rs:17, 53-57; commits bcae48db, 0e42fc1b |
| W1 D1 post-BIOS, D12 | advice High | Medium | C-05 |
| W3 AI.membw | MEM_BW missed by "84.9 % against 85 %" | 0.849 is the adapter's share; the runtime held 10.9 GB of about 17 GB (0.64), u_core 0.75 | `crates/perfy-analyze/tests/common/ai.rs`:252-283; RunA S4c |
| W3 BUILD.cpu | detection High | Medium | RunA S2: CPU_ALL 28.6 % against ≥ 60 % |
| W3 X.memory | detection High | Medium | never observed; MEM never exercised below 64 GB |
| W3 X.power | advice High | Medium | REL-F15 |
| W3 conventions | memory at 4800 MT/s | EXPO on | W1 D2, W6 §0 |
| W4-09 | COMMIT: no positive observed | X.commit fired on real data ("12 % of 47 min of local AI use") | live audit 0.1.798, LV-12 |
| W4 key fact 2 | dead band 0.68-0.90 | also needs q < 6.8 (the queue arm) | score.rs:495-499 |
| W5 §15 | 38 detected | design-level; about 28 by code | §4.1 |
| W6 summary | 29 items checkable on this PC | items, not branches: no branch above 60 Hz can be reached here | C-03 |
| W7 C-03 | a second display connected on 2026-11-01 | removed on 2026-10-31; 60 Hz | live audit 0.1.448, LE-05 |
| W7 §3 | containment needs gates only | it also needs a diff review and a staged install to reach the installed service | AGENTS.md §6 |

Sources outside the repository: as cited in W1, W3, W5 and W7 (search excerpts or secondary reports; not re-read for
this report). No instruction-like text was found in the repository files or the workshop parts read for this report.
