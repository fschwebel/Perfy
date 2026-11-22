# W2: GAME, VR and RENDER rule cards

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W2: the GAME, VR and RENDER items. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

Summary: none of the 15 items of this group has had its advice compared with a known answer on a real PC. Four real-data contacts found a
defect (GAME.cpu1t, GAME.gpu, GAME.display, the GPU power tag); one confirmed a tag. The 4 VR and 3 RENDER items never ran on a real session.
Five GAME rules and the classifier take "the display's refresh" from the EDID preferred timing of display 0, not from the refresh Windows
runs. This can produce a harmful step: GAME.cpu1t can advise capping a 144 Hz display at 60 fps.

As of: 2026-11-22 (code at main 7bfc3a5f; documents and run records as committed). Read-only: nothing built or run.

Scope and method: rules read in the code (lines below), their tests and goldens, docs/design/advisor.md §6, analytics.md where a state or
tag is read, testing.md §12, the run records and the review notes. Claims about hardware or vendor software without a source are marked
*(unverified)*.

Abbreviations: WR = crates/perfy-analyze/src/advice/workload_rules.rs; WG, WRn, WC = workload_gpu.rs, workload_render.rs, workload_cpu.rs
(same folder); T-WR, T-WG, T-WRn, T-WCfg, T-WP = workload_rules_tests.rs, workload_gpu_tests.rs, workload_render_tests.rs,
workload_config_tests.rs, workload_policy_tests.rs; IT = crates/perfy-analyze/tests/workload_advice.rs; ADV = docs/design/advisor.md; ANA =
docs/design/analytics.md; RunA = docs/dev/runs/M10-calibration-runA-2026-10-16.md; R1114, R1122 =
docs/design/review-notes/advice-review-0.2.4-2026-11-14.md and advice-wording-review-2026-11-22.md; VRS = docs/dev/runs/N3-vr-spike.md. Gain
types: "measured figure", "model bound" (a formula over measured inputs), "estimate" (an outside figure or an assumed parameter), "none".

Common to every card (stated once):

- Evidence minimum (WR:662-687, ADV §6.1): GAME ≥ 3 sessions and ≥ 3 h on ≥ 2 days; VR ≥ 2 sessions and ≥ 1 h; RENDER ≥ 3 renders or ≥ 2 h.
  Below it an item is an early signal: information, confidence Low, no purchase.
- Recurrence before advice (DEC-205; WR:49-52, 2160-2169; ADV:1283-1293): 10 min of the condition on each of 3 UTC days. GAME.disk counts a
  day from 60 s [P] (WR:58). RENDER also accepts one session with 2 h of it [P] (WR:66). Information items have no recurrence test.
- Ageing: a workload whose last session ended more than 14 days ago [P] gives information only (WR:72-74, 6644-6675).
- Confidence shown: the mean label confidence of all the workload's seconds in the window (WR:1126-1128, 2572, 1798-1813), capped at Medium
  for inferred and VR items. One value per workload, not per item, and it does not measure whether the rule is right. "Perfy is confident:
  the readings behind this were clear." (words.rs:145) is printed on items whose rule was never checked against a real PC.
- Display source: `display.0.mode` is written from the EDID's first detailed timing, the preferred mode
  (perfy-collect/src/inventory.rs:153-157; edid.rs:60), of the primary display (perfy-win/src/display.rs:168-286). It is not the refresh
  Windows runs, and not necessarily the display the game is on. The classifier takes T from it (perfy-analyze/src/mapper.rs:918), and the
  GAME texts call it "the N Hz display" and "runs at N Hz". `QueryDisplayConfig` is already called, and its path target holds a
  `refreshRate` field (windows-sys 0.61.2, Win32/Devices/Display/mod.rs:819; the target's refresh rate per Microsoft Learn, not re-read
  here); Perfy does not read it.

### GAME.display Frame rate is capped

- Reads: CAPPED seconds of GAME (WR:2574); `headroom`, the median H over GAME's CAPPED seconds from 30 days of raw data, one value for all
  games (WR:491-492, 2575-2581); per session the median fps of the capped seconds (`fps_capped`, D-15), else the whole-session median
  `fps_p50` (WR:2265-2287, 2592-2596); `display.0.mode`, `.vrr`, `.refresh_rates` (WR:2201-2257). Rule WR:2584-2917;
  `display_near_card_limit` WR:2349-2418.
- Fires when: CAPPED ≥ 30 % of GAME seconds (WR:77, not marked [P]). Then, by branch:
  - no headroom: insufficient evidence;
  - g = min(1/(1−H), 2.0 [P]) < 1.10 [P]: information, the PC is close to its limit;
  - median fps ≥ 0.95 [P] × refresh on a VRR display of 120 Hz or more: information;
  - at the refresh, EDID maximum ≥ 1.05 [P] × mode: advised step;
  - at the refresh otherwise: information, with a display purchase as an option note;
  - below the refresh: advised cap step. The advised branches also need the recurrence.
- Advises: "Set the refresh rate to M Hz in Windows ... runs at N Hz", or "Raise the frame cap that held the game at about F fps ... to the
  N Hz refresh" (with VRR: a few fps below it). Every branch with g ≥ 1.10 adds the note "No GPU purchase is advised: the GPU is not what
  limits the frame rate". The ceiling is "up to F × g fps", bounded by refresh / F. Gain type: model bound. H is measured; the bound assumes the time per
  frame stays the same at a higher rate (ANA:481-484) and is capped at 2× [P].
- Ground truth: the frame cap and vsync settings of the game and of the driver, and the refresh Windows runs (Settings, System, Display,
  Advanced display), reported by the user. For the bound: the same scene uncapped, measured with PresentMon or the game's benchmark.
