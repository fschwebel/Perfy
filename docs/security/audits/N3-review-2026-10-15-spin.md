# N3 review, 2026-10-15: SPIN-CAP (DEC-150)

Read-only review of `git diff fac52037..b8630c07` (43d8a5e7, cad0f53f, b8630c07): the spin-waiting frame limiter
rule (`CAPPED_SPIN`, `SpinWindow`), CLASSIFIER_VERSION 5, `frame.dropped` in the mapper and the GAME.display minimum
gain. No panic path on stored or OS data was found, and online and offline labels are deterministic. Result: two
Medium findings (wrong advice when GPU busy is missing; residual CPU_1T share of a capped game), four Low, four Info.

Status: done, 2026-10-15; review of `main` at b8630c07. Nothing was built, run or edited. Findings are inferred from
the code unless marked otherwise. Severity uses the scale the review was asked for (High, Medium, Low, Info); High and
Medium correspond to Major and Minor-with-wrong-advice in [report-style.md](../../dev/report-style.md#6-findings-and-severity).

## 1. Scope and method

| Area | Files |
|---|---|
| Rule | `crates/perfy-analyze/src/label.rs` (`SpinWindow`, `spin_target`, `spin_headroom`, `frame_verdict`) |
| Pipeline | `crates/perfy-analyze/src/pipeline.rs` (state, gap and IDLE resets, reason order, headroom) |
| Inputs | `mapper.rs` (`frame.dropped`), `score.rs` (`FrameView::dropped`), `signals.rs`, `synth.rs` |
| Version | `record.rs` (v5), `crates/perfy-collector/src/compare_cmd.rs` (`LABEL_CHANGES`) |
| Advice | `crates/perfy-analyze/src/advice/workload_rules.rs` (`DISPLAY_GAIN_MIN`, `display_near_card_limit`) |
| Texts | `explain.rs`, `crates/perfy/src/ui/glossary.rs`, `CHANGELOG.md`, goldens |
| Specification | DEC-150 (docs/decisions.md), analytics.md §7.2 and §11.1, advisor.md GAME.display |

Method: diff read in full, with the surrounding code (`capped_test`, `FrameView::from_input`, `engine.rs`,
`recompute::WARM_UP_SECONDS`, `workload_cmd::headroom`, the property battery in `tests/properties.rs`).

## 2. Checks

| Check | Result |
|---|---|
| No panic on stored or OS data (AGENTS.md §15) | Yes. `FrameView::from_input` keeps only a finite F > 0 (score.rs:300); `dropped` is finite and ≥ 0 (score.rs:316, mapper.rs:1449). `spin_target` drops a non-finite or non-positive refresh (label.rs:539-541). `nearest_rank` clamps the rank to 1..=max(n, 1) and reads with `get` (label.rs:551-555). Divisions are by F > 0, a filtered fps > 0, a filtered refresh or a constant cap; f64 arithmetic cannot panic. No `unwrap`, `expect` or indexing in shipped code. |
| NaN, infinities, zero refresh, zero frame time | Zero or NaN F: no `FrameView`, the run is reset. Zero, NaN or infinite refresh: only the common caps are targets. Infinite `dropped`: filtered. `1000 / f` for a subnormal F gives +inf and `d / inf = 0`: no panic. |
| Determinism, online and offline | The run lives in `Classifier` and is cleared by `handle_gap` (pipeline.rs:382), by `idle_second` (pipeline.rs:735) and by a second without usable frames (label.rs:576-579); engine restarts on new facts or configuration rebuild it in both paths (engine.rs). Explain's 300 s warm-up (`recompute::WARM_UP_SECONDS`) covers the 10 s run. Sorting uses `total_cmp`. |
| Append-only codes | `CAPPED_SPIN = 9` appended; `from_code(10)` is `None` (label.rs tests). No new tag code. Readers decode with `LabelReason::from_code`, so an older window shows "Capped" without a reason. |
| `compare_cmd.rs` | Row `(5, &[Workload::Game])` is correct: the rule needs usable frame data, which exists only for GAME; the headroom change is not read by Compare. |
| Thresholds against analytics.md §7.2 | ±1.5 % pin, ±6 % p10/p90 (nearest rank), C / F ≥ 0.9, dropped ≤ 2 % (no check without the series), run of 10 s, 8 of 10 pinned for the same target, caps 30-240 fps plus the refresh, quantised-but-limited left to the quantisation rule: all as specified. |
| Headroom | `1 - GPU busy / F` without the HAGS bias, clamped to 0..1 (label.rs:622-626); 14.4 / 16.7 gives 0.138. See F01. |
| Gain 1.10 | `gpu_gain < DISPLAY_GAIN_MIN` (workload_rules.rs:1224) with the gain capped at 2; the median headroom is finite (workload_cmd.rs:647). Only spin seconds can reach it: the vsync rule implies H ≥ 0.15 and the app rule H ≥ 0.2. |

## 3. Findings

### N3S-F01 A spin-capped second without GPU busy stores the CPU's spin as headroom (Medium)

- Status: fixed (4c9f6ce7)
- Location: `crates/perfy-analyze/src/pipeline.rs:437-442`, `crates/perfy-analyze/src/label.rs:622-626`,
  `crates/perfy-analyze/src/explain.rs:367`, `crates/perfy-analyze/src/advice/workload_rules.rs:1067`
- Finding: the spin rule needs CPU busy only. When `frame.gpu.busy` is missing, `spin_headroom` returns `None` and
  the second keeps the generic `H = 1 - max(G, C) / F` of `capped_test`, which is `1 - C / F` (about 0.01 with the
  evidence values): the busy time of the spin that DEC-150 says is not work.
- Failure scenario: a GPU or PresentMon build that reports CPU busy but no GPU busy, with a spin-waiting 60 fps
  limiter. The seconds become `CAPPED_SPIN` with H ≈ 0.01; the GAME.display median gives a gain below 1.10 and
  `display_near_card_limit` writes "the graphics card was busy for about 99 % of each frame: it is close to its own
  limit" and "Nothing to change". GPU busy was not measured, so both sentences are unfounded (BC-1150 again, in the
  fallback). The Explain line also says "H from GPU busy".
