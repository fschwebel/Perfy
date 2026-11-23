# W3: BUILD, local AI and whole-PC (X) rules

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W3: the BUILD, AI and cross-workload items. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

Reliability cards for the 19 compiling, local AI and cross-workload rules, with the classifier states and tags each
rests on and the kind of figure each gain or ceiling sentence gives. 6 items appear in the records of the development
PC's real data (BUILD.link, BUILD.vmcap, AI.vram, AI.vramtaken, X.commit, X.power); 10 were never observed outside
synthetic fixtures; for BUILD.cpu, AI.membw and X.cooling the records show the labels, not the item. None was checked
against a known answer; the closest is one measured Rust workspace for BUILD.link (PROGRESS row 270).

Status: workshop W3 output, read-only review of main at 7bfc3a5f; as of 2026-11-22. No instruction-like text was found
in the files read.

## Conventions

- Paths: WR `crates/perfy-analyze/src/advice/workload_rules.rs`, WC `.../advice/workload_cpu.rs`, VAL `.../advice/value.rs`,
  RT `.../advice/workload_rules_tests.rs`, CT `.../advice/workload_config_tests.rs`, PT `.../advice/workload_policy_tests.rs`,
  IT `crates/perfy-analyze/tests/workload_advice.rs`, G-x `crates/perfy-analyze/tests/golden/workload-advice-x.txt`,
  RunA `docs/dev/runs/M10-calibration-runA-2026-10-16.md`, Rev1114 and Rev1122 the two review notes, LA1101 and LA1103
  the live audits `live-audit-0.1.448-2026-11-01.md` and `live-audit-0.1.798-2026-11-03.md`.
- Shared mechanics (not repeated per card): an item's confidence class is the mean label confidence of the workload's
  seconds (WR:3870, 4513) or, for X items, of every labelled second of the PC (WR:5523-5528), capped at Medium when the
  item is marked inferred (WR:1767-1845). Below its workload minimum or its recurrence an item is an early signal:
  Low, no purchase (WR:1806-1827). A workload whose last session is older than 14 days [P] ages out (WR:74, 1946-1966).
  X.memory, X.commit, X.cooling and X.power leave out seconds with a stress tool in the process rows (WR:1460-1555);
  the list holds Windows images only (`crates/perfy-analyze/src/workload.rs:317-333`), not `vmmem`/`vmmemwsl`.
- Test evidence: unit and integration tests check the code against its design; goldens are the code's own output;
  the property tests (IT:691-710 input order, IT:833-883 invariants over 512 random telemetry sets) check structure
  (no early purchase, no X.commit purchase, AI.membw at most Medium, finite scores), not correctness on hardware.
- Real data: one PC (the development PC: a 16-core processor, a 16 GiB graphics card, 64 GB DDR5 at 4800 MT/s, one HDD). Calibration run A met
  7 of 12 expectations and kept every threshold provisional; run B, V4 and V7 were never done (RunA:3-10, brief).
- Gain types: "measured" (a figure read from the PC), "model bound" (a formula that bounds the gain under stated
  assumptions), "estimate" (a formula whose error direction is not established).

## BUILD

### BUILD.defender Defender scanning during builds
- Reads: BUILD sessions' top lists (`workload_session.top`, images with 5 % or more of a session's CPU time, eight at
  most; Rev1122 T4-08) and MsMpEng.exe's share weighted by session length (WR:3811-3828, 3872); CPU_ALL severity (WR:3932).
- Fires when: MsMpEng.exe ≥ 10 % of the sessions' CPU time (WR:147, §6.2 design value, uncalibrated; WR:3873). Advice
  needs the BUILD minimum, 10 builds or 2 h (WR:668), and ≥ 600 s of sessions with their own share ≥ 10 % on ≥ 3 UTC
  days (WR:3920-3929, 2036-2058).
- Advises: a Dev Drive for sources, outputs and package caches; scoped folder exclusions only if a Dev Drive is not
  possible, with the undo (WR:3897-3911). Gain type: none stated.
- Ground truth: Microsoft Defender's performance analyzer (`New-MpPerformanceRecording`, `Get-MpPerformanceReport`;
  Microsoft Learn *(not re-read here)*) lists scan time per file and process during one recorded build; an A/B build
  time with the tree on a Dev Drive.
- Failure modes:
  - False positive, possible: a scheduled scan or a signature update inside a build session counts (the note says so,
    WR:3914-3917); recurrence on 3 days reduces one-off cases.
  - False positive, possible: the denominator is the session's CPU time, so a mostly serial build with little total CPU
    time reaches 10 % with a small Defender load; the share does not measure how long the build waited.
  - False negative, likely on PCs with another antivirus: only MsMpEng.exe is read. Possible understatement: part of the
    on-access cost is spent in the file-system filter in the build's own processes *(unverified)*.
  - Wrong advice, likely partial gain: Microsoft Learn ("Set up a Dev Drive on Windows 11", 2026-11-12) says C: cannot
    be a Dev Drive and developer tools should stay on C:, so scans of compilers, SDKs and headers remain; performance
    mode needs a trusted Dev Drive and real-time protection on; enterprise policy can forbid Dev Drives. The step's
    preconditions (admin, 50 GB, no conversion) match that page.
- Evidence today: RT:1326 `defender_share_is_weighted_by_session_length`, CT:624 (Dev Drive first, scoped exclusions);
  G-this-machine-week (advised), G-early-signals; property tests. Real data: none recorded; never compared with a build
  time.
- Depends on: classifier: the BUILD workload label (≥ 50 % of CPU time in the build-tool family, analytics.md §4 rule 3)
  and its session boundaries; no resource state or tag. Facts: none.
- Confidence: detection Medium: Defender's CPU time is measured, its link to the build's files is inferred. Advice
  Medium: the step is Microsoft's documented remedy and safe; its benefit is not estimated and is partial.
- Cheapest validation: one Defender performance recording of one build on the development PC (administrator shell
  *(unverified requirement)*), compared with the item's share.

### BUILD.link Single-threaded link phase (or "Single-threaded build steps")
- Reads: CPU_1T dominant seconds of BUILD (WR:3938-3939); CPU_1T episodes' top lists, the busiest thread's image
  (WR:3953-3965); linkers among session top lists (WR:3941-3947); MsMpEng.exe's share of the attributed time (WR:4097-4109).
- Fires when: CPU_1T dominant ≥ 20 % [P] of BUILD time (WR:113, 3940). Named "link phase" only when linkers hold ≥ 50 %
  [P] of the attributed single-thread time (WR:175, 3966), else titled "Single-threaded build steps" (WR:4001-4003).
  Advice needs ≥ 300 s [P] of CPU_1T dominant on ≥ 3 days (WR:63, 4111-4121); capped at Medium (WR:4126-4133).
- Advises: lld-link or rust-lld when linking leads and no lld linker is seen (WR:4044-4051); with rustc.exe leading,
  `cargo build --timings`, debug "line-tables-only" with LTO off, splitting the crate (WR:4065-4084); else the build
  tool's timing report (WR:4086-4094); a Dev Drive note at ≥ 5 % [P] Defender (WR:178, 4102-4108). Gain type: ceiling
  "saves at most the single-thread time of each build, about N" (WR:4024-4028): a model bound on a measured figure; N is
  CPU_1T seconds per BUILD session (WR:3979-3982), and a session is not one build (a gap over 60 s splits sessions,
  Rev1114 AR-04).
