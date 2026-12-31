# Critical review of every advice rule, 0.2.4, 2026-11-14

All 47 checks Perfy can produce (D1-D14, the D1 post-BIOS, D2 stability-watch and D2 SoC-voltage checks, and the 30
workload rules GAME.*, BUILD.*, AI.*, RENDER.*, X.*) were reviewed for relevance, correctness, safety and
actionability, in every state they can reach, with the development PC's report and stored data as a test case. On
that PC none of the 6 items "to act on" stands as written. 12 cross-cutting findings (AR-01 to AR-12) cover most
rules; section 3 gives the verdict per rule.

Status: fixes done by items 244 to 252 of PROGRESS.md; the product choices of section 4 are decided (DEC-203 to
DEC-210).

As of: 2026-11-14 (report 2026-11-14T22:21Z, redaction on; `perfy export` of `mem.*`, `label.*` and `gpu.*`
2026-11-07T22:00Z to 2026-11-14T22:30Z; code at 2f2881a4).

## 1. Method

Ten read-only reviews, each on a disjoint set of rules, asked for each rule and state: what triggers it (thresholds,
minimum sessions, hours and days, cumulative or contiguous), whether it says when and for how long, whether it names
the program or activity responsible, whether the action is right, safe and checked against the current
configuration, whether it reports designed behaviour as a problem, whether it contradicts another rule, and whether
the tests cover the false-positive cases. One review established what attribution data Perfy stores and tested it on
the D4 episodes of the development PC. The claims the findings rest on were checked against the code and data before
being recorded; claims marked *(unverified)* rest on outside knowledge not checked here.

## 2. Cross-cutting findings