- Failure modes:
  - FP, possible: the cap is deliberate or fixed by the engine (a game locked at 60 fps, a battery or noise cap on a laptop). The raise-cap
    step then cannot apply or is unwanted; Perfy reads no cap setting.
  - FP or wrong step, possible (prevalence *(unverified)*): Display source. Case 1: the EDID prefers 60 Hz, lists 144 Hz among its other
    timings, and Windows already runs 144 Hz. The item says "Set the refresh rate to 144 Hz ... runs at 60 Hz". Case 2: the EDID prefers 144
    Hz and Windows runs 60 Hz, the AR-06 case this step was built for. The step is not given, and with T = 6.9 ms vsync at 60 fps fails the
    quantisation test. If the app-limiter rule holds (inferred), the item asks to raise a frame cap that does not exist. The policy test
    T-WP:395-411 supplies a mode string that the collector does not write in case 2.
  - FN, possible: a limiter that spin-waits at a cap that is neither the refresh nor in the target list misses CAPPED and can be labelled
    CPU_1T. The list is 30, 60, 72, 90, 120, 144, 165 and 240 fps, ±1.5 % [P] (label.rs:527, 542); 141 fps on a 144 Hz VRR display is 2.1 %
    off.
  - Wrong bound, likely on PCs with several games: H is one median over all games, so the "at most N fps" figure mixes the idle time of
    light and heavy games. R1114 reported it ("median across games"); it is still open.
  - Wrong note, possible: with CAPPED ≥ 30 % GAME.gpu is not evaluated in any branch (WR:3117). With g ≥ 1.10 the note above then says the
    GPU is not the limit even when the GPU limited half or more of the other seconds (for example a vsync'd game near the card's limit on a
    60 Hz display).
- Evidence today:
  - Tests: 13 unit tests in T-WR:178-1718 (GPU-tier suppression, headroom trend, missing headroom, 120 Hz, VRR at the refresh, below the
    refresh, little headroom, below the minimum gain, cap below the refresh, capped frame rate (3), gain bound); T-WP:395, 447; goldens
    this-machine-week and early-signals (information at the refresh, 60 Hz); classifier test tests/game_spin_cap.rs (fixture F10d, built
    from the statistics of the 2026-10-14 hour).
  - Real data: one capped hour on 2026-10-14 (60 fps on 60 Hz). Before DEC-150 it was nearly all LIMITED; the item would predict about +16 %
    (H ≈ 0.14), and no uncapped run has checked that (calibration-2026-10-14-game.md:8-31). S3b: CAPPED 72.9 % after trimming, 37 %
    untrimmed, one benchmark of 59 s (RunA:64-71). The 0.1.448 audit listed the item "to act on" (live-audit-0.1.448:84), before DEC-204.
  - Never observed: a VRR or high-refresh monitor, the set-refresh step, a cap below the refresh.
- Depends on: classifier state CAPPED (vsync, app limiter, spin; ANA §7.2) and `label.headroom`; PresentMon frame data; Display source; [P]
  1.10, 0.95, 2.0, 1.05; quantisation tolerance P11 (kept after run A, RunA:291-295).
- Confidence: detection Medium: CAPPED was met on one 59 s benchmark and one real capped hour, but T comes from the EDID preferred timing.
  Advice Low: the step and the words "runs at N Hz" rest on a value that is not the refresh Windows runs, and the bound has never been
  compared with a measurement.
- Cheapest validation: on the development PC, set Windows to another refresh, if one is offered, and read `display.0.mode` (5 min). Then run
  one benchmark capped at 60 fps and the same benchmark uncapped, and compare the uncapped fps with the item's "at most" figure.

### GAME.vsync Frame rate drops in steps with vsync

- Reads: tag `vsync_quantised`; GPU, CPU_1T and CPU_ALL dominant seconds; median session fps; `display.0.vrr`, `display.0.mode`
  (WR:2918-3004).
- Fires when: `vsync_quantised` ≥ 10 % of GAME seconds (WR:102, not marked [P]), and not when a VRR range is advertised and the sessions'
  median fps lies inside it. Advice needs the recurrence.
- Advises: on a display that advertises VRR, turn variable refresh on. Lower the graphics settings when the GPU limited at least as many
  seconds as the processor. When the processor limited ≥ 10 % of gaming time, the main-thread settings, or a cap at half the refresh.
  Without VRR, a purchase: "a display of ≥ 120 Hz with VRR" (medium cost). Gain type: none.
- Ground truth: vsync on (game or driver) and PresentMon frame times clustered at multiples of the refresh period with SyncInterval ≥ 1.
  Induced: a GPU-heavy benchmark with vsync on, at settings that run 45-55 fps uncapped on a 60 Hz display.
- Failure modes:
  - FN, possible: VRR off in the driver or the monitor's menu, on a display that advertises it, with the median fps inside the range. The
    quantised seconds are real, but the item is suppressed (WR:2921-2924), so its first step, "turn on variable refresh", is never given.
    The VRR flag is the EDID advertisement, not the active state.
  - FN, possible: vsync forced in the driver while the game presents with sync interval 0. A sync interval of 0 is read as not quantised
    (label.rs:511-512); how PresentMon reports a driver override is *(unverified)*.
  - FP, possible: Display source (the game on a second monitor, or a refresh in Windows other than the EDID preferred one): n·T is computed
    for the wrong period.
  - Wrong step, possible: the step follows the GPU and CPU dominant shares of the whole gaming time (WR:2953-2977), not of the quantised
    seconds. A game whose quantised seconds are CPU-limited and whose other seconds are GPU-limited gets "lower the graphics settings".
- Evidence today:
  - Tests: T-WCfg:230 (VRR range, step split); classifier test label.rs:1114 and fixture F10b (ANA:983); goldens this-machine-week (advised)
    and early-signals.
  - Real data: none. S3b had vsync on without missing the refresh: CAPPED, not quantised.
  - Never observed: a quantised-but-limited second.
- Depends on: classifier tag `vsync_quantised` (quantised-but-limited override, ANA:478-480); tolerance 0.03 [P]; Display source; VRR flag
  from the EDID.
- Confidence: detection Medium: the quantisation test is direct and guarded by the sync interval, but it has no real positive. Advice
  Medium: the steps are the usual remedies, but the VRR guard removes the item in the one case where its VRR step is the fix.
- Cheapest validation: on the development PC, 10 min of a GPU benchmark with vsync on at settings below 60 fps (expect the tag and the
  settings step), then with vsync off (expect neither).

### GAME.vram VRAM spill

- Reads: VRAM ON seconds of the busiest GPU (`on_max`); tags `spill` and `vram_full` (`vram_full` only chooses the wording);
  `game_vram_holders`, the other programs that held ≥ 2 GiB [P] of GPU memory during GAME, from the two largest holders stored per card
  (perfy-collector/src/workload_cmd.rs:1803-1987); the sessions' top images (inference runtimes); `game_vram`, the session peaks of the
  game's own process; `gpu.N.vram`. Rule WR:3005-3115; purchase WR:2424-2491.