- Ground truth: the build tool's timing report for the same builds (cargo `--timings`, an MSBuild binary log, `.ninja_log`).
- Failure modes:
  - False positive, possible: a foreground non-build program with one busy thread (an IDE language server, weight 1 in
    the foreground tree, analytics.md §5.1) during BUILD seconds is labelled CPU_1T; the cause line names it but the
    summary says "limited compiling".
  - False negative, likely in part: CPU_1T needs at most two saturated threads and overall use below about 0.8
    (analytics.md §5 CPU_1T score), so a serial step beside other parallel work, or a multi-threaded linker, is missed.
  - Wrong advice, possible: rust-lld measured on the development PC (PROGRESS row 270) cut a full build 75 → 65 s and a
    one-line rebuild 38 → 37 s, about 3 %; the item gives the lld step no figure. "line-tables-only" removes variable
    information that a debugger uses; the step names only its speed effect.
- Evidence today: RT:3035, CT:650, CT:697; G-this-machine-week (the branch without attribution), G-early-signals. Real
  data: shown "to act on" in the live audits of 2026-10-10, 10-15 and LA1101; Rev1114 found every single-thread second
  called linking (fixed by items 249, 272). PROGRESS row 270 measured the Perfy workspace once: serial phases were one
  rustc for the `perfy` library (12-15 s) and its unit-test binary (42 s); "line-tables-only" cut a full build 75 → 50 s.
  RunA S2 (one 42 s build): CPU_1T 14 s (33 %).
- Depends on: classifier: CPU_1T state and dominant role, CPU_1T episodes with top lists (DEC-206), BUILD label.
  Provisional: 0.20, 0.50, 0.05, 300 s.
- Confidence: detection Medium: the single-thread time is a direct reading, its naming as a build step rests on the
  busiest-thread attribution, confirmed on one Rust workspace. Advice Medium: the Rust steps were measured once; other
  toolchains get general steps.
- Cheapest validation: record two builds of two projects with their timing reports and compare the serial steps and
  their durations with the item's program and per-build time.

### BUILD.cpu All-core CPU-bound builds
- Reads: CPU_ALL dominant seconds of BUILD (WR:4135); compilers and caches among session top lists (WR:4154-4168);
  thermal and power tags in BUILD (WR:4192-4200); the CPU line-up fact (WR:3832-3866) or the CPU table (WC:282-407).
- Fires when: CPU_ALL dominant ≥ 50 % [P] of BUILD time (WR:149, 4136). Advice only when a compiler (WR:151-162) and no
  cache (WR:164) is among the busiest programs (WR:4174-4189), with ≥ 600 s on ≥ 3 days (WR:4213-4223); otherwise
  information (WR:4202-4210).
- Advises: "use a compiler cache ... skip this step if it is" (WR:4185-4189). CPU purchase only without a valid line-up
  fact, with a processor of more threads on the same socket in the table and a bound ≥ 1.10 [P] (WC:330-388). Gain type:
  model bound `1 / ((1 − x) + x / k)`, k the ratio of hardware threads, stated "of the same generation and clocks"
  (WC:356-374).
- Ground truth: a second clean build with the cache (hit rate from `sccache --show-stats`, build time); published
  compile-benchmark scaling across core counts for the purchase.
- Failure modes:
  - False positive of the step, likely for cache users: a cache whose process stays under 5 % of CPU time is not seen;
    the step is worded as a check (WR:4182-4189).
  - Wrong advice, likely for Rust: the sccache README ("Known Caveats") says incrementally compiled crates are not cached
    by default; Cargo's dev profile compiles workspace members incrementally *(Cargo documentation, not re-read)*, so
    the usual edit-build loop gains little. The step does not say which builds it speeds up.
  - Wrong gain, likely on Intel hybrid: k counts E-core and SMT threads as full threads, and all-core clocks under the
    same power limit fall with more cores; the bound overstates. The limits note appears only when a tag held.
- Evidence today: PT:525, PT:545; IT:1425 (purchase only with more cores on the socket), IT:1498 (server CPU), laptop
  tests IT:1162-1305; G-this-machine-week, G-ryzen-9-7950x-week, G-intel-hybrid-week, G-early-signals. Real data: RunA S2
  (42 s release build): CPU_ALL dominant 28.6 % of active seconds, expectation ≥ 60 % not met; no longer build recorded.
- Depends on: classifier: CPU_ALL state (u and u_core ramps; P3 onset kept provisional after a conflict, RunA §4), the
  thermal_limit, pl1_limit, pl2_limit, ppt_limit, probable_power_limit tags (note only), BUILD label. Facts: CPU line-up
  (90 days), CPU table ("offline knowledge, not checked at the vendor page", G-intel-hybrid-week:57).
- Confidence: detection High: all cores busy is a direct utilisation reading. Advice Low: the cache step rests on a
  reading Perfy cannot make and on a benefit that depends on the build kind; the CPU bound overstates on hybrid parts.
- Cheapest validation: on the development PC, S2 cold, S2 cold with sccache, then an incremental rebuild with sccache;
  compare times and hit rates.

### BUILD.vmcap WSL memory cap reached (or "Virtual machine memory at half of the RAM")
- Reads: `vm_at_cap` seconds in BUILD (WR:4238); vmmemwsl.exe and vmmem.exe shares of the builds' CPU time
  (WR:4244-4255); MEM ON and COMMIT ON share of BUILD (WR:4257-4260); inventory `wsl.config` (a hash or a state) and the
  installed RAM (WR:4318, 4389).
- Fires when: ≥ 60 s of the tag in BUILD (WR:182, 4239). The tag: the summed working sets of all VM processes ≥ 95 % of
  half the RAM for ≥ 60 s [P] (crates/perfy-analyze/src/tags.rs:70, 940-951). vmmem only → information (WR:4333-4342);
  build on Windows (VM under 10 % [P] of CPU time, WR:4486, 4255) without MEM/COMMIT ON ≥ 5 % → information
  (WR:4343-4354); Windows build with that pressure → "shut WSL down"; WSL build with Windows short → information; WSL
  build otherwise → a `.wslconfig` memory line. Advice: ≥ 60 s [P] on ≥ 3 days (WR:58, 4423-4433).
- Advises: `wsl --shutdown` or closing VMs (WR:4363-4372), or `memory=` three quarters of the RAM then `wsl --shutdown`
  (WR:4387-4421). Gain type: none; the 3/4 size is a rule of thumb.
