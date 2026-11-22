# W4 Classifier reliability: workload, states, tags, dominant limiter

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W4: the classifier and the workload detection. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

The per-second classifier of `crates/perfy-analyze` (classifier version 16, `record.rs:81`) decides which advice rule
each second reaches. This part covers the workload detection, every resource state and every tag an advice rule reads,
and the dominant-limiter and confidence computation: inputs, conditions, readers, failure modes, evidence and the
cheapest way to get ground truth for each.

Status: workshop part W4, read-only review of main at 7bfc3a5f (2026-11-22). No code was run; values derived from
the code are marked "by reading". File paths without a directory are in `crates/perfy-analyze/src/`; rule lines
without a file are in `advice/workload_rules.rs`. Likelihood: likely, possible, rare; "deterministic" where the code
has no input for a case.

## Key facts

1. The workload label decides which per-workload rules see a second. Without a user mapping, GAME needs a discrete
   GPU, the agent's foreground, PresentMon frames and the game's own 3D use ≥ 0.30 (`workload.rs:1232-1276,
   1378-1380`); Game Mode never makes GAME from stored data (`mapper.rs:1776-1785`, analytics.md:151). VR, RENDER,
   MEDIA and VM have never been observed on real data.
2. CPU limits in games have a dead band: with total CPU busy between 0.68 and 0.90 (and u_core below 0.948) neither
   CPU_1T nor CPU_ALL can turn ON (`score.rs:474-569`, by reading), and the frame verdict only excludes resources, it
   never turns one ON (`label.rs:741-750`). The busiest thread is attached to the process with the most CPU time, not
   to its owner (`mapper.rs:14-18, 2002-2020`).
3. Since #83 the overall GPU utilisation enters the GPU score, and the PDH overall value is the busiest engine of any
   class (`perfy-collect/src/providers/gpu.rs:21-25, 303`): a saturated video encoder or copy engine now reads as
   GPU-bound, against analytics.md:307-310. Fixture F13b passes only because it sets no overall utilisation.
4. Inputs the design and the fixtures use are never filled on the live path: NVMe throughput capacity, learned network
   capacity, WAN rate, TCP retransmits, WCTEMP, GPU Total Committed, the pagefile disk, evicted bytes, TDC and EDC,
   the NVIDIA power limit and clock event reasons (`mapper.rs:107-185, 727-740, 1586-1618, 1706, 1766-1767`;
   `perfy-model/src/metrics.rs:586`; `perfy-agent/src/nvidia.rs:35-50`). The Broker feature, which carries every CPU
   temperature and power limit, is off by default (`docs/design/architecture.md:1083`, Level 1000).
5. The confidence class shown with every item is a coverage-and-margin index (`label.rs:793-804`), not a measured
   probability of being right: the S4c partial offload was VRAM-dominant with confidence about 0.8 (High) before #84
   (by reading), and wrong.