| ID | Severity | Finding | Rules | Proposed change |
|---|---|---|---|---|
| AR-01 | Major | No rule names the program behind an episode-based finding. The episode table stores each episode's top images (5 % or more of the resource, private bytes for COMMIT and MEM, kept forever), but the advice input drops them (`perfy-collector/src/workload_cmd.rs:2348`, `EpisodeSummary` has no `top`). D4 already decodes the process rows of every high-commit hour and keeps only stress tools. On the development PC the three largest D4 episodes (2026-11-08 16:23Z, 11-09 20:35Z, 11-12 11:43Z) were all labelled GAME, with the game process as the GPU's first holder and no language model loaded; D4's step "Local language models ran in the window: unload the models" (`rules.rs:1614`) fires on any AI second in its window, or when AI use is unknown, and points at the wrong cause. | D4, X.commit, X.memory, AI.vramtaken, X.hdd, X.nvme, GAME.disk, X.power, X.cooling, GAME.cpu1t, BUILD.cpu, BUILD.vmcap | A common cause block for episode-based findings: the top 3 images by the quantity in question during the episodes, with their share and an "unattributed" remainder; the workload labels of the same seconds; the 3 largest episodes with date, start and duration. Source: the episode top lists (no process-row reads), and for D4 the rows it already decodes. A cause-specific step (unload models, close a program) only when the cause block names it. |
| AR-02 | Major | No rule gives the dates or durations of what it found; only the data period and, for some, a trend. D4 on the development PC: 759 s in 80 episodes on 6 days, longest 77 s, most 5-20 s, shown as "759 s at 90 % or more" with a 7-day window. | all episode- and share-based rules | Part of the cause block (AR-01): episode count, days, longest and largest with dates, total minutes. |
| AR-03 | Major | Early signals count in "To act on" (`perfy/src/ui/pages/advice.rs:337`) and are scored with their raw confidence; X.power becomes an early signal, counted to act on, exactly when its evidence is weaker (`workload_rules.rs:1393-1397`); GAME.gpupower skips early signals. Workload data has no recency: AI items on the development PC rest on 48 min on 2026-10-16 to 10-19, 26 days old. | all workload rules | Early signals as information, outside "To act on", scored with the Low class, with their dates; items whose last session is older than about 14 days age out; one early-signal policy for all workload rules. |
| AR-04 | Major | Thresholds are shares of cumulative seconds without a recurrence test: GAME needs 3 sessions and 3 h on any number of days (one evening qualifies; a gap over 60 s starts a session); BUILD 10 builds or 2 h; RENDER one 2 h render; AI tags 5 % of AI time with no minimum seconds; BUILD.vmcap 60 s in 30 days; D4 60 s cumulative plus a one-second daily peak; X.vrm 1 s counts a day; D2 SoC voltage one sample; D6 one CRC increment; D7 3 episodes over the window. | most rules | A recurrence rule per finding: at least 3 days with a minimum time each, or one sustained episode of a stated length; single events become information or a note. |
| AR-05 | Major | Designed behaviour reported as a problem, often with a purchase: GAME.gpu at the display's refresh rate (median p50 60.0 fps on a 60 Hz display, advised with a GPU purchase); GAME.display with vsync at refresh; BUILD.cpu (all-core build); RENDER.gpu (purchase advised at once, no free fix); AI.bandwidth (bandwidth-bound generation, which `docs/design/ai-inference.md:85` calls normal); AI.cpusplit (fires on runtime thread defaults *(llama.cpp default unverified)*); X.cooling (boost decay to TjMax on Zen 4/5 and Intel K parts); D4 (a system-managed page file growing, read as a shortage). | listed | Information, not advice, when the measured state is the designed one; a purchase only with a measured ceiling that exceeds the display, power or thermal caps. |
| AR-06 | Major | The current configuration is not read before advising: D4 does not test whether the commit limit grew (it did, 85.27 GB to 86.35 GB in the second commit reached it); GAME.display takes the refresh rate from the current mode, not the EDID maximum (`workload_rules.rs:1419-1433`), so a 144 Hz display left at 60 Hz gets "buy a 120 Hz display"; BUILD.vmcap assumes the default WSL cap of half the RAM (`mapper.rs:1540`) and counts every `vmmem` process (Hyper-V, Sandbox, Docker) as WSL; BUILD.defender does not read Dev Drive or existing exclusions; BUILD.cpu does not check for a compiler cache; BUILD.link ignores DEC-132; D3 does not read the boot mode or the card's BAR capability; D13 does not read AC power or game use. | listed | Read the setting before advising, or say it was not read and phrase the step as a check. A way to record a deliberate choice so its advice stops (DEC-132). |
| AR-07 | Major | Laptops are not detected: the advisor reads `system.chassis` and `system.lid` nowhere (the window does); only Intel CPUs in the CPU table are treated as mobile. An AMD laptop gets desktop BIOS steps (D1), D12 advises turning the integrated graphics off when the built-in screen runs on them, D2 and D3 advise firmware settings a laptop does not have. | D1, D2, D3, D9, D12, D13 | One shared laptop test from chassis and lid, read by every day-0 rule; laptop-specific steps (AC power for a BIOS flash). |
| AR-08 | Major | Per-second tag sets are not per device: X.hdd and X.nvme select episodes with `kind == Disk` (`workload_rules.rs:3831`, `3881`), so an NVMe episode can carry another disk's `smr_cliff` and be called "the hard disk". X.nvme's temperature test never runs: `wctemp_c` is always `None` (`mapper.rs:1629`). X.hdd's write run resets below 20 MB/s, so a real SMR cliff below that rate is not tagged. | X.hdd, X.nvme | Per-device tags; the drive's own WCTEMP/CCTEMP; keep the run through low-rate busy seconds. |
| AR-09 | Major | Unsafe or incomplete steps: BUILD.defender "add Defender exclusions for the build output folders" with no scope, warning or undo; D3 Re-Size BAR without CSM/boot-mode warning (legacy installs stop booting); D8 names `fix-path-acl.ps1`, a development script the package does not ship (`rules.rs:2271`); D12 "turn off the integrated graphics" while video encoding or a laptop screen uses them (D12 reads only `gpu.util.3d`); D2 "enable the XMP profile" with two different kits; D2 SoC voltage "lower the SoC voltage" without the BIOS update first; D1 flash steps without AC power for laptops; GAME.ecores "keep the game in the foreground" although the tag counts foreground seconds only. | listed | Each step states its risk, its scope and its undo; a step that needs a tool names a tool the user has. |
| AR-10 | Minor | Facts: fixed specifications expire like release facts (official memory speed, SMR models, slot preference: D2, D6, D9 lose their notes after 90 days); a fact contradicted by the machine is still used (D1 says "current" when the installed BIOS 1.A93 is newer than the newest in the facts, 1.A90); the fact's age appears in evidence lines, never in summaries. | D1, D2, D6, D9, D14 | Fixed specs do not expire; a fact contradicted by the inventory is reported as stale; the fact's age in the summary when it decides the verdict. |
| AR-11 | Minor | Noise and checks that cannot run: not-applicable checks are full items (D10, D12, D13, D14); passing checks take a full card each; the D2 stability watch can never run (`system_log: None`, `advice_cmd.rs:1306`) and is shown up to 400 days; D1 post-BIOS stays 35 days after the change; D11 cannot conclude while a drive stays full and lists USB and virtual disks; D6 states what Perfy does, not what it found. | listed | Hide not-applicable checks; one line per passing check; hide checks without a data source; expire time-bound checks. |
| AR-12 | Minor | Tests cover the positive paths and the wording; few cover the false positives above (a 144 Hz display at 60 Hz, a 27 GiB model on a 16 GiB card, a system-managed page file, an AMD laptop, a GPU that cannot resize its BAR, a CPU render with full VRAM, a disk tag from another disk, a single CRC increment, a single SoC-voltage sample). | all | Each fix adds the false-positive case that motivated it. |