- Fires when: VRAM ON ≥ 5 % [P] and `spill` ≥ 1 % [P] of GAME seconds. Advice needs the recurrence of VRAM ON.
- Advises:
  - Close the holders named, or, without holder data, a generic list or "unload the local AI models".
  - Lower the textures or the resolution.
  - Purchase "a GPU of the N GB VRAM class" (12, 16, 20, 24 or 32 GB), sized as 1.15 × the second-highest session peak of the game's process
    over ≥ 2 [P] sessions; none when that fits the installed VRAM.
  - Gain type: none. The size is an estimate: a measured peak times a fixed margin. A game sizes its streaming pool to the budget it is
    given, so its use on one card is not its need on another *(unverified)*.
- Ground truth: the game's dedicated and shared GPU memory in Task Manager; PresentMon frame-time stutter at the same time as shared-memory
  growth; the effect of a lower texture setting. Induced: hold 8-10 GB of VRAM with a loaded model, then play at 4K with high textures.
- Failure modes:
  - FP, possible: the VRAM score is spill gate × max(ramp(v, .90, .98), ramp(s, .02, .10)) (score.rs:846-889). So when the top process's
    non-local memory grows by 6.8 % of capacity over its baseline (about 1.1 GB on 16 GiB), VRAM is ON and `spill` is set while dedicated
    memory is far from full. A game that allocates system-memory heaps after its first 30 s would fire. Unverified on any game; the same
    signal misread a partial LLM offload (M10A-F01).
  - Unchecked text: the summary says the spill "shows as stutter", but the rule does not read the `stutter` tag (ANA:381).
  - Wrong advice, likely on laptops: the GPU purchase is offered there too. WR:2424-2491 has no laptop test (X.nvme has one, WR:6388).
  - Wrong step, possible: the holders are counted over all GAME seconds read, not over the spill seconds, and only the two largest holders
    per card are stored.
- Evidence today:
  - Tests: T-WR:1835, 2734, 2743, 2755, 2994; T-WCfg:287; IT:1876 (two GPUs); fixtures F9, F9b; goldens this-machine-week and early-signals.
  - Real data: no game spill recorded. Signal `s` read 0.000 at every quantile in S3a, S4 and S4c, and the interval of the spill onset P6
    was empty (RunA:260-265).
  - Never observed: a game spill, a holder named, a purchase.
- Depends on: classifier VRAM ON, `spill` and `vram_full` (ANA §5.3; score.rs:836-904); per-process GPU memory series `gpu.proc.*`; [P] 5 %,
  1 %, 2 GiB, 2 sessions; installed VRAM from the inventory.
- Confidence: detection Low: the spill signal is not calibrated and can fire without VRAM pressure. Advice Medium: closing the programs
  named and lowering textures are safe; the purchase size is an estimate.
- Cheapest validation: on the development PC, 15 min of a benchmark at 4K with maximum textures, once with an 8-10 GB model loaded in Ollama
  and once without. The item should appear only with the model and should name it. Add one light game with free VRAM and check that no
  `spill` appears.

### GAME.gpu GPU-bound

- Reads: GPU dominant seconds; CAPPED share; `display_holds` from GAME.display; median of the sessions' `fps_p50`; `display.0.mode`, else
  the top of the VRR range; stored games; GPU vendor (WR:3116-3278).
- Fires when: GPU dominant ≥ 50 % of GAME seconds (WR:111, not marked [P]), CAPPED < 30 %, and GAME.display not advising. Median fps ≥ 0.9
  [P] × refresh: information. Below: advised, with the recurrence.
- Advises:
  - Upscaling, named by GPU vendor, and lower the most expensive settings.
  - Ceiling: "With any faster graphics card: up to min(1/(1−x), refresh/fps)", x the GPU-bound share.
  - Purchase "a higher GPU tier" (high cost) when that bound ≥ 1.10 [P].
  - Gain type: model bound. The 1/(1−x) term is Amdahl with an infinitely fast GPU over a share of seconds; it assumes a fixed amount of
    work, which a real-time game is not. Only the refresh/fps term bounds the frames the display shows.
- Unreachable branch (arithmetic, WR:3129, 3218, 3227): with x ≥ 0.5 and fps < 0.9 × refresh the bound is above 1.11. The "No GPU purchase
  ... less than 10 %" branch (WR:3233-3238) therefore cannot be reached when the frame rate is known, and every GPU-bound game below 90 % of
  the refresh gets the purchase.