- Suggested fix: in a spin second, set `capped.headroom = spin_headroom(fv)` unconditionally, so it is `None`
  without GPU busy; the GAME.display rule then takes its existing "not measured" branch. Print "H not measured
  (no GPU busy)" in Explain in that case. Regression test: spin seconds with `gpu_busy_ms: None` store no headroom.

### N3S-F02 Excursion seconds and run starts keep CPU_1T and can reach the GAME.cpu1t share (Medium)

- Status: fixed (7fee554c; option 1, user choice 2026-10-15)
- Location: `crates/perfy-analyze/src/label.rs:593-616`; `crates/perfy-analyze/src/advice/workload_rules.rs:76`
  (`CPU_1T_SHARE = 0.20`); analytics.md §7.2 ("the excursion seconds ... keep their own label")
- Finding: only a second whose own F is pinned gets `CAPPED_SPIN`. An excursion second (F within the 6 % spread but
  outside 1.5 %) has `C / F ≈ 0.99` and `G / F ≈ 0.82 > FRAME_FREE`, so no frame verdict excludes CPU_1T, and it is
  labelled CPU_1T. So are the first 9 s of every run, and a run restarts after every second without usable frames
  (a PresentMon gap, a workload flicker, a loading screen without presents).
- Failure scenario: the rule accepts up to 2 excursions in every 10 s window, so a capped game can have up to 20 %
  excursion seconds while staying capped; with the run restarts added, the CPU_1T share can reach
  `CPU_1T_SHARE = 0.20`, and GAME.cpu1t ("Main thread limits the game") is advised for a game that is held by its
  limiter. F10d measures 15.2 % CPU_1T (396 of 2597 s, comment in `tests/game_spin_cap.rs:101`), with 3 excursions
  per 20 s; the evidence's p90 of 17.6 ms means at least 10 % of its seconds were excursions.
- Suggested fix (options; recommendation first): (1) while the run holds (the target, ≥ 8 pinned and the spread
  check pass), give the excursion seconds within the spread the capped frame verdict too, so that CPU and dGPU are
  excluded, but not the `CAPPED_SPIN` reason; (2) keep the labels and make GAME.cpu1t discount CPU_1T seconds that
  fall inside spin runs; (3) accept, and record the residual share in analytics.md §7.2. Either change needs the
  user's decision, since the specification says the excursions keep their own label.

### N3S-F03 The spin rule is not gated on the other CAPPED rules (Low)

- Status: fixed (5a3bfcaf)
- Location: `crates/perfy-analyze/src/label.rs:593-597`, `crates/perfy-analyze/src/pipeline.rs:436-442`
- Finding: analytics.md §7.2 requires "neither rule above holds", but `SpinWindow::step` does not check
  `capped.vsync` or `capped.app`. The vsync rule cannot hold together with C / F ≥ 0.9 at F ≈ T, but the app rule
  can on inconsistent data (CPU wait / F ≥ 0.25 and C / F ≥ 0.9, so busy plus wait exceeds F).
- Failure scenario: such a second is labelled `CAPPED_APP` (the reason order in pipeline.rs:551-556 is correct), but
  its stored headroom is replaced by the spin headroom, and Explain prints both the app-limiter verdict and the
  spin line.
- Suggested fix: return `None` from `step` when `capped.vsync || capped.app`, and add a unit test with both
  conditions set.

### N3S-F04 The fault battery does not reach the spin rule (Low)

- Status: fixed (5d0d6d12)
- Location: `crates/perfy-analyze/tests/properties.rs:385-394`; `crates/perfy-analyze/src/label.rs` tests
- Finding: AGENTS.md §15 asks for fault tests of a new input. The property battery randomises frame fields per
  second but not `dropped` or the display refresh, and independent random seconds almost never form a 10 s pinned
  run, so the evaluation path (target, sort, nearest rank, spread) is exercised only by the fixed unit tests. The
  code is panic-free on reading (section 2); the gap is in proof, not in behaviour.