6. Run A (classifier version 6) kept all 13 thresholds provisional; ten classifier versions followed, including the
   centred median of DEC-224 that changes every state. Its exports are gone (`target\scenarios\` absent in the
   checkout and its worktrees on 2026-11-22) and the raw data of 2026-10-16 is past the 30-day retention
   (analytics.md:697). Run B was never done.
7. The three classifier defects of run A are fixed in classifier version 7: #83, a GPU-only LLM read as IDLE
   (6c6171d6); #84, a partial offload read as a VRAM spill (1569458e); #79, a GPU power tag that never fired
   (0d3c1c60, dc310e7d, d48d9d93, d432dc93). Each fix leaves a point open: the #84 seconds now read UNCONSTRAINED, not
   CPU_ALL or MEM_BW as testing.md expects (W4-10); the #83 fix makes encoder and copy engines count as GPU load
   (W4-06); the #79 tag exists only on AMD cards with ADLX tuning or the one prior row (W4-18).

## A. Cross-cutting cards

### W4-01 Workload detection
- Reads: per-second process rows (image, parent, CPU time, per-process 3D/Compute/Video Codec as the busiest engine over adapters, `mapper.rs:1965-1999`); the two largest GPU-memory holders per adapter (`gpu.proc.*`); the stored foreground row (`mapper.rs:1917-1927`); PresentMon fps and present mode; adapter 3D; `session.game_mode` (a setting: "on" maps to unknown, `mapper.rs:1776-1785`); the `[analytics]` map; `perfy run` flags. Rule order and code: `workload.rs:947-1229`.
- Fires when (first match wins): VR: a streamer (`ovrserver_x64`, `vrserver`, `virtualdesktop.streamer`) ≥ 0.05 [P] of the dGPU Video Codec, or a compositor (5 images) ≥ 0.01 [P] dGPU 3D or Compute for 5 s [P], held 15 s [P] (`workload.rs:72-82, 981-1048`). GAME: Game Mode active, a `game` mapping of the foreground, or the fallback: the foreground presents ≥ 30 fps [P] (≥ 10 fps [P] in flip or full-screen mode, or with render-GPU 3D ≥ 0.95 [P]) for 10 s [P], with its own dGPU 3D ≥ 0.30 [P], not a browser, player or render seed; grace 10 s [P], away 5 s (`workload.rs:84-99, 1050-1087, 1232-1276`). BUILD: trees of 94 tool stems and 6 affixes ≥ 0.50 [P] of the listed CPU time (`1089-1109`). RENDER: render-seed trees with CPU share ≥ 0.50 and ≥ max(2, 0.25 × LPs) CPUs, Compute ≥ 0.50, 3D ≥ 0.80 for 30 s, or Video Codec ≥ 0.20; grace 10 s; all [P] (`112-129, 1111-1142`). AI: the top GPU-memory or top CPU process is a runtime (9 names) or `python*` with dGPU Compute ≥ 0.20 [P] (`1144-1174`). VM: `vmmem*` ≥ 0.50 [P] of CPU. MEDIA: a browser or player at Video Codec ≥ 0.05 [P] with adapter 3D < 0.20 [P]. Else OTHER.
- Used by: every GAME.*, VR.*, BUILD.*, RENDER.* and AI.* rule counts only its workload's seconds; X.* rules group findings by workload; the CPU_1T weight (`score.rs:442-458`); frame data exist only in GAME seconds (`score.rs:290-299`); PresentMon targets (`workload.rs:1355-1395`); the AI state (`ai.rs:257`).
- Ground truth: a diary of programs and games with start and end times (or `perfy mark` / `perfy run` marks) compared with `query timeline --per minute`; for GAME the PresentMon target log.
- Failure modes:
  - FN GAME, deterministic on PCs without a discrete GPU: no dGPU gives no PresentMon target (`workload.rs:1378-1380`), so no frames and no fallback; games are OTHER unless mapped. Possible on any PC: a CPU-bound game whose own 3D use stays below 0.30 on a fast card (strategy, simulation, capped esports titles) is never GAME (`workload.rs:1257`), the case GAME.cpu1t is written for. No GAME without the agent (no foreground) or with the FrameTiming feature deselected.
  - FP GAME, possible: 3D editors and viewers outside the render and browser/player lists (Unreal Editor, Unity, CAD, media centres) pass the fallback after 10 s (docs/design/workload-coverage.md §2).
  - FN VR, likely for unlisted runtimes (PICO Connect, VIVE Business Streaming; workload-coverage.md §7). No real VR session was ever recorded (docs/dev/runs/N3-vr-spike.md, VRS-F03; no later record found).
  - BUILD, possible: Gradle, Maven, JavaScript bundlers and `dotnet build` outside `VBCSCompiler` are never BUILD (workload-coverage.md §5); any program started by `cargo run` or `go run` counts as BUILD through the tree rule.
  - AI, possible: runtimes outside the list (GPT4All `chat.exe`, llamafile) and a runtime that is neither the top GPU-memory nor the top CPU process are missed; any `python*` at Compute ≥ 0.20 (training, scientific GPU code) is AI and gets inference advice.
- Evidence today: `workload.rs` (47 unit tests), `tests/game_lowfps.rs` (6), `tests/game_focus.rs` (4), `tests/render.rs` (3), fixtures F3, F4, F12, F13, F22. Real data, development PC only: GAME (2026-10-14 hour, the 0.1.448 game), BUILD by `perfy run` (S2), AI (S4, S4c). Never observed: VR, MEDIA, RENDER, VM, GAME on another GPU vendor or without a dGPU.
- Depends on: stored process rows (top rows and an "other" bucket), the agent's foreground, PresentMon (FrameTiming, Level 1, architecture.md:1083), GPU kind facts (a GPU without a fact counts as discrete, `mapper.rs:706`), the user map.
- Confidence: detection Medium for GAME, BUILD and AI on the development PC, Low for VR, RENDER, MEDIA and PCs without a dGPU; as rule input it decides which rules see each second, so a wrong label sends the second to another rule set or to none.
- Cheapest validation: one week of program diary on two volunteer PCs (one without a dGPU or with an NVIDIA card, one 6-core CPU), compared minute by minute with the workload lane; a count of seconds per top image per workload from the stored rows to list unmatched games and tools.

### W4-02 Dominant limiter, frame verdict, confidence and episodes
- Reads: raw S of every resource; S̃ = median of t−2…t+2 (`pipeline.rs:241-248`); hysteresis ON at ≥ 0.6, OFF below 0.4 (`pipeline.rs:251-257`); causality marks (`pipeline.rs:1287-1320, 1443-1467`); frame verdict (`label.rs:720-750`); coverage weights (`score.rs`, the `coverage.add` calls).
- Fires when: dominant = highest S̃ among ON resources that are not suppressed or caused by an ON resource; ties within 0.05 [P] go by VRAM > MEM > DISK > COMMIT > MEM_BW > CPU_1T > CPU_ALL > GPU > NET [P] (`label.rs:337-449`). Frame verdict, GAME frames only: GPU-bound at GPU busy/F ≥ 0.9 [P] and C/F ≤ 0.75 [P], CPU-bound the reverse, capped when a CAPPED rule holds; it removes the other side from dominance (`label.rs:713-750`). Nothing eligible: CAPPED or UNCONSTRAINED (`pipeline.rs:901-936`). Confidence = coverage × (0.6 + 0.4 × ramp(margin, 0, 0.3)) × (1 with ≥ 2 onsets, else 0.8); MEM_BW and VR at most 0.74; High ≥ 0.75, Medium ≥ 0.5; reason LOW_COVERAGE below 0.5 coverage [P] (`label.rs:760-804`, `pipeline.rs:988-992`). Episodes: runs of raw S ≥ 0.4 that were ON, ≥ 10 s, merged across ≤ 15 s (`pipeline.rs:46-51, 1341-1438`).
- Used by: every rule that counts dominant seconds (GAME.gpu, GAME.cpu1t, VR.gpu, BUILD.cpu, BUILD.link, AI.vram, AI.bandwidth); every item's certainty class, which is the mean label confidence of its workload (`1126-1128, 1798-1813`); the episode-based rules (X.hdd, X.nvme, X.network, the cause blocks).
- Ground truth: induced bottlenecks with a known answer (S1-S7); for games PresentMon GPU busy against frame time per second.
- Failure modes:
  - Wrong dominant through the tie order, likely where no frame verdict exists (VR, every non-GAME workload, GAME without frames): ramps saturate at 1.0, so a render or driver thread at ≥ 0.97 beside a GPU at 1.0 ties and CPU_1T wins. Observed on 282 game seconds on 2026-10-09 (analytics.md:452-453) before the verdict existed; VR still has no verdict (`pipeline.rs:680-684`), so VR.gpu (GPU dominant ≥ 0.50) can miss a GPU-bound headset game.
  - CPU-bound frames with no CPU resource ON, possible: the verdict only excludes, so the dead band of W4-04 gives UNCONSTRAINED for frames the verdict calls CPU-bound.
  - Certainty shown to users does not measure correctness, likely: S4c before #84 had VRAM coverage 1.0, a margin above 0.3 and one onset, so confidence 0.8, High, on a wrong label (by reading `score.rs:899-903` and `label.rs:793-804` with run A's S4c values). The "independent" onsets of CPU_ALL (u and u_core) come from the same counters.
  - Episodes keep frame-excluded resources (LE-10; `pipeline.rs:1341-1374` has no exclusion check): a CPU_1T episode is listed for a GPU-bound game.
- Evidence today: `label.rs` (21 unit tests: dominance, ties, exclusion, the confidence formula), fixtures F3b and F10d, `tests/properties.rs` (missing signals never raise confidence; alternating scores give at most one episode). No study relates High, Medium and Low to the share of correct labels.
- Depends on: every state card below; PresentMon; the provisional tie order (analytics.md §14 item 5).
- Confidence: detection Medium (explicit, tested rules; tie order and verdict thresholds [P]); as rule input the certainty class is Low as a measure of correctness.
- Cheapest validation: count, over run B, the seconds whose dominant changes when the tie order is reversed (an offline script over `label.score.*` and `label.role.*`); label 20-50 induced windows with their known answer and report the share correct per confidence class.

### W4-03 Idle gate (IDLE)
- Reads: u; the foreground top thread t (w = 1 only); g = max(`gpu.util`, 3D, Compute) on any adapter (the PDH `gpu.util` includes every engine class); fps; disk busy and throughput; u_net; MEM S (`pipeline.rs:1582-1650`).
- Fires when: IDLE unless u ≥ 0.10 [P1], t ≥ 0.5, g ≥ 0.15 [P2], fps ≥ 10, a disk at b ≥ 0.2 or ≥ 50 MB/s, u_net ≥ 0.1 or MEM S > 0 (`pipeline.rs:53-59`); unlabelled, not IDLE, without CPU busy time and process section (`pipeline.rs:1531-1533`).
- Used by: every rule (IDLE seconds carry no workload). The store keeps IDLE seconds' process rows on a 10 s grid only (`pipeline.rs:1519-1522`), so a wrong IDLE also removes the rows later rules and relabels need (LE-09).
- Ground truth: S1 (idle desktop, user away) for IDLE; every load scenario for ACTIVE.
- Failure modes: FP IDLE, possible: a load on a device the gate does not read, such as an NPU (no GPU instance since NPU-EXCLUDE, analytics.md:162-165); a background single thread on a many-core CPU is IDLE with `bg_spinner` by design (F15). Historical: #83, a GPU-only LLM IDLE in 111 of 119 s, fixed in version 7 (6c6171d6). FN IDLE, rare and harmless: background activity ≥ 10 % gives ACTIVE OTHER, which no workload rule reads.
- Evidence today: S1 IDLE 97.3 % (version 6); `tests/missing_inputs.rs` (10), the all-idle property; P1 proposal 0.067 in (0.054, 0.079]; P2 conflict before #83, not measured again since.
- Depends on: PDH per-LP busy, the process snapshot, the GPU utilisation sources.
- Confidence: detection High for CPU and GPU loads, Medium for accelerators; as rule input Medium.
- Cheapest validation: S1 again (10 min) on the current version; 10 min of an NPU load where one exists.

## B. Resource states

### W4-04 CPU_1T (single thread)
- Reads: `cpu.thread.max_busy` (t) and `cpu.thread.saturated` (k: threads ≥ 0.9 in the busiest thread's owner, `perfy-model/src/metrics.rs:567`), which the mapper attaches to the stored row with the most CPU among rows using ≥ t CPUs, thread id 0 (`mapper.rs:14-18, 2002-2020`); u; foreground tree and workload members (w); busiest LP; PresentMon corroborator (`score.rs:431-460, 515-569`).
- Fires when: S = ramp(t, 0.85, 0.97) × (1 − ramp(u, 0.6, 0.8)) × w [P] with k ≤ 2 (k > 2 gives 0 and `thread_pool`); w = 1 for the foreground tree and GAME, VR, BUILD and AI members, else 0.5 [P]; ON at S̃ ≥ 0.6; suppressed while CPU_ALL is ON; excluded by GPU-bound or capped frames; S = 1 when frames are quantised with C > T and n ≥ 2 (`pipeline.rs:709-730`).
- Used by: GAME.cpu1t (CPU_1T dominant ≥ 0.20 of GAME time, `3279-3280`, with the X3D and D5 notes), BUILD.link (≥ 0.20 of BUILD time, `3938-3940`), GAME.ecores (CPU_1T plus CPU_ALL dominant share, `advice/workload_cpu.rs:58-73`).
- Ground truth: PresentMon CPU busy close to the frame time with GPU busy ≤ 0.75 of it; frame rate unchanged at a lower resolution; per-thread CPU in Process Explorer or WPA.
- Failure modes:
  - FN, possible (likely on 6-core CPUs in multi-threaded games; unverified, no such PC measured): above u = 0.68 the factor 1 − ramp(u) keeps S below 0.6, and CPU_ALL needs u ≥ 0.902 or u_core ≥ 0.948, so between the two neither CPU resource can be ON and a CPU-bound game reads UNCONSTRAINED (by reading). The 32-LP development PC cannot show it.
  - Misattribution, possible: t and k go to the row with the most CPU, not to the thread's owner; a background process using more CPU than the game (software video encoding for a stream, a shader compiler, an antivirus scan) takes the game's thread with w = 0.5, so S ≤ 0.5, the tag is `bg_spinner` and Explain names the other process. RENDER, VM and MEDIA members get w = 0.5 outside the foreground (`score.rs:442-447`).
  - FP, likely without frame data: render or driver threads that spin while waiting for the GPU reach t ≥ 0.97 and win the tie against GPU (W4-02); with frames they are excluded (F3b).
- Evidence today: `score.rs` tests (spinner, thread pool), F4, F4b, F14, F15, the monotonic property; S2 CPU_1T 33.3 % of a 42 s build; the 2026-10-14 hour labelled 1 372 s CPU_1T that were a spin-waiting cap (SPIN-CAP: F10d CPU_1T 15.2 % → 0.27 %). Never observed: a confirmed CPU-bound game.
- Depends on: stored process rows, PresentMon, the foreground, CPU_ALL.
- Confidence: detection Medium on many-core CPUs with frame data, Low on CPUs with ≤ 8 cores or without frames; as rule input Medium (GAME.cpu1t leads to CPU steps and purchases).
- Cheapest validation: one game at 720p lowest settings, uncapped (CPU-bound by construction), on a 6-core PC with PresentMon, 5 min, comparing CPU-bound frame seconds with CPU_1T and CPU_ALL seconds; the same run with a software stream encode in the background.

### W4-05 CPU_ALL (all cores)
- Reads: u (mean busy over unparked LPs), u_core (mean over cores of the busier unparked sibling), q (ready threads per unparked LP) (`mapper.rs:1440-1469`, `score.rs:474-512`).
- Fires when: S = max(ramp(u, 0.80, 0.97) [PAL], ramp(u_core, 0.90, 0.98) [P3], [u ≥ 0.7] × ramp(q, 2, 10) [PAL]); ON at u ≥ 0.902, u_core ≥ 0.948, or q ≥ 6.8 with u ≥ 0.7; caused_by MEM_BW while MEM_BW is ON (`pipeline.rs:1307-1310`); gates every CPU limit tag (`tags.rs:478`).
- Used by: BUILD.cpu (CPU_ALL dominant ≥ 0.50 of BUILD time, `4135-4136`), RENDER.cpu, X.cooling and X.power (CPU_ALL ON seconds as denominator, `6005-6024`, `advice/workload_cpu.rs:493-540`), GAME.ecores.
- Ground truth: all-core stress (S7), a parallel build (S2), the per-core view of Task Manager.
- Failure modes: FN, possible: build phases (dependency resolution, I/O, links) and parallel jobs at 85-90 % with idle SMT siblings sit below both ramps (S2: CPU_ALL 28.6 %, CPU_1T 33.3 %, DISK 16.7 % of 42 s); FP, rare (the queue term is gated on u ≥ 0.7); MEM_BW marks can take CPU_ALL out of dominance in games (W4-10).
- Evidence today: S7 100 % (met), S2 not met (short build); F2, F2b, F7, F8, F14, F18-F21; P3 conflict (S2 needs an onset ≤ 0.418, S4 one above 0.709).
- Depends on: PDH per-LP busy and parking, the topology, the NtQSI ready count.
- Confidence: detection High for sustained all-core loads, Medium for builds; as rule input Medium.
- Cheapest validation: run B's S2 with a build of at least 2 min (run A record §6); S7 with a half-thread load as negative.

### W4-06 GPU
- Reads: `gpu.util` (highest of ADLX, NVML and PDH; the PDH value is the busiest engine of any class, Video Codec and Copy included: `perfy-collect/src/providers/gpu.rs:21-25, 303`), `gpu.util.3d`, `gpu.util.compute`, and in GAME seconds the render GPU's frame GPU busy / F (`score.rs:772-810`, `signals.rs:264-272`).
- Fires when: S = max(ramp(g, 0.85, 0.97) [MS], ramp(rb, 0.80, 0.95) [P4]) with g = max(overall, 3D, Compute); ON at g ≥ 0.922 or rb ≥ 0.89; caused_by VRAM while VRAM is ON with s ≥ 0.02 (`pipeline.rs:1458-1461`); S = 1 for quantised frames with G > T.
- Used by: GAME.gpu (GPU dominant ≥ 0.50 with CAPPED < 0.30, `3116-3117`), VR.gpu (≥ 0.50, `3648-3649`), AI.bandwidth (`4836-4842`), the `vram_bw` tag (GPU ON), GAME and VR severities.
- Ground truth: PresentMon GPU busy close to the frame time; a frame rate that follows the resolution; S3a (uncapped 4K benchmark).
- Failure modes:
  - FP, likely in VR streaming with a saturated encoder, possible elsewhere: since #83 the overall utilisation enters g, and the PDH overall is the busiest engine of any class, so a Video Codec or Copy engine at ≥ 0.92 turns GPU ON. This contradicts analytics.md:307-310 ("encoder saturation never reads as GPU-bound"); F13b passes because its trace sets no overall utilisation (`tests/common/traces.rs:455-493`). VR.gpu then states that the GPU limited VR during an encoder limit (its purchase is withheld, `3667`).
  - FP, possible on NVIDIA in compute work: NVML's utilisation is the share of time in which a kernel ran (NVML API reference, `nvmlUtilization_t`, not re-read in this pass), so a light continuous kernel reads 100 %.
  - FN in VR, likely: no frame verdict; CPU_1T wins ties (W4-02).
- Evidence today: S3a GPU 84 % (trimmed; 55 % untrimmed), P4 kept in (0.851, 0.998]; the 0.1.448 game GPU 98 %; #83 relabel (the GPU-only LLM now GPU); F3, F3b, F9b, F10b, F13, F22. Never observed: another GPU vendor, VR.
- Depends on: PDH GPU Engine, the agent (ADLX or NVML), PresentMon, the HAGS fact.
- Confidence: detection High for desktop games with frames on the development card, Medium otherwise; as rule input Medium (GAME.gpu and VR.gpu lead to GPU purchases).
- Cheapest validation: one 5-min Quest Link or OBS hardware-encode window at maximum bitrate with low 3D load (GPU must stay OFF); one NVIDIA PC with a GPU benchmark at 4K uncapped and at 720p capped.

### W4-07 VRAM, spill and vram_full
- Reads: `gpu.vram.dedicated` (else `gpu.vram.used`) over the D3DKMT dedicated size (v); the top GPU-memory holder's non-local bytes above its baseline (s; lowest of its first 30 s, lowered by levels held 30 s, `score.rs:341-374`); its saturated threads (non-zero only when it is the busiest-thread owner row, W4-04); stutter; evicted bytes (`gpu.vram.evicted` is catalogued as planned and never collected, `perfy-model/src/metrics.rs:586`) (`score.rs:847-905`, `pipeline.rs:1196-1271`).
- Fires when: spill = (s ≥ 0.02 [P] unless the holder has ≥ 4 saturated threads [P] and v < 0.90) or evictions rising or (stutter and any non-local growth since the previous second); S = spill × max(ramp(v, 0.90, 0.98) [P7], ramp(s, 0.02, 0.10) [P6]); ON at v ≥ 0.948 or s ≥ 0.068 while spilling. `vram_full`: v ≥ 0.90 without spill (`tags.rs:1029-1045`).
- Used by: GAME.vram (VRAM ON ≥ 0.05 and `spill` ≥ 0.01, VRAM purchase, `3005-3010`), AI.vram (VRAM ON or dominant ≥ 0.20, `4768`), AI.bandwidth (VRAM ON < 0.05), RENDER.vram (`advice/workload_render.rs:240-243`); `vram_full` in GAME.vram's wording (`2496-2497`) and the history (`advice/workload_history.rs:318`).
- Ground truth: Task Manager's shared GPU memory of the process rising while dedicated memory is full, with frame-time spikes; a model larger than VRAM (S4).
- Failure modes: FP, possible: a game whose non-local use grows by ≥ 1.15 GB (0.068 of 16 GiB) above its first-30-s level without memory pressure (upload heaps after a level load; size unverified); the #84 exception needs ≥ 4 saturated threads, which games rarely show. FN, possible: no eviction counter; a spill under way at the collector's start is seen only after its level drops (item 368). Wrong advice, observed before #84: a deliberate partial offload read as a spill in 117 of 117 s (S4c, run A).
- Evidence today: S4 VRAM 100 % of 21 s (weak); S4c after #84: 112 of 118 s UNCONSTRAINED, 6 s VRAM (live audit 0.1.448, question c); F9, F9b, F11, `tests/ai_inference.rs` (20); P6 no evidence (no growth inside the windows, M10A-F04), P7 evidence only. Never observed: a game spill.
- Depends on: per-process GPU memory (two holders per adapter), the inventory's dedicated size, PresentMon stutter.
- Confidence: detection Medium for LLM full offload, Low for games; as rule input Medium (GAME.vram leads to a VRAM purchase).
- Cheapest validation: one game known to exceed 8 GB at maximum textures on an 8 GB card, 10 min at maximum and 10 min at medium textures, with Task Manager's shared GPU memory as reference.

### W4-08 MEM, paging, compression_growth, standby_depleted
- Reads: `mem.available` / `mem.total` (a), `mem.pages_input` (h), the per-second change of `mem.compressed`, `mem.standby` (`score.rs:571-617`, `tags.rs:888-921`, `mapper.rs:1593-1619`).
- Fires when: P = ramp(1 − a, 0.90, 0.95) [PAL]; S = P × (0.6 + 0.4 × ramp(h, 250, 2500)) [P]; ON at a ≤ 0.05, or ≤ 0.07 with h ≥ 2500. `paging` at h ≥ 250 [P10] while P > 0; `compression_growth` ≥ 50 MB/s [P]; `standby_depleted` < 0.02 [P]. The pagefile disk's caused_by MEM never applies: the mapper marks no disk as a pagefile disk (`mapper.rs:727`).
- Used by: X.memory (MEM ON ≥ 0.05, RAM purchase, `5564-5596`), BUILD.vmcap's host pressure (`4258, 4345`), X.commit's wording. No rule reads `paging`, `compression_growth` or `standby_depleted`.
- Ground truth: S5 memory stress; hard faults in Resource Monitor; responsiveness of the foreground program.
- Failure modes: FN, possible on 8-16 GB PCs (development PC: 64 GiB): if Windows trims and compresses before available memory reaches 5 % (unverified), stalls at 6-10 % available with high hard-fault rates give S < 0.6. FP: none found.
- Evidence today: S5 MEM 95.5 % (one run; an earlier S5 run gave CPU_ALL, cause unrecorded, M10A-F07); F5; P10 has no positive.
- Depends on: the PDH Memory counters.
- Confidence: detection High for severe pressure, Medium for moderate; as rule input Medium (RAM purchase).
- Cheapest validation: S5 at three levels (available 3 %, 7 %, 12 %) on a 16 GB PC, 2 min each, with a note on foreground responsiveness.

### W4-09 COMMIT, commit_high, pagefile_grew
- Reads: `mem.commit` / `mem.commit.limit` (c) (`score.rs:629-655`, `tags.rs:922-938`).
- Fires when: S = ramp(c, 0.90, 0.98) [PAL, P5], ON at c ≥ 0.948; `commit_high` at c ≥ 0.9 [PAL]; `pagefile_grew` when the limit rises. caused_by VRAM needs GPU Total Committed, never collected (`mapper.rs:1614`); caused_by VM when `vmmem` private bytes explain ≥ 0.5 of commit growth over 60 s [P] (`pipeline.rs:1287-1306`).
- Used by: X.commit (COMMIT ON ≥ 0.05, `5806-5857`), BUILD.vmcap (`4258`). No rule reads `commit_high` or `pagefile_grew`.
- Ground truth: Task Manager's committed memory against its limit; a commit-only allocation (for example Sysinternals Testlimit) with a fixed and a system-managed pagefile.
- Failure modes: FN, possible: a system-managed pagefile raises the limit as commit approaches it (Windows behaviour, unverified), so c can stay below 0.948 while only `pagefile_grew`, which no rule reads, records the event.
- Evidence today: S5 c 0.939-0.941, COMMIT never ON; F5b; P5 negatives only (onset above 0.776).
- Depends on: the PDH Memory counters; the commit window state (60 s).
- Confidence: detection Medium (no positive observed); as rule input Medium.
- Cheapest validation: commit to 97 % of a fixed limit for 5 min, then the same with a system-managed pagefile.

### W4-10 MEM_BW (inferred memory bandwidth)
- Reads: per-process saturated threads (non-zero only on the busiest-thread owner row, `mapper.rs:2002-2020`), per-process local bytes on the model's card, dGPU busy (g), u_core, AI membership (`score.rs:679-768`).
- Fires when: rule (i): any process holds ≥ 0.85 of dedicated VRAM with ≥ 4 saturated threads and dGPU busy < 0.6, for ≥ 10 s; rule (ii): an AI process with ≥ 8 saturated threads and u_core ≥ 0.9 (all [P]). S is 1 or 0, not smoothed; confidence at most Medium; CPU_ALL and CPU_1T caused_by MEM_BW; MEM_BW caused_by VRAM while (i) holds.
- Used by: AI.membw (MEM_BW ON or `offload` ≥ 0.20, `4514-4536`), AI.bandwidth (MEM_BW < 0.05), the AI `generate` phase (`ai.rs:369`).
- Ground truth: tokens per second that change with memory speed (EXPO on and off) in CPU or partial-offload inference.
- Failure modes: FN, likely: S4c passes neither rule (holder 10.9 of 16.97 GB = 0.64 < 0.85; u_core 0.75 < 0.9; `tests/common/ai.rs:258-283`, by reading), so after #84 those seconds are UNCONSTRAINED and testing.md's "CPU_ALL or MEM_BW" for S4c is still unmet; rule (ii) cannot pass on CPUs with fewer than 8 cores or with runtimes set to fewer threads; rule (i) fails when other programs hold VRAM. FP, possible: rule (i) does not require an AI process (`score.rs:693-707`), so a CPU-bound game holding ≥ 85 % of VRAM with ≥ 4 saturated threads and the GPU below 0.6 turns MEM_BW ON and takes CPU_1T and CPU_ALL out of dominance.
- Evidence today: F11, F14, the offload and CPU-only cases of `tests/ai_inference.rs` (synthetic); no real observation (run A exported no process rows; S4c never ON).
- Depends on: the busiest-thread series, `gpu.proc.*`, the AI workload, the model-GPU state.
- Confidence: detection Low (inferred, thresholds [P], never observed on hardware); as rule input Low.
- Cheapest validation: llama.cpp CPU-only generation at 4, 8 and 16 threads with EXPO on and off (6 runs × 2 min), tokens per second against MEM_BW seconds; one partial-offload run.

### W4-11 DISK
- Reads: `disk.busy` (1 − % Idle Time), `disk.queue` (`Current Disk Queue Length`, the requests outstanding when the sample is taken: `perfy-model/src/metrics.rs:626`; Microsoft PhysicalDisk object reference), operation-weighted latency, bytes, class facts (`nvme` and `ssd` take the NVMe formula, `hdd` the HDD one, anything else Unknown with the HDD formula: `mapper.rs:910-911`) (`score.rs:918-985`).
- Fires when: HDD or Unknown: max([Q ≥ 1] × ramp(b, 0.80, 0.97) [PAL], [Q > 1] × ramp(L, 15, 25 or 35 ms) [G]); NVMe or SSD: max([Q ≥ 1] × ramp(L, 2, 10 ms) [MS], throughput / C_obs [P]); C_obs is never set on live data (`mapper.rs:728-729`), so only the latency term exists; ON at L ≥ 6.8 ms with Q ≥ 1 at the sample.
- Used by: GAME.disk (HDD dominant ≥ 0.05 or `stutter_disk` ≥ 60 s, `3463-3486`), X.hdd and X.nvme (episodes with their tags), the relabel pause.
- Ground truth: diskspd or CrystalDiskMark runs of known queue depth and size; S6.
- Failure modes: FN, possible: a queue sample of 0 at the sampling instant zeroes the latency term for that second under bursty I/O; an NVMe at its throughput ceiling with low latency is never ON. FP, possible: per-transfer latency of large sequential transfers (several ms at QD 32 of 1 MiB) reads ON during a copy at rated speed, which is disk-bound in fact. S2's first 7 s DISK dominant are unexplained (run A, Q1).
- Evidence today: S6 HDD 99 % (met); F5, F6; the `score.rs` tests use a reference machine with a rated NVMe throughput (`inventory.rs:339`) that live data never has.
- Depends on: PDH PhysicalDisk, the inventory class facts (BC-2952).
- Confidence: detection High for HDD saturation, Medium for NVMe and SATA SSD; as rule input Medium.
- Cheapest validation: diskspd 60 s runs on the NVMe (4 KiB random at QD 1 and 32, 1 MiB sequential reads; no write stress on SSD, DEC-108) compared with the per-second labels.

### W4-12 NET
- Reads: `net.rx`, `net.tx`, `net.link.rx/tx` (PHY), RSSI (`mapper.rs:1740-1772`, `score.rs:988-1030`).
- Fires when: S = ramp(u_net, 0.70, 0.95) [P], u_net = max(rx, tx) × 8 / C, C = min(0.6 × PHY, learned P99.9, WAN); the learned rate is never set (`mapper.rs:739`) and the WAN rate has no configuration key (analytics.md:1110), so C = 0.6 × PHY and ON needs ≥ 0.51 × PHY.
- Used by: VR.airlink (overlap with `air_link` ≥ 0.05, `3715-3725`), X.network (NET episodes with `wifi_degraded` ≥ 3, `wan_bound`, `6524-6541`).
- Ground truth: iperf3 to a LAN host; a download against the contracted line rate.
- Failure modes: FN, likely: an internet transfer limited by the line (100-500 Mbit/s on a 1 Gbit/s link) never reaches 0.51 × PHY, and `wan_bound` cannot fire; FP, rare.
- Evidence today: one unit test of the capacity; NET is not part of S1-S7; no real observation in the records read.
- Depends on: IP Helper counters, the Wi-Fi provider.
- Confidence: detection Medium for LAN saturation, Low for line limits; as rule input Low.
- Cheapest validation: iperf3 for 60 s over Wi-Fi and Ethernet; one large download on a known line.

### W4-13 CAPPED, headroom and vsync_quantised
- Reads: F (`frame.time.p50`), C, G (GPU busy − 0.5 ms [P] with HAGS), CPU wait, sync interval, dropped frames, fps; T from `display.0`, the primary display (`mapper.rs:918-919`); VRR is not read by the rule (`label.rs:487-686`).
- Fires when (nothing eligible ON): vsync: F within ±3 % of n·T [P11], sync interval ≠ 0, max(G, C) ≤ 0.85 T [P]; app limiter: not quantised, CPU wait/F ≥ 0.25, G/F < 0.8 [P]; spin limiter: a 10-s run with ≥ 8 s within ±1.5 % of the refresh or a common cap (30-240 fps), C/F ≥ 0.9, ≤ 2 % dropped, p10 and p90 within ±6 % [P]. Quantised and limited (n ≥ 2, G > T or C > T): GPU or CPU ON at S = 1 with `vsync_quantised`. H = 1 − max(G, C)/F; spin: 1 − GPU busy/F.
- Used by: GAME.display (CAPPED ≥ 0.30 of GAME time with H, display purchase, `2574-2584`), GAME.gpu (needs CAPPED < 0.30, `3117`), GAME.vsync (`vsync_quantised` ≥ 0.10 outside the VRR range, `2918-2924`).
- Ground truth: the cap and vsync settings of each game, the driver or RTSS limiter settings.
- Failure modes: FN, possible: a game on a display other than display 0 with another refresh; a cap outside the list (for example 117 or 141 fps below a VRR maximum) is neither quantised nor pinned; driver limiters (Radeon Chill, FRTC, NVIDIA Max Frame Rate) whose wait shows in neither CPU wait nor C/F (unverified). FP, possible: with VRR, frame rates within ±3 % of n·T (70-74 fps at 144 Hz) are tested as quantised and can carry `vsync_quantised` on a VRR display.
- Evidence today: S3b CAPPED 72.9 % (trimmed; 37 % untrimmed); the 2026-10-14 hour gives F10d 84.7 % CAPPED_SPIN (a fixture built from the hour's statistics, not its trace); F10, F10b, F10c, `tests/frame_inputs.rs` (5), `tests/game_spin_cap.rs` (8). Never observed: a VRR display, a driver limiter, a second display.
- Depends on: PresentMon (2.6.0 since item 357; a real capture confirmed it runs on 2026-11-20, its busy times were not compared with 2.5.1's), display facts, the HAGS fact.
- Confidence: detection High for vsync and spin caps at 60 Hz on the development PC, Medium elsewhere; as rule input Medium (GAME.display leads to a display purchase).
- Cheapest validation: one game under four settings (vsync on; in-game cap 60; driver cap 60; VRR with a cap 3 fps below the refresh), 2 min each.

## C. Tags read by rules

### W4-14 thermal_limit and clock_deficit
- Reads: AMD Tctl (Ryzen Master SDK or PawnIO, both through the broker) against the cHTC limit, else the TjMax table; Intel throttle bit 0 (broker); `cpu.freq.actual` (PDH) (`tags.rs:658-701`).
- Fires when: Tctl ≥ limit − 2 °C [P13] for ≥ 3 samples, or bit 0 in ≥ 3 of 5; `clock_deficit` when the clock is < 0.9 [P] × the median of the CPU_ALL run's first 10 s; both gated on CPU_ALL S̃ ≥ 0.6.
- Used by: X.cooling (`thermal_limit` ≥ 0.20 of CPU_ALL ON seconds on ≥ 3 days; deficit ≥ 0.15 advised, else information: `6004-6133`); the collector's cross scan (`perfy-collector/src/workload_cmd.rs:598-675`).
- Ground truth: HWiNFO's thermal-throttling flags and effective clocks; a cooler or fan-curve change.
- Failure modes: FN, deterministic on default installs: the Broker feature is off unless chosen (Level 1000), so no Tctl and no Intel bits reach the classifier and the tag never fires; X.cooling then has no input. Meaning, likely on Ryzen 7000 and 9000: these parts raise clocks until Tctl reaches 95 °C by design (TechPowerUp 7950X review; AMD statements relayed by Tom's Hardware), so the tag marks normal boost on most all-core loads (S7: 118 of 118 s). X.cooling compensates in part: on Zen 4, Zen 5 and Intel parts of the facts table a clock deficit below 0.15 is information (`6083-6096`, `advice/workload_cpu.rs:463-472`), so the advice rests on `clock_deficit`, whose reference already holds the limited clock when a run starts hot (documented).
- Evidence today: S7 100 % with margin 0.000 °C; S2 7 of 44 s; F8 and the cooling fixtures; P13 evidence only.
- Depends on: the broker and its helpers, the CPU facts table, CPU_ALL.
- Confidence: detection High with the broker, none without; as rule input Medium (the tag alone does not show a cooling defect on parts that boost to their limit; the deficit decides).
- Cheapest validation: S7 under two fan curves on the development PC (2 × 2 min) with HWiNFO's flags and clocks as reference.

### W4-15 CPU power and current limit tags (ppt, tdc, edc, pl1, pl2, current, probable_power_limit, prochot)
- Reads: SDK PPT and its limit (TDC and EDC are catalogued but absent from the mapper's READS, `mapper.rs:107-185`), RAPL package power, Intel throttle bits, PL1 and PL2 (broker), the episode clock (`tags.rs:477-656, 721-776`).
- Fires when: `ppt_limit` at PPT/limit ≥ 0.97 [P8]; `probable_power_limit` without an SDK PPT value: RAPL ≥ 0.97 × the SDK's PPT limit [P9], else the plateau rule (20 s, power CV ≤ 3 %, clock ≤ 0.92 × reference, u ≥ 0.9, temperature < limit − 5 °C when known) [P]; `pl1_limit`, `pl2_limit`, `current_limit` from bits 3, 4, 5 in ≥ 3 of 5 (PL1 and PL2 inferred from bit 2 with package power); `prochot` from bit 1 without bit 0, not gated. `tdc_limit` and `edc_limit` cannot fire on live data.
- Used by: X.power (≥ 0.20 of CPU_ALL ON seconds, `advice/workload_cpu.rs:493-540`), X.vrm (`prochot`, `advice/workload_cpu.rs:999-1098`), BUILD.cpu and RENDER.cpu notes (`4193-4197`, `advice/workload_render.rs:168-172`), X.cooling's exclusion of measured-limit seconds (`1310-1319`).
- Ground truth: Ryzen Master or HWiNFO limit percentages; Intel limit-reason flags in HWiNFO or XTU; a lowered PPT.
- Failure modes: FN, likely: without the broker (default) only the plateau rule remains; on Zen 4 and Zen 5 temperature binds before PPT (S7: PPT/limit median 0.934, `ppt_limit` in 17.8 % of seconds). FP, possible: the plateau rule without a temperature reading reads a thermal plateau as a power limit (worded "a power or a temperature limit", N3C-F09). The Intel paths have no hardware evidence.
- Evidence today: F7, F18, F19, CS-F01, F21, `tests/cpu_support.rs` (12), synthetic for Intel; S7 for AMD.
- Depends on: the broker, RAPL through the energy meter, CPU_ALL.
- Confidence: detection Medium on AMD with the broker, Low on Intel and without the broker; as rule input Low.
- Cheapest validation: PPT lowered to about 60 % of stock in Ryzen Master and S7 for 2 min (`ppt_limit` expected in most seconds); one volunteer Intel PC with the broker.

### W4-16 x3d_misplaced
- Reads: per-CCD busy and parked flags, the V-Cache CCD from L3 facts, the GAME share of CPU time with frames (`tags.rs:794-820, 1297-1314`).
- Fires when: the game holds ≥ 0.60 of CPU time and a CCD without V-Cache is unparked with busy ≥ 2 × the V-Cache CCD, for ≥ 30 s (all [P]).
- Used by: GAME.cpu1t's placement wording and its link to D5 (`3281-3420`); the advice inputs (`perfy-collector/src/advice_cmd.rs:976`).
- Ground truth: per-core load in Task Manager or HWiNFO during the game, with the V-Cache driver's state.
- Failure modes: FP, possible: a game that scales over both CCDs, or a background load on the frequency CCD while the game's share stays ≥ 0.60; FN, possible: wrong placement while the game's share is below 0.60.
- Evidence today: F4c, F4d, F4e, F20 (synthetic); no real observation recorded.
- Depends on: CCD L3 and kind facts, CPU sets parking, GAME with frames.
- Confidence: detection Medium (direct measurements, simple rule, never observed); as rule input Medium.
- Cheapest validation: on the development PC, one game with Game Bar's game detection disabled and once enabled (2 × 5 min).

### W4-17 ecore_misplaced and ccd_split_game
- Reads: group EfficiencyClass and kind facts, group busy and unparked shares, the foreground, the GAME share (`tags.rs:822-886, 1238-1289`).
- Fires when: Intel hybrid without V-Cache: E busy ≥ 0.40 and ≥ 2 × P busy, P busy ≤ 0.30, ≥ 50 % of P LPs unparked, game in the foreground with ≥ 0.60 of CPU, 30 s; `ccd_split_game`: AMD, ≥ 2 CCDs, no V-Cache, every CCD ≥ 0.25 and the least ≥ 0.5 × the busiest, 30 s (all [P]).
- Used by: GAME.ecores (overlap with CPU dominant ≥ 0.05, `advice/workload_cpu.rs:68-81`); `ccd_split_game` as information (`advice/workload_cpu.rs:254`).
- Ground truth: per-core load on an Intel hybrid PC, with the game pinned to E-cores by affinity as a positive.
- Failure modes: never run on hardware; snapshots without group facts disable both (analytics.md:171-173).
- Evidence today: F16, F17, F20 (synthetic, `tests/cpu_support.rs`).
- Depends on: inventory group facts (CS-A2), CPU sets.
- Confidence: detection Low; as rule input Low.
- Cheapest validation: one volunteer Intel hybrid PC, one game run normally and once pinned to E-cores (2 × 5 min).

### W4-18 GPU power and thermal tags
- Reads: `gpu.power.board` (ADLX or NVML), `gpu.power.limit` (ADLX manual power tuning only), the prior table (one row, 1002:7550, `inventory.rs:174-178`), `gpu.temp.hotspot` and its limit (ADLX) (`tags.rs:961-985`, `score.rs:813-835`).
- Fires when: board power ≥ 0.97 [P] × the cap; hotspot ≥ limit − 3 °C [P]; neither is gated on GPU ON.
- Used by: GAME.gpupower and VR.gpupower (power ≥ 0.20 of the workload, thermal < 0.10 × power, `advice/workload_gpu.rs:39-46`); the AI limiter (`ai.rs:133-136`).
- Ground truth: AMD Software or HWiNFO power-limit status; NVML's clock event reasons (software power cap bit, NVML API reference).
- Failure modes: FN, deterministic on NVIDIA cards and AMD cards outside the prior without ADLX tuning: the NVML source sends board power but no limit (`perfy-agent/src/nvidia.rs:35-50`) and no prior exists, so neither tag fires; NVML's clock event reasons are stored as `gpu.clock.reasons` (`perfy-wire/src/agent.rs:171`) but the mapper does not read them. FP and FN, possible: while the measured limit is missing the prior is used, so a power slider moved from 0 % is judged against the default cap (N4-GPUCAP-01).
- Evidence today: S3a board power median 303 W with no tag before #79; the relabelled window carries it in 59 of 59 s (live audit 0.1.448); the live binding fixed after LE-02 (analytics.md:104-114). Never observed on another card.
- Depends on: the agent in the user's session, ADLX manual tuning support.
- Confidence: detection High on the development card, none on NVIDIA; as rule input Medium (information items).
- Cheapest validation: one NVIDIA PC at its power limit in a benchmark for 2 min, comparing the software power cap bit with the tag (expected today: no tag).

### W4-19 AI tags: offload, vram_taken, kv_growth, cpu_split, wrong_gpu, prefill, generate, vram_bw
- Reads: the AI process P (the member with most GPU memory), its local and non-local bytes and baseline, the other programs' local memory on its card, P's saturated threads, its compute share, memory activity (ADL PMLog or NVML memory utilisation) (`ai.rs:250-505`, `tags.rs:989-995`).
- Fires when: `offload`: P's non-local above its baseline ≥ 0.5 GB, or ≥ 4 saturated threads with ≥ 0.85 of the VRAM left to it; `vram_taken`: offload and others ≥ 1 GB; `kv_growth`: offload after ≥ 1 GB of VRAM growth since generation began; `cpu_split`: offload with saturated threads ≥ half the LPs; `wrong_gpu`: ≥ 0.5 GB on an iGPU while a dGPU exists; `prefill`: compute ≥ 0.7 and memory activity < 0.6; `generate`: memory activity ≥ 0.7 or MEM_BW ON; `vram_bw`: memory activity ≥ 0.8 with GPU ON (all [P]).
- Used by: AI.membw (`offload` ≥ 0.20), AI.bandwidth (`generate`, `vram_bw` ≥ 0.5 × generate seconds, `offload` < 0.01, `4828-4842`), AI.wronggpu, AI.vramtaken, AI.kvgrowth, AI.cpusplit (each ≥ 0.05, `5115-5124`).
- Ground truth: the runtime's own report of GPU layers (LM Studio, `ollama ps`), Task Manager's dedicated and shared memory per process.
- Failure modes: FP `offload`, possible: a model fully in VRAM whose runtime maps ≥ 0.5 GB of host-visible buffers after its first 30 s (the set-aside S4 run held 0.6 GB shared with the model in VRAM, run A record); the by-threads test reads k of the owner row only. Attribution: `vram_taken`'s evidence named Defender, xtask and test binaries as holding 14 GiB (LE-08). The memory-activity thresholds have no source.
- Evidence today: `tests/ai_inference.rs` (20, the captured S4c and #83 windows among them); S4 and S4c carried `offload` and `vram_taken`; the rest synthetic.
- Depends on: `gpu.proc.*`, the busiest-thread series, the agent's memory activity, W4-01's AI membership.
- Confidence: detection Medium for `offload` on the development PC, Low for the others; as rule input Low.
- Cheapest validation: one 7B model in LM Studio fully on the GPU, then at half the layers, then with a game holding VRAM (3 × 2 min), against the runtime's layer report.

### W4-20 encoder_bound
- Reads: `gpu.util.video_codec` of any scored GPU (`tags.rs:986-1010`).
- Fires when: Video Codec ≥ 0.90 [P] for ≥ 5 s [P]; not limited to VR seconds.
- Used by: VR.encoder (≥ 0.10 of VR time, `3602-3646`) and the withheld purchase of VR.gpu (`3667`).
- Ground truth: the streaming software's encoder statistics (Meta's performance overlay, Virtual Desktop's overlay).
- Failure modes: FP, possible: AMD's VCN engines encode and decode (`perfy-collect/src/providers/gpu.rs:24-25`), so a concurrent decode adds to the class; the same saturation also turns GPU ON (W4-06).
- Evidence today: F13b (synthetic, without the overall utilisation the live path has); never observed.
- Depends on: PDH GPU Engine classes, VR detection.
- Confidence: detection Low (never observed); as rule input Medium (the step, a lower bitrate, carries little risk).
- Cheapest validation: one Quest Link or Virtual Desktop session at maximum bitrate on the development card, 5 min, with the runtime's encoder statistics.

### W4-21 stutter and stutter_disk
- Reads: frame p99/p50 (GAME frames only); read latency of disks whose class is Hdd (`tags.rs:1011-1017, 1100-1109`).
- Fires when: `stutter` at p99/p50 ≥ 2 [P]; `stutter_disk` when `stutter` holds and any HDD reads at ≥ 50 ms [P] in the same second, whichever process reads.
- Used by: GAME.disk (`stutter_disk` ≥ 60 s with HDD seconds, an HDD session or game reads, `3463-3486`); the spill arm of W4-07. No rule reads `stutter` alone.
- Ground truth: the game's install drive; frame times across a level transition with the game on the HDD and on an SSD.
- Failure modes: FP, possible: shader-compilation or traversal stutter of a game installed on an SSD while a backup or an indexer reads the HDD; GAME.disk also asks for one HDD-dominant GAME second, an HDD limiter in a session or an HDD episode naming the game (`3461-3486`), which narrows the case without removing it (one HDD-dominant second from the same backup suffices). FN, deterministic for stutter caused by an SSD or by an HDD without a class fact (Unknown).
- Evidence today: unit tests only; the 0.1.448 game had `stutter` in 9 s and no `stutter_disk`.
- Depends on: PresentMon, disk class facts.
- Confidence: detection Low; as rule input Low.
- Cheapest validation: one game copied to the HDD and to the NVMe, the same 5-min route on each.

### W4-22 smr_cliff
- Reads: HDD write rate, busy, write latency, queue, read rate (`tags.rs:1060-1099`).
- Fires when: a write run ≥ 20 MB/s for ≥ 30 s; B0 = P90 of its first 60 s; W < 0.3 × B0 [P12], b ≥ 0.9, write latency ≥ 100 ms or Q ≥ 4, reads < 5 MB/s, on ≥ 20 of the last 30 s (all [P]).
- Used by: X.hdd (≥ 2 HDD episodes with the tag, `6420-6440`).
- Ground truth: a sustained write beyond the cache of a drive its maker lists as drive-managed SMR.
- Failure modes: FN, possible: the cache of drive-managed SMR drives (size unverified) can exceed one session's writes; CMR drives never fire, as intended. The S6 drive is not verified as SMR.
- Evidence today: S6, 60 GiB at 84-117 MiB/s without a cliff; F6 synthetic.
- Depends on: the disk class fact (hdd).
- Confidence: detection Low (never observed); as rule input Low.
- Cheapest validation: none cheap; a 200 GB write to a drive listed as SMR by its maker, if one is available.

### W4-23 nvme_thermal
- Reads: the thermal-management counters of NVMe log 0x02 (30 s group); WCTEMP is never read (`mapper.rs:1706`) (`tags.rs:1111-1140`).
- Fires when: a counter rose since the previous reading.
- Used by: X.nvme (≥ 3 NVMe DISK episodes carrying the tag, `6319-6341`).
- Ground truth: the drive's own counters (CrystalDiskInfo) and its temperature during a long read.
- Failure modes: FN, possible: the tag counts only inside NVMe DISK episodes, which need latency ≥ 6.8 ms (W4-11), so a throttling drive with low latency never forms one.
- Evidence today: unit tests; never observed.
- Depends on: the NVMe health provider, W4-11's episodes.
- Confidence: detection High for the counter, Low for the episode path; as rule input Low.
- Cheapest validation: a 10-min sequential read on the NVMe without its heatsink (reads only, DEC-108).

### W4-24 vm_at_cap
- Reads: the summed working set of the `vmmem`/`VmmemWSL` rows; the cap is half of `mem.total` because `.wslconfig` is not read (`mapper.rs:1618`, `tags.rs:939-957`).
- Fires when: working set ≥ 0.95 × cap for ≥ 60 s [P].
- Used by: BUILD.vmcap (≥ 60 s, `4238-4289`).
- Ground truth: the `memory=` key of `.wslconfig` and the VM's free memory (`free -m` inside WSL).
- Failure modes: FN and FP, likely when `.wslconfig` sets `memory=`: the rule compares with half the RAM, not the configured cap; all VM processes are summed (wording review T4-09).
- Evidence today: unit tests only.
- Depends on: process rows of the VM processes.
- Confidence: detection Medium without a `memory=` key, Low with one; as rule input Low.
- Cheapest validation: one WSL build with `memory=4GB` and one with the default.

### W4-25 wifi_degraded, wan_bound, retrans
- Reads: RSSI; PHY against a 7-day median (never set, `mapper.rs:740`); WAN rate (no key); TCP segments (never set, `mapper.rs:1766-1767`) (`tags.rs:1148-1192`).
- Fires when: `wifi_degraded` at NET ON and RSSI < −67 dBm [P]; `wan_bound` and `retrans` cannot fire on live data.
- Used by: X.network (≥ 3 NET episodes with `wifi_degraded`; `wan_bound` episodes, `6524-6596`).
- Ground truth: RSSI from `netsh wlan show interfaces`; iperf3 throughput near and far from the router.
- Failure modes: FN, likely: `wifi_degraded` needs NET ON (≥ 0.51 × PHY, W4-12), which a weak link reaches only during LAN-speed transfers.
- Evidence today: unit tests; never observed.
- Depends on: W4-12.
- Confidence: detection Low; as rule input Low.
- Cheapest validation: iperf3 for 60 s near and far from the router.

### W4-26 air_link
- Reads: tx of the PC's Wi-Fi interfaces during VR seconds (`tags.rs:1175-1180`).
- Fires when: VR workload and Wi-Fi tx ≥ 50 Mbit/s [P].
- Used by: VR.airlink (overlap with NET ON ≥ 0.05, `3715-3807`); its steps match Meta's guidance (PC on Ethernet, headset on 5 GHz; Meta Horizon Link help pages).
- Ground truth: the PC's connection type during an Air Link or Virtual Desktop session.
- Failure modes: FP, rare: another upload ≥ 50 Mbit/s over the PC's Wi-Fi during VR; FN, possible: the PC acting as the headset's hotspot. A PC on Ethernet (the recommended setup) never fires, as intended.
- Evidence today: unit tests; no real VR session.
- Depends on: VR detection (W4-01), interface kind facts.
- Confidence: detection Medium (simple and direct, never observed); as rule input Medium.
- Cheapest validation: one 10-min Air Link session with the PC on Wi-Fi and one with it on Ethernet.

### W4-27 render_cpu, render_gpu, render_hwenc
- Reads: the routes of the RENDER rule (W4-01) (`pipeline.rs:1025-1030`).
- Fires when: the second is RENDER and the route passed (CPU, Compute or 3D for 30 s, Video Codec) [P].
- Used by: RENDER.cpu and RENDER.gpu (`advice/workload_render.rs:89-122, 313`).
- Ground truth: the renderer's device setting (Cycles on CPU or GPU), HandBrake's encoder choice.
- Failure modes: inherit W4-01 (seeds, thresholds); a GPU render with a busy main thread ties CPU_1T against GPU (W4-02).
- Evidence today: `tests/render.rs` (3), synthetic; never observed.
- Depends on: W4-01.
- Confidence: detection Medium for the route split, Low overall; as rule input Low.
- Cheapest validation: the Blender benchmark scene on CPU and on GPU (2 × 3 min); a HandBrake hardware encode (2 min).

Tags no advice rule reads (search of `advice/`): `thread_pool`, `bg_spinner`, `parked_ccd`, `compression_growth`,
`standby_depleted`, `commit_high`, `pagefile_grew`, `retrans`, `prefill` (the AI limiter only), `stutter` alone. They
reach Explain, the Timeline and episode tags.

## D. Summary table

| State or tag | Detection confidence | Rules that depend on it | Provisional values | Cheapest validation |
|---|---|---|---|---|
| Workload detection | Medium (development PC); Low (VR, RENDER, MEDIA, no dGPU) | every GAME, VR, BUILD, RENDER, AI rule | VR 0.05, 0.01, 5 s, 15 s; GAME 30 fps, 10 fps, 0.95, 0.30, 10 s; BUILD 0.50; RENDER 0.50, 0.25, 2, 0.50, 0.80, 30 s, 0.20; AI 0.20; MEDIA 0.05, 0.20 | program diary on 2 volunteer PCs |
| Dominant, tie order, frame verdict | Medium | GAME.gpu, GAME.cpu1t, VR.gpu, BUILD.cpu, BUILD.link, AI.vram | tie window 0.05, tie order, 0.9 and 0.75 | reversed-tie recount of run B |
| Confidence class | Low as correctness | every item's certainty | coverage weights, 0.5, 0.74 | 20-50 labelled windows |
| IDLE | High (CPU, GPU) | all | 0.10, 0.15, 0.5, 0.2, 50 MB/s, 0.1 | S1 again |
| CPU_1T | Medium; Low (≤ 8 cores, no frames) | GAME.cpu1t, BUILD.link, GAME.ecores | 0.85-0.97, 0.6-0.8, w 0.5, k ≤ 2 | 720p uncapped game on a 6-core PC |
| CPU_ALL | High (all-core), Medium (builds) | BUILD.cpu, RENDER.cpu, X.cooling, X.power | u_core 0.90-0.98 (P3) | run B S2 ≥ 2 min |
| GPU | High (development card), Medium elsewhere | GAME.gpu, VR.gpu, AI.bandwidth | rb 0.80-0.95 (P4) | encoder window; NVIDIA benchmark |
| VRAM, spill | Medium (LLM), Low (games) | GAME.vram, AI.vram, AI.bandwidth, RENDER.vram | 0.02-0.10 (P6), 0.90-0.98 (P7), 4 threads, 30 s | 8 GB card game test |
| vram_full | Medium | GAME.vram wording | 0.90 | same |
| MEM | High (severe), Medium | X.memory, BUILD.vmcap | 250-2500 pages/s | S5 at three levels |
| COMMIT | Medium (no positive) | X.commit, BUILD.vmcap | onset 0.948 (P5), 60 s | Testlimit commit run |
| MEM_BW | Low | AI.membw, AI.bandwidth | 0.85, 4, 0.6, 10 s, 8, 0.9 | llama.cpp threads × EXPO |
| DISK (HDD) | High | GAME.disk, X.hdd | [PAL]/[G] | diskspd |
| DISK (NVMe, SSD) | Medium | X.nvme, relabel pause | 2-10 ms [MS] | diskspd reads |
| NET | Medium (LAN), Low (line) | VR.airlink, X.network | 0.70-0.95, 0.6 × PHY | iperf3 |
| CAPPED, headroom | High (60 Hz, development PC), Medium | GAME.display, GAME.gpu | 3 % (P11), 0.85, 0.25, 0.8, spin 1.5 %, 6 %, 0.9, 2 %, 8 of 10 s, HAGS 0.5 ms | four-setting game test |
| vsync_quantised | Medium | GAME.vsync | 3 % | same |
| thermal_limit | High with broker, none without (default install) | X.cooling | 2 °C (P13), 3 samples | S7 at two fan curves |
| clock_deficit | Medium | X.cooling | 0.9, 10 s | same |
| ppt_limit, probable_power_limit | Medium (AMD with broker), Low | X.power, BUILD.cpu, RENDER.cpu notes | 0.97 (P8, P9); plateau 20 s, 3 %, 0.92, 0.9, 5 °C | lowered PPT with S7 |
| pl1, pl2, current_limit, prochot | Low (Intel never seen) | X.power, X.vrm | 3 of 5, 3 % | volunteer Intel PC |
| tdc_limit, edc_limit | none (inputs not read) | X.cooling exclusion | 0.97 | read TDC and EDC first |
| x3d_misplaced | Medium | GAME.cpu1t | 2 ×, 30 s, 0.60 | Game Bar detection off and on |
| ecore_misplaced, ccd_split_game | Low | GAME.ecores | 0.40, 2 ×, 0.30, 0.5, 30 s; 0.25, 0.5 | volunteer Intel PC |
| power (GPU) | High (development card), none (NVIDIA) | GAME.gpupower, VR.gpupower, AI limiter | 0.97, one prior row | NVIDIA at its power limit |
| thermal (GPU) | Medium (development card), none (NVIDIA) | GAME.gpupower, VR.gpupower | 3 °C | same |
| offload | Medium | AI.membw, AI.bandwidth | 0.5 GB, 4, 0.85, 30 s | LM Studio layer test |
| vram_taken, kv_growth, cpu_split, wrong_gpu | Low | AI tag items | 1 GB, 1 GB, half the LPs, 0.5 GB | same |
| generate, prefill, vram_bw | Low | AI.bandwidth | 0.7, 0.6, 0.8 | same |
| encoder_bound | Low | VR.encoder, VR.gpu purchase | 0.90, 5 s | Quest Link at maximum bitrate |
| stutter | Medium | through stutter_disk and spill | 2 | none needed alone |
| stutter_disk | Low | GAME.disk | 50 ms | HDD against NVMe game run |
| smr_cliff | Low | X.hdd | 20 MB/s, 30 s, 0.3 (P12), 0.9, 100 ms, 4, 20 of 30 | none cheap |
| nvme_thermal | High (counter), Low (episode path) | X.nvme | none | 10-min sequential read |
| vm_at_cap | Medium; Low with `memory=` | BUILD.vmcap | 0.95, 60 s | WSL `memory=` test |
| wifi_degraded | Low | X.network | −67 dBm | iperf3 near and far |
| wan_bound, retrans | none (inputs never filled) | X.network | 0.9, 2 % | add the inputs first |
| air_link | Medium | VR.airlink | 50 Mbit/s | Air Link on Wi-Fi and Ethernet |
| render_cpu, render_gpu, render_hwenc | Low | RENDER.cpu, RENDER.gpu | RENDER route values | Blender CPU and GPU |

## E. The 13 calibration thresholds (`xtask/src/calibrate.rs` PARAMS)

Run A: 2026-10-16, one PC, classifier version 6, one run per scenario, windows trimmed by hand for S3a, S3b, S4.

| Id | Threshold | Value | Run A result | Changes since run A | Status 2026-11-22 |
|---|---|---|---|---|---|
| P1 | IDLE_BUSY (u) | 0.10 | keep; proposal 0.067 in (0.054, 0.079], the bound set by 2 s of a 44 s build | unlabelled stalls (LV-03, version 10) | provisional |
| P2 | IDLE_GPU (g) | 0.15 | conflict: the S4 load was invisible to the engines | #83 (version 7): g includes the overall utilisation | provisional, not measured again |
| P3 | CPU_ALL ramp on u_core, onset | 0.948 | conflict: S2 needs ≤ 0.418, S4 needs > 0.709 | none | provisional |
| P4 | GPU ramp on rb, onset | 0.89 | keep, (0.851, 0.998]; one benchmark on one GPU | PresentMon 2.6.0 (item 357) | provisional |
| P5 | COMMIT ramp on c, onset | 0.948 | keep; negatives only (> 0.776) | none | provisional, no positive |
| P6 | VRAM spill ramp on s, onset | 0.068 | conflict: no growth inside any window | #84 (version 7), baseline item 368 (version 16) | provisional, no evidence |
| P7 | VRAM full ramp on v, onset | 0.948 | evidence only (v 0.85-0.88) | none | provisional, no positive |
| P8 | POWER_LIMIT_RATIO (ppt_limit) | 0.97 | do not adopt 0.640; S7 was bound by temperature | none | provisional, no power-bound positive |
| P9 | POWER_LIMIT_RATIO (RAPL) | 0.97 | do not adopt 0.916; no negative | the plateau rule serves PCs without the SDK's limit | provisional |
| P10 | PAGING_PAGES_PER_S | 250 | do not adopt 18 929; no positive | none | provisional, no positive |
| P11 | QUANTISATION_TOLERANCE | 0.03 | keep, (0.002, +inf); no upper bound | SPIN-CAP before run A | provisional (no uncapped bound) |
| P12 | SMR_DROP_RATIO | 0.3 | evidence only; no cliff in 60 GiB | run rules of item 249 (version 13) | provisional, never observed |
| P13 | THERMAL_MARGIN_C | 2.0 °C | evidence only; S7 at the limit throughout | none | provisional, one CPU |

The run A label shares no longer describe the current classifier: versions 7 to 16 changed the GPU score (#83), the
spill (#84), the GPU power tags (#79), the render GPU (PG-06), RENDER and the unlabelled seconds (DEC-172, LV-03), VR
(#200, #202), the SMR run, disk classes, the centred median without time holds (DEC-224) and the non-local baselines
(item 368). Its exports and raw data are gone (Key facts 6), so run A has to be repeated before run B can be
compared with it. Most [P] values of analytics.md (80 in all) are outside this list, among them every workload,
CAPPED, tag and AI value of sections B and C; they have no calibration evidence.

## F. The five weakest points of the classifier

1. **Workload detection is validated on one PC and excludes whole classes of PCs and programs.** Every per-workload
   rule depends on it (W4-01). Without a discrete GPU there is no PresentMon target, no frame data, no GAME fallback and
   no GPU resource (the iGPU is not scored, `score.rs:25`); a CPU-bound game with its own 3D use below 0.30 is never
   GAME; Game Mode never contributes from stored data; VR, RENDER, MEDIA and VM were never observed on real data. A
   wrong or missing workload sends the seconds to another rule set or to none, and no test or record measures how
   often that happens.
2. **CPU limits in games are missed in cases the development PC cannot produce.** Between u = 0.68 and 0.90
   neither CPU_1T nor CPU_ALL can turn ON; the frame verdict can only exclude, never promote a CPU-bound frame to a
   CPU limit; the busiest thread is credited to the process with the most CPU time, not its owner (W4-04, W4-02).
   GAME.cpu1t and GAME.ecores therefore depend on the core count and on background load, and the only evidence comes
   from a 32-LP CPU where the dead band does not occur.
3. **GPU-side labels depend on signals whose meaning changed or is ambiguous.** Since #83 a saturated video encoder
   or copy engine reads as GPU-bound, against the design text, and F13b does not detect it because its trace lacks
   the overall utilisation (W4-06). Without frame data (VR and every non-GAME workload) saturated scores tie and the
   tie order gives CPU_1T before GPU (W4-02). The GPU power and thermal tags exist only for AMD cards with ADLX tuning
   or the single prior row; NVIDIA's clock event reasons are collected but not read (W4-18).
4. **The live path lacks inputs that the design and the fixtures assume.** NVMe throughput capacity, learned network
   capacity, WAN rate, TCP retransmits, WCTEMP, GPU Total Committed, the pagefile disk, evicted bytes and TDC/EDC are
   never filled, and the Broker feature that carries every CPU temperature and power limit is off by default. As a
   result `wan_bound`, `retrans`, `tdc_limit`, `edc_limit`, the pagefile cause and COMMIT's VRAM cause cannot fire,
   `thermal_limit` cannot fire on default installs, and the reference-machine fixtures (rated NVMe throughput,
   pagefile disk) test branches that live data never takes. Passing tests show that the code matches its design,
   not how it behaves on the stored inputs of a real PC.
5. **Nothing measures whether a label is right, and the certainty shown to users is a coverage index.** All 13
   calibrated thresholds and the other [P] values remain provisional; run A predates ten classifier versions and its
   data is gone; run B, V4 and V7 do not exist. The confidence class (W4-02) rises with signal coverage and score
   margin, so a wrong label built from available signals is shown as High (S4c before #84). Each advice item's certainty sentence
   inherits this value.

## Sources outside the repository

- AMD Ryzen 7000 temperature behaviour: [TechPowerUp, Ryzen 9 7950X cooling requirements](https://techpowerup.com/review/amd-ryzen-9-7950x-cooling-requirements-thermal-throttling);
  [Tom's Hardware forum, AMD says Ryzen 7000 is designed to hit the thermal limit](https://forums.tomshardware.com/threads/amd-says-ryzen-7000-is-designed-to-hit-the-thermal-limit-as-much-as-possible.3779253)
  (AMD's own wording not found).
- Current Disk Queue Length: [Microsoft, PhysicalDisk object](https://learn.microsoft.com/en-us/previous-versions/ms804035(v=msdn.10));
  [Microsoft Ask the Core Team, disk counters explained](https://learn.microsoft.com/en-us/archive/blogs/askcore/windows-performance-monitor-disk-counters-explained).
- NVML clock event reasons: [NVIDIA NVML API reference, nvmlClocksEventReasons](https://docs.nvidia.com/deploy/nvml-api/group__nvmlClocksEventReasons.html).
- Air Link network setup: [Meta, troubleshoot Meta Horizon Link](https://www.meta.com/help/quest/975178886590868/).