- Ground truth: PresentMon GPU busy close to the frame time, and fps rising at a lower resolution. For the bound: the fps at a very low
  resolution (the processor's limit) against the display's refresh.
- Failure modes:
  - FP, rare (needs 10 min on 3 days): a GPU stress test (FurMark, OCCT) presenting in the foreground is labelled GAME. The GAME fallback
    has no stress-tool exclusion (ANA:226-227); `is_stress_tool` serves only the cross rules (WR:386).
  - Wrong advice: "a higher GPU tier" is offered on a laptop (no laptop test; likely there) and on the top card of its line (no facts check;
    rare).
  - FN, possible: CAPPED ≥ 30 % suppresses the item even with GPU ≥ 50 % (see GAME.display).
  - Possible either way: Display source decides "at the refresh" and the text "on the N Hz display".
- Evidence today:
  - Tests: T-WR:140, 178; T-WP:270, 314, 341, 366, 707, 729; IT:646; golden gpu-power (information at 60 fps on 60 Hz).
  - Real data: S3a GPU dominant 84 % after trimming, 55 % untrimmed, one 50 s benchmark (RunA:55-62); one 96 s game GPU-limited 98 %
    (live-audit-0.1.448:78). R1114 AR-05: on the development PC the item advised a GPU purchase at 60 fps on a 60 Hz display; DEC-204 fixed
    that.
  - Never observed: the advised branch with its purchase on real data.
- Depends on: classifier GPU dominant (frame verdict 0.9/0.75 [P], an open decision, PROGRESS.md:393; GPU ramp onset P4 0.890 kept,
  RunA:245-249); CAPPED; session fps; Display source; GAME.display.
- Confidence: detection Medium: the frame verdict is a direct reading, but rests on one benchmark and thresholds still open. Advice Medium:
  the free steps are standard; the purchase gate never decides, and laptops are not excluded.
- Cheapest validation: run S3a at 4K and again at 720p on the development PC, and compare the 720p fps with the stated bound. Play a game
  that runs 45-50 fps at 4K for 10 min on each of 3 days to reach the advised branch.

### GAME.cpu1t Main thread limits the game

- Reads: CPU_1T dominant seconds; tags `x3d_misplaced` and `ccd_split_game`; from the history, the parked share of the CCD without V-Cache
  (`x3d`) and the Game Bar listing (`game_listed`); D5 state; `cpu.name`; the GAME.ecores condition; median fps against the refresh
  (WR:3279-3454; WC:247-273).
- Fires when: CPU_1T dominant ≥ 20 % [P] of GAME seconds. "Placed" (parked share ≥ 50 % [P] and not one misplaced second): information.
  Otherwise advice needs the recurrence.
- Advises:
  - X3D parts: the Game Bar "Remember this is a game" step or check, the D5 restore step or check, then the main-thread settings step.
  - Other CPUs: the main-thread settings step; a note that a faster CPU or faster memory raises the limit; on hybrids, the E-core pointer
    first; on two-CCD AMD parts, a note on the CCD split.
  - All: "Cap the frame rate at the display's N Hz" when median fps ≥ 1.05 [P] × the refresh.
  - Gain type: none.
- Ground truth: PresentMon CPU busy close to the frame time with GPU busy ≤ 75 %, and fps unchanged at a lower resolution. On X3D: the
  parked cores of the second CCD (Task Manager or HWiNFO) and the Game Bar setting, reported by the user.
- Failure modes:
  - FP, possible: a spin-waiting limiter at a cap outside the target list is labelled CPU_1T (see GAME.display). The only real-data instance
    of this item was such a case: 53 % of an hour (calibration-2026-10-14-game.md:15-24), and, in DEC-153 (decisions.md:301), "one CPU
    thread limited the game in 34 % of 14 h of gaming over 8 days".
  - Harmful step, possible (depends on the EDID, prevalence *(unverified)*): Display source. On a 144 Hz monitor whose EDID prefers 60 Hz, a
    CPU-bound game at 100 fps gets "Cap the frame rate at the display's 60 Hz" (WR:2543-2556, 3408-3416), which would cut its frame rate by
    40 %.
  - Wrong step, possible: on X3D one 30 s `x3d_misplaced` episode in 30 days turns "placed" into "misplaced" (`mis == 0.0`, WR:3348-3350)
    and gives the Game Bar and D5 steps. R1114 reported this; it is still in the code.
  - FN: unknown rate. Run A did not inform the CPU_1T ramp or its weight (RunA:310-313).
- Evidence today:
  - Tests: T-WR:2070, 2086, 2097, 2126, 2187, 2296; IT:1106 (Intel), 1366 (Ryzen); goldens intel-hybrid-ecores, intel-hybrid-week,
    ryzen-9-7950x-week; classifier test game_spin_cap.rs:149; fixtures F4c-F4e.
  - Real data: the false positive above, fixed for limiters at listed targets. The 0.1.352 audit listed the item "to act on"
    (live-audit-0.1.352:52).
  - Never observed: a confirmed CPU-bound game after the relabel.
- Depends on: classifier CPU_1T (frame verdict, CPU_1T ramp), CAPPED_SPIN (DEC-150), `x3d_misplaced`, parked flags, `ccd_split_game`,
  `ecore_misplaced`; D5; Display source; [P] 20 %, 50 %, 1.05.
- Confidence: detection Low: real data has shown one large false positive, and the ramp is not calibrated. Advice Medium: the steps are
  reversible settings, but the frame-cap step can be harmful and the X3D verdict changes on one 30 s episode.
- Cheapest validation: on the development PC (an X3D part), a CPU-bound title at 720p uncapped with the Game Bar box ticked, then unticked
  (expect "placed", then "misplaced"). Add one spin-capped run at 141 fps, or another unlisted cap, to check for the CPU_1T false positive.

### GAME.disk Game data on a hard disk

- Reads: DISK dominant seconds of HDD-class disks; tag `stutter_disk`; sessions with an HDD limiter and their games; HDD episodes during
  GAME whose top I/O list holds a session's game; disk classes from the inventory (WR:3459-3596; `move_target` WR:2515-2534).
- Fires when: HDD dominant ≥ 5 % [P] of GAME seconds; or `stutter_disk` ≥ 60 s [P] together with at least one HDD-limited second, session or
  game read. Advice needs 60 s on each of 3 days.
- Advises: move the named games' install folders to an NVMe drive (else an SSD; "if the PC has one" when no disk has a class) through the
  launcher's move option. With hard disks only, the purchase "an SSD for the games" (medium cost, advised; D-14). Gain type: none.
- Ground truth: the game's install drive (the launcher's library folder); per-process reads in Resource Monitor while the game loads; load
  times from the HDD against an SSD.
- Failure modes:
  - FP, possible: background I/O on the HDD during a GPU-bound game (a download to an HDD library, a backup, indexing). DISK wins ties
    within .05 over GPU (ANA:442), and the frame verdict does not exclude DISK, so those seconds count as HDD-limited and the move step
    names a game installed on the SSD. Item 249 fixed only the stutter path.
  - FP, rare since 249: `stutter_disk` reads the HDD's latency, not the game's own reads (ANA:388); the game-read test now limits it.
  - The step itself: none found wrong (a launcher move is reversible).
- Evidence today:
  - Tests: T-WR:910, 3095; T-WCfg:393, 429; goldens this-machine-week and early-signals.
  - Real data: none for the item. S6 shows DISK dominant 99 % on the HDD during a write, not during GAME (RunA:102-109).
- Depends on: classifier DISK dominant with disk class, `stutter_disk`, episode top lists (cause); [P] 5 %, 60 s.
- Confidence: detection Medium: HDD dominance is a direct reading, but the tie order lets unrelated HDD I/O count. Advice Medium: the move
  is right when the game is on the HDD, but the game named can be wrong.
- Cheapest validation: the development PC has an HDD. Play a game installed on it for 3 sessions, then play a game installed on the SSD
  while copying a large file to the HDD. The item should name only the first game.