- Ground truth: inside WSL, `free -m` while the tag holds (used against buff/cache); the real `memory` value of `.wslconfig`.
- Failure modes:
  - False positive, likely for builds inside WSL: the VM's working set includes the Linux page cache, and WSL's
    `autoMemoryReclaim` (default `dropCache`) reclaims cached memory "after detecting idle CPU usage" (Microsoft Learn,
    "Advanced settings configuration in WSL", 2026-10-16); a busy build can hold the VM at its cap without a shortage in
    the guest, so "at that cap it frees memory or swaps" (WR:4281-4284) overstates.
  - False positive, possible: a `.wslconfig` with another memory value; the cap compared is always half the RAM (the
    file's content is not read; default 50 % per the same page).
  - False negative, likely (by design): builds inside WSL are labelled VM unless started with `perfy run -- wsl.exe`
    (analytics.md §4), so ordinary users never reach the WSL-build branch.
  - Wrong advice, possible: three quarters of the RAM leaves 4 GB to Windows on a 16 GB PC. "Shut WSL down when you are
    not using it": on Windows 11 the VM stops by itself after 60 s idle (`vmIdleTimeout` 60000 ms, same page), so a VM
    that held memory during a build was likely in use (Docker Desktop, a server).
- Evidence today: RT:2917, RT:2951, CT:495, CT:561, PT:757; G-this-machine-week (Windows build, information),
  G-early-signals. Real data: it fired on the development PC on 60 s in 30 days (advisor.md §6.2 recurrence table);
  Rev1114 found the advice backwards for Windows builds (fixed by 249). The WSL-build branch was never observed.
- Depends on: classifier: `vm_at_cap` tag (COMMIT), MEM and COMMIT ON, BUILD label. Inventory: `wsl.config` hash.
- Confidence: detection Medium: the VM memory is measured, the cap is assumed and the guest's use is not read. Advice
  Medium for the Windows-build branches (a step only when Windows was short), Low for the cap size.
- Cheapest validation: `perfy run -- wsl.exe make -j` on the development PC with `free -m` logged inside WSL every 10 s;
  check whether the tagged seconds are page cache or used memory.

## AI

### AI.membw Part of the model runs from system memory
- Reads: MEM_BW ON and `offload` shares of AI time (WR:4514, 4521); the AI process's placement (local and non-local
  GPU memory, medians while offloaded, session peaks; WR:593-601, 4520); GPUs and VRAM, memory speed and channels
  (WR:1641-1688, VAL:165-168); the GPU fact's VRAM bandwidth (WR:4522-4524); D1 and D2 states (WR:4672-4715).
- Fires when: MEM_BW ON ≥ 20 % [P] or offload ≥ 20 % [P] of AI time (WR:186, 4536). AI minimum ≥ 3 sessions and ≥ 1 h
  (WR:669); advice with ≥ 300 s [P] of either on ≥ 3 days (WR:61, 4745-4755); capped at Medium (WR:4760-4766). Variants:
  "on the processor" title (WR:4541-4566); `cpu_part` (MEM_BW ≥ 5 % [P], or non-local below 0.5 GB) changes the step
  (WR:4530-4533, 4611-4669).
- Advises: put every layer on the GPU when 1.15 × the typical session peak fits, else a smaller quantisation or a
  shorter context (WR:4606-4669); then the memory profile when D2 is advised (WR:4676-4702); a purchase only by reference
  to AI.vram's size (WR:4724-4743). Gain types: the memory-profile gain is a model bound (Amdahl with k = profile MT/s
  over configured MT/s, WR:4692-4700), an upper bound if bandwidth scales at most with the transfer rate; the placement
  figures "Estimated token-rate limits" (WR:4716-4718, 5071-5103; VAL:225-265) are estimates.
- Ground truth: the runtime's own report of the layers placed on the GPU and its tokens per second (Ollama `--verbose`,
  llama-bench), at two GPU-layer settings and with the memory profile on and off.
- Failure modes:
  - False negative, likely without offload: MEM_BW rule (i) needs one process with ≥ 85 % of dedicated VRAM
    (analytics.md §5.4); the real partial offload of RunA S4c held 14.6 GB of 16 GiB, 84.9 %, and MEM_BW never fired;
    the `offload` arm added by 249 carries the item.
  - False negative, possible: runtimes outside the seed list (`ollama*`, `llama-*`, `LM Studio*`, `lms`, `koboldcpp*`,
    `python*` with compute ≥ 20 %, analytics.md §4 rule 5) give no AI session.
  - False positive, possible: MEM_BW rule (ii) fires for any AI-class process with ≥ 8 saturated threads (an embedding
    job in python); `offload` by ≥ 0.5 GB [P] non-local memory can be host buffers of a model fully on the GPU *(unverified)*.
  - Wrong figure, possible: the estimate divides the non-local part by DRAM bandwidth (VAL:225-232). When the GPU reads
    that part (a driver spill) the path is PCI Express, about 32 GB/s per direction for 4.0 x16 and 63 GB/s for 5.0 x16
    (PCI-SIG 16 and 32 GT/s per lane), against 76.8 GB/s for the development PC's memory; the figure is then too high.
    Theoretical peak bandwidths (VAL:153-157, the GPU fact) overstate, process memory including the KV cache
    understates: the sentence "the real limits are somewhat higher" (WR:5098-5101) is not established.
  - Inconsistent basis: the estimate is applied also with `cpu_part` (WR:4716, not gated), although T4-02 says the CPU
    layers are outside the GPU memory counters (WR:4525-4529), while BC-2514 says a partial offload "loads its CPU
    layers' host buffers into non-local memory" (`docs/dev/bug-classes.md`:8970-8974). Neither was checked with a
    runtime log.
