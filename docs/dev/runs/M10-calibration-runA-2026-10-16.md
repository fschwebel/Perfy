# M10 calibration, run A

Run A of the scenarios S1-S7 (docs/dev/testing.md §12) gave a proposal for the 13 [P] thresholds. 7 of the 12
expectations were met; S2 (both), S4c (both) and the power-tag part of S7 were not. No threshold is moved: the failures
come from a short build, a classifier defect and a thermally limited CPU rather than from a wrong threshold, and the
values the tool suggests rest on one machine or a short sample. Defects found: partial LLM offload read as a VRAM
spill (#84), a GPU-only LLM read as IDLE (#83), a GPU power tag that never fires (#79).

Status: run A complete, run B not started; recommendation per threshold in section 4 (adopt: none, adjust: none, keep
provisional: all 13); no default changed in code; not committed.

As of: 2026-10-16 (data windows: S2 2026-10-06T14:30:07Z to 14:30:51Z; all others 2026-10-16T08:06Z to 10:06Z)

## 1. Scope and method

- Machine: the development PC (32 logical processors, one 16 GiB dGPU with PCI id 1002:7550, one HDD as D:),
  Perfy 0.1.361 with the Ryzen Master SDK, classifier version 6. S2 ran on 2026-10-06 at commit 9b616f2a, the other
  runs at commit fd5b76cc.
- Runs: `scripts/dev/scenarios.ps1` wrote one result JSON and one `perfy export` CSV per run in `target\scenarios\`
  (gitignored). The proposal comes from `cargo xtask calibrate` (M10.5, `xtask/src/calibrate.rs`) over the latest run
  A of each scenario. Regenerate it with `cargo xtask calibrate --out <file>`.
- The tool measures a signal per second from the exported series, with the classifier's definitions, in the scenarios
  that must reach a threshold (positives, with the share the plan requires) and in those that must stay below it
  (negatives, with the share they may reach). The allowed interval is what satisfies all of them.
- Rules for this report: a threshold moves only for evidence from more than one run or machine that points the same
  way, never to make a run pass. Where the interval is a point chosen inside a wide range, or one machine, one run or
  a short sample is the only evidence, the value stays provisional.
- Label counts in section 2 were recomputed from the CSV files by script (second counts of `label.state`, the
  `dominant` roles and `label.tags`) and agree with the proposal. One extra check was run: `perfy export --metric
  "label.*"` for the S2 window on 2026-10-16, to read its current labels (section 3, M10A-F06).
- Not examined: process-level rows (not exported), HWiNFO cross-check (V7), run B.

## 2. Results per scenario

Seconds are those the tool counted (active seconds, not IDLE, in brackets). "Share" is the proposal's.

### S1 Idle desktop for 10 min

| Item | Value |
|---|---|
| Window | 2026-10-16T08:06:19Z to 08:16:21Z, 602 s (16 active) |
| Expectation | state IDLE in >= 90 % of seconds (testing.md); also no non-IDLE episode of 10 s or more (not checked by the tool) |
| Result | Met: IDLE 586 s, 97.3 %; the other 16 s UNCONSTRAINED; longest non-IDLE run 9 s (checked by script) |
| Notes | The first export used a repository-built `perfy.exe`, which the service refused (ProtocolMismatch). The export was redone at 08:21Z with the installed `perfy.exe` (205 866 rows); the fix is in `scripts/dev/scenarios.ps1` (uncommitted at the time of writing). The window was not trimmed. |

### S2 Release build

| Item | Value |
|---|---|
| Window | 2026-10-06T14:30:07Z to 14:30:51Z, 44 s (42 active); `perfy run` of `cargo build --release -j32 --offline --locked` into a new target folder, exit code 0 after 42 s |
| Expectation | dominant CPU_ALL in >= 60 % of active seconds; dominant GPU, VRAM, NET or DISK in <= 5 % |
| Result | Not met, both: CPU_ALL 12 s (28.6 %), CPU_1T 14 s (33.3 %), DISK 7 s (16.7 %); states LIMITED 33 s, UNCONSTRAINED 9 s, IDLE 2 s |
| Notes | The window is the build itself (set by `perfy run`), not a part of it. Timeline from the labels: DISK 14:30:07-13 (7 s), UNCONSTRAINED 14:30:14-16 (3 s), CPU_ALL 14:30:17-23 and 14:30:28-32 (12 s), CPU_1T 14:30:24-27, 33-40 and 42-43 (14 s), IDLE at 14:30:41, then UNCONSTRAINED or IDLE 14:30:44-50 (7 s). The exported CSV carries classifier version 1 labels; the store holds version 6 (M10A-F06). Same dominant counts in both versions. |

### S3a GPU benchmark, vsync off

| Item | Value |
|---|---|
| Window | 2026-10-16T08:46:15Z to 08:47:10Z, 50 s (49 active) |
| Expectation | dominant GPU in >= 70 % of seconds |
| Result | Met: GPU dominant 42 s, 84.0 %; CPU_1T 4 s |
| Notes | Trimmed by the orchestrator: the start moved from 08:45:49Z to 08:46:15Z because the window began during the benchmark loading screen (all seconds IDLE). Untrimmed, the same labels give GPU dominant in 42 of 76 labelled seconds, 55 %, which would fail. Board power in the window: median 303 W, the card's limit; no GPU power tag in any second (#79). |

### S3b GPU benchmark, vsync on

| Item | Value |
|---|---|
| Window | 2026-10-16T09:02:14Z to 09:03:13Z, 59 s (59 active) |
| Expectation | state CAPPED in >= 70 % of seconds |
| Result | Met by 2.9 points: CAPPED 43 s, 72.9 %; UNCONSTRAINED 10 s, LIMITED 6 s |
| Notes | Trimmed by the orchestrator to the seconds with frame data (original 09:01:28Z to 09:03:29Z): the window began on the loading screen and ended on the result screen. Untrimmed: CAPPED 43 of 117 labelled seconds, 37 %, which would fail. The quantisation signal supports CAPPED (P11). |

### S4 LLM, full GPU offload

| Item | Value |
|---|---|
| Window | 2026-10-16T10:05:07Z to 10:05:27Z, 20 s (20 active); the result file counts 21 s with both ends |
| Expectation | dominant VRAM in >= 50 % of seconds (testing.md also requires more than 1 GB non-local GPU memory) |
| Result | Met: VRAM dominant 21 of 21 labelled s (100 %), tags `spill`, `offload`, `vram_taken`, workload AI; dedicated memory 14.0 GiB (15.0 GB), adapter shared memory 4.7 GB |
| Notes | Weak sample: the model stopped generating after about 21 s (GPU load fell from 0.6-1.0 to about 0.01), so the window was trimmed to that (original 10:05:07Z to 10:07:09Z, 122 s; untrimmed VRAM 21 of 118 labelled seconds, 18 %, IDLE 97 s). One earlier S4 run (09:52:16Z) is set aside, see below. |
| Set aside | `excluded\S4-A-20261016T095215Z`: full offload, but the model and context fitted in VRAM (13.9 GB used, 0.6 GB shared): the over-16 GB precondition was not met. Its labels were IDLE for 111 of 119 s with the AI workload recognised in 8 s (M10A-F02). |

### S4c LLM control, partial offload

| Item | Value |
|---|---|
| Window | 2026-10-16T09:57:58Z to 09:59:59Z, 117 s (117 active) |
| Expectation | dominant CPU_ALL or MEM_BW in >= 50 % of active seconds (provisional share); dominant VRAM never |
| Result | Not met, both: VRAM dominant 117 of 117 s (100 %); CPU_ALL and MEM_BW 0 s. Tags `spill`, `offload`, `vram_taken`, `commit_high` |
| Notes | Dedicated memory 14.6 GB (v = 0.849 of 16 GiB, not full), adapter shared memory constant at 18.6 GB over the window, package CPU busy median 38.6 %, board power median 72 W. The window was not trimmed. Cause: M10A-F01 (#84). |
| Set aside | `excluded\S4c-A-20261016T094736Z`: the first S4c run, repeated after reloading the model. It gave the same result (VRAM dominant 118 of 118 s), so the repeat confirms it. |

### S5 Memory stress

| Item | Value |
|---|---|
| Window | 2026-10-16T09:11:00Z to 09:13:01Z, 120 s (112 active) |
| Expectation | dominant MEM or COMMIT in >= 50 % of active seconds (provisional share) |
| Result | Met: MEM dominant 107 s, 95.5 % of active seconds; tag `commit_high` in 112 s; commit / limit steady at 0.939 to 0.941 |
| Notes | There is an earlier S5 run A (09:05:34Z to 09:07:36Z) in `target\scenarios\` that is not set aside: it gave CPU_ALL dominant in 101 of 112 active seconds with a `thread_pool` tag (stress mode probably loaded the CPU; inferred), so it would fail. The tool uses the latest run, the one above. The reason for repeating is not recorded in the earlier file (M10A-F07). |

### S6 Sequential write to the HDD

| Item | Value |
|---|---|
| Window | 2026-10-16T09:26:07Z to 09:36:18Z, 608 s (607 active) |
| Expectation | dominant DISK in >= 50 % of active seconds (provisional share); the smr_cliff tag only if the cliff appears |
| Result | Met: DISK dominant 601 s, 99.0 %. No smr_cliff tag; no cliff |
| Notes | The write stopped at its cap: 64 424 509 440 B (60 GiB, 64.4 GB). 113 rates of 5 s windows, 84.0 to 117.4 MiB/s, median 101.2 MiB/s (the script divides by 2^20), so the stop rule (rate below half of the first 30 s) never came near. Target volume on an HDD (disk 0), folder deleted afterwards. |

### S7 All-core AVX-512 stress

| Item | Value |
|---|---|
| Window | 2026-10-16T08:26:47Z to 08:28:48Z, 118 s (118 active) |
| Expectation | dominant CPU_ALL in >= 70 % of active seconds; tag ppt_limit or probable_power_limit in >= 50 % (both provisional shares) |
| Result | CPU_ALL met: 118 s, 100 %. Power-limit tag not met: `ppt_limit` in 21 s, 17.8 %. `thermal_limit` in 118 s (100 %) |
| Notes | Tctl margin to its limit was 0.000 °C at q05, q50 and q95: the CPU was at its thermal limit throughout. PPT / limit: q05 0.910, q50 0.934, q95 0.989. The plan's precondition "after M0b confirms PPT reaches its limit" holds only for brief moments. |

## 3. Defects and findings

IDs are `M10A-F<nn>`. Next-step numbers are those of docs/dev/PROGRESS.md; findings without a number are proposals
for the orchestrator to number (this report does not edit PROGRESS.md).

### M10A-F01 Partial LLM offload is read as a VRAM spill (Major)

- Status: open, next step #84
- Location: the offload rule and `shared_p` (docs/design/analytics.md), `crates/perfy-analyze/src/score.rs`
- Finding: with about half of the layers on the GPU (S4c) all 117 seconds are VRAM-dominant with tags `spill` and
  `offload`; testing.md requires never VRAM.
- Evidence: S4c adapter shared memory constant at 18.6 GB, dedicated memory 14.6 GB (84.9 % of 16 GiB, below the VRAM
  ramp), package CPU 38.6 % busy, GPU board power 72 W (median). The first S4c run gave the same result (118 of 118 s).
  #84 attributes 9.3 GB to host buffers of the CPU layers; the adapter counter here reads twice that figure, which
  this report did not explain.
- Impact: a user who offloads part of a model on purpose would be advised as if memory spilled, the wrong fix.
- Regression test: S4c as a fixture (to be added by #84). Bug class: to be named by #84.

### M10A-F02 A GPU-only LLM is labelled IDLE (Major)

- Status: open, next step #83
- Evidence (set-aside S4 run, 09:52:16Z to 09:54:17Z): state IDLE in 111 of 119 s; the dGPU's `gpu.util` median 0.96
  (max 1.0), board power median 304 W, package CPU busy median 4.7 %, but `gpu.util.3d` median 0.008 and
  `gpu.util.compute` 0.0 (44 samples). The load is not on the two engine counters that the calibration's signal `g`
  (busier of 3D and Compute) reads. In the kept S4 run the same counters read 3D median 0.05, compute 0.0 against
  `gpu.util` median 0.66, and the state was LIMITED, so the gate did not fail there.
- Inferred, not verified: the classifier's idle gate and the AI workload detection read the same engine counters.
  #83 finds the cause.
- Effect on calibration: P2 conflicts between scenarios (S1 needs a threshold above 0.003, S4 at or below 0.001),
  because the signal is blind to this workload. No threshold value can reconcile them.

### M10A-F03 The GPU power tag never fires (Major)

- Status: open, next step #79 (with #80); review note gpu-power-tag (GP-01 to GP-07, closed by #79 and #80; retired 2026-11-09, see docs/design/review-notes/RETIRED.md)
- Evidence: S3a board power median 303 W (the card's 304 W limit) and S3b median 258 W; no GPU power tag in S3a or
  S3b. The live mapper passes a cap of 0 W.
- Effect on calibration: GPU power-limit tags cannot be calibrated; none of the 13 thresholds covers it.

### M10A-F04 The shared-memory growth signal needs growth inside the window (Minor)

- Status: open, proposed (no number); related to #84
- Finding: signal `s` is the adapter's shared memory minus its minimum over the first 30 s of the window. In S4 (4.7 GB)
  and S4c (18.6 GB) the memory was already allocated when the window began and stayed constant, so `s` is 0.000 at
  q05, q50 and q95 and P6 has no evidence, while S4 itself holds more than 1 GB non-local memory (testing.md).
- Fix options: see Q3 (start the mark before the model loads).

### M10A-F05 The result of S3a, S3b and S4 depends on a manual trim (Minor)

- Status: fixed in part by 87fb4cb6 (#81 SCENARIO-DELAY, 2026-11-01): the S3a and S3b windows start 45 s after Enter
  by default (`scenarios.ps1 -StartDelay`), so they start after the scene when the loading screen and the switch to
  the benchmark take less (the S3a loading screen took 26 s on 2026-10-16). Nothing checks that the scene runs when
  the window starts, so a longer loading screen is still inside the window. Open for S4, whose window starts at
  Enter.
- Finding: the scenario windows start when the user presses Enter, before the scene or the first token. The orchestrator
  trimmed each window by a stated rule (loading screen all IDLE; seconds with frame data; seconds of generation). The
  untrimmed shares are 55 % (S3a, needs 70), 37 % (S3b, needs 70) and 18 % (S4, needs 50), so the trim decides pass or
  fail. The stored marks are unchanged and the rule is written in each result file.
- Fix: `scenarios.ps1` or `calibrate` applies one written trim rule itself (for example, first and last second with
  the workload present), so that run B is trimmed the same way without manual work.

### M10A-F06 The S2 export carries classifier version 1 labels (Minor)

- Status: open, proposed (no number)
- Evidence: all 44 `label.version` values in `S2-A-20261006T143007Z.csv` are 1 (exported on 2026-10-06 with a
  repository-built `perfy.exe`). A new export of the same window on 2026-10-16 gives version 6. States and dominant
  counts are identical (LIMITED 33, UNCONSTRAINED 9, IDLE 2; CPU_1T 14, CPU_ALL 12, DISK 7); the tags differ (the
  `paging` tag of version 1 is absent in version 6; `ppt_limit+thermal_limit` in 4 s, `thermal_limit` in 3 s).
- Impact: none on this report's numbers; run B compares against run A and must use labels of one version.
- Fix: re-export S2 with the installed `perfy.exe` before run B. Raw data is kept 30 days, until about 2026-11-05.

### M10A-F07 Two run A files exist for S5 (Info)

- Status: open; the orchestrator records the reason for the first run or moves it to `target\scenarios\excluded\`.

### M10A-F08 S6 did not show the SMR cliff (Info)

- Status: closed as evidence; see Q2. Throughput 84.0-117.4 MiB/s over 60 GiB with no step. That the target disk is
  SMR comes from the scenario's title and is not verified here.

## 4. Thresholds [P]

Current values are those in code at fd5b76cc. For ramps the value is the onset (S reaches 0.6). "Interval" is the
proposal's allowed interval; an interval whose lower bound exceeds its upper bound is empty.

| Id | Threshold | Current | Proposal | Recommendation |
|---|---|---|---|---|
| P1 | IDLE_BUSY | 0.100 | 0.067 in (0.054, 0.079] | Keep provisional |
| P2 | IDLE_GPU | 0.150 | conflict | Keep provisional; fix #83 first |
| P3 | CPU_ALL ramp onset | 0.948 | conflict | Keep provisional |
| P4 | GPU ramp onset | 0.890 | keep, (0.851, 0.998] | Keep; confirm in run B |
| P5 | COMMIT ramp onset | 0.948 | keep, (0.776, +inf) | Keep provisional |
| P6 | VRAM spill ramp onset | 0.068 | conflict | Keep provisional; blocked by #84 |
| P7 | VRAM full ramp onset | 0.948 | evidence only | Keep |
| P8 | POWER_LIMIT_RATIO (ppt_limit) | 0.970 | 0.640 in (0.345, 0.934] | Do not adopt; keep provisional |
| P9 | POWER_LIMIT_RATIO (probable_power_limit) | 0.970 | 0.916 in (-inf, 0.915] | Do not adopt; keep provisional |
| P10 | PAGING_PAGES_PER_S | 250 | 18 929 in (18 028, +inf) | Do not adopt; keep provisional |
| P11 | QUANTISATION_TOLERANCE | 0.030 | keep, (0.002, +inf) | Keep |
| P12 | SMR_DROP_RATIO | 0.300 | evidence only | Keep provisional |
| P13 | THERMAL_MARGIN_C | 2.0 | evidence only | Keep |

Quantiles are q05 / q50 / q95 of the signal over the seconds used.

### P1 IDLE_BUSY (signal u, package busy)

- Evidence: S1 (602 s) u = 0.008 / 0.026 / 0.066; the 90 % share bound is above 0.054. S2 (44 s) u = 0.079 / 0.446 /
  0.991; the 5 % bound is at most 0.079, set by the 2 IDLE seconds at the edges of a 44 s window. S7 u = 1.000 (no
  constraint). At 0.100 S1 is IDLE in 97.3 % of seconds, above the 90 % required.
- Recommendation: keep 0.100. The upper bound rests on 2 seconds of one 44 s build. Lowering to 0.067 would leave S1
  at about 95 % IDLE (q95 is 0.066), a smaller margin for a desktop with more background work, for no gain shown. Revisit
  with the run B S2 and a second machine.

### P2 IDLE_GPU (signal g)

- Evidence: S1 g = 0.002 / 0.002 / 0.004 (needs a threshold above 0.003); S4 g = 0.001 / 0.050 / 0.070 (needs 0.001 or
  less); S3a g = 0.381 / 0.995 / 1.000. The interval is empty.
- Recommendation: keep 0.150. The conflict comes from the signal, not the value (M10A-F02). Recompute after #83.

### P3 CPU_ALL ramp on u_core

- Evidence: S7 u_core = 1.000 in all 118 s (needs <= 1.000); S2 u_core = 0.127 / 0.509 / 0.997 (60 % of seconds would need
  an onset at or below 0.418); S4 u_core 0.526 / 0.666 / 0.709 (must not reach CPU_ALL, needs an onset above 0.709);
  S1 and S6 stay below 0.12.
- Recommendation: keep 0.948. The only positive that disagrees is S2, whose CPU_1T tails are a property of the
  build (Q1), and moving the onset to 0.418 would make the S4 inference read CPU_ALL. Not moved to pass S2.

### P4 GPU ramp on rb (frame GPU busy / frame time)

- Evidence: S3a rb = 0.988 / 1.000 / 1.003 (positive, 70 %: onset at most 0.998); S3b rb = 0.836 / 0.848 / 0.907
  (negative, 30 %: onset above 0.851). The current 0.890 lies inside both.
- Recommendation: keep. The margin to the S3b bound is 0.039; the two scenarios are one benchmark on one GPU.

### P5 COMMIT ramp on c

- Evidence: negatives only (S1 c = 0.35, S2 0.68, S3a 0.50, S4 0.78: onset above 0.776). S5 is not a positive: commit
  did not reach 90 % as the dominant limit (commit / limit 0.939 to 0.941 over the window, tag `commit_high` in 112 s, MEM dominant and COMMIT never dominant).
- Recommendation: keep. Commit in S5 sat at 0.939 to 0.941, above the 90 % of the plan text ("plus COMMIT if commit
  exceeds 90 %") and 0.009 below the onset 0.948, with COMMIT never dominant. Moving the onset to 0.939 would only make
  S5 pass on one value; the provisional S5 expectation accepts MEM or COMMIT. Nothing bounds the onset from above; a
  stress that holds commit above 0.98 is needed (run B, without writing to an SSD, DEC-108).

### P6 VRAM spill ramp on s

- Evidence: s = 0.000 at all quantiles in S4, S4c and S3a (M10A-F04). The interval is empty (a positive needs s above
  the onset, which no scenario shows).
- Recommendation: keep 0.068. The S4 versus S4c split needs the rule of #84 (spill versus host buffers), not a
  different onset.

### P7 VRAM full ramp on v (evidence only)

- Evidence: v in S4 = 0.872 / 0.875 / 0.882 and in S4c = 0.848 / 0.849 / 0.854, both below the onset 0.948. S4 was
  VRAM-dominant through the spill path (inferred from its `spill` tag), not through memory fullness.
- Recommendation: keep.

### P8 and P9 POWER_LIMIT_RATIO (one constant, two tags)

- Evidence: S7 ppt_ratio = 0.910 / 0.934 / 0.989 (the 0.934 bound makes the tag fire in half of the seconds); S7
  rapl_ratio = 0.895 / 0.915 / 0.965; S3a ppt_ratio = 0.324 / 0.340 / 0.345 (the only negative). Tctl margin in S7 was 0.000 °C throughout.
- Recommendation: do not adopt 0.640 or 0.916. 0.640 is the middle of an interval whose lower end is a GPU
  benchmark with an idle CPU; a power-limit tag at 64 % of the limit has no physical basis. 0.916 is the S7 median
  rapl_ratio, which is moving the threshold to make S7 pass; P9 has no negative at all. S7 was bound by temperature,
  so a power-limit tag in under half of the seconds is plausible and `thermal_limit` fired in all of them. Keep
  0.970. Needs negatives (a moderate CPU load) and a run where PPT is the binding limit.

### P10 PAGING_PAGES_PER_S

- Evidence: negatives only. S1 hard page-ins: q50 0, q95 139, q99 18 028 pages/s; S2:
  0 / 170 / 3 155 per second. No positive: the plan does not require the paging tag, and S5 writes no pagefile.
- Recommendation: keep 250. 18 929 is the smallest value above the S1 tail, a point at the edge of the data, not a
  measured paging onset; it would be 75 times the current value. The S1 tail is single seconds, which points to a
  duration condition rather than a higher level (hypothesis, unverified). Needs a scenario that pages.

### P11 QUANTISATION_TOLERANCE

- Evidence: S3b frame_quant = 0.000 / 0.001 / 0.004; CAPPED in 72.9 % needs a tolerance above 0.002. There is no
  upper bound (no uncapped scenario with frame data was used; S3a could serve).
- Recommendation: keep 0.030.

### P12 SMR_DROP_RATIO (evidence only)

- Evidence: S6 smr_ratio (write rate over start rate) = 0.435 / 0.882 / 1.018, never below 0.3. Other scenarios give
  lower ratios (S1 0.007 / 0.061 / 1.631) because they write little; the tag did not fire in any run, so the tag
  seems to be gated on disk load (not read from code here).
- Recommendation: keep 0.300 provisional. The cliff did not appear within 60 GiB.

### P13 THERMAL_MARGIN_C (evidence only)

- Evidence: S7 margin 0.000 °C at all quantiles with `thermal_limit` in 118 of 118 s; S2 -0.125 / 3.0 / 25.6 (tag in
  7 of 44 s of the version 6 labels); every other scenario above 17 °C at q05.
- Recommendation: keep 2.0 °C. The only scenario at the limit is tagged in every second.

### Not informed by S1-S7

MEDIA_VIDEO_CODEC_BUSY (4K60 video, PA-1), LOW_COVERAGE_CUTOFF, the NET ramp, the CPU_1T ramp and its weight, the
MEM_BW rules (process rows are not exported), the encoder, stutter and x3d tags.

## 5. Actions

1. #84, #83, #79 and #80 as listed in PROGRESS.md; each fixes a finding above and each changes the signals that
   P2, P6 and the GPU power tags depend on. Run B starts after #83 and #84, otherwise it repeats S4 and S4c failures.
2. Proposed, to number: automatic trim rule in the scenario flow (M10A-F05); re-export S2 with the installed
   `perfy.exe` (M10A-F06); record or move the first S5 run (M10A-F07).
3. Re-run the calibration (`cargo xtask calibrate`) after items 1 and 2 and read the new intervals; change a threshold
   only by a reviewed commit with run B's evidence.

## 6. What run B must repeat

Run B is the acceptance run: it must match run A within 10 points on every label share present in 5 % of seconds
(`cargo xtask calibrate --accept`). Run B repeats all of S1-S7 (nine result files with S3a, S3b, S4c), with these
changes:

- **S1, S6**: as in run A. S6 needs the same cap (Q2).
- **S2**: a build of at least 2 min, or a second build of the workspace in the same window, so that the compile phase
  dominates the share; the export from the installed `perfy.exe`; optionally time the build apart from Perfy to confirm
  that 42 s is a cold build. Keep the S2 expectation text until the answer to Q1.
- **S3a and S3b**: start the window after the scene runs, or use the automatic trim of M10A-F05; keep at least 60 s of
  frame data in each. S3b's CAPPED share is 2.9 points over the line, so a second sample matters.
- **S4 and S4c**: a model and context whose use of dedicated memory plus shared memory exceeds 16 GiB (the run of
  09:52Z used 13.9 GB), a long answer that lasts at least 60 s, and the same model for S4c; load the model after the
  start mark if Q3 is accepted. Run after #83 and #84.
- **S5**: the same stress mode as the later run A; record why the first run behaved differently.
- **S7**: unchanged. Add a moderate CPU load (for example, half the threads) as the negative that P8 and P9 lack.
- Record the room temperature and the fan setting for S7, so that a different thermal state is visible.

## 7. Open questions

Q1. **S2 expectation.** Options: (a) keep both expectations and repeat S2 with a longer build in run B; (b) read "CPU_ALL
or CPU_1T" as the pass condition (CPU_ALL plus CPU_1T = 26 of 42 active seconds, 61.9 %, which passes by 1.9 points);
(c) lower the 60 % share. The DISK expectation (16.7 %, the first 7 s of the window, probably the start of cargo and the
new target folder; unverified) fails under all three. Recommendation: (a). The build is a single 42 s sample, the
testing.md text already allows CPU_1T during linking, and the share should not be changed after one run.

Q2. **S6 and the SMR cliff.** Options: (a) accept that the cliff did not appear within 60 GiB and keep P12 provisional;
(b) the user approves a larger write cap for one more run (at about 100 MiB/s, each extra 60 GiB takes about 10 min). Recommendation: (a). The disk is not known to be SMR, and
the write cap is the user's decision.

Q3. **S4 window design.** Options: (a) as now, press Enter when tokens stream; (b) press Enter, then load the model, so
the growth of shared memory falls inside the window and P6 gets evidence. Recommendation: (b) for S4 and S4c, with the
generation of at least 60 s, since without growth P6 cannot be calibrated.

Q4. **S7 premise.** The power-limit tag was required while the CPU was thermally limited. Options: (a) keep the
expectation and record that this machine under this cooling cannot demonstrate it; (b) accept `thermal_limit` as
the label for S7 (changes the plan); (c) find a stress or a cooling setting where PPT binds first. Recommendation: (a), with (c) tried only
if the user wants a power-limit scenario (docs/hardware/capabilities.md: PPT range 46.1 to 198.7 W against a 200 W limit, but Tctl load mean 93.7 °C against the 95 °C cHTC limit, so M0b already showed that temperature binds).

## 8. Limits of a single-machine calibration

- One machine, one run per scenario, one day (S2 ten days earlier on an earlier build), one operator who also trimmed
  the windows. The proposal's intervals are quantile bounds of one sample each; several are one or two seconds wide.
- Relative rules carry over: the ordering of scenarios (a vsync-capped benchmark has a lower GPU busy ratio than an
  uncapped one; an idle desktop has u below a build's), the ramps defined over a capacity (u_core, commit over limit,
  rb, VRAM over its size, margin to a limit), and the logic of the label rules.
- Absolute values of this machine do not carry over: PPT limit (200 W), GPU board limit (304 W), 16 GiB VRAM (the
  `--vram-gib` default), Tctl limit and cooling, 32 logical processors, the HDD's 100 MiB/s, page-in rates, background
  activity of this installation. P8, P9, P10, P12 and P13 are of this kind and need other machines before they leave
  provisional.
- The classifier is also under test: three of the failures come from it (M10A-F01 to F03), so run A measures the
  scenarios and the classifier together. Fix the classifier before reading the thresholds as final.
- Short samples: S4 (21 s), S3a (50 s), S3b (59 s), S2 (44 s) carry weak evidence; their shares may move by more than
  the 10 points run B allows.