### GAME.ecores Game threads ran on the E-cores

- Reads: tag `ecore_misplaced`; overlap `ecore_cpu` (D-17); CPU_1T and CPU_ALL dominant seconds; `game_mode`, `power.plan`,
  `power.plan_guid`, `power.mode`; Game Bar listing (WC:58-241).
- Fires when: the overlap ≥ 5 % [P] of GAME seconds (rollups stored before D-17: both shares ≥ 5 %). Advice needs 10 min of the overlap on
  each of 3 days. At most Medium (inferred).
- Advises: Game Mode on (only when it is off); the Game Bar listing (a step, or a check); the Balanced power plan; a power mode other than
  Best power efficiency. The ceiling has no number, and a note advises against turning the E-cores off. Gain type: none (qualitative).
- Ground truth: where the game's main thread runs during CPU-limited frames, from a Windows Performance Recorder trace (CPU usage, precise)
  or the thread view of Process Explorer.
- Failure modes:
  - FP, possible (inferred from the documented condition, never measured): the tag tests group means (ANA:58, 401): P-class busy ≤ .30,
    E-class busy ≥ .40 and ≥ 2 × P-class. On an 8P+16E part, one saturated main thread on a P-core gives about 1/16 = .06 P-class busy. A
    game whose main thread runs on a P-core and whose workers run on the E-cores, the intended placement, therefore meets the tag. The D-17
    overlap also holds in that case, since the main thread makes CPU_1T dominant.
  - Wrong ceiling, possible: in that case the ceiling claims a gain from moving to the P-cores that does not exist. The steps (Game Mode,
    Game Bar) are harmless.
- Evidence today:
  - Tests: T-WCfg:131, 168, 198; IT:944, 970, 1020, 1032; goldens intel-hybrid-ecores, intel-hybrid-week; fixtures F16, F17 (i9-13900K
    layout, synthetic).
  - Real data: none. No Intel hybrid PC is available.
- Depends on: classifier `ecore_misplaced` (core-group kinds from the inventory, cpu-support.md §6.3), CPU_1T and CPU_ALL dominant, label
  rollup version 2 (overlap); [P] 5 %.
- Confidence: detection Low: inferred from group load and never observed on the hardware it targets. Advice Medium: each step is a
  reversible Windows setting.
- Cheapest validation: on one Intel 12th-14th generation hybrid PC, a CPU-bound game with a 10 min WPR trace recorded beside Perfy; compare
  the main thread's cores with the tag.

### GAME.gpupower Board power limit sets the GPU clock

- Reads: GPU tags `power` and `thermal`; GPU dominant seconds (evidence only); median fps against the refresh; `gpu_power_limit_read`; GPU
  vendor (WG:32-170).
- Fires when: `power` ≥ 20 % [P] of GAME seconds and `thermal` < 10 % [P] of the power seconds. Information; no recurrence; at most Medium
  when the driver's limit was not read.
- Advises: no step. Notes say where the power limit is set and how to undo a change. Ceiling: "about 1-3 % more frames per second, only
  while the GPU limits", or "few frames" at ≥ 90 % of the refresh. Gain type: estimate. One third-party review measured about +100 MHz
  of clock at +10 % power on one card model; the fps figure is inferred from it (ADV:937) and was not measured on any PC.
- Ground truth: board power against the driver's limit (AMD Software metrics, HWiNFO), and the fps change of a +10 % power limit on the same
  benchmark.
- Failure modes:
  - FN, likely on every non-AMD PC: on NVIDIA cards the tag never fires. NVML board power is read, but no power limit
    (perfy-agent/src/nvidia.rs:35-50). The only prior is 1002:7550 (perfy-analyze/src/inventory.rs:174-178). The NVML clock-event reasons
    (`gpu.clock.reasons`, bit 0x4 software power cap, metrics.md:186) are stored but the classifier does not read them. The same holds for
    AMD models whose ADLX manual tuning does not answer, and for Intel.
  - FP, possible: a GPU stress test labelled GAME (see GAME.gpu) runs at the power limit by design.
  - Wrong figure, possible for other card models: 1-3 % is an estimate from another card's reviews.
- Evidence today:
  - Tests: T-WG:104-295 (9 tests); T-WP:467; IT:617; golden gpu-power.
  - Real data: S3a board power 303 W of 304 W, no tag (M10A-F03, RunA:151-156; fixed by #79). 0.1.448: 91 of 96 s at ≥ 0.97 × the limit, no
    live tag (LE-02). 0.1.798: 40 of 40 relabelled seconds tagged; the report gave "board power at its limit 54 % of gaming time"
    (live-audit-0.1.798:200).
  - Never observed: a measured fps gain from a raised limit.
- Depends on: classifier GPU `power` (≥ 0.97 × the measured or prior cap) and `thermal` tags; the agent's ADLX power limit; [P] 20 %, 10 %.
- Confidence: detection Medium: confirmed on the development PC's card, absent on NVIDIA and most other cards. Advice Medium: information
  only, with an estimated figure.
- Cheapest validation: on the development PC, run S3a for 10 min, then again with the power slider at +10 % in AMD Software, then reset it.
  Compare the measured fps difference with "1-3 %".

### VR.encoder VR streaming encoder-bound

- Reads: tag `encoder_bound` of VR seconds (WR:3602-3647).
- Fires when: `encoder_bound` ≥ 10 % [P] of VR seconds; recurrence; at most Medium.
- Advises: lower the encode resolution or the bitrate in the streaming software, or choose another codec; a note that no GPU purchase is
  advised. Gain type: none.
- Ground truth: the streaming software's encode timing (the Oculus Debug Tool performance overlay, Virtual Desktop's overlay; field names
  *(unverified)*) and the Video Codec engine in Task Manager.