- Evidence today: RT:296, RT:390, RT:423, RT:479, RT:506; CT:882; IT:476 (9, 30 and 11 tokens/s from 15.1 and 6.3 GB);
  VAL:418-450; G-this-machine-week, G-early-signals; property cap at Medium (IT:864-867). Real data: the AI sessions of
  2026-10-16 only (LA1101 c.): S4c read as a VRAM spill (RunA M10A-F01, #84), 112 of 118 s "AI, UNCONSTRAINED" with
  `offload` after the relabel. No tokens/s ever compared with an estimate ("None of this has been confirmed on a real
  LLM session yet", ai-inference.md:34-35; AI.6 open). Those items have aged out.
- Depends on: classifier: MEM_BW (inferred, rules (i) and (ii)), `offload` tag, AI label; inventory memory speed and
  locators; GPU fact; D1, D2; AI.vram's purchase function (WR:4726-4728).
- Confidence: detection Low: both trigger states are inferred, one missed the only real partial offload, and no
  acceptance run exists. Advice Medium for the layer and quantisation steps (standard runtime settings), Low for the
  token-rate figures.
- Cheapest validation: S4c run B on the development PC with llama.cpp at two fixed GPU-layer counts, reading the layer
  split and tokens/s; compare with the item's state and figures.

### AI.vram Model larger than VRAM
- Reads: VRAM ON (busiest GPU) and VRAM dominant shares of AI time (WR:4515-4516); `vram_full` seconds for the wording
  (WR:2496-2502); the AI process's session peaks, else adapter-level peaks (WR:4937-4965); installed VRAM (WR:4936).
- Fires when: VRAM ON ≥ 20 % or VRAM dominant ≥ 20 % [P] of AI time (WR:4768, which reuses MEM_BW_SHARE; the comment
  of VRAM_SHARE "GAME and AI" at WR:103-104 is stale). Advice: ≥ 300 s [P] on ≥ 3 days (WR:4806-4816); capped at Medium.
- Advises: a smaller quantisation or a shorter context (WR:4796-4797); a GPU of the 24, 32 or 48 GB class sized as
  1.15 × the second-highest session peak, with ≥ 2 [P] sessions, the need above the installed VRAM and no processor part
  (WR:4966-5054). Gain type: none; the size is an estimate from a measured peak with a 15 % margin.
- Ground truth: the runtime's reported model, KV-cache and compute buffer sizes at the context used; per-process
  dedicated and shared GPU memory in Task Manager.
- Failure modes:
  - False positive, possible: VRAM ON needs `spill` (analytics.md §5, VRAM score), which another program's spill (a game
    in the background) during AI seconds also sets.
  - Wrong size, possible: the need includes the KV cache, which scales with the context setting; the purchase text does
    not say for which context. D-12 may withhold a correct size if the CPU layers are in fact counted (see AI.membw).
  - Wording, possible: the title asserts "Model larger than VRAM" while the summary leaves the cause open ("the model,
    its context or other programs", WR:4783-4786).
- Evidence today: RT:1265, RT:2832, RT:2854, RT:2875; CT:822; IT:476 (24 GB class from 21.4 GB); G-this-machine-week,
  G-early-signals. Real data: RunA S4 (21 s usable, model above 16 GB): VRAM dominant 21 of 21 s; shown "to act on" on
  the development PC (LA1101) with "27.0 GiB of the AI process" on a 16 GiB card (LA1103). No size compared with a card.
- Depends on: classifier: VRAM ON and dominant (spill gate, analytics.md §5.3), `vram_full`, `offload`, MEM_BW (for
  `cpu_part`), AI label; inventory VRAM.
- Confidence: detection Medium: one 21 s real sample agreed; VRAM fullness is measured, spill is inferred. Advice Medium:
  the free step is standard; the class is an unverified estimate, gated against the known lower-bound cases.
- Cheapest validation: S4 run B with a model about 1.3 × VRAM; compare 1.15 × the recorded session peak with the
  runtime's reported allocation total.

### AI.bandwidth Model fits in VRAM: VRAM bandwidth-bound (information)
- Reads: GPU dominant, MEM_BW, VRAM ON and `offload` shares; `generate` and `vram_bw` seconds (WR:4832-4840); the GPU
  fact and the process's peak memory (WR:4871-4898).
- Fires when: GPU dominant ≥ 50 % (WR:111), MEM_BW < 5 % [P], VRAM ON < 5 % [P], offload < 1 % [P], `generate` > 0 and
  `vram_bw` ≥ 50 % [P] of `generate` seconds (WR:98-100, 4834-4840). Information (WR:4906-4913); not capped at Medium.
- Advises: nothing to change. Gain type: "Estimated limit: about N tokens per second at this GPU's G GB/s" (WR:4882-4887):
  an estimate (spec bandwidth over the process's memory).
- Ground truth: llama-bench's token-generation rate for the model; its ratio to the estimate should be below 1.
- Failure modes:
  - False positive, possible: `vram_bw` reads memory-controller activity ≥ 0.8 (ADL PMLog on AMD, analytics.md §6); on
    NVIDIA the source is NVML's "percent of time over the past sample period during which global (device) memory was
    being read or written" (NVML API reference, nvmlUtilization_t): a busy-time share, not a bandwidth share.
  - False negative, certain on Intel GPUs: no memory-activity source, so neither `vram_bw` nor the activity arm of
    `generate` can hold.
  - Wrong figure, possible: the same opposite errors as AI.membw; "the real limit is somewhat higher" (WR:4883-4885) is
    not established. Low harm: information.
- Evidence today: PT:575; no golden. Real data: none. The one fitting-model run (RunA, set aside, 09:52Z) was labelled
  IDLE (#83); after the relabel "GPU dominant, tag power" with the workload mostly OTHER (LA1101 c.); the `generate`
  condition was to be checked by S4 (ai-inference.md:80-83).
- Depends on: classifier: GPU dominant, tags `generate`, `vram_bw`, `offload`, MEM_BW and VRAM ON (exclusions), AI label;
  GPU fact.
- Confidence: detection Low: the tag's source differs by vendor and was never observed in an AI session. Advice Medium:
  "nothing to change" is low risk; the figure is unverified.
- Cheapest validation: llama-bench on a model that fits the 16 GiB card on the development PC while recording; check
  the labels and compare tokens/s with the estimate.

### AI.wronggpu Model on the integrated GPU
- Reads: `wrong_gpu` seconds of AI (WR:5146-5156).
- Fires when: `wrong_gpu` ≥ 5 % [P] of AI seconds (WR:239, 5195-5198); the tag: the AI process P (most GPU memory, else
  most CPU) holds ≥ 0.5 GB [P] on an integrated GPU while a discrete GPU exists (analytics.md §6, ai.rs:37). Advice:
  ≥ 300 s [P] on ≥ 3 days (WR:5304-5314); capped at Medium.
- Advises: select the discrete GPU in the runtime (llama-server `--device`, `--list-devices`), then reload (WR:5154-5155).
  Gain type: "several times more slowly" (WR:5153), a qualitative estimate *(depends on the two memories' bandwidths)*.
- Ground truth: the runtime's device in its log; the GPU column per process in Task Manager.
- Failure modes:
  - False positive, possible on hybrid-graphics laptops: a runtime's UI process holding ≥ 0.5 GB on the iGPU while
    inference runs on the CPU (Rev1114, untested).
  - False positive, rare: a deliberate iGPU choice for a model that fits in shared memory but not in the dGPU's VRAM.
  - Incomplete step, possible: Windows' per-app graphics preference (Settings, System, Display, Graphics) is not named
    *(whether it steers a runtime's Vulkan device is unverified)*.
- Evidence today: IT:558 (positive), IT:412 (below 5 %); tag tests in `crates/perfy-analyze/tests/ai_inference.rs`; no
  golden. Real data: never observed.
- Depends on: classifier: `wrong_gpu` tag (adapter of P's memory from `gpu.proc.*`), AI label; inventory GPU kinds.
- Confidence: detection Medium: memory per adapter is measured; the choice of P can pick a UI process. Advice Medium.
- Cheapest validation: llama.cpp (Vulkan) on the development PC with `--device` set to the iGPU, then the dGPU, if the
  iGPU is enabled (it vanished after a BIOS change, Rev1114 D1 post-BIOS); plus a CPU-only runtime with its UI open.

### AI.vramtaken Other programs hold the VRAM the model needs
- Reads: `vram_taken` seconds (WR:5158-5166); installed VRAM less the model's median local memory against its median
  non-local memory while offloaded (WR:5108-5112); VRAM episodes tagged `vram_taken` of AI for the cause (WR:5296-5302).
- Fires when: `vram_taken` ≥ 5 % [P] of AI seconds and that comparison holds (WR:5115-5129, 5202-5236); otherwise a note
  under AI.vram (WR:5220-5233). The tag: `offload` and other programs' local memory ≥ 1 GB [P] (analytics.md §6, ai.rs:39).
  Advice: ≥ 300 s [P] on ≥ 3 days; capped at Medium.
- Advises: close the programs holding VRAM, or unload the other model, before loading the model (WR:5141-5145). Gain
  type: none.
- Ground truth: per-process dedicated GPU memory at the time; the layer split after closing the holders and reloading.
- Failure modes:
  - False positive, possible: "installed − model local" counts free memory, the compositor's memory and driver
    reservations as the others'; with a runtime that keeps a margin or loads fewer layers than fit, the comparison holds
    while closing programs frees little, and "without the other programs the model would likely fit" (WR:5163-5164)
    is wrong. Others above 1 GB is the usual state of a Windows desktop (Rev1114, AI.vramtaken row).
  - Wrong advice: low harm; closing programs is reversible and the step says "before loading".
- Evidence today: CT:794, CT:822; IT:2350, IT:2376; IT:412 (no item for the development PC's placement); no golden. Real
  data: tag present in RunA S4 and S4c; shown "to act on" on the development PC (LA1101) and judged false by Rev1114
  (27 GiB model, 16 GiB card); with that placement (15.1 GB local, 6.3 GB non-local, 15.8 GiB) the 249 gate now gives
  no item. The positive case was never observed.
- Depends on: classifier: `vram_taken` and `offload` tags, AI label; the stored placement medians; inventory VRAM;
  VRAM episodes' top lists.
- Confidence: detection Medium: the one real negative case is now right; the comparison includes memory no user can
  free. Advice Medium.
- Cheapest validation: load a model 1-2 GB larger than the free VRAM with a browser holding 2-3 GB of VRAM, then close
  the browser, reload and read the runtime's layer split.

### AI.kvgrowth Model memory grows out of VRAM
- Reads: `kv_growth` seconds (WR:5167-5180); the process's peak and median non-local memory (WR:5254-5271).
- Fires when: `kv_growth` ≥ 5 % [P] of AI seconds; the tag: `offload`, absent at the session's first `generate` second,
  with the process's local memory ≥ 1 GB [P] above its value then (analytics.md §6, ai.rs:42). Advice: ≥ 300 s [P] on
  ≥ 3 days; capped at Medium.
- Advises: a shorter context (llama-server `-c`, Ollama `num_ctx`, LM Studio context length) or a q8_0 KV cache with
  flash attention on, with the commands (WR:5176-5179). Gain type: none (measured sizes only).
- Ground truth: the runtime's log of the KV-cache size at load; the process's local memory across a long conversation.
- Failure modes:
  - False positive, possible: llama.cpp-based runtimes allocate the KV cache at load *(unverified, advisor.md:1106-1108)*,
    so growth during replies comes from other allocations (compute buffers, a second model or a reload in the same process).
  - Mismatched step, possible: runtimes where the cache does grow with the sequence (PyTorch-based `python*` *(unverified)*)
    get llama.cpp, Ollama and LM Studio settings only.
  - False negative (by design): growth that moves layers out at load time is not "during replies".
- Evidence today: CT:925, PT:852, IT:412; no golden. Real data: never observed.
- Depends on: classifier: `kv_growth`, `offload`, `generate` tags, AI label; the stored placement.
- Confidence: detection Low: the premise is unverified for the main runtimes and the tag was never seen. Advice Medium:
  a shorter context and a q8_0 KV cache reduce KV memory, as the runtimes document.
- Cheapest validation: llama-server with `-c 32768` and a long conversation on the development PC, recording the
  process's local memory per reply; flat memory means the tag cannot fire for llama.cpp.

### AI.cpusplit CPU threads while part of the model is in system memory (information)
- Reads: `cpu_split` seconds (WR:5181-5192); cores and threads from the CPU table (WR:5277-5284).
- Fires when: `cpu_split` ≥ 5 % [P] of AI seconds (WR:5195-5198); the tag: `offload` with the process's saturated
  threads ≥ half the logical processors [P] (analytics.md §6, ai.rs:47). Information (WR:5285-5292), no recurrence.
- Advises: a note to compare tokens/s with fewer threads (`-t`, `num_thread`) (WR:5190-5191). Gain type: none.
- Ground truth: llama-bench over several thread counts on the same partial offload.
- Failure modes:
  - Fires on the default, likely: half the logical processors equals the physical core count on an SMT CPU without
    E-cores, a common default thread count *(llama.cpp default unverified, Rev1114)*; low harm (information).
  - Incomplete note, possible: fewer threads can slow prompt processing, which is compute-bound *(unverified)*; the
    note speaks of token generation only. On hybrid CPUs half the logical processors is not the P-core count.
- Evidence today: IT:412 (information, note, no "physical core"); no golden. Real data: never observed (S4c package
  CPU median 38.6 % of 32 logical processors, RunA S4c).
- Depends on: classifier: `cpu_split`, `offload`, AI label; CPU table.
- Confidence: detection Medium: thread counts are measured. Advice Low: a hint without a measured benefit (AI-D3 was
  kept against the recommendation to drop it, ai-inference.md:186).
- Cheapest validation: llama-bench `-t` 4, 8, 16 on a partial offload on the development PC; compare tg and pp rates.

## Whole PC (X)

### X.memory Physical memory pressure
- Reads: MEM ON per workload and over the whole use without stress-tool seconds (WR:5536-5566); days with ≥ 600 s of
  MEM ON (WR:5568-5570); the daily need peaks: per day the highest minute of max(`mem.commit`, `mem.total` −
  `mem.available`) without stress minutes (`crates/perfy-collector/src/workload_cmd.rs`:1399-1405); modules, type,
  slots, board facts (WR:5341-5384, 5674-5687); D4 state.
- Fires when: MEM ON ≥ 5 % (WR:215, §6.2) of the whole use or of one workload with ≥ 600 s [P] of clean seconds
  (WR:1262-1282). Advice: ≥ 3 days with ≥ 600 s (WR:5570). RAM purchase: after 3 more such days (WR:55, 5755-5770) and
  only when those days hold without seconds unchecked for a stress tool (WR:5745-5769).
- Advises: close or limit the largest programs, unused tabs and startup apps; D4's fixes while D4 is advised
  (WR:5652-5673); a two-module kit of the installed type holding 1.15 [P] × the typical (second-highest) daily peak, none
  for LPDDR, above the board maximum or when the need fits (WR:5391-5481). Gain types: the kit size is an estimate; the
  AI sentence "every 10 GB of it limits the rate to about N tokens per second" (WR:5710-5725) is a model bound from
  theoretical bandwidth.
- Ground truth: Available MBytes and Pages Input/sec (perfmon) or Task Manager's In use and Available over the same days;
  for the size, the peak in-use memory.
- Failure modes:
  - False positive, possible: a memory stress test inside WSL (the project's own S5 method, testing.md §12) or a
    benchmark not in the list counts as normal use.
  - Wrong size, likely when commit runs far above in-use memory: the need takes the larger of commit and in-use. On the
    development PC commit reached 80.3 GiB (Rev1114 §3a) while 18.9-35.1 GB stayed available (analytics.md §5.2); a
    typical peak near that value gives a need of about 92 GiB and a 2 × 48 GB kit for a 64 GB PC using about 30-46 GiB.
    MEM ON is required first, which limits this to PCs that do run short.
  - False negative (by design): shortage under 5 % of every workload's time, or on fewer than 3 days.
- Evidence today: RT:1034, RT:1075, RT:1126, RT:1172, RT:1750, RT:2355, RT:2555, RT:2595, RT:2632, RT:2659, RT:2676,
  RT:3686, RT:3943; collector tests of the need; no golden. Real data: no X.memory item recorded on the development PC;
  the MEM label was checked once, RunA S5 (120 s of WSL stress), MEM dominant 95.5 % of active seconds.
- Depends on: classifier: MEM state (available below about 5-7 % of RAM: `P = ramp(1 − a, .90, .95)` [PAL] with a
  paging term [P], analytics.md §5), MEM episodes for the cause; the stress-tool scan; D4.
- Confidence: detection High: the state is a direct reading of available memory with published thresholds; the item
  was never observed. Advice Medium for the free steps, Low for the kit size.
- Cheapest validation: from the development PC's stored 30 days, compare the commit-based daily need with the in-use
  peak (a query, no new run).

### X.commit Commit limit nearly reached while RAM was free
- Reads: COMMIT ON over the whole use and per workload; MEM ON of the workloads with COMMIT ON (WR:5806-5819);
  `pagefile.mode` (WR:5917-5921); D4 state.
- Fires when: COMMIT ON ≥ 5 % [P] of the whole use or of one workload (≥ 600 s), with MEM ON < 1 % [P] of those
  workloads' time (WR:219-220, 5820-5829); advice with ≥ 3 days of ≥ 600 s (WR:5831-5832). Information when Windows
  manages the page file and D4 is not advised (WR:5921, 5978-5980).
- Advises: D4's page-file fix while advised; else check that the page file is not off or capped; close or restart the
  programs holding commit (advised only); never a RAM purchase (WR:5922-5963). Gain type: none.
- Ground truth: Task Manager's Committed figure; perfmon % Committed Bytes In Use; System-log Resource-Exhaustion-Detector
  events *(Microsoft, event 2004, not re-read)*.
- Failure modes:
  - Designed behaviour: a managed page file grows near the limit; the item is then information (handled).
  - Dependency: the step and its state follow D4's verdict, which Rev1114 found defective (fixed later; outside W3).
- Evidence today: RT:568, RT:598, RT:622, RT:2384, RT:3720, RT:3795, RT:3814, RT:3839, RT:3881; IT:2216; property
  invariant "commit-only pressure led to a purchase" (IT:861-863); G-this-machine-week, G-early-signals. Real data: the
  development PC's commit-only pressure (analytics.md §5.2); shown in LA1101 and LA1103 (LV-12); Rev1114 found its
  largest episodes labelled GAME, not AI (cause lines and whole-PC counting added since, DEC-206, DEC-213).
- Depends on: classifier: COMMIT state (commit over limit, [PAL] thresholds; onset 0.948 provisional, RunA P5) and MEM
  ON; inventory `pagefile.mode`; D4.
- Confidence: detection High: commit over limit is a direct counter and agrees with the PC's real data. Advice Medium:
  a check with no purchase, tied to D4.
- Cheapest validation: compare the item's minutes with % Committed Bytes In Use and the page-file size changes in the
  stored data of one week (no new run).

### X.cooling CPU thermal limit
- Reads: `thermal_limit` seconds that also had `clock_deficit` and no measured power or current limit (WR:1312-1319,
  1473-1555); CPU_ALL ON seconds of the clean workloads (WR:6005-6010); clocks at the limit, episode reference, learned
  cool-start clock and temperature (WR:529-557, 6047-6052); CPU table (WC:413-472); laptop test (WC:832-837).
- Fires when: those seconds ≥ 20 % of CPU_ALL ON (WR:222, §6.2; WR:6024); advice with ≥ 3 days of ≥ 600 s
  (WR:6023-6025). Information when the CPU boosts to its limit by design (Zen 4, Zen 5 and Intel CPUs of the table) and
  the loss is < 15 % [P] or not measured (WR:96, 6097-6098). Cooler purchase only off a laptop, outside information,
  with 1 / (1 − loss) ≥ 1.10 [P] (WR:6232-6237).
- Advises: clean dust, check mounting, paste, fan curves and airflow; laptop: vents and fan mode; then "a cooler of a
  higher heat-dissipation class". Gain type: ceiling 1 / (1 − loss) against the clock of the first 10 s or the
  cool-start clock (WR:6138-6152): a model bound on clock, the text says work speeds up less.
- Ground truth: HWiNFO's effective clock, Tctl and throttle flags during an all-core build (V7); an A/B with fixed
  maximum fan speed.
- Failure modes:
  - False positive, possible: CPUs outside the "designed" set (AMD before Zen 4, any CPU missing from the table,
    WC:463-472) get advice and a purchase, although Precision Boost on Zen 2 and Zen 3 also lowers clocks as
    temperature rises *(AMD Precision Boost 2 documentation, not re-read)*.
  - False negative, possible: on a "designed" CPU an unmeasured loss counts as below 15 % (WR:6098): information even
    with a weak cooler.
  - Wrong figure, possible: the reference is a first-10-s median or a 90th percentile; with a better cooler the first
    seconds also change, so 1 / (1 − loss) is an estimate worded as "at most". On AMD the PPT exclusion needs the
    Ryzen Master SDK, failing beside AMD Software (PROGRESS row 148).
- Evidence today: RT:2432, RT:2482, RT:2522, RT:3371, RT:3536; PT:609, PT:666; IT:1049, IT:1326, IT:1913, IT:2272;
  collector clock tests; G-this-machine-week, G-ryzen-9-7950x-week, G-intel-hybrid-week, G-early-signals (all
  information). Real data: RunA S7 (stress, left out) `thermal_limit` in 118 of 118 s at Tctl's limit; S2 in 7 of 44 s;
  M0b Tctl load mean 93.7 °C against 95 °C (RunA Q4). Clocks never cross-checked (V7 not done).
- Depends on: classifier: `thermal_limit` (margin 2 °C, RunA P13), `clock_deficit` (0.9 × episode reference [P]),
  the measured limit tags as exclusions, CPU_ALL ON, `label.clock.reference`; CPU table; stress-tool scan.
- Confidence: detection Medium: the temperature limit is measured; the lost clock is measured against a moving
  reference. Advice Medium for the free steps, Low for the purchase and its figure.
- Cheapest validation: one 20-minute all-core build on the development PC at the default fan curve and one at maximum
  fan speed, with HWiNFO logging; compare the loss and clocks.

### X.nvme NVMe thermal throttling
- Reads: NVMe disk episodes tagged `nvme_thermal` (WR:6316-6320); `disk.temp` peaks (WR:6330-6337); laptop test (WR:6388).
- Fires when: ≥ 3 such episodes (WR:224, §6.2); advice with 3 days of ≥ 60 s [P] or one episode ≥ 600 s [P]
  (`crates/perfy-analyze/src/advice/inputs.rs`:146-150; WR:6325-6326). The tag: the SMART thermal-management T1/T2
  transition counts or times rise, or composite ≥ WCTEMP − 3 °C (analytics.md §6); WCTEMP is not read (PROGRESS row 249).
- Advises: check heatsink, pad and airflow; an M.2 heatsink, low cost, not on laptops (WR:6380-6399). Gain type: none;
  the peak temperature is measured.
- Ground truth: the drive's SMART/Health log (smartctl, CrystalDiskInfo): TMT1/TMT2 counts and times, Warning Composite
  Temperature Time; throughput during a sustained read.
- Failure modes:
  - False negative, possible to likely per drive: the TMT counters count actions of the host-controlled thermal
    management feature, and 0 means "never occurred or not implemented" (NVMe SMART log as given in libnvme's
    `nvme_smart_log` man page); a drive that throttles by its own firmware outside it gives no tag, and the WCTEMP arm
    is inactive.
  - False positive, possible on PCs with two NVMe drives: tags are per second, not per device (advisor.md:1242-1244);
    one drive's counter rise tags the other drive's episode in the same second.
  - Wrong advice: low risk; the check comes first and the heatsink is cheap.
- Evidence today: RT:709, RT:807; CT:1064, CT:1094; PT:881; IT:2240; G-this-machine-week. Real data: never observed.
- Depends on: classifier: `nvme_thermal` tag, NVMe DISK episodes (the drive limiting, analytics.md §5), disk class.
- Confidence: detection Low: counter semantics vary by drive and the tag was never seen. Advice Medium.
- Cheapest validation: read the SMART log of the development PC's NVMe drive to see whether the TMT fields are
  implemented and non-zero (no load needed).

### X.hdd Hard disk write slowdown
- Reads: hard-disk episodes tagged `smr_cliff` (WR:6417-6421); SMR facts (WR:6428-6433); inventory disk classes.
- Fires when: ≥ 2 [P] such episodes (WR:234); advice with 3 days of ≥ 60 s or one 600 s episode; without the SMR fact,
  information with the step as an option (WR:6506-6512); purchase only with the fact (WR:6466-6474).
- Advises: move often-written data to an SSD (target by disk classes); an SSD or a CMR disk with the fact; the yearly
  workload rating. Gain type: none.
- Ground truth: the maker's SMR list for the model (WD's 2020 disclosure, the source cited in G-this-machine-week:194);
  per-second write throughput during a long mixed write.
- Failure modes:
  - False negative, likely for sequential copies: drive-managed SMR disks absorb writes in a cache; S6 wrote 60 GiB at
    84-117 MiB/s without a cliff, and the disk's SMR status was not verified (RunA S6, M10A-F08).
  - False positive, possible: two writers on one disk can drop throughput by 70 % with high latency; the tag excludes
    reads above 5 MB/s, not a second writer (analytics.md §6). Without the fact the item stays information.
- Evidence today: RT:872, RT:910; CT:1064, CT:1119; IT:2228; G-this-machine-week (early signal). Real data: the tag
  never fired.
- Depends on: classifier: `smr_cliff` tag (classifier 13 run rule), hard-disk DISK episodes, disk class; SMR facts.
- Confidence: detection Low: never observed on real hardware. Advice Medium.
- Cheapest validation: check the development PC's HDD model against the maker's SMR list; then S6 with small mixed writes.

### X.network Weak Wi-Fi link
- Reads: NET episodes tagged `wifi_degraded` and not `wan_bound` (WR:6521-6533).
- Fires when: ≥ 3 such episodes (WR:226, D7); advice with 3 days of ≥ 60 s or one 600 s episode (WR:6536-6539). The
  tag: RSSI < −67 dBm, or PHY rate < 50 % of its 7-day median, during a NET episode [P] (analytics.md §6).
- Advises: router or PC placement, the 5 or 6 GHz band as a condition, the adapter driver, then a cable (D7). Gain
  type: none.
- Ground truth: `netsh wlan show interfaces` (signal, receive and transmit rates); a LAN throughput test against an
  Internet speed test.
- Failure modes:
  - False positive, possible: −67 dBm is a coverage value from Wi-Fi design guides, not a throughput limit
    *(vendor guides, unverified here; Rev1114)*; NET ON is relative to `min(0.6 × PHY, learned P99.9, WAN)` (analytics.md
    §5.6), so a server-limited transfer that does not plateau within 10 % of the WAN rate, with RSSI −70 dBm, counts.
  - False negative (by design): a weak link with light traffic forms no NET episode.
- Evidence today: RT:709; CT:1149; G-this-machine-week. Real data: never documented.
- Depends on: classifier: NET state, `wifi_degraded` and `wan_bound` tags; D7.
- Confidence: detection Medium: signal and link rate are direct readings; the radio as the limit is inferred. Advice
  Medium: free, reversible steps.
- Cheapest validation: a LAN file copy from two positions of the development PC (if on Wi-Fi) with `netsh` readings.

### X.power Power limit sets the all-core clock (information)
- Reads: `pl1_limit`, `pl2_limit`, `ppt_limit`, `probable_power_limit` (one count per second, WR:1322-1334, 1533-1541);
  CPU_ALL ON (WC:497-499); inferred seconds with a temperature reading (WC:557-569); the broker's PL1 and PL2; CPU table;
  laptop test.
- Fires when: power-limit seconds ≥ 20 % [P] of CPU_ALL ON (WC:18, 509-512); always information (WC:763-770); class
  from labels with ≥ 3 days of ≥ 600 s, else Low; Low when the inferred limit lacks a temperature reading in < 90 % [P]
  of its seconds (WC:21, 568-570, 755-773).
- Advises: nothing to change; PL1/PL2 notes with Intel's default profile as the upper bound, or the PBO note with the
  warranty and the stability test (WC:704-734). Gain type: a qualitative ceiling ("would let long all-core work run
  faster") or "already at or above Intel's figure" (WC:662-686); no figure.
- Ground truth: HWiNFO's CPU PPT limit percentage (AMD) or the limit-reason flags (Intel) during the same work.
- Failure modes:
  - Wrong cause, possible on thermally bound desktops: `ppt_limit` (SDK ratio ≥ 0.97) held in 21 of S7's 118 s while
    `thermal_limit` held in all (RunA S7); X.power does not leave thermal seconds out and says "the power limit, not the
    cooling, set the clock".
  - False negative, likely on AMD: no `ppt_limit` without the Ryzen Master SDK (failing beside AMD Software, PROGRESS
    row 148); TDC/EDC and Intel's current limit are not in POWER_TAGS (WR:1322-1327) and no item
    reports them.
  - Wrong advice: none found; information, with the PBO warranty point *(AMD statement, not re-read)*.
- Evidence today: RT:3483, RT:3917; IT:1106, IT:1366, IT:1642, IT:1686, IT:1743, IT:1777, IT:1845, IT:1952, IT:2000,
  IT:2039, IT:2112, IT:2292; `cpus_tests.rs`; G-intel-hybrid-week, G-ryzen-9-7950x-week. Real data: shown on the
  development PC (LA1103: "Rank 1 of 2 across workloads"), the limit it named not recorded; P8 and P9 not adopted (RunA §4).
- Depends on: classifier: the four power tags, CPU_ALL ON; broker (Intel), Ryzen Master SDK (AMD), cross scan, CPU table.
- Confidence: detection Medium on Intel (processor-reported reasons, never on hardware), Low on AMD (uncalibrated ratio,
  SDK unavailable here, plateau rule inferred). Advice High: information, risks stated.
- Cheapest validation: a 20-minute all-core build on the development PC with HWiNFO logging PPT % and Tctl, compared
  with the limit the item names.

### X.vrm The board slowed the processor
- Reads: `prochot` seconds per day, each day at most its CPU_ALL ON seconds (WC:994-1004); all workloads' seconds
  (WC:1015-1017); laptop test.
- Fires when: ≥ 60 s [P] in the window (WC:23, 1006); advice with ≥ 30 s [P] on ≥ 2 days [P] (WC:25-27, 1010-1023). The
  tag: `cpu.throttle` bit 1 with bit 0 clear in ≥ 3 of 5 samples, Intel through the broker (analytics.md §6).
- Advises: desktop: airflow over the VRM heatsinks, a BIOS update; laptop: adapter wattage, battery health, vents
  (WC:1062-1078). Gain type: none.
- Ground truth: HWiNFO or ThrottleStop limit reasons (external PROCHOT); a VRM temperature sensor where the board has one.
- Failure modes:
  - Overcount, possible: busy pairing per day is an upper bound (WC:994-997); the summary says "up to".
  - False negative, certain on AMD: no source (note WC:1057-1061); `VR_THERMAL` is not stored, so heat cannot be named.
- Evidence today: PT:815; IT:1106, IT:1777; recompute fixture F21 (`docs/dev/runs/N3-milestones.md`:130);
  G-intel-hybrid-week. Real data: never (no Intel PC).
- Depends on: classifier: `prochot` tag (not gated on CPU_ALL), CPU_ALL ON; laptop test.
- Confidence: detection Medium on Intel (a processor-reported signal, untested on hardware), none on AMD. Advice Medium.
- Cheapest validation: an Intel PC (a second machine or a user report) with HWiNFO's limit reasons logged.

## Summary table

| Id | Detection | Advice | Classifier states and tags it rests on | Cheapest validation |
|---|---|---|---|---|
| BUILD.defender | Medium | Medium | BUILD label, session top lists | Defender performance recording of one build |
| BUILD.link | Medium | Medium | CPU_1T dominant, CPU_1T episode top lists, BUILD | timing report of two builds vs the item |
| BUILD.cpu | High | Low | CPU_ALL dominant; power and thermal tags (note), BUILD | cold, cold+sccache, incremental+sccache builds |
| BUILD.vmcap | Medium | Medium (Windows build), Low (cap size) | `vm_at_cap`, MEM and COMMIT ON, BUILD | `free -m` in WSL during a `perfy run` WSL build |
| AI.membw | Low | Medium (steps), Low (figures) | MEM_BW (inferred), `offload`, AI | S4c run B at two GPU-layer counts, runtime tokens/s |
| AI.vram | Medium | Medium | VRAM ON/dominant (spill), `vram_full`, `offload`, MEM_BW | S4 run B, runtime's allocation total |
| AI.bandwidth | Low | Medium | GPU dominant, `generate`, `vram_bw`; MEM_BW, VRAM, `offload` | llama-bench on a model that fits |
| AI.wronggpu | Medium | Medium | `wrong_gpu` (adapter of P), AI | runtime on iGPU then dGPU; CPU runtime with UI |
| AI.vramtaken | Medium | Medium | `vram_taken`, `offload`, AI | browser holding VRAM, close, reload |
| AI.kvgrowth | Low | Medium | `kv_growth`, `offload`, `generate`, AI | long llama-server chat, memory per reply |
| AI.cpusplit | Medium | Low | `cpu_split`, `offload`, AI | llama-bench over thread counts |
| X.memory | High | Medium (free), Low (kit) | MEM ON, stress scan | stored need (commit) vs in-use peak |
| X.commit | High | Medium | COMMIT ON, MEM ON | stored % committed and page-file changes |
| X.cooling | Medium | Medium (free), Low (purchase) | `thermal_limit`, `clock_deficit`, CPU_ALL ON, limit tags | build at default vs maximum fans, HWiNFO |
| X.nvme | Low | Medium | `nvme_thermal`, NVMe DISK episodes | read the drive's SMART thermal fields |
| X.hdd | Low | Medium | `smr_cliff`, HDD DISK episodes | HDD model against the maker's SMR list |
| X.network | Medium | Medium | NET ON, `wifi_degraded`, `wan_bound` | LAN copy at two positions with `netsh` |
| X.power | Medium (Intel), Low (AMD) | High | `pl1_limit`, `pl2_limit`, `ppt_limit`, `probable_power_limit`, CPU_ALL ON | build with HWiNFO PPT % and Tctl |
| X.vrm | Medium (Intel), none (AMD) | Medium | `prochot`, CPU_ALL ON | Intel PC with HWiNFO limit reasons |

## Five weakest points of this group

1. **The AI items rest on about one hour of real data and no known answer.** The only AI sessions are those of
   2026-10-16 (RunA, LA1101), labelled by a classifier changed since (version 6 then, 16 now, analytics.md:635); runs B
   and the tokens-per-second comparison (ai-inference.md §8, AI.6) were never done. The one real partial offload missed
   MEM_BW rule (i) by 0.1 point of VRAM share (84.9 % against 85 %); AI.bandwidth, AI.wronggpu, AI.kvgrowth and
   AI.cpusplit were never observed. The token-rate figures divide GPU-read system memory by DRAM bandwidth and use peak
   bandwidths, so their stated error direction is not established, and the repository holds two contradictory
   statements on where a partial offload's CPU layers are counted (WR:4525-4529 against bug-classes.md:8970-8974),
   which decides whether AI.vram may give a size.
2. **The confidence class does not measure how reliable the detection is.** X items take the mean label confidence of
   every labelled second of the PC (WR:5523-5528), workload items that of the workload's seconds; only inferred items
   are capped. X.nvme, X.network and X.vrm read "Confidence high" in the goldens on tags never seen on real hardware,
   X.cooling and X.power on processor signals never cross-checked (V7), and AI.bandwidth is not capped although its tag
   source differs by GPU vendor. The thresholds and recurrence minima behind every card are design or [P] values; PROGRESS
   row 248 lists the per-rule minimums as "to calibrate".
3. **The settings and device states that decide the advice are not read, so several findings are proxies.** The WSL cap
   is assumed at half the RAM and the VM's working set includes the guest's page cache; Dev Drive, exclusions and the
   Defender mode are not read; a compiler cache under 5 % of CPU time is invisible; the NVMe WCTEMP is not read and the
   TMT counters may be absent; disk tags are per second, not per device; no memory-activity source exists for Intel
   GPUs. The items word several of these as checks, but their detection still fires on the proxy.
4. **Purchase sizes and gains are proxies never compared with an outcome.** The RAM kit is sized from the larger of
   commit and in-use memory × 1.15 (commit ran far above in-use memory on the development PC, analytics.md §5.2); the VRAM
   class from the AI process's memory × 1.15 at an unrecorded context length; the CPU bound from the ratio of hardware
   threads, E-cores and SMT counted as full threads; the cooler bound from a first-10-second reference. No purchase item
   was ever checked against a measured change on any PC.
5. **Platform coverage has silent gaps.** X.vrm exists only on Intel; X.power on AMD depends on the Ryzen Master SDK
   (failing beside AMD Software) or an inferred plateau; AMD TDC/EDC and Intel current limits are
   reported by no item; X.cooling's "designed" set covers Zen 4, Zen 5 and listed Intel CPUs only, so other CPUs get
   cooler advice and a purchase; AI sessions exist only for seed-listed runtimes; builds inside WSL are VM, not BUILD,
   without `perfy run`; the stress-tool filter sees Windows images only, so a stress test inside WSL counts as normal
   use for X.memory and X.commit.
