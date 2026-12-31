# Test completeness of the Advice (and a short pass outside it)

Status: sections 7.1 and 7.3 (TC-A1 to TC-A5, TC-R1, TC-R2) done in item 402; section 7.2 comes with the defect fixes
(items 403 to 405, 408, 410 and 411, all done).

Summary: each of the 51 Advice items has behaviour assertions on its main branches; the weak points are what the
tests feed and what they assert, not how many tests exist. Eight tests and goldens assert a verified defect (D4's
page-file size five times, D14 on a 12900K, the RAM kit, VR.gpu's assumed ceiling), one asserts nothing (D4), two
hide a defect, and nine tests or test groups exercise inputs the product never produces. No test applies a step and
evaluates again, none covers a GPU or VRAM purchase on a laptop or with two discrete GPUs, and five classifier tags
read by six items have no test. Proposed: 5 additions now, 10 test groups that come with their defect fixes, 2
removals (2 more optional).

Status: read-only review of main at 0e42fc1b, 2026-11-22. Nothing built or run; test lines were read, not executed.

## 0. Method and abbreviations

- Read: AGENTS.md §3; docs/dev/testing.md §3-§5, §18; workshop parts W1-W4, W6, W7 (scratchpad). Listed every test
  function of the Advice and classifier test files with its line; read the asserting lines of every test cited below;
  summarised each golden by item and state; compared similar goldens with `diff`; searched writers of inventory keys
  and uses of classifier tags. The 631 Advice unit tests were not compared pairwise for duplication.
- Unit test files in `crates/perfy-analyze/src/advice/`: RT `rules_tests.rs`, RCfg `rules_config_tests.rs`, RCpu
  `rules_cpu_tests.rs`, RFT `rules_facts_tests.rs`, ROem `rules_oem_tests.rs`, CRT `cpu_rules_tests.rs`, WT
  `watch_tests.rs`, ST `ssd_tests.rs`, SlT `slots_tests.rs`, OtT `oemtool_tests.rs`, WRT `workload_rules_tests.rs`,
  WCT `workload_config_tests.rs`, WPT `workload_policy_tests.rs`, WGT `workload_gpu_tests.rs`, WRnT
  `workload_render_tests.rs`, WDT `workload_device_tests.rs`; code: WR `workload_rules.rs`.
- Integration tests in `crates/perfy-analyze/tests/`: A `advice.rs`, WA `workload_advice.rs`, FX `fixtures.rs`, PR
  `properties.rs`, AI `ai_inference.rs`, CS `cpu_support.rs`. QA `crates/perfy-collector/tests/query_advice.rs`,
  WCmd `crates/perfy-collector/src/workload_cmd_tests.rs`.
- Goldens: g:x = `perfy-analyze/tests/golden/advice-x.txt`, wg:x = `workload-advice-x.txt`, cg:advice =
  `perfy-collector/tests/golden/advice.txt`.
- How a branch is tested: **B** behaviour assertion (state, step, number, precondition); **G** golden only; **P**
  property test; **S** asserted only on an input the product never produces; **L** a test asserts a verified defect;
  **—** nothing. Branches: Adv advised, Ok passed or information, W watching, Al alert, IE insufficient evidence, NA
  not applicable, ES early signal, Pur purchase, Lap laptop, Ven vendor or platform variant, Abs absurd input.
- Defect IDs are the workshop's (W6-F01 to F24, W7 C-01 to C-18).

Shared mechanisms, tested once for every item of their group (not repeated in the rows):

- Day-0: IE without inputs B (A:436, g:empty); never fires without its input family P (A:1596, 2 000 cases, 17
  families); cited evidence exists P (A:1538, 3 000 cases); input order P (A:1681); Abs P (A:1735); presentation order,
  BIOS-first queue and the step-less settle B (`mod.rs`:773-1071).
- Workload: ES B (WRT:128; WPT:122-231) G (wg:early-signals) P (WA:833, 512 cases); recurrence B (WPT:707-881);
  ageing B (WPT:201); stopped periods B (WRT:3669); input order P (WA:691); Abs P (WA:833) and B (WRT:3943, 3992;
  WGT:295); data period and trend B (`workload_history_tests.rs`:43-464).

## 1. Matrix

### 1.1 Setup checks (17 items)

| Item | Branches and tests | Not tested, or tested on a wrong basis |
|---|---|---|
| D1 | Adv B RT:68, RCpu:80 G g:this-machine · Ok/current B RT:160, 237 · IE B RT:167, 212, 292, 358 · stale fact B RFT:119, RT:195 · Ven B RT:407, 474, RCpu:126-218; OEM B ROem:89-234; boards B `boards_tests.rs`:39-355 · Lap B RCfg:91, RCpu:174 | none (facts age: W7 C-15, not a test matter) |
| D1 post-BIOS | Al B WT:64, 100, 564 G g:after-bios-flash · Ok B WT:84, 458 G g:after-bios-igpu-off · expiry B WT:211 · no change B WT:136 · pairing by identity B WT:542-1355 | the iGPU turned off as D12 advised: — (C-01 chain 4) |
| D2 | Adv B RT:567, 594, A:942 G · Ok B RT:786 · refused or unknown part B RT:798, 851 · 4 DIMMs B RT:864-912 · Ven AM5/AM4/Intel B RT:951, 3458-3500 · Lap B RCfg:129, RT:813 · two kits B RCfg:267 · after a watch alert B `mod.rs`:1071, WT:395 | memory back at JEDEC after the SoC alert: — (C-01 chain 3) |
| D2 stability watch | W B WT:158 · Al B WT:170, 185 · done B WT:204 · start rules B WT:225, 259, 773, 1255, 1355 · no log B WT:286, RT:1351 | S: the product passes no System log (`perfy-collector/src/advice_cmd.rs`:1822, W6-F04) |
| D2 SoC voltage | Al B RT:712, QA:201 G g:soc-voltage-alert · back, Ok B RT:727, QA:279 G g:soc-voltage-back · Abs B RT:763, QA:250 · AM5 only B RT:1003, RFT:278 | none |
| D3 | Adv B RT:1049, 1057, A:447 G g:edge-rebar-off · Ok B RT:1041 · NA B RT:1141 G g:cpu-ryzen-5-8600g · Ven naming B A:742, RT:1063, 1097 · Lap B RCfg:168 · steps B RCfg:304, RT:1118 · history B RT:3284, 3315 | none (Intel Arc step absent as a feature, C-17) |
| D4 | Adv B RT:1222-2333, QA:564-663 G cg:advice:20-35 · info B RT:1807, 1892 G g:this-machine · Ok B RT:1415, 1663, 1909 · IE B RT:1422, 1542 · stress or leak B RT:1462, 1627, 1649 · page file on a hard disk B RT:2034-2139 · Abs B RT:1764 | **L** RT:1229-1231, RT:1605-1608, QA:644-645, cg:advice:35, g:this-machine:104 (W6-F01); RT:1408-1412 asserts nothing; the step followed: — |
| D5 | Ok B RT:2381 G · Adv B RT:2395-2472 G g:after-bios-flash · NA B RT:2575, RCpu:243, 273 · layout B RCpu:297-347 · Game Bar B RT:2490, 2525 · history notes B WT:292-427 | none (the Game Bar key is written since bcae48db) |
| D6 | W B RT:2618 G g:this-machine · Adv B RT:2647, 2711 G g:edge-rebar-off · window B RT:2685, QA:361, 390 · SMR facts B RT:2740-2797 | none |
| D7 | Ok B RT:2853, 2867, 2928 · Adv B RT:2859, 2867 G g:edge-rebar-off · IE B RT:3360 · Internet limit **S** RT:2900, 2909 | `wan_bound` is never produced (W6-F02): the guard is tested on dead input |
| D8 | Adv B RT:3002, 3136, 3407 G · info B RT:3014, 3172, 3234, 3422 · IE B RT:3193, 3265 · network entries B RT:3374 · steps B RCfg:349, 484, 642 | none |
| D9 | Ok B SlT:140, 334 G · info B SlT:162 · Adv, Pur B SlT:174, 257 G g:edge-single-channel · IE B SlT:267, 279, 353 · NA B SlT:298 · locators B SlT:63-112 · facts B SlT:305, 316, RFT:350 | none |
| D10 | Adv B OtT:153, 167, 190, 380, 424, 451, 464 · Ok B OtT:286, 433, 473 · NA B OtT:121 · IE B OtT:132, 139 G (every golden) · Ven Dell, HP, Lenovo B OtT:153-510 | no inventory of a real OEM PC; key forms unverified (W1) |
| D11 | Adv B ST:101, 233, 284, A:378 G g:ssd-fill · Ok B ST:131, 270 · IE B ST:152, 196, 413 · left out B ST:144, RFT:414, 449 · Abs B ST:490, 510 | QLC threshold **S** ST:211 (`disk.<i>.nand` has no writer, W6-F05) |
| D12 | Adv B CRT:106, 166, A:978 G · info B CRT:196 · NA B CRT:239 · IE B CRT:247, 285 · Lap B CRT:144, RCfg:212 · recurrence B CRT:308, 1026 · Abs P CRT:911 | outside the day-0 properties: A:61-74 calls `evaluate`, which passes no CPU telemetry |
| D13 | Adv B CRT:428, 506 G g:cpu-i9-13900k · Ok B CRT:547 · NA B CRT:601 · IE B CRT:648 · Ven AMD hybrid B CRT:561 · battery B CRT:451 · Abs P CRT:911 | power-mode branch **S** CRT:489, 529 (`power.mode` is not an inventory key; the power source writes a series, `perfy-collect/src/providers/power_mode.rs`:1; W6-F05) |
| D14 | Adv B CRT:689, 806 G g:cpu-i9-13900k-pawnio · Ok B CRT:781 · NA B CRT:843 · Lap B CRT:731, RCfg:234 · server B A:1024 · IE B CRT:874 · Abs P CRT:911 | **L** CRT:806-821 (W6-F03) |

### 1.2 Workload and cross-workload items (34 items)

| Item | Branches and tests | Not tested, or tested on a wrong basis |
|---|---|---|
| GAME.display | Adv B WRT:1347, 1459, 1548, 1618, WPT:395 · info at the refresh B WRT:1442, 1478, 1667 G · IE B WRT:235, WPT:447 · bound B WRT:1513, 1718 · trend B WRT:202 | **S** WPT:395-411 feeds `display.0.mode` 60 Hz with a 144 Hz monitor, a pair the collector does not write (W6-F06); laptop on battery: — (C-16) |
| GAME.vsync | Adv and VRR quiet B WCT:230 G wg:this-machine-week · ES G | none |
| GAME.vram | Adv B WRT:2743, 2994, WCT:287 G · no Pur when it fits B WRT:2755 · 1 s B WRT:2734 · peaks B WRT:1835 · device B WDT:168 · dGPU with iGPU B WA:1876 | Lap Pur: — (W6-F12); two discrete GPUs: — (C-04) |
| GAME.gpu | Adv, Pur B WRT:140, WPT:366 · info at the refresh B WPT:270 G wg:gpu-power · ES B WPT:122, 707, 729 · game name B WPT:314, 341 · Ven B WA:646 · device B WDT:153 · display rule first B WRT:178 | Lap Pur: — (F12); purchase gate (W6-F13): — |
| GAME.cpu1t | Adv B WRT:2086, 2097, 2187, 2238 G wg:intel-hybrid-week, ryzen-9-7950x-week · placed B WRT:2070 · no V-Cache B WRT:2126 · listing B WRT:2278, 2296 · cause B WA:2320 | one short misplaced episode (W6-F14): —; the cap step's refresh is the EDID one (F06) |
| GAME.disk | Adv B WRT:910, 3095, WCT:393, 429, WA:2252 G · device B WDT:225 · ES G | its tag `stutter_disk` has no test (§1.3) |
| GAME.ecores | Adv B WCT:131, 168, WA:944, 970 G · no item B WCT:198, WA:1020 · ES B WA:1032 | power-mode step **S** WA:1000-1007 (F05) |
| GAME.gpupower | info B WGT:104, 160, 183, 200, 220 G wg:gpu-power · Ven wording B WGT:240, 270 · prior B WPT:467, WA:617 · Abs B WGT:295 | NVIDIA: no input (W6-F07) |
| VR.encoder | Adv B WRT:1242 | its tag rests on FX:450, see §1.3 GPU |
| VR.gpu | Adv, no Pur beside the encoder limit B WRT:1242 G wg:gpu-power | 1.5× ceiling: G only (wg:gpu-power:18, W6-F21); Lap Pur: — |
| VR.airlink | Adv B WRT:3227, 3263 · both conditions B WRT:3296 | its tag `air_link` has no test |
| VR.gpupower | info B WGT:134, WA:617 G wg:gpu-power | none |
| RENDER.cpu | Adv B WRnT:137, 160, 187, WCT:973 · Pur B WRnT:347 · minimum B WRnT:126, WPT:786 · ES B WRnT:370 | Lap: the shared CPU purchase (`workload_cpu.rs`:282-329) is tested through BUILD.cpu only |
| RENDER.gpu | info B WRnT:208, 228 | none |
| RENDER.vram | Adv B WRnT:259, 274, 318, WCT:1004 | Lap Pur: — (F12) |
| BUILD.defender | Adv B WRT:1326, WCT:624 G | none |
| BUILD.link | Adv B WRT:3035, WCT:650, 697 G | none |
| BUILD.cpu | Adv, info B WPT:525, 545 G · Pur B WA:1425 · server B WA:1498 · Lap B WA:1162, 1251, 1305 | none |
| BUILD.vmcap | Adv B WRT:2917, 2951, WCT:495 · info B WCT:561 G · one day B WPT:757 | its tag `vm_at_cap` has no test; cap = half the RAM (W6-F19) |
| AI.membw | Adv B WRT:296, 390, 423, WCT:882, WA:476 G · at most Medium P WA:864 | none |
| AI.vram | Adv B WRT:506, 2832, 2854, 2875, WCT:822, WA:476 G · classes B WRT:1265 | Lap Pur: — (F12); two discrete GPUs: — (C-04) |
| AI.bandwidth | info B WPT:575 | none |
| AI.wronggpu | Adv B WA:558 · none B WA:412 | none |
| AI.vramtaken | Adv B WCT:794, WA:2350, 2376 · notes B WCT:822 | two discrete GPUs: — (C-04) |
| AI.kvgrowth | Adv B WCT:925 · one day B WPT:852 | none |
| AI.cpusplit | info B WA:412 | none |
| X.memory | Adv B WRT:1034, 1075, 1172, 3686 · Pur B WRT:1750, 2555-2676, WCmd:1256 · stress B WRT:1126, 2355, 3417 · Abs B WRT:3943 | **L** WCmd:1256-1290 (W6-F08); RAM Pur on a laptop: — (soldered memory, *unverified*); no golden |
| X.commit | info, Adv B WRT:568, 598, 622, 3720, 3795, 3839 G · ES B WRT:3814 · stress B WRT:2384, 3881 · never a Pur P WA:861 | D4 advised without a page-file step: — (C-01 chain 1, WR:5935-5940) |
| X.cooling | Adv, Pur B WPT:666, WRT:2432, 2482 · info by design B WPT:609 G · power limit first B WA:1049, 1913 · Lap B WA:1162 · stress B WRT:3371 | WPT:698-700 asserts a cooler purchase on a Zen 2 part (W6-F18, open) |
| X.nvme | Adv B WRT:807, WCT:1064, 1094 G · Lap B WRT:848 · device B WDT:184 | `nvme_thermal` has no positive test |
| X.hdd | Adv, info B WRT:872, WCT:1064, 1119, WA:2228 G (ES) · device B WDT:214 | none |
| X.network | Adv B WCT:1149 G | `wan_bound` exclusion **S** WCT:1149 (F02); `wifi_degraded` has no test |
| X.power | info B WA:1106, 1366, 1642, 1686, 1743, 1845, 1952, 2000, 2039, 2112, 2292, WRT:3483, 3917 G | "not the cooling": G only (wg:intel-hybrid-week:85, wg:ryzen-9-7950x-week:48), with the two limits on different days (WA:1065-1088) (W6-F17) |
| X.vrm | Adv B WPT:815, WA:1106, 1777 G · Lap B WA:1162 | none |

### 1.3 Classifier states and tags the items read

| State or tag | Tests | Not tested, or tested on a wrong basis |
|---|---|---|
| Workload detection | B `workload.rs`:1405-2678 (47 tests), `game_lowfps.rs`:59-103, `game_focus.rs`:51-93, `render.rs`:25-82, FX:418 | VR, RENDER, MEDIA never seen on real data (W4-01): a ground-truth gap |
| Dominant, ties, frame verdict | B `label.rs`:819-853, FX:84-125 | VR seconds tie CPU_1T before GPU (W6-F20): — |
| Confidence class | B `label.rs`:1141; P PR:717 | a coverage index by design (W4 key fact 5) |
| IDLE | B FX:38; P PR:276 | none |
| CPU_1T | B `score.rs`:1181, 1188, FX:116, 125, 463, 477, `game_spin_cap.rs`:91, 149; P PR:81 | the band 0.68 < u < 0.902 and k > 2 (W6-F10): — |
| CPU_ALL | B `score.rs`:1131-1149, FX:54; P PR:65 | none |
| GPU | B FX:84, 105, 438, `mapper_tests.rs`:1741; P PR:143 | encoder load (W6-F11): FX:450-460 passes only because `traces.rs`:494-496 sets no overall utilisation |
| VRAM, spill, vram_full | B `score.rs`:1211, 1246, FX:282-370, AI:80 | none |
| MEM, paging; COMMIT, pagefile_grew | B `score.rs`:1198, `tags.rs`:2015, 2030, FX:169, 183; P PR:116 | none |
| MEM_BW, offload | B FX:404, AI:100-142 | the real S4c window: AI:80-97 asserts what the seconds are not, never the expected limit (W6-F09) |
| DISK, smr_cliff | B `score.rs`:1296, 1316, `tags.rs`:2042, 2072, FX:193; P PR:200 | none |
| NET | B `score.rs`:1327; P PR:200 | capacity 0.6 × PHY on live data (W6-F02): — |
| CAPPED, headroom, vsync_quantised | B `label.rs`:970-1133, FX:370-392, `frame_inputs.rs`:98-160, `game_spin_cap.rs`:54-187 | the refresh input (F06) |
| thermal_limit, clock_deficit | B `tags.rs`:1390, 1534-1694, 1871-1987, FX:223-273 | none |
| CPU power tags (ppt, probable, pl1, pl2, prochot) | B `tags.rs`:1379-1487, 1728, 1808, FX:208, CS:127-262 | none |
| x3d_misplaced; ecore_misplaced, ccd_split_game | B FX:134-156; CS:86, 113, 186, 297 | none |
| GPU power, thermal | B `mapper_tests.rs`:1585-1613 | NVIDIA: no input |
| AI tags, encoder_bound, render tags | B AI:51-438, FX:450, `render.rs`:25, 62 | encoder: see GPU |
| stutter_disk | — (`tags.rs`:1098-1106) | read by GAME.disk |
| nvme_thermal | — positive (`tags.rs`:1114-1130; only a negative check at `tags.rs`:1948) | read by X.nvme |
| vm_at_cap | — (`tags.rs`:939-956) | read by BUILD.vmcap |
| wifi_degraded, air_link | — (`tags.rs`:1163-1179) | read by D7, X.network, VR.airlink |
| wan_bound, retrans | — (`tags.rs`:1155-1191; inputs never filled, W4 key fact 4) | not proposed (§7.4) |

The tags marked — were found by searching `Tag::<name>` in every test file of perfy-analyze and perfy-collector:
they occur only as inputs to Advice tests (rollup counts), never as the output of the tag rules.

## 2. Tests that assert wrong behaviour, nothing, or a hidden case

| # | Test | What it asserts | Defect it locks in or hides |
|---|---|---|---|
| T1 | RT:1222-1247 (lines 1229-1231) | initial page file "at least 19 GiB" for a peak of 81.94 GB with 66.09 GB of RAM | W6-F01: 81.94 / (66.09 + 20.40) = 94.7 %, still at D4's 90 % trigger |
| T2 | RT:1593-1624 (lines 1605-1608) | 40 GiB for a 100 GB peak | W6-F01: 93.1 / (61.6 + 40) GiB = 91.7 % |
| T3 | QA:621-646 (lines 644-645) | 17 GiB for a 74.5 GiB typical peak | W6-F01: 74.5 / 78.6 GiB = 94.8 % |
| T4 | cg:advice:20-35, g:this-machine:104 | the same 19 GiB in two goldens (advised and information branches) | W6-F01; W1's "no golden reaches D4's advised branch" missed cg:advice |
| T5 | RT:1408-1412 | no action contains "fixed pagefile", a phrase no step has held since item 245 (only `rules.rs`:37, a comment) | cannot fail; the intent (no sizing step once the page file is large enough) is unchecked |
| T6 | CRT:806-821 | D14 Advised for a Core i9-12900K at PL1 = PL2 = 241 W | W6-F03: Intel's default for that part is PL1 = PL2 = 241 W (secondary sources) |
| T7 | WCmd:1256-1290 (lines 1264, 1269) | the RAM need is the commit peak (81.84 GiB) "above the 61.8 GiB in use"; a 2 × 48 GB kit | W6-F08 (Major in W6; W7 C-06: which measure errs more is not measured) |
| T8 | WPT:666-701 (lines 698-700) | a cooler purchase for a Ryzen 7 3700X (Zen 2) losing 18 % of its clock | W6-F18 by design; W7 C-06 asks for Major: open decision |
| T9 | wg:gpu-power:18 | VR.gpu's ceiling "a GPU about 1.5 times as fast ... 1.25 ×" | W6-F21 (an assumed speed-up), printed as an upper bound (C-02) |
| T10 | FX:450-460 | F13b: encoder-bound VR without GPU ON | W6-F11 hidden: the trace omits the overall utilisation PDH reports as the busiest engine |
| T11 | AI:80-97 | the S4c capture is not VRAM-bound and carries no `spill` | W6-F09 hidden: the expected MEM_BW or CPU_ALL limit is not asserted; the seconds read UNCONSTRAINED |

Branches asserted only on inputs the product never produces (correct behaviour of code that cannot run): RT:2900,
2909 and WCT:1149 (`wan_bound`, W6-F02); CRT:489, 529 and WA:1000-1007 (`power.mode`, W6-F05); ST:211
(`disk.<i>.nand`, W6-F05); WT:158-286 (System log, W6-F04); WPT:395-411 (a display mode the collector does not
write for that monitor, W6-F06).

A scan of the 113 negative text assertions of the Advice tests (`!...contains("...")`) for phrases absent from the
Advice code found 18, all input strings that must not be echoed or guards against a removed wording. T5 passed the
scan only because the comment at `rules.rs`:37 holds its phrase; its intent is a behaviour, not a wording.

## 3. Gaps ranked by consequence

Rank 1, wrong or unsafe advice possible without a failing test:

- G1. GPU and VRAM purchases on a laptop (GAME.gpu, GAME.vram, VR.gpu, AI.vram, RENDER.vram): no laptop test and no
  laptop check in the code; `laptop` occurs in the workload code only at WR:6146-6232 (X.cooling), WR:6395 (X.nvme),
  `workload_cpu.rs`:287-329 (CPU purchase) and 659-662 (X.power text) (W6-F12). X.memory's RAM purchase has no laptop check either
  (outside the workshop; soldered memory *unverified*).
- G2. No test applies an item's step and evaluates again (C-01). In chain 1 (D4's size, then X.commit's "Apply the
  page file fix", WR:5935-5940) the D4 half is locked in by T1-T4 and hidden by T5; chains 2-4 have no test.
- G3. Two discrete GPUs: `discrete_gpu()` returns the first discrete card by index (WR:1653-1665), which sizes
  GAME.vram, AI.vram, AI.vramtaken and RENDER.vram; the only two-GPU test pairs a discrete and an integrated GPU
  (WA:1876) (C-04).
- G4. D14 on 12th-generation and Core Ultra 200S parts: T6 asserts the false positive (W6-F03).
- G5. GPU-bound from video-encoder load reaches GAME.gpu's purchase; T10 hides it (W6-F11).
- G6. The display refresh is the EDID preferred mode; GAME.cpu1t's cap step can name a lower rate; the AR-06 test
  uses an input pair the collector does not write (W6-F06, C-03).
- G7. Five tag rules have no test (§1.3): a wrong threshold or a lost gate (NET episode, VR, stutter, 60 s run)
  would change D7, X.network, VR.airlink, GAME.disk, X.nvme and BUILD.vmcap without a failure. New in this review.
- G8. RAM kit sized from the commit peak, locked in by T7 (W6-F08).
- G9. GAME.display on battery advises raising a Battery Boost cap: no test (C-16).

Rank 2, claims checked only by goldens or only on unreachable inputs:

- G10. VR.gpu's 1.5× ceiling (T9) and every estimate printed as "Upper bound of the gain" (`perfy/src/ui/pages/
  advice.rs`:783-790, C-02): golden-level only.
- G11. X.power's "the power limit, not the cooling" (W6-F17): goldens only, and their fixture puts the power and
  thermal seconds on different days (WA:1065-1088), so the case of the finding never occurs in a test.
- G12. The ten S tests of §2: D7's Internet guard, D13's power mode, D11's QLC threshold, the stability watch,
  GAME.ecores' power-mode step, X.network's `wan_bound` exclusion, the AR-06 display case.
- G13. T11: the real partial offload's limit is not asserted.
- G14. The confidence class and certainty sentence of workload items ("confidence High" on X.nvme, X.network,
  X.vrm in wg:this-machine-week and wg:intel-hybrid-week) are golden output of a coverage index (W4 key fact 5, C-05);
  a test belongs with the design change, not before it.

Rank 3, the rest:

- G15. The day-0 structure checks (`without_step`, `without_certainty`, `wording_problems`, A:79-99) run on 26 fixed
  fixtures only; the random cases (A:1538, 1596, 1681, 1735) check firing and evidence but not these, and D12-D14 are
  outside them (A:61-74).
- G16. The workload property (WA:833-883) uses one desktop inventory and one day-0 advice (WA:834-838) and leaves
  `memory_need`, `game_vram`, `ai_placement`, `power_limits` and `history` empty (WA:783-829), so no purchase size is
  generated. NaN and infinities are fed (WA:763-811) but only X.memory and X.commit texts are checked for "NaN"
  (WRT:3983). `without_step()` on workload goldens (WA:317) cannot fail: `settle_steps` (WR:6605-6612) turns every
  advised item without a step into information first, silently.
- G17. No check that every inventory key a rule reads has a writer (the class of W6-F05; three keys so far).
- G18. W6-F13, F14, F19, F20 and C-15: tests belong with their fixes or are not test matters.

## 4. Kinds of test that protect many items

| Invariant | Exists | Missing |
|---|---|---|
| Plain wording (no code, id, formula, marker, setting value) | every golden (A:79, WA:315); workload random cases (WA:840); D12-D14 random cases (CRT:1013-1016); about 35 unit tests | day-0 random cases |
| An item that asks for action has a step | day-0 goldens for alerts (A:81); settle logic B (`mod.rs`:773, 814; WRT:2148) | a check that no rule needs the settle fallback: a step-less advised item becomes information with `NO_STEP_NOTE` and no test notices (day-0 and workload random cases) |
| A concluded item says how sure Perfy is | day-0 goldens (A:83-99); `mod.rs`:996 | day-0 random cases |
| Fires only with evidence; cites only its inputs | A:1538, A:1735, WA:850 | — |
| No firing without the input family | A:1596 | D12-D14 |
| Output independent of input order | A:1681, WA:691 | — |
| Early signal: no purchase, Low; X.commit never buys; VR and AI.membw at most Medium; finite score | WA:853-870 | — |
| Free fixes before purchases | within a section WA:872-876; within an item by the render order | — |
| Information and insufficient-evidence items buy nothing | per item (WPT:270, 575; WRnT:208; WCT:1119) | across all items |
| Every number in a text is finite and in range | X.memory, X.commit (WRT:3983) | every item; share "N % of" above 100 |
| No purchase of a part a laptop cannot take | CPU (WA:1162-1319), cooler (WA:1162), heatsink (WRT:848) | GPU, VRAM (G1); RAM pending a decision |
| A step's precondition is not contradicted by the inventory | per step: RT:786, 1041, 2139, 2525; WRT:1442, 3035; CRT:144 | a general form needs the follow-the-advice harness (W7-N03) |
| Following a step clears the item and no item reverses it | — | C-01 (four chains) |
| No two items contradict or buy the same part twice | — | not proposed (§7.4) |
| Every inventory key read has a writer | — (the written-key list at `perfy/src/ui/pages/sensors.rs`:2770 is checked for names only) | G17 |
| Each tag rule fires at its threshold and not without its gate | the other tags read by items (§1.3) | 5 tags (G7) |

## 5. Redundancy

- wg:intel-hybrid-ecores.txt: its lines 4-37 are identical to lines 4-37 of wg:intel-hybrid-week.txt (`diff` starts
  at line 38: the BUILD and cross sections, absent from the first). Remove the golden and its call (WA:966); keep the
  test's assertions (WA:944-965). Protection kept: WA:1154 renders the same GAME section.
- g:cpu-ryzen-7-7700x.txt and g:cpu-ryzen-9-7950x.txt differ only in input values (RAM size, CCD keys, name, VRAM)
  on the same branches. Optional: drop the 7700X golden (a skip in the loop at A:910-926); its state row at A:917 and
  the fixture (used at A:959 and in WA) stay.
- RT:188 and RT:205: an old fact confirms an outdated BIOS at 121 and at 3 650 days, one branch; the 120-day
  boundary matters only for "current" (RT:212, 226, 237). Optional: fold 188 into 205 (6 lines).
- T5 (RT:1408-1412): replaced by TC-A4.
- Kept on purpose: the layered tests of one rule (rule unit tests, store-path tests in QA and WCmd, report and page
  goldens in `perfy/tests/`) check different code; the per-test wording assertions cover branches no golden reaches;
  g:this-machine-m2b tests a snapshot without SMBIOS and memory keys, which `advice-empty` and A:1596 do not
  replace (they assert no text).

## 6. Outside the Advice (short pass)

- Modules that read external input and have neither inline tests nor a `_tests.rs` file (scan of perfy-collect,
  its providers and frametiming, perfy-win, perfy-agent, perfy-gpu-amd, perfy-gpu-nvidia, perfy-broker):
  `perfy-gpu-amd/src/adlx.rs` (917 lines) and `ext.rs` (137): covered only by hw tests (`monitor.rs`:471, 549;
  `perfy-agent/src/gpu.rs`:1687-1791), which run on an AMD card only; `perfy-win/src/trust.rs` (349, Authenticode):
  reached by `perfy-collect/tests/presentmon_hw.rs` (hw) and the pin tests of its callers (`perfy-broker/src/broker/
  pins.rs`:251); `perfy-collect/src/frametiming/supervisor.rs` (936) and `perfy-win/src/rstmgr.rs` (121) have
  integration tests (`perfy-collect/tests/frametiming_child.rs`, `perfy-agent/tests/agent.rs`). Every perfy-collect
  provider has a test file.
- Fault battery (testing.md §18.1, lines 688-704): rows for the runtime, console host, classifier thread, disk fill,
  power mode, battery, thermal zones, GPU placement, frame timing and inventory, broker client, store, analyze, agent,
  Game Bar, broker supervisor, PawnIO helper and window. The PDH providers (CPU, memory, disk, network, GPU engines),
  disk health, process, EMI power, NVML and ADLX have no row of their own; they rely on the generic runtime battery
  and the console-host test beside the native providers, plus parser campaigns (ATA, NtQSI class 5, PDH instance
  names, SMBIOS, EMI). Their per-source absent, unsupported, error and hang tests (§18.3 item 2) were not checked.
- Tiers: the last complete `hw` run on record is 2026-10-16 (docs/dev/runs/N3-milestones.md:24-27); since then single
  hw tests run with their changes, the latest 2026-11-22 (`hw_this_user_has_the_xbox_game_bar`, bcae48db). No
  workspace-wide `slow` run is named in the commit messages since 2026-10-10; selective runs 2026-11-01 (abd5ea51),
  2026-11-15 (9e8530a5) and 2026-11-16 (perfy-store, 6aff3f25). The last staged elevated run is 2026-11-19 on
  0.2.938 (8876e430 message); a batch of the `perfy-elevated-tests` binaries is not named in commit messages since
  2026-11-01, so its date is not established here. testing.md §3 asks for `hw` at the end of each series of provider
  commits and `slow` at the end of each milestone.

## 7. Recommendation

### 7.1 Additions now (they pass today unless they find a new defect)

- **TC-A1 Day-0 random cases check the structure.** In A:1538 add, per case: `without_step()` (alerts),
  `without_certainty()` and `wording_problems()` empty; no `NO_STEP_NOTE`; no "NaN", "inf" or "infinity" in a user
  text. Evaluate with `evaluate_with` and a random `CpuTelemetry` (power limits, iGPU use, AC and battery seconds from
  the pools of CRT:945-1006), so that D12-D14 enter A:1538 and A:1596. Why: 17 items, 3 000 cases instead of 26
  fixtures; the generator already feeds NaN and infinite volts and fills (A:1367-1377, 1467-1478). About 35 lines.
- **TC-A2 Workload random cases check purchases and numbers.** In WA:833 add: no `NO_STEP_NOTE` (the real "every
  advised item has a step"); Ok and InsufficientEvidence items have no purchase; no NaN or infinity in a user text
  and no share "N % of" above 100. Extend `random_telemetry` (WA:724) with random `memory_need`, `game_vram` and
  `ai_placement`, so that RAM, VRAM and GPU purchase texts are generated. Why: 34 items; sizes and purchases are
  outside the random space today. About 45 lines.
- **TC-A3 The five untested tag rules.** One table-driven test in `tags.rs` tests: `vm_at_cap` (injected
  `vm_cap_bytes`, 60 s at 0.95 and at 0.94), `stutter_disk` (50 ms with and without stutter), `nvme_thermal` (a
  rising counter, a flat one), `wifi_degraded` (−68 and −66 dBm, inside and outside a NET episode), `air_link`
  (50 Mbit/s in VR and outside it). Why: six items rest on them (G7). The injected cap keeps the test valid through
  the W6-F19 change. About 80 lines.
- **TC-A4 D4: a page file of the advised size removes the sizing step.** Replace RT:1408-1412: evaluate with a
  system-managed page file, read the advised initial MiB from the step, set a custom page file of that size,
  evaluate again, assert no sizing step and the note "already has an initial size of at least". Passes today; it is
  the first half of the follow-the-advice test for D4 (the second half is TC-F1). About 25 lines.
- **TC-A5 (optional) Inventory keys read have a writer.** A source scan beside the list at
  `perfy/src/ui/pages/sensors.rs`:2770: the key literals inside `get(`, `need(` and `note(` calls of
  `perfy-analyze/src/advice/*.rs` (index placeholders normalised) are in that list or in an allow-list naming the
  finding (`power.mode`, `disk.<i>.nand`: W6-F05). Why: three keys read by rules had no writer, and their tests fed
  them by hand (G17). Limit: the written-key list is maintained by hand. About 70 lines.

### 7.2 Tests that come with a defect fix (each fails today or changes an expectation)

| ID | Fix | Test |
|---|---|---|
| TC-F1 | W6-F01, C-01 chain 1 | RT: for 1 < P/R ≤ 1.8, the advised size gives P/(R + I) < 0.9 (about 25 lines); update T1-T3, re-bless T4; WRT: X.commit names D4's page-file step only when D4 shows one (about 30 lines) |
| TC-F2 | W6-F03 | CRT:806-821: 241/241 W on a 12900K passes, 4095 W still advises; with the table rows from Intel's documents (C-17) |
| TC-F3 | W6-F12 | WA: the generator of TC-A2 on a laptop inventory (`system.lid = yes`, as WA:1232-1236): no GPU, VRAM, CPU or cooler purchase in any item (about 25 lines); RAM if the owner includes soldered memory |
| TC-F4 | C-04 | WRT or WDT: two discrete cards of 8 and 16 GiB, the second limiting: GAME.vram, AI.vram and AI.vramtaken compare with the named card (about 40 lines) |
| TC-F5 | W6-F06, C-01 chain 2 | perfy-collect inventory test: `display.<i>.mode` from the active refresh of `QueryDisplayConfig` (fake config, about 30 lines); WPT:395 input changed to a pair the collector writes |
| TC-F6 | W6-F11 | `traces.rs`:494-496 sets the overall utilisation to the encoder's load; FX:450 keeps its assertion (about 5 lines) |
| TC-F7 | W6-F09 | AI:80: assert the limit the decision names for S4c (MEM_BW or CPU_ALL) (about 3 lines) |
| TC-F8 | W6-F08 | WCmd:1256-1290 follows the decision on the need (in-use memory, or the size held back) |
| TC-F9 | C-01 chains 3 and 4 | RT: memory at JEDEC after a SoC excess, D2 does not plainly ask for the profile; WT: the iGPU turned off as D12 advised is not "turn them on again" (about 30 lines each) |
| TC-F10 | W6-F14, F17, F21 with C-02, C-16 | one unit test each with its change: one short misplaced episode stays "placed" if a tolerance is adopted; power and thermal tags on the same day; VR.gpu's gain kind; capped seconds on battery |

### 7.3 Removals and merges

- TC-R1: RT:1408-1412, replaced by TC-A4.
- TC-R2: wg:intel-hybrid-ecores.txt and its call WA:966.
- TC-R3 (optional): g:cpu-ryzen-7-7700x.txt. TC-R4 (optional): fold RT:188 into RT:205.

### 7.4 Deliberately not proposed

- Oracle and scenario tests (W6 §2-§3): a later phase.
- Tests of `wan_bound` and `retrans`: their inputs are never filled; a test would pin dead code. Add them with the
  inputs.
- A "no two items buy the same part" invariant: GAME.gpu, GAME.vram, VR.gpu, AI.vram and RENDER.vram can each name
  a GPU purchase (no deduplication in WR; `Purchase` at WR:741); whether that is one line per component or per
  workload is a product decision.
- Goldens for the items without one (VR, RENDER, most AI, X.memory): behaviour tests already assert their branches;
  a golden would only record the current output.
- Per-item confidence-class tests: the class is a coverage index by design; test it with the C-05 or C-08 change.
- A facts-expiry test (boards.tsv "current" ends 2027-02-03): a test that reads today's date is not deterministic;
  a dated PROGRESS item fits (C-15).
- A real OEM inventory fixture for D10: needs a capture from an OEM PC.
- Stability-watch tests on the product path: they need the System-log reader (W6-F04).
- Fault-battery rows for the PDH providers and vendor libraries: outside the Advice; not checked in this pass.
