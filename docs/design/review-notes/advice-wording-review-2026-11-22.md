# Advice wording review, 2026-11-22

Every user-facing text of the Advice (setup checks D1-D14, the per-workload items GAME, VR, RENDER, BUILD, AI and X,
and the Advice page itself) was reviewed for clarity and accuracy against the code that produces it. The review
found 212 problems, 53 of them Major (a text that is wrong, misleading or unsafe, or that contradicts what the rule
checks). Items 382 to 387 applied 209 of them; 3 wait for a product decision and none was rejected. Section 4
lists the 20 product questions the review raised, these 3 included.

Status: fixes committed (items 382-387); decisions in section 4 taken 2026-11-22 (DEC-246) and implemented by
items 389-393, except D-04 (item 395) and the device part of D-18 (item 396).

As of: 2026-11-22, code at 844262ed (review) and the integration of items 382-387.

## 1. Method

- Five read-only reviews, each on a disjoint part: T1 setup checks D1-D5 (`rules.rs` to `d5`, `watch.rs`), T2 setup
  checks D6-D14 (`rules.rs` from `d6`, `slots.rs`, `oemtool.rs`, `ssd.rs`, `cpu_rules.rs`), T3 the GAME, VR and
  RENDER items (`workload_rules.rs`, `workload_gpu.rs`, `workload_render.rs`), T4 the BUILD, AI and X items
  (`workload_rules.rs`, `workload_cpu.rs`, `workload_history.rs`, `value.rs`), T5 the page and the shared texts
  (`crates/perfy/src/ui/pages/advice*`, `mod.rs`, `words.rs`, `inputs.rs`, `lookback.rs`).
- Each finding gives the source line, the current text, the problem with its evidence (code line, threshold,
  documented fact) and a proposed text. Claims resting on outside knowledge were checked against vendor or
  Microsoft documentation where possible, otherwise marked *(unverified)*.
- Rules applied: [advisor.md](../advisor.md) section 12.7 (writing rules) and
  [report-style.md](../../dev/report-style.md) sections 2 and 5.
- Fixes: one track per review (items 382-386), each in its own worktree on the files it owns. Each finding was
  verified against the code before it was changed. Logic fixes have a regression test seen failing on the former
  code, and new bug classes are recorded in [bug-classes.md](../../dev/bug-classes.md) (BC-3080 to BC-3125). Item 387
  applied the changes that fell in another track's files. A change of product behaviour was left as a decision
  (section 4).

## 2. Results

| Review | Scope | Findings (Major) | Fixed | Adjusted | Rejected | Decision | To item 387 | Commit |
|---|---|---|---|---|---|---|---|---|
| T1 | D1-D5, post-BIOS and stability watches | 50 (13) | 26 | 22 | 0 | 0 | 2 | 382 |
| T2 | D6-D14 | 48 (9) | 31 | 17 | 0 | 0 | 0 | 383 |
| T3 | GAME, VR, RENDER | 31 (12) | 11 | 18 | 0 | 2 | 0 | 384 |
| T4 | BUILD, AI, X | 50 (11) | 34 | 15 | 0 | 0 | 1 | 385 |
| T5 | Advice page and shared texts | 33 (8) | 18 | 14 | 0 | 1 | 0 | 386 |

"Adjusted": applied with a text or an approach other than the one proposed (reasons in the commit messages). The
three findings under "To item 387" were applied by items 385 (T1-06, T1-50) and 387 (T4-30). Some findings marked
fixed also raised a product question, listed in section 4. The tracks found 34 changes outside their own files;
item 387 applied them, except the two that wait for decisions D-09 and D-06 and one left open: the Bottlenecks
event list still shows annotations and runs in the service's wording (BC-3132).

Main kinds of Major findings:

- A step offered where its precondition does not hold: a BIOS update when the installed BIOS is the newest known
  release (T1-01), "move the games to an SSD" on a PC without one (T3-09), a GPU-layers setting for a model with no
  graphics card (T4-01).
- A figure computed on a wrong assumption: memory bandwidth for two channels on a single-channel PC (T1-06), a
  frame-rate headroom attributed to the GPU although it is the busier of the GPU and the processor (T3-01), a lower
  bound stated as "at most" (T4-04).