- Failure modes:
  - FP, possible: another program encodes during VR (OBS, or the driver's recording with the hardware encoder) and raises Video Codec to ≥
    0.90. Lowering the stream's bitrate may then not help.
  - FP or FN, unknown rate: Video Codec ≥ 0.90 for ≥ 5 s is a proxy for the encoder's limit. On GPUs with several encoder instances it may
    read lower or higher than the limit *(unverified)*.
  - A wired headset encodes nothing and never fires; that is correct.
- Evidence today:
  - Tests: T-WR:1242; fixture F13b (synthetic, VRS:57-59).
  - Real data: none. No second was ever labelled VR (VRS:80-82, VRS-F03); run A did not cover the encoder tag (RunA:310-313).
- Depends on: classifier workload VR (a streamer's Video Codec share ≥ 5 % [P], or a compositor; workload.rs:71-82, 289-313) and
  `encoder_bound` [P].
- Confidence: detection Low: never seen on a real stream. Advice Medium: lowering the encode resolution or the bitrate is the usual lever,
  and harmless.
- Cheapest validation: one Quest Link or Air Link session with the encode resolution and the bitrate set high in the Oculus Debug Tool, with
  the overlay recorded.

### VR.gpu GPU-bound in VR

- Reads: GPU dominant seconds of VR; `encoder_bound` share (WR:3648-3712).
- Fires when: GPU dominant ≥ 50 % of VR seconds; recurrence; at most Medium.
- Advises: lower the VR render resolution or the headset refresh rate. When `encoder_bound` < 10 %, the purchase "a higher GPU tier", with
  the ceiling "With a GPU about 1.5 times as fast: about N % more fps on average" (Amdahl with k = 1.5 [P], WR:235-236, 3673-3683). Gain
  type: estimate, from an assumed speed-up, not a bound on any measured quantity. DEC-204 removed the same 1.5× example from GAME.gpu
  (ADV:1328).
- Ground truth: the VR runtime's performance overlay (the app's GPU time against the frame budget; ASW or reprojection active).
- Failure modes:
  - FN, likely: when the app misses the refresh, the runtime halves its rate (ASW) and the GPU is no longer busy for the whole frame.
    ANA:490-491 states that "ASW halving hides GPU limits", and headset-side timing was dropped (VRS:3-6). The usual GPU-limited state in VR
    therefore does not read as GPU-bound.
  - FP, possible: the GPU is near full use while the app still holds the refresh; the summary then says the runtime fills in missing frames,
    which is false.
  - Wrong advice, possible: a GPU purchase on a laptop (no laptop test). The 1.5× average gain does not describe a VR pipeline at a fixed
    refresh; the note mentions the half-rate steps.
- Evidence today:
  - Tests: T-WR:1242; golden gpu-power (advised, with the 1.5× ceiling); fixture F13 (synthetic).
  - Real data: none.
- Depends on: classifier workload VR; GPU dominant in VR, from the utilisation score without frames (VRS:53-54); [P] 1.5.
- Confidence: detection Low: it does not see the runtime's half-rate state and was never seen on a real session. Advice Low: the purchase
  ceiling rests on an assumed speed-up that the GAME rule dropped.
- Cheapest validation: one VR session with the render resolution at 150 %, then at 80 %, with the runtime's overlay; compare the ASW state
  with the item.

### VR.airlink Wireless VR streaming over a constrained network

- Reads: tag `air_link` (the PC's Wi-Fi transmits ≥ 50 Mbit/s during VR, ANA:393); NET ON of the busiest interface; overlap `air_link_net`
  (D-17) (WR:3715-3807).
- Fires when: the overlap ≥ 5 % [P] of VR seconds (rollups stored before D-17: `air_link` > 0 and NET ON ≥ 5 %); recurrence; at most Medium.
- Advises: connect the PC to the router by cable; put the headset on 5 GHz, or on 6 GHz when the headset and the router both support Wi-Fi
  6E. Gain type: none.
- Ground truth: the PC's active adapter (Wi-Fi or Ethernet, Windows Settings); the streaming software's latency and bitrate statistics.
- Failure modes:
  - FP, rare (prevalence *(unverified)*): a direct PC-to-headset link (a dedicated hotspot adapter) is one radio hop. "Each frame crosses
    the radio link twice" and "connect the PC to the router by cable" are then wrong.
  - FP, rare: any Wi-Fi upload ≥ 50 Mbit/s during a session on a Link cable sets `air_link`; with NET ON the item reads it as streaming over
    Wi-Fi.
  - Weak discrimination, inferred *(unverified)*: NET capacity is the lowest of three values, one of them a learned P99.9 over 10 s
    (ANA:353). A steady stream can itself become that learned value, so NET ON may hold whenever the stream runs, and the overlap would not
    separate a constrained network from a normal one. The advice is still the usual setup for wireless PC VR *(unverified: Meta's Air Link
    guidance)*.
- Evidence today:
  - Tests: T-WR:3227, 3263, 3296.
  - Real data: none.
- Depends on: classifier workload VR, `air_link`, NET ON (capacity rule), label rollup version 2; [P] 5 %, 50 Mbit/s.
- Confidence: detection Low: never seen, and NET ON may not discriminate. Advice Medium: wiring the PC is the standard advice for wireless
  PC VR.
- Cheapest validation: one Air Link session with the PC on Wi-Fi and one with the PC on Ethernet.

### VR.gpupower Board power limit sets the GPU clock

- Reads, Fires when, Advises: as GAME.gpupower, over VR seconds (WG:32-170, `w == Vr`); always at most Medium. The ceiling adds that the
  runtime's fixed frame rates can hide so small a gain. Gain type: estimate (the same 1-3 %).
- Ground truth: as GAME.gpupower, in a VR session.
- Failure modes: as GAME.gpupower (FN likely on any non-AMD card), plus every VR detection limit above.
- Evidence today: T-WG:134; IT:617; golden gpu-power. Real data: none (no VR session).
- Depends on: classifier workload VR, GPU `power` and `thermal`; [P] 20 %, 10 %.
- Confidence: detection Low: the tag works on the development PC's card, but VR was never recorded. Advice Medium: information only.
- Cheapest validation: during the VR session of VR.gpu, read the board power in AMD Software's overlay.

### RENDER.cpu All-core CPU-bound renders

- Reads: CPU_ALL dominant seconds of RENDER; tags `render_cpu`, `render_gpu`, `render_hwenc`; the sessions' top images; GPU kind and vendor
  from the inventory; CPU limit tags; the CPU line-up fact, else the CPU table (WRn:121-203; WR:3832-3866; WC:282-407).
- Fires when: CPU_ALL dominant ≥ 50 % [P] of RENDER seconds and at least one `render_cpu` second. One second is enough; item 247 removed the
  same one-second gate from RENDER.gpu (ADV:1360). Advice needs the recurrence, or one render with 2 h of it [P].
- Advises:
  - Render on the graphics card, when a GPU-capable renderer is among the busiest programs, GPU rendering is under 5 % [P] and the PC has a
    discrete GPU. For Blender the step names the setting.
  - Export with the GPU's video encoder, or with ffmpeg or HandBrake for the CLI encoders, "when its quality is good enough".
  - A CPU purchase from the table, with the ceiling 1/((1−x) + x/k), k the ratio of hardware threads, given at ≥ 1.10 [P]. With a line-up
    fact: "wait for the next generation". On a laptop: a note instead.
  - Gain type: model bound, for the same generation and clocks; power limits are not modelled, and a note says so.
- Ground truth: the renderer's device setting and its render time on the CPU against the GPU (Blender Benchmark), and the encoder used by
  the export.
- Failure modes:
  - FP, possible and harmless: a CPU render by choice (the scene does not fit the GPU's memory, or the renderer is CPU-only). The GPU step
    is hedged ("if your renderer supports it").
  - FN, possible *(unverified for renderers)*: the GPU route counts per-process Compute ≥ 50 % or 3D ≥ 80 % (ANA:197). A Vulkan compute load
    read 0 on both on this PC (M10A-F02). GPU render seconds on an engine class that is not counted would make the GPU step reappear.
  - Over-estimated bound, possible: the purchase bound assumes linear scaling with threads at the same clocks.
- Evidence today:
  - Tests: T-WRn:126, 137, 160, 187, 347, 370; T-WCfg:973; T-WP:786; classifier tests/render.rs. No golden.
  - Real data: none. The live audit with a real render is still open (PROGRESS.md:118, item 137).
- Depends on: classifier workload RENDER (34 program stems, or `perfy run --workload render`), CPU_ALL dominant, the render tags; CPU facts
  (valid 90 days) and the CPU table; [P] 50 %, 5 %, 2 h.
- Confidence: detection Medium: all-core dominance is a direct reading, but it was never seen on a real render. Advice Medium: the steps are
  hedged; the purchase uses a model bound.
- Cheapest validation: Blender Benchmark on the CPU for 10 min on each of 3 days, or `perfy run --workload render -- ffmpeg` with libx264 on
  a long file; then the same render on the GPU.

### RENDER.gpu GPU-bound renders

- Reads: GPU dominant seconds of RENDER; `render_gpu` share (WRn:205-239).
- Fires when: GPU dominant ≥ 50 % and `render_gpu` ≥ 50 % [P] of RENDER seconds. Information.
- Advises: nothing to change. A note says that Perfy cannot estimate a faster card's gain and that the card must be one the renderer
  supports. Gain type: none.
- Ground truth: the renderer's device and the GPU's use (Task Manager Compute and 3D, the vendor's overlay).
- Failure modes:
  - FN, possible: the engine-class case of RENDER.cpu; the information is then missing.
  - FP, low impact: a GPU render is the designed behaviour, so even a wrong firing gives no step.
- Evidence today: T-WRn:208, 228. Real data: none.
- Depends on: classifier workload RENDER, GPU dominant, `render_gpu`; [P] 50 %.
- Confidence: detection Medium: the route's engine thresholds were never checked on a real renderer. Advice High: information only, no
  purchase.
- Cheapest validation: the GPU half of the RENDER.cpu run.

### RENDER.vram VRAM spill during renders

- Reads: VRAM ON, `spill`, `vram_full`; top lists of the VRAM episodes; the sessions VRAM limited; `render_gpu` seconds; installed VRAM from
  the inventory (WRn:241-368).
- Fires when: VRAM ON ≥ 5 % [P] and `spill` ≥ 1 % [P] of RENDER seconds. Advice needs the recurrence, or one render limited for 2 h [P].
- Advises: close the other programs that hold graphics memory; reduce the texture sizes, or set the renderer's texture memory limit.
  Purchase "a graphics card with more than N of graphics memory, supported by the renderer", only with at least one `render_gpu` second and
  ≥ 2 sessions limited by VRAM. Gain type: none; the purchase gives no size.
- Ground truth: the renderer's memory report (Blender's status bar "Mem" and "Peak", an out-of-GPU-memory error) and the shared GPU memory
  in Task Manager.
- Failure modes:
  - FP, possible: the spill-signal issue of GAME.vram. The item also fires for CPU renders, as designed (ADV:1139-1140).
  - Wrong purchase, rare: the gate takes one `render_gpu` second in the window and any two VRAM-limited sessions, CPU renders included
    (WRn:304-314).
  - Wrong purchase, likely on laptops: no laptop test.
- Evidence today: T-WRn:259, 274, 318; T-WCfg:1004. Real data: none.
- Depends on: classifier VRAM ON and `spill` (onset P6 not calibrated), workload RENDER, `render_gpu`; [P] 5 %, 1 %; 2 sessions.
- Confidence: detection Low: the signal is not calibrated and has never been seen in a render. Advice Medium: the free steps are safe; the
  purchase is gated.
- Cheapest validation: render on the GPU a Blender scene whose textures exceed the free VRAM, or use the GAME.vram method with a loaded
  model.

## Summary table

| Id | Detection confidence | Advice confidence | Depends on classifier states and tags | Cheapest validation |
|---|---|---|---|---|
| GAME.display | Medium | Low | CAPPED (vsync, app, spin), `label.headroom`, PresentMon fps, T from `display.0.mode` | Change Windows' refresh and read `display.0.mode`; capped against uncapped benchmark |
| GAME.vsync | Medium | Medium | `vsync_quantised` (quantised-but-limited), GPU/CPU_1T/CPU_ALL dominant | Benchmark with vsync on below 60 fps, then off |
| GAME.vram | Low | Medium | VRAM ON (v and s ramps), `spill`, `vram_full`, `gpu.proc.*` | Benchmark at 4K with and without an 8-10 GB model loaded |
| GAME.gpu | Medium | Medium | GPU dominant (frame verdict 0.9/0.75 [P]), CAPPED, session fps | S3a at 4K and at 720p; one GPU-bound game on 3 days |
| GAME.cpu1t | Low | Medium | CPU_1T, CAPPED_SPIN, `x3d_misplaced`, parked flags, `ccd_split_game`, `ecore_misplaced` | X3D game with Game Bar ticked and unticked; spin cap at 141 fps |
| GAME.disk | Medium | Medium | DISK dominant (HDD class), `stutter_disk`, episode top lists | Game on the HDD; game on the SSD during an HDD copy |
| GAME.ecores | Low | Medium | `ecore_misplaced`, overlap with CPU_1T/CPU_ALL dominant | One Intel hybrid PC with a WPR trace |
| GAME.gpupower | Medium | Medium | GPU `power`, `thermal` (measured or prior cap) | S3a with the power slider at 0 % and +10 % |
| VR.encoder | Low | Medium | workload VR, `encoder_bound` | One Link session with high encode settings |
| VR.gpu | Low | Low | workload VR, GPU dominant (utilisation, no frames) | One VR session at 150 % and 80 % render resolution |
| VR.airlink | Low | Medium | workload VR, `air_link`, NET ON, overlap | Air Link with the PC on Wi-Fi, then on Ethernet |
| VR.gpupower | Low | Medium | workload VR, GPU `power`, `thermal` | Board power during the VR.gpu session |
| RENDER.cpu | Medium | Medium | workload RENDER, CPU_ALL dominant, `render_cpu`, `render_gpu`, `render_hwenc` | Blender Benchmark on the CPU on 3 days, then on the GPU |
| RENDER.gpu | Medium | High | workload RENDER, GPU dominant, `render_gpu` | GPU half of the RENDER.cpu run |
| RENDER.vram | Low | Medium | workload RENDER, VRAM ON, `spill`, `render_gpu` | GPU render of a scene larger than the free VRAM |

Four sessions validate most of the table: a capped/uncapped/vsync/720p/power-slider benchmark day and a disk day on the development PC, one
evening with a Quest headset, one Blender day, and one Intel hybrid PC.

## Five weakest points of this group

1. **The refresh rate is not the one Windows runs.**
   - `display.0.mode` is the EDID preferred timing of the primary display (perfy-collect/src/inventory.rs:153-157; edid.rs:60). Five GAME
     rules (display, vsync, gpu, cpu1t, gpupower) and the classifier's CAPPED, quantisation and spin targets read it as the current refresh.
   - Consequences: the AR-06 fix ("a 144 Hz monitor left at 60 Hz") works only when the EDID prefers the mode Windows runs, and its test
     supplies a value the collector does not write in that case (T-WP:395-411). GAME.cpu1t can tell a 144 Hz display at 100 fps to cap at 60
     fps. Every text that says "on the N Hz display" can name the wrong rate. The display the game runs on is not determined either.
   - The refresh Windows runs per display is in the `QueryDisplayConfig` result Perfy already reads (`refreshRate`, windows-sys 0.61.2
     Devices/Display/mod.rs:819; meaning per Microsoft Learn, not re-read here).
   - Validation: 5 min on the development PC (change the refresh in Windows, read the inventory).
2. **No item has been checked against a known answer, and four of the five real-data contacts found a defect.**
   - GAME.cpu1t: 53 % of a capped hour, and 34 % of 14 h of gaming, were a spin limiter (DEC-150, DEC-153).
   - GAME.gpu advised a GPU purchase at 60 fps on 60 Hz (R1114 AR-05). GAME.display was "to act on" at the refresh (live-audit-0.1.448:84).
     The GPU `power` tag never fired until #79 (RunA:151-156; LE-02); after it, 40 of 40 seconds at the limit were tagged
     (live-audit-0.1.798:200), the one confirmation.
   - The 4 VR and 3 RENDER items have never run on a real session (VRS:80-82; PROGRESS.md:118). testing.md §12 has no scenario for VR,
     renders, game VRAM spill, HDD-bound games or Intel hybrids; its supplementary Quest Link session (testing.md:542-545) was not recorded.
   - The rules read 27 constants marked [P] (WR:56-236, WG:23-26, WC:16, WRn:14-16, workload_cmd.rs:1806), none of them calibrated. Five
     firing shares are not marked [P] (CAPPED 30 %, vsync 10 %, GPU 50 %, VRAM margin 1.15, two render sessions).
   - The certainty sentence comes from the classifier's mean label confidence and reads "confident" on all of these items.
3. **The VR items rest on detections that are not exercised.**
   - VR.gpu misses the runtime's half-rate (ASW) state, which ANA:490-491 says hides GPU limits.
   - VR.encoder uses Video Codec ≥ 0.90 as a proxy, and another encoder counts too.
   - VR.airlink's NET ON may hold whenever a stream runs (learned capacity, ANA:353; inferred).
   - VR.gpu keeps the 1.5× tier ceiling that DEC-204 removed from GAME.gpu.
   - One evening with a headset (Link cable, Air Link with the PC on Wi-Fi, Air Link with the PC on Ethernet, the runtime's overlay
     recorded) would give ground truth for all four VR items and the VR detection of #202.
4. **The GPU memory and GPU power items rest on signals that are not calibrated or are missing on most hardware.**
   - The `s` spill arm alone can set VRAM ON with free VRAM (score.rs:846-889). It read 0 in every run A scenario and its onset (P6) has an
     empty interval, so GAME.vram and RENDER.vram have no positive on record.
   - GAME.vram's size is the observed peak × 1.15, an estimate.
   - The `power` tag has no source on NVIDIA. `gpu.clock.reasons` is stored but not read, and the only prior is one AMD device id.
     GAME.gpupower and VR.gpupower are therefore given on almost no other PC, and their 1-3 % is an outside estimate.
   - The GPU and VRAM purchases (GAME.gpu, GAME.vram, VR.gpu, RENDER.vram) have no laptop test, unlike the CPU purchase (WC:287-329).
5. **The CPU-placement items infer placement from group loads.**
   - GAME.cpu1t's real-data history is one large false positive. Spin limiters at caps outside the target list (label.rs:542) still read as
     CPU_1T, and on X3D one 30 s misplaced episode changes "placed" into advice (WR:3348-3350).
   - GAME.ecores' group means (P-class ≤ .30 over all P-core logical processors) do not show where the main thread ran, and the item has
     never run on an Intel hybrid PC.
   - GAME.ecores' finding and ceiling can be wrong when the main thread runs on a P-core and worker threads on the E-cores, which is the
     intended placement. GAME.cpu1t's settings steps are reversible, but its frame-cap step reads the EDID refresh (point 1).