- Failure scenario: a later change to `SpinWindow` (for example indexing the sorted run) introduces a panic on a
  NaN or zero input that no test reaches.
- Suggested fix: add `dropped` and `display.refresh_hz` (0, NaN, ±inf, 1e300) to the battery, and a property that
  drives runs of 10 to 30 pinned seconds with wild values in single fields.

### N3S-F05 GAME.display texts state causes that were not measured (Low)

- Status: fixed (142534e3)
- Location: `crates/perfy-analyze/src/advice/workload_rules.rs:1239-1247`, `:542`, `:1067`
- Finding and scenarios:
  - "held at about N frames per second by its frame cap and the N Hz display" is written for every CAPPED time at
    the refresh, including `CAPPED_VSYNC` time, where no frame cap was detected (golden
    `workload-advice-early-signals.txt` shows it on vsync-like data). Suggested: "by a frame cap or vsync and the
    N Hz display", or name the cap only when the capped time is mostly `CAPPED_SPIN` or `CAPPED_APP`.
  - Below the refresh, "the graphics card could deliver about {min(f × gain, hz)}" states the display's refresh as
    the card's limit when `f × gain > hz`. Suggested: "about X frames per second, up to the display's N Hz".
  - The item title stays "Display refresh limits the frame rate" for `display_near_card_limit` ("Nothing to change",
    the card is close to its limit) and for the cap-below-refresh case ("so the display is not the limit"); title
    and summary contradict each other. Suggested: a title per case, or a neutral "Frame rate is capped".
  - "the graphics card was busy for about 1 - H of each frame" holds only when H comes from GPU busy; the median
    mixes capped kinds where H is `1 - max(G, C) / F`. See also F01.

### N3S-F06 Reason, Explain and changelog wording (Low)

- Status: fixed (f1a91543)
- Location: `crates/perfy/src/ui/glossary.rs:635`, `:777`; `crates/perfy-analyze/src/explain.rs:367`;
  `CHANGELOG.md:8-9`
- Finding and scenarios:
  - "Capped by the game's frame limiter": the rule also matches a driver or overlay limiter that busy-waits, and an
    engine that spins on a vsync present at n = 1 (quantised, not limited, not vsync-capped because C > 0.85 T).
    Suggested: "a frame limiter that keeps the CPU busy" or "spin-waiting frame limiter" (the Explain wording).
    The label "app limiter" next to it also names a limiter, so the two reasons read as the same thing.
  - Explain says "the CPU busy for the whole frame"; the threshold is 90 %. Suggested: "CPU busy ≥ 90 % of the
    frame".
  - CHANGELOG: "suggests a faster display only for 10 % more or above". Suggested: "suggests a higher-refresh
    display only when it would give at least 10 % more frames per second".

### N3S-F07 `.or(fv.g)` in `spin_headroom` is unreachable (Info)

- Status: fixed (5a3bfcaf)
- Location: `crates/perfy-analyze/src/label.rs:624`
- `FrameView::g` is derived from `gpu_busy` (score.rs:310), so it is `Some` only when `gpu_busy` is. The fallback
  documents an intent that cannot occur; remove it or note that it is defensive.

### N3S-F08 DEC-150 names the reason "app limiter" (Info)

- Status: fixed (c79329df)
- Location: docs/decisions.md DEC-150
- DEC-150 says such a second "is CAPPED (app limiter)"; the implementation adds the separate reason `CAPPED_SPIN`
  (code 9), as analytics.md §7.2 and §11.1 describe. A one-line amendment to DEC-150 would keep the log consistent.

### N3S-F09 A 60 fps spin cap with vsync at 120 or 240 Hz stays CPU-limited (Info)

- Status: open (recorded for calibration M10; no change asked)
- Location: `crates/perfy-analyze/src/label.rs:482-485`, `:593-597`
- With vsync reported on, F = 16.7 ms on a 120 Hz display is quantised with n = 2 and C > T, so the quantisation
  rule sets CPU_1T ON with `vsync_quantised` and the spin rule is skipped, as specified ("left to the quantisation
  rule"). Recorded for calibration (M10); no change asked.

### N3S-F10 Display rule behaviour change for vsync and app-limiter time (Info)

- Status: open (intended by DEC-150; no change asked)
- Location: `crates/perfy-analyze/src/advice/workload_rules.rs:1206-1236`
- Before, a median H below 0.3 gave no GAME.display item; now H from 0.091 (gain 1.10) gives the display purchase
  or the cap step. This applies to `CAPPED_VSYNC` and `CAPPED_APP` time as well (H 0.15 to 0.3), as advisor.md now
  states. Intended by DEC-150; noted because it changes advice for data unrelated to spin limiters.

## 4. Actions

1. Fix F01 (headroom `None` without GPU busy in spin seconds) with its regression test.
2. Ask the user to choose an option for F02 (recommendation: option 1).
3. Gate the spin rule on `!vsync && !app` (F03).
4. Extend the fault battery to `dropped`, the refresh and pinned runs (F04).
5. Revise the GAME.display, glossary, Explain and changelog texts (F05, F06).
6. Amend DEC-150 for the separate reason code (F08); remove or comment the unreachable fallback (F07).