- A command that fails as written: `icacls` with a quoted path ending in a backslash (T2-01), `--flash-attn` without
  its value (T4-06).
- A vendor's name on the other vendor's platform: "SVM Mode" on Intel PCs (T1-04).
- A text that says something the code did not measure or decide: "too little data" when the minimum was met but the
  finding did not recur (T5-01), a 90 % frame rate called "at the refresh" (T3-05).

## 3. Major findings

| ID | Item and text | Finding | Outcome |
|---|---|---|---|
| T1-01 | BIOS update - summary | The advised branch fires on `micro_behind == Some(true)` alone, also when `bios_behind == Some(false)`, that is when the installed BIOS is the newest release in the facts file. | adjusted |
| T1-02 | BIOS update - note (Intel processor without a microcode fact) | The note is written for every Intel processor without a microcode group, including a 12th generation Core i5-12400F and a Core Ultra 9 285K (goldens advice-cpu-i5-12400f.txt and advice-cpu-core-ultra-9-285k.txt). | fixed |
| T1-03 | BIOS update - summary (insufficient evidence) | This branch is also reached when the microcode was compared and passed (`micro_behind == Some(false)`: revision at or above the fix, fact recent) and only the BIOS has no fact. | adjusted |
| T1-04 | BIOS update post-BIOS checks - action (VBS or HVCI regression) | `post_bios` does not read the processor vendor. | adjusted |
| T1-05 | Memory profile - summary (passed, two modules per channel) | The branch is `configured >= target` with `target = min(rated, official)`. | fixed |
| T1-06 | Memory profile - ceiling | The bandwidth is computed as 16 B per transfer (two 64-bit channels) whatever the population. | applied by 385 |
| T1-07 | Memory profile - action (UCLK) | The step is given on every non-Intel platform at any target speed. | adjusted |
| T1-08 | Memory profile - action (System log not read) | WHEA-Logger event 17 is a corrected hardware error whose component is usually a PCI Express root port or endpoint (Advanced Error Reporting); | fixed |
| T1-09 | Memory profile - note (SoC voltage on AM4) | The note is added on every non-Intel platform, AM4 included, but the 1.30 V limit is AMD's AM5 guidance (DEC-209), and `soc_alert` returns `None` when `!is_am5` (line 1258). | fixed |
| T1-10 | Resizable BAR - action 2 | Microsoft's MBR2GPT documentation (learn.microsoft.com/windows/deployment/mbr-to-gpt, page dated 2026-07-14, read 2026-11-22) says a disk with BitLocker volumes converts only while protection is suspended (return code 6 ... | adjusted |
| T1-11 | Commit pressure - summary (information, page file managed by Windows) | In the same card the missing-input list says "System log: Resource-Exhaustion-Detector events (a program refused memory) are not read, so whether anything failed is not known" (line 1803, golden advice-this-machine.txt). | fixed |
| T1-12 | Commit pressure - note (stress tool) | `StressCommit::commit_bytes` is the whole commit charge in the second (inputs.rs:36), not the tool's share; | fixed |
| T1-13 | X3D configuration - actions (service and driver) | `x3d.service` is "absent" when the service is not installed (inventory_platform.rs:586). | fixed |
| T2-01 | PATH folder permissions - action 1 to 4 (icacls commands) | in a quoted argument, a backslash followed by the closing quote is read as an escaped quote. | fixed |
| T2-02 | PATH folder permissions - summary (advised) | `who` is often one account, not "any user". | adjusted |
| T2-03 | PATH folder permissions - state and confidence (missing folder with an unreadable one) | an entry whose ACL is unreadable or unknown (2838-2840) only adds to `g.missing`. | adjusted |
| T2-10 | SMR hard disk and SATA link - action 2 (advised) | the rises are counted over the whole stored series (from `first_ts`; | fixed |
| T2-11 | SMR hard disk and SATA link - summary (watching, historical count) | the code does not alert on a rise. | fixed |
| T2-12 | SMR hard disk and SATA link - summary (watching, SMR disk) | D6 does not check that an NVMe drive exists. | adjusted |
| T2-15 | Network link - summary (ok, Internet-limited) | this branch is reached whenever `wan_bound > 0`. | fixed |
| T2-16 | Network link - action 2 (advised) | the advice fires on a signal below -67 dBm or a low link speed (tags.rs:1164-1166). | fixed |
| T2-38 | Power limits - action 1 (no Intel figure for the model) | with no row in the CPU table and no limit (4095 W), `figures` and `figure` are both None. | adjusted |
| T3-01 | GAME.display Frame rate is capped - summary, evidence, notes and ceiling (headroom attributed to the GPU) | the stored headroom is `1 - max(G, C) / F`, the idle share of the busier of the GPU and the processor (label.rs:497-501; | fixed |
| T3-02 | GAME.display Frame rate is capped - summary (bound stated as a value) | the figure is `f × min(1 / (1 - H), 2)` (line 2296), an upper bound (the time per frame is assumed constant, and the 2 × clamp is applied). | fixed |
| T3-03 | GAME.display Frame rate is capped - summary and free fix (whole-session frame rate attributed to the cap) | `f` is the median of the sessions' `fps_p50`, each over the whole session, not over the capped seconds. | adjusted |
| T3-04 | GAME.display Frame rate is capped - note and free fix (frame cap with VRR) | with VRR the documented practice is the opposite: keep a cap a few frames per second below the maximum refresh, with vsync on; | adjusted |
| T3-05 | GAME.gpu GPU-bound - summary and note (90 % of the refresh called "at the refresh"); same in GAME.gpupower's ceiling | the branch is taken from a median at 90 % of the refresh (54 fps on a 60 Hz display, 130 fps on 144 Hz). | adjusted |
| T3-06 | GAME.cpu1t Main thread limits the game - note (contradicts the free fix) | the free fix just above (CPU_SETTINGS_STEP, line 119) lowers view distance, crowd and traffic density and physics detail, which in most games sit in the graphics settings menu and do raise the frame rate of a ... | adjusted |
| T3-07 | GAME.ecores Game threads ran on the E-cores - summary (ambiguous denominator, overlap not measured) | the second share (`cpu_bound`, lines 62-65) is CPU_1T plus CPU_ALL dominant seconds over all gaming time, not over the E-core seconds; | adjusted |
| T3-08 | GAME.vram VRAM spill - note (largest gaming VRAM class) | gaming cards with 32 GB exist (GeForce RTX 5090, 32 GB GDDR7, launched 2025-01-30; | decision |
| T3-09 | GAME.disk Game data on a hard disk - free fix 1 (not free without an SSD) | the step is listed under "Free fixes" (cost free) but the code does not check that the PC has any SSD: without an NVMe disk it says "an SSD" whether or not a SATA SSD (`disk.N.class` "ssd") exists. | decision |
| T3-10 | VR.airlink Wireless VR streaming over a constrained network - summary (what was measured) | `air_link` is "Wi-Fi tx ≥ 50 Mbit/s during a VR session" (analytics.md line 393): the PC's own Wi-Fi adapter sent the stream, which is what makes the cable step relevant; | adjusted |
| T3-11 | RENDER.vram Scene larger than the graphics memory - summary and title | the share is VRAM ON (`on_max`), not `vram_full` seconds; | adjusted |
| T3-12 | RENDER.vram Scene larger than the graphics memory - note (count does not match the condition) | `gpu_sessions` counts the rendering sessions in which the graphics memory was a limiter, not sessions with renders on the card; | adjusted |
| T4-01 | AI.membw Part of the model runs from system memory - summary and free fix 1 (CPU inference) | The item fires on MEM_BW ON (workload_rules.rs:3977). | adjusted |
| T4-02 | AI.membw and AI.vram - free fix 1, evidence and purchase (model size from GPU memory only) | The need is 1.15 times `AiPlacement` bytes. | adjusted |
| T4-03 | AI.membw - ceiling with the memory profile (fixed 1.25 ratio) | `EXPO_SPEEDUP` is a constant 1.25, documented as "DDR5-6000 over DDR5-4800". | fixed |
| T4-04 | AI.membw - ceiling of the stored placement ("at most" from a lower bound; mixture-of-experts models) | - The figure comes from the AI process's whole memory, which includes the KV cache and buffers. | adjusted |
| T4-05 | AI.bandwidth Model fits in VRAM: VRAM bandwidth-bound - ceiling | This ceiling has the same two errors as T4-04. | fixed |
| T4-06 | AI.kvgrowth Model memory grows out of VRAM - free fix 1 (llama-server command) | - llama-server's `-fa, --flash-attn` takes a value, `[on/off/auto]` with the default `auto`. | adjusted |
| T4-07 | AI.vram Model larger than VRAM - notes on other programs' VRAM (unsupported conclusion, contradiction) | - Unsupported conclusion. | fixed |
| T4-08 | BUILD.cpu All-core CPU-bound builds - free fix 1 (compiler cache) | - A session's top list keeps only images with at least 5 % of the session's CPU time, eight at most (session.rs:13, 186-196). | fixed |
| T4-09 | BUILD.vmcap WSL memory cap reached - summary, title and labels (virtual machine not identified) | - The tag compares the sum of the working sets of all virtual-machine processes with 0.95 times half of the RAM (mapper.rs:1874-1886, tags.rs:938-944). | fixed |
| T4-10 | BUILD.vmcap - summary reason and free fix 1 for a native build | For a native build (compilers among the busiest programs, the VM under 10 % of the CPU time, workload_rules.rs:3785), the reason "slows what runs in it" does not apply, because the build does not run in the VM. | adjusted |
| T4-11 | X.hdd Hard disk write slowdown - note (rated workload) | Western Digital defines its workload rate as "the amount of user data transferred to or from the hard drive", annualised. | fixed |
| T5-01 | Workload item summaries (words::certainty) - certainty sentence | the sentence is chosen whenever `met` is false, and `met` is false both below the evidence minimum and when the minimum is met but the condition did not recur on 3 days. | fixed |
| T5-02 | List - empty-state text | (1) `reply.from` is always now minus 30 days (perfy-collector/src/workload_cmd.rs:2359), whatever the store holds: on a PC that has recorded for one hour the page says "in the last 30 days". | fixed |
| T5-03 | Header count - hover text on the order | the rest of the sentence holds for the workload and cross-workload items only (their score is share × severity × confidence / (1 + cost), workload_rules.rs:1656). | adjusted |
| T5-04 | Header - Refresh hover text and the notice while refreshing | Refresh reads again the power plan, the V-Cache service and driver, the pagefile and the machine PATH (with the agent's latest Game Mode and BitLocker facts); | adjusted |
| T5-05 | Open row - Decline hover text | the level is the severity plus one for an Alert, and the fingerprint covers the devices of the inventory evidence only. | fixed |
| T5-06 | Open row "Next" line and the hover of "All good" and "Not enough data" lines - composed sentence | the missing list is the technical list (keys, templates and full sentences). | adjusted |
| T5-07 | Open row details line - confidence of an item that concludes nothing | D3 keeps the confidence of its GPU's kind while its state is Insufficient evidence (mod.rs:420-424, `concludes` is false; | fixed |
| T5-08 | Settings, history choice - count of the Advice checks that lack evidence | `n` is the number of lookback rows, not of checks. | fixed |

## 4. Decisions

These questions change what an item advises. The option in bold was chosen on 2026-11-22 (DEC-246); D-01, D-02,
D-07 and D-08 keep the former behaviour. Implemented by items 389 (D-03, D-05, D-09, D-10), 390 (D-06), 391
(D-14 to D-17), 392 (D-11 to D-13) and 393 (D-18 to D-20). Not implemented: D-04, because the registry location
Microsoft documents for installed packages is absent on Windows 11 build 26300 while the Game Bar is installed,
and the package query that works (`GetPackagesByPackageFamily`) answers only in the user's session (item 395);
D-18's device part, because the advice items carry no device field (item 396).

### 4.1 Setup checks

| ID | Findings | Question | Options |
|---|---|---|---|
| D-01 | T1-01 | Should D1 stay a Warning when the running microcode is below the fix but the installed BIOS is the newest release the facts file knows? | **(a) keep the Warning, worded "update the BIOS once a newer release is published"**: the facts file is often older than the vendor's page, and the first step sends the user there; (b) information with the check step until the facts list a newer release |
| D-02 | T1-05 | Should D2 stay passed when two modules per channel run above the processor's official speed and below their rating? | **(a) keep passed, with the note that the speed is an overclock**: no error was measured, and the stability watch covers errors; (b) advise the official speed |
| D-03 | T1-20 | Integrated graphics no longer listed after a BIOS change, with no other setting reset: alert or information? | (a) keep the alert; **(b) information with the step**: Perfy cannot tell a reset from a choice, and an alert shows for 14 days |
| D-04 | T1-45 | Should D5 check that the Xbox Game Bar is installed? | (a) a note, not checked (current); **(b) an Info step once the agent reads `game_bar`**; (c) drop it from D5's evidence |
| D-05 | T1-49 | Should a power plan change back to Balanced appear in D5's change history? | (a) list every change (current); **(b) list only changes away from Balanced, as for the service, driver and Game Mode keys** |
| D-06 | T2-10 | When does D6 (SATA link errors) clear after a cable change? | (a) never while the rises stay in the history (current); **(b) count the rises of the last 30 days only**; (c) count the rises after the newest disk change |
| D-07 | T2-35 | Keep advising Game Mode on hybrid processors while its effect on core placement is not documented by Microsoft or Intel? | **(a) keep the Info step, citing the documented frame-rate effect**; (b) a note only |
| D-08 | T2-37 | An AMD processor outside the CPU table without core-type keys in an old inventory: D13 state? | **(a) not applicable, Medium (applied)**; (b) insufficient evidence |
| D-09 | T1-08 | Should WHEA-Logger event 17 count for the memory stability watch? | (a) keep it; **(b) remove it: event 17 is a corrected error, usually PCI Express, and the watch's step rolls the memory back**; (c) count it only when its component is not PCI Express (not read today) |
| D-10 | review discussion | D4 when the RAM was short too and the page file is on a hard disk | (a) current: the page file step only; **(b) the free memory steps first, a note that paging to a hard disk is slow, and a step to move the page file to an SSD when the PC has one** |

### 4.2 Workload items

| ID | Findings | Question | Options |
|---|---|---|---|
| D-11 | T4-35 | When does X.memory's RAM purchase appear? | (a) with the free steps, on the third day of memory shortage (current); **(b) once memory still runs short on 3 days after the free steps were first shown (earliest day 6)**; (c) once the user marks the free steps done |
| D-12 | T4-02 | AI.vram purchase when layers ran on the processor | (a) a lower-bound class "at least N GB" (current); **(b) no size given until the model runs from graphics memory alone; (c) measure the processor part as a later item** |
| D-13 | T4-48 | An M.2 heatsink purchase for X.nvme | (a) none (current); **(b) a low-cost purchase after the free step** |
| D-14 | T3-09 | GAME.disk on a PC with hard disks only | (a) a free step "this needs an SSD first" (current); **(b) no free step, an SSD purchase (cost medium)** |
| D-15 | T3-03 | GAME.display's frame rate | (a) the sessions' median, worded as such (current); **(b) a per-session median over the capped seconds (store and summary change)** |
| D-16 | T3-08 | A 32 GB gaming VRAM class | (a) 12-24 GB (current); **(b) add 32 GB** |
| D-17 | T3-10, T3-07 | VR.airlink and GAME.ecores state two shares of the whole workload time | (a) keep, worded as two shares (current); **(b) count the overlap of the two conditions in the label rollups and fire only when they meet** |

### 4.3 Advice page

| ID | Findings | Question | Options |
|---|---|---|---|
| D-18 | T5-05 | Should a declined workload item come back by itself when its finding changes? | (a) only when undone (current, the hover says so); **(b) when it moves from early signal to advised, or names another device**; (c) (b) plus when its share doubles |
| D-19 | T5-23 | The one-line finding of a closed row | (a) the cause and when lines (DEC-210, current); **(b) the summary's first sentence** |
| D-20 | T5-02 | The empty list while the recorded history is short | (a) "Nothing to act on now" (current); **(b) add "Perfy has recorded N days so far; workload advice needs more"** |

## 5. Bug classes

New classes BC-3080, BC-3081, BC-3090 to BC-3092, BC-3100 to BC-3102, BC-3110 to BC-3119, BC-3120 to BC-3125 and,
from item 387, BC-3130 to BC-3132 ([bug-classes.md](../../dev/bug-classes.md)); each lists where it was searched
and its regression test.