## 3. Verdict per rule

Keep: correct and useful as is or with wording changes. Reword: the rule is right, the text or steps are not. Change:
the trigger or the logic is wrong. Info: the state is designed behaviour, shown as information. Hide: not applicable,
or no data source.

| Rule | Verdict | Main defects (cross-cutting IDs, then specific) |
|---|---|---|
| D1 BIOS update | Change | AR-07, AR-09, AR-10; Intel 2024 fix covers six K models only, so KS and affected non-K parts read as not affected; AMD EntrySign is a Warning and Intel's fix Info (severities inverted); BitLocker step shown with BitLocker off; no warning that flashes are often one-way. |
| D1 post-BIOS | Change | AR-11; "no regression", confidence high, while the iGPU vanished and was not compared. |
| D2 Memory profile | Change | AR-07, AR-09 (two kits), AR-10; `two_per_channel = n > 2` assumes two channels. |
| D2 stability watch | Hide | AR-11: no System-log reader. |
| D2 SoC voltage | Change (decision) | AR-04: one sample above 1.300 V gives Warning, confidence high (DEC-181 option A); no source cited (AMD's AM5 guidance, AGESA 1.0.0.7b *(unverified)*); BIOS update not first. |
| D3 Smart Access Memory | Change | AR-06, AR-07, AR-09: no BAR-capability or boot-mode check. |
| D4 Commit pressure | Change | AR-01, AR-02, AR-04, AR-05, AR-06; "RAM ran short" on one second (7 s here); contradicts X.commit; advises a custom page file whose maximum may lower the ceiling. |
| D5 X3D configuration | Reword | Warning on community guidance for any non-Balanced plan (custom copies of Balanced included); L3 in bytes; "no AMD document" not verified. |
| D6 SMR disk and SATA link | Change | AR-04 (one CRC increment), AR-10, AR-11. |
| D7 Network link | Reword | AR-02, AR-04; 1-day window; "6 GHz band" without checking adapter and router. |
| D8 Machine security hygiene | Reword | AR-09 (script not shipped; tools that self-update need admin afterwards); title overstates (only PATH folder permissions); a missing admin-only folder is Advised without risk. |
| D9 Memory slot population | Reword | AR-07, AR-10; trusts the firmware's slot list (soldered or absent slots). |
| D10 OEM update tool | Change | AR-11; Dell SupportAssist not detected; a tool Perfy cannot see gives an Advised item that never clears. |
| D11 SSD fill level | Change | AR-11; percentage instead of free GB; "no slowdown" High vs "slowdown" Medium; throttled minutes not excluded. |
| D12 Integrated graphics memory | Change | AR-07, AR-09: video and compute use not read. |
| D13 Hybrid processor setup | Change | AR-06: AC power and game use not read. |
| D14 Power limits | Change | PL1 compared with the turbo figure, not base power; step offers Baseline Profile below the figure it checks; "no limit" High from the MSR alone. |
| GAME.gpu | Change → Info at refresh | AR-04, AR-05; "no frame cap" while capped 21 %; ceiling ignores the display; no game named. |
| GAME.gpupower | Info, merge into GAME.gpu | AR-05; 1-3 % ignores the refresh cap; "rising" trend note; confidence high on a prior cap. |
| GAME.display | Change | AR-06 (EDID maximum); vsync at refresh is Advised; forced early signal never matures; median across games. |
| GAME.vram | Change | Purchase uses the AI VRAM classes (24/32/48 GB) for games; "was full" when only spill grew. |
| GAME.ecores | Change | AR-09 (foreground step); Game Bar listing empty on Intel; tag does not require CPU-bound frames. |
| GAME.vsync | Change | False positives on VRR displays (±3 % of 2·T); CPU-limited seconds get "lower the graphics"; no "turn on VRR" step; no unit test. |
| GAME.disk | Change | Any stutter while any hard disk has 50 ms latency, without the game reading it; "limited 0 %" text. |
| GAME.cpu1t | Reword | One misplaced episode flips the verdict; above-refresh frame rates Advised; contradictory settings note; no game named. |
| BUILD.cpu | Change → Info | AR-05, AR-06 (compiler cache); non-compiler `perfy run` gets "use sccache"; purchase without ceiling. |
| BUILD.link | Change | AR-06 (DEC-132); counts every single-thread second as linking; no time estimate. |
| BUILD.defender | Reword | AR-09; cause inferred from any MsMpEng CPU time (scheduled scans count). |
| BUILD.vmcap | Change → Info | AR-06; advice backwards for native builds (raising the cap takes memory from them); "swaps inside the VM" not measured. |
| RENDER.cpu | Reword | iGPU counted as a GPU; hardware-encoder step for CLI encoders that have none; purchase without ceiling. |
| RENDER.gpu | Info | AR-05; one `render_gpu` second gates it. |
| RENDER.vram | Change | CPU renders count; no session minimum; holders not named. |
| AI.vram | Keep, as Info until met | AR-03. |
| AI.vramtaken | Change | False on the development PC: says the model would fit in the VRAM others hold (27 GiB model, 16 GiB card); others holding 1 GB is almost always true; never compared with the spilled bytes. |
| AI.membw | Change | Misses a real partial offload with free VRAM; fires on VRAM above 85 % alone; generic "smaller quantisation" without comparing model and VRAM; purchase refers to a size AI.vram may not give. |
| AI.cpusplit | Info | AR-05; half the logical processors is not the core count on hybrid or SMT-off CPUs. |
| AI.kvgrowth | Reword or merge into AI.vram | Cause stated as context growth, while llama.cpp-based runtimes allocate the KV cache at load *(unverified)*; flash-attention prerequisite for a q8_0 V cache missing. |
| AI.bandwidth | Info | AR-05 (against its own spec); cannot tell bandwidth from compute; purchase becomes the advice. |
| AI.wronggpu | Keep, reword | A UI process on the iGPU can set the tag with a CPU-only runtime (untested). |
| X.commit | Reword | AR-01, AR-05; "never ran short" is about 48 min of AI use only; chains to D4's page-file step. |
| X.memory | Reword | AR-01; unrelated AI token ceiling; Pages Input/sec may count memory-mapped model reads as paging *(unverified)*. |
| X.power | Info | AR-03 (early-signal inversion); designed behaviour; workloads not named. |
| X.cooling | Change | AR-05; purchase without the ceiling `cpu-support.md:589` requires; PBO and PPT not read. |
| X.vrm | Change | Intel only (not stated); 1 s counts a day; idle seconds counted; cause asserted although `VR_THERMAL` is unused. |
| X.nvme | Change | AR-08; "ran slower until it cooled" for TMT1; temperature and throttle seconds not reported. |
| X.hdd | Change | AR-08; reads not checked; SSD purchase without the SMR fact. |
| X.network | Change | WAN-bound episodes count as weak Wi-Fi; -67 dBm is a roaming design value, not a throughput limit; jumps to a cable without free steps. |

Totals over the 47 checks: keep 2, reword 10, change 28 (3 of them to end as information), information 5, hide 1,
decision 1 (D2 SoC voltage). No rule is removed: each covers a real condition; most need a stricter trigger, a cause
and a correct state.

## 3a. What attribution shows on the development PC (AR-01)

| Episode (UTC) | Commit | Workload | Notes |
|---|---|---|---|
| 2026-11-08 16:23:20 | 55.6 to 80.3 GiB in 3 s; the page file grew, limit up to 92 GiB; below 90 % again at 16:23:41 | GAME | `commit_high`, `pagefile_grew` |
| 2026-11-09 20:35:42 | 85 % to 99.8 % over about 90 s, intermittent until 20:37:10 | GAME | `thermal_limit`, `power` |
| 2026-11-12 11:43:14 | 97-99.6 % | GAME | `stutter`, `paging` |

In each, the frame-timing target equals the GPU's first holder (the game). The image names holding the private bytes
are in the episode top lists of the store (administrators only); the window's Timeline and Explain at those times
show them.

## 4. Product choices

1. Early signals outside "To act on" (AR-03). Proposed: yes, as information with their dates.
2. Designed behaviour as information, purchases only with a ceiling above the display, power or thermal cap (AR-05).
   Proposed: yes.
3. A recurrence rule for every finding (AR-04). Proposed: at least 3 days with a minimum time each, or one sustained
   episode of a stated length; single events as notes.
4. The cause block (AR-01, AR-02) on every episode-based finding. Proposed: yes, D4 first.
5. Not-applicable checks hidden, passing checks one line each (AR-11). Proposed: yes.
6. Recording a deliberate choice so its advice stops (DEC-132's linker). Proposed: a per-rule "declined" setting,
   shown as "declined on <date>".
7. D2 SoC voltage: keep one sample as a Warning (DEC-181 option A) or require a sustained excess (option B, with a
   single sample as information). Proposed: option B.
