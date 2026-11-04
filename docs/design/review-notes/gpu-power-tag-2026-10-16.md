# GPU power tag never fires

The GPU `power` tag cannot be set from board power on any machine: no cap is learned, measured or looked up, so the
classifier compares board power with a cap of 0 W (GP-01). The stored board power of the 3DMark run sits at 303-304 W,
which is the stock limit; with the documented prior of 304 W the tag would have held in 52 of the 52 loaded seconds.
The ADL throttle status does not help, because RDNA 4 does not offer it (GP-03). Recommendation: read the cap from
ADLX manual power tuning (read only) with a per-model prior as fallback (option C, section 5).

Status: GP-01, GP-04 and GP-06 fixed by #79 (2026-10-19: the agent's measured limits, the per-model priors,
BC-2515); GP-02 and GP-03 closed by the design text (nothing is learned; RDNA 4 offers no throttle status); GP-05
needed no change; GP-07 accepted (per-second rule kept, nothing learned from maxima; see GP-07). The advice item of
section 6 is built as `GAME.gpupower` and `VR.gpupower` (#80, 2026-11-01): wording W2 with the rollback sentence of
W3, information only, the classifier's confidence without the Medium cap in GAME (advisor.md §6.2), and no
`words.rs` exception (none is needed).

As of: 2026-10-16 (data window 2026-10-10T00:00:00Z to 2026-10-16T10:50Z; code at commit fd5b76cc)

## 1. Scope and method

- Code read: `crates/perfy-analyze` (`tags.rs`, `score.rs`, `mapper.rs`, `inventory.rs`, `signals.rs`, `pipeline.rs`),
  `crates/perfy-gpu-amd` (`adlx.rs`, `adl.rs`, `monitor.rs`), `crates/perfy-agent/src/gpu.rs`; docs
  `docs/design/analytics.md`, `docs/hardware/capabilities.md` §6; the ADLX SDK headers in the cargo checkout of
  `amd-adlx` (rev 6c16577, `SDK/Include/IGPUManualPowerTuning.h`, `IGPUTuning.h`).
- Data: `"C:\Program Files\Perfy\perfy.exe" export --metric gpu.power.board` for each UTC day 2026-10-10 to 2026-10-16
  (432 297 samples, adapter `gpu/1002:7550`, source `adlx`), analysed in a scratchpad script; no build, test or
  elevated step was run.
- Third-party figures come from one web search on 2026-10-16 (section 6) and are marked unverified.

## 2. Findings

### GP-01 The GPU power cap is always 0 W in the live classifier (Major)

- Status: fixed (#79, 2026-10-19; BC-2515, `the_live_path_tags_a_gpu_at_its_power_or_hotspot_limit`)
- Location: `crates/perfy-analyze/src/mapper.rs:636` (`power_cap_w: 0.0`), consumed at `tags.rs:855-861` and
  `score.rs:737-740`; documented as missing at `mapper.rs:593-594` and `docs/design/analytics.md:134`.
- Finding: the `Tag::Power` condition is `cap > 0.0 && p >= 0.97 * cap` (`tags.rs:860`). The live inventory is built by
  `Mapper::inventory`, which sets `power_cap_w` to 0.0 for every GPU. The condition is therefore false whatever the
  board power. The 304 W value exists only in the synthetic test inventory (`inventory.rs:220`, `power_cap_w: 304.0`)
  and in the golden fixtures. The doc comment on the field (`inventory.rs:130`, "learned, else the prior") and
  `analytics.md:303` ("learned cap (prior 304 W)") describe behaviour that does not exist.
- Evidence: grep of `power_cap` over `crates` finds one writer outside tests (`mapper.rs:636`, constant 0.0) and no
  learning code. The stored window 2026-10-16T08:46:15Z to 08:47:10Z (56 s): 4 idle seconds (32-37 W), then 52 s at
  303-304 W except one first second at 323 W. Against 0.97 x 304 W = 294.9 W, 52 of 52 loaded seconds qualify. Measured
  with `perfy export`, 2026-10-16.
- Impact: `power` never holds on a GPU-bound second. Consequences: no `power` tag on Explain and the timeline; the GPU
  score's corroborator (`score.rs:739`) never counts; the AI rule `generate && Tag::Power` (`ai.rs:134`) never takes
  that branch. Wrong result under a particular workload (any GPU-bound load at the limit).
- Fix or acceptance: section 5.
- Regression test: to add, a live-path test that builds the inventory with `Mapper::inventory` and asserts a non-zero
  cap for the discrete GPU (default tier). Bug class: a field that the doc says is filled and the live path leaves at
  its placeholder (new class, proposed BC-nn: "documented input not wired in the live mapper").

### GP-02 No cap is learned, and a learning rule based on peaks would learn the wrong value (Major)

- Status: closed (#79: nothing is learned; analytics.md §6 says so)
- Location: none (no code); design text `docs/design/analytics.md:303`.
- Finding: the design says "learned cap" but defines no rule, window or storage. The stored data shows why a peak rule
  is wrong on this machine: board power exceeds the sensor range (0-334 W, `capabilities.md` §6) in 531 of 432 297
  samples (0.12 %), up to 519 W.
- Evidence (daily maximum, p99.9, p99, mode among samples of 250-334 W; samples in W, 1 Hz, as of 2026-10-16):

  | UTC day | samples | max | p99.9 | p99 | mode (1 W bin) | samples above 334 W |
  |---|---|---|---|---|---|---|
  | 2026-10-10 | 77 930 | 431 | 309 | 304 | 304 | 14 |
  | 2026-10-11 | 52 079 | 371 | 313 | 305 | 303 | 2 |
  | 2026-10-12 | 57 943 | 457 | 333 | 307 | 303 | 54 |
  | 2026-10-13 | 86 304 | 447 | 372 | 309 | 303 | 185 |
  | 2026-10-14 | 64 280 | 519 | 382 | 315 | 303 | 218 |
  | 2026-10-15 | 61 937 | 474 | 330 | 305 | 304 | 58 |
  | 2026-10-16 (to 10:50Z) | 31 824 | 323 | 304 | 36 | 304 | 0 |

  Over the 7 days the 1 W histogram of samples between 250 and 334 W peaks at 303 W (12 465 samples) and 304 W
  (10 868 samples), 305 W has 4 129, 302 W has 7 784.
- Impact: a cap learned as the maximum or as p99.9 would be 323-519 W (daily), and the tag would not fire at 304 W.
  The plateau (mode) is stable at 303-304 W on every day. A rule that learns the mode without a floor would learn a low
  value on a card that is GPU-bound but below its limit (for example a memory-bound load), and then tag it wrongly.
- Inferred effective cap on this machine: 304 W (mode 303-304 W on 7 of 7 days; equals the documented stock total board
  power; no sign of a user-raised limit in the data).
- Fix or acceptance: section 5.

### GP-03 The ADL throttle status is not read, and RDNA 4 does not offer it (Major)

- Status: closed (#79: analytics.md §6 reworded; the throttle fields stay unread)
- Location: `signals.rs:189` (`power_throttle: Option<bool>`), `tags.rs:861`; the mapper never sets it
  (`mapper.rs:1393-1411` uses `..GpuSignals::default()`); the only constructor that sets a value is the test helper
  (`tests/common/mod.rs:136`, `None`).
- Finding: `power_throttle` and `thermal_throttle` are always `None`. Even if wired, the RX 9070 does not support
  `ADL_PMLOG_THROTTLER_STATUS` (35) or `THROTTLE_PERCENTAGE_POWER` (55): the ADL PMLog dump of 2026-10-04 lists "no" for
  both (`capabilities.md` §6, table "THROTTLER_STATUS (35), THROTTLE_PERCENTAGE_* (52-57)"), and the `hw` test
  `hw_adl_opens_and_reads_the_memory_activity` asserts `!supported.contains(&35)` (`monitor.rs:386`). The PMLog
  `SMART_POWERSHIFT_*` and `SS*_POWERLIMIT` sensors (38, 39, 46-49) are supported and read 0 at idle; their values under
  load were not measured.
- Evidence: `capabilities.md:266-267` (conclusion: "the `power` and `thermal` tags stay on the board-power and hotspot
  rules"). During the window no throttle value exists, so none was stored or could be shown.
- Impact: the "refines it when available" clause of `analytics.md:303` never applies on this GPU; the board-power rule
  is the only path.
- Fix or acceptance: reword the design (section 5); optionally measure `SSTOTAL_POWERLIMIT` (47) under load.

### GP-04 The sibling `thermal` tag has the same defect (Major)

- Status: fixed (#79, 2026-10-19; same test)
- Location: `tags.rs:867-873`; `hotspot_limit_c` is read only there and set in no live path (the mapper leaves it
  `None`; `tests/common/mod.rs:134` sets 110.0).
- Finding: `hot` needs `hotspot_limit_c`, which is never set, and `thermal_throttle`, which is `None`. The GPU `thermal`
  tag cannot fire either. In the window the hotspot was 83-85 degC against an ADLX range limit of 110 degC
  (`capabilities.md` §6), so the tag would not have held there anyway (110 - 3 = 107 degC), but a GPU at its thermal
  limit would not be tagged.
- Impact: same class as GP-01 for thermal limits. Wrong result under a particular workload.
- Fix or acceptance: the class search for GP-01 covers it; the hotspot limit can come from the same per-model table or
  the ADLX hotspot range maximum (110 degC, measured 2026-10-04).

### GP-05 Gating: the tag is not CPU-gated, but it is kept only on a GPU-limited second (Info)

- Status: not a cause here
- Location: `tags.rs:851-866` (no `cpu_gate`, no GPU-ON test for `Power`; `VramBw` has `ti.gpu_on`),
  `pipeline.rs:1337-1371` (`resource_tags`: `Power` belongs to `ResourceKind::Gpu` only), `score.rs:28-32`
  (`scored_gpu`: discrete GPUs only).
- Finding: the `power` condition runs on every second for every scored (discrete) GPU. The stored tag set of an episode
  then keeps `power` only when the episode's resource is GPU. At 98-100 % GPU load in 3DMark the GPU is the limiter,
  so the gate would pass once the cap exists. The CPU_ALL-style gate (`cpu_gate`) does not apply to GPU tags.
- Evidence: code references above. The window's stored tag set (bit 8 only, the `BgSpinner` tag, `label.rs:103`)
  matches: no GPU tag was possible.
- Impact: none beyond GP-01.

### GP-06 ADLX exposes the power limit read-only, as a percentage, not in watts (Minor, opportunity)

- Status: fixed (probed 0d3c1c60, read by the agent dc310e7d; #79)
- Location: not used in `crates/perfy-gpu-amd`; documented in the SDK headers (`IGPUManualPowerTuning.h`,
  `IGPUTuning.h`).
- Finding: `IADLXGPUTuningServices::IsSupportedManualPowerTuning` and `GetManualPowerTuning` return
  `IADLXManualPowerTuning` with `GetPowerLimitRange` (min, max, step in %) and `GetPowerLimit` (current value in %);
  `IADLXManualPowerTuning1` adds `GetPowerLimitDefault` (in %). All are getters; the same vtable also holds
  `SetPowerLimit`, `SetTDCLimit`, which must never be called. The values are percentages of the default limit, not
  watts. The watt value of the default comes from elsewhere: the ADLX `GPUTotalBoardPower` range is 0-334 W on this card
  (`capabilities.md:216`), and 334 W is 1.10 x 304 W, which matches a third-party description of the reference card's
  tunable range as 213 W to 334 W (-30 % to +10 %; section 6, unverified). Inference: sensor range maximum / (1 + maximum
  slider % / 100) gives the default limit (304 W), and x (1 + current % / 100) gives the current limit. This holds on
  this card only if the sensor range tracks the maximum slider value; it is not verified for other cards.
- Evidence: SDK headers (read 2026-10-16); `capabilities.md` §6 table (range 0-334 measured 2026-10-04); the mode of
  303-304 W in GP-02 agrees with the inferred 304 W default.
- Impact: a measured cap follows a slider change at once, where a learned cap would lag and a fixed prior would be
  wrong (at +10 % the cap is 334 W, and 0.97 x 304 W = 294.9 W would tag every second of a game that merely draws
  300 W).
- Fix or acceptance: option C. Needs the agent change reviewed (new vtable calls in the user-session agent; no elevation,
  no write; AGENTS.md section 6 for the diff review and the `amd-adlx` allow-list in section 7).

### GP-07 Board power spikes above the sensor range are stored unfiltered (Minor)

- Status: accepted (#79, 2026-10-19): the fix text's first two parts hold (no cap is learned, so maxima are never
  used; the rule stays per second). The optional 2-of-3 filter is not added: a spike above the cap is above the
  limit for that second, and storing raw readings is the store's rule. Revisit if Explain shows single-second `power`
  tags outside GPU-bound episodes
- Location: `mapper.rs:1408` (`filter(|w| *w >= 0.0)` only); `crates/perfy-agent/src/gpu.rs:681-697` (`range_of` is
  used by the `hw` test only); catalogue range 0-3000 W (`crates/perfy-model/src/metrics.rs:591`).
- Finding: 531 samples between 2026-10-10 and 2026-10-15 exceed 334 W (maximum 519 W, 31 above 400 W on 2026-10-14).
  They are either real transient excursions or sensor artefacts; the data does not tell which. A rule that compares
  board power with a cap uses them unchanged.
- Impact: a one-second spike can set the `power` tag for that second once a cap exists. Minor, because the condition
  is per second and spikes are 0.12 % of samples; it also makes a peak-based learning rule unusable (GP-02).
- Fix or acceptance: do not learn from maxima; keep the per-second rule; optionally require 2 of the last 3 seconds.

## 3. What the tag would have said, from the stored data

With a cap of 304 W (0.97 x 304 = 294.88 W), the 7-day export has 63 779 seconds at or above 294.88 W and at most
334 W (14.8 % of 432 297 samples, about 17.7 h), counted regardless of GPU load, so the figure is an upper bound for
the tag. In the window of the question, 52 of 52 loaded seconds qualify. Method: Python over the daily exports,
2026-10-16.

## 4. Open facts that were not measured

- Whether this machine's ADLX answers `IsSupportedManualPowerTuning` and what `GetPowerLimit`,
  `GetPowerLimitRange` and `GetPowerLimitDefault` return (not probed: a probe needs a build, which the benchmark runs
  ruled out today). Unknown.
- Whether the Radeon Software slider on this machine is at its default (0 %). The data suggests so (cap plateau
  303-304 W), not a measurement of the setting.
- Whether PMLog `SSTOTAL_POWERLIMIT` (47) carries a value under load. Unknown.
- Partner-card limits (330-340 W) come from third-party pages; unverified.

## 5. Options

| Option | Description | Strength | Weakness |
|---|---|---|---|
| A | Per-model prior in the inventory: a small table keyed by PCI device id (7550: 304 W), 0 for unknown models (no tag) | Simple, testable, no new hardware call | Wrong for partner cards with a higher stock limit and after any slider change; the mapper holds no device id today beyond `facts.gpus` |
| B | Learn the cap from stored data: mode of 1 W bins of board power among seconds with GPU 3D util >= 95 %, over 7 days, bins with >= 300 s, with the A prior as a floor | Follows any card without new calls | Lags a slider change by days; needs storage of the histogram; wrong on a card that never reaches its limit; peaks and p99.9 are unusable (GP-02) |
| C | Measure: read `IADLXManualPowerTuning` (range, current, default in %) and the board power sensor range in the agent, publish the cap in W as a fact (read only, `Set*` never called), A as fallback when unsupported | Follows the slider at once; no learning period; shows the user's setting on Sensors & coverage | New agent code needing a diff review; the % to W conversion rests on the sensor-range inference (GP-06) and must be probed once on this machine; other cards unverified |
| D | Do nothing; remove the tag from the design | No work | The classifier loses its GPU-at-limit signal |

Recommendation: **C, with A as the fallback** and the design text corrected (no "learned cap"; no throttle-status
refinement on RDNA 4). Steps, each a separate item for the user to pick by number:

1. GP-R1: probe once, read only, with a new example in `perfy-gpu-amd` (as `adl_dump`), on this machine: support,
   range, current and default of manual power tuning; confirm 304 W from 334 W / 1.10.
2. GP-R2: fact `gpu.power.cap` (W, with source `adlx-tuning` or `table`) from the agent, with fault tests (unsupported,
   error, garbage, absent) per AGENTS.md section 15; `Mapper::inventory` reads it; unknown cap gives no tag and a line
   on Sensors & coverage.
3. GP-R3: add `hotspot_limit_c` from the same path (GP-04) and the live-path non-regression test (GP-01).
4. GP-R4: correct `analytics.md` §3.1, §6 and `inventory.rs:130`.

The A-only variant (GP-R2 without the probe) is a one-commit stopgap if the user wants the tag before the review.

## 6. Advice item for a GPU at its power limit: what it can truthfully say

No Advice rule uses the GPU `power` tag today (grep of `crates/perfy-analyze/src/advice`: none). The text below is for
a future item; it gives no value to type (the SETTINGS check of `advice/words.rs:117-140` forbids numbers for the words
"power limit", "voltage", "offset"; the item will need the exception that the GPU wording uses, reviewed like N3V-F07).

What is true and can be said (sources dated 2026-10-16, section on figures below):

- The graphics card spent X % of the GPU-limited gaming time at its board power limit (evidence: seconds, sessions,
  the cap and how it was obtained).
- In AMD Software (Performance, Tuning) the card has a power limit slider. On the reference RX 9070 it adjusts the
  limit from about -30 % to +10 % of the default (third-party figure: 213 W to 334 W, unverified). It is a setting
  of the card, not of Perfy.
- Raising it lets the card hold higher clocks under load, and it raises power draw, heat and fan noise in proportion.
  The hotspot temperature in the window was 83-85 degC (limit 110 degC), so the margin exists, but the cooler's noise
  is the user's judgement.
- It is the user's decision; Perfy does not change it and shows the measured before and after.
- A card with a higher factory limit (partner models are rated roughly 330-340 W, third-party, unverified) gains this
  headroom without a slider change; the same load there draws more power.

Expected effect, as a ceiling and not a promise (estimated): the one review that gave a figure measured about
+100 MHz of clock at +10 % power on a 330 W partner card, about 3-4 % of a 2600 MHz clock; frame rate gains scale
less than clock, so a ceiling of about 1-3 % fps is a reasonable estimate. No source found that measures fps for +10 %
alone; the estimate is inferred, not measured. A synthetic score gain of 7.7 % was reported for a 340 W card with the
slider at maximum plus clock and voltage changes, so it overstates the slider alone.

Options for the wording (pick one):

| Option | Text outline | Note |
|---|---|---|
| W1 | Observation only: "The card was at its board power limit for X % of GPU-limited time." No suggestion | Safest, no advice effect |
| W2 | Observation plus the slider: names the slider in AMD Software, says it raises heat and noise, gives the gain ceiling as 1-3 % (estimated) | Recommended: factual, no number to type, the ceiling is labelled |
| W3 | W2 plus a cooler/noise precondition and rollback: "if the fans become too loud, return the slider to its default" | Longest; adds rollback per report-style.md §5 |

Recommendation for the wording: W2 with the rollback sentence of W3 (one sentence), confidence Medium, and the item
only after the free fixes and the evidence minimum of report-style.md §5 (GAME >= 3 sessions / 3 h).

Sources (retrieved 2026-10-16, third-party, unverified):
[ASRock RX 9070 Taichi OC review (340 W stock, 7.7 % Time Spy)](https://www.ocinside.de/review/asrock_rx_9070_xt_taichi/5/),
[Tuning Gigabyte RX 9070 in AMD Software (330 W to 363 W, about +100 MHz)](https://www.hwcooling.net/en/tuning-gigabyte-radeon-rx-9070-xt-performance-in-amd-software/7/).

## 7. Actions

1. GP-R1 to GP-R4 (section 5), subject to the user's pick of option A, B, C or D.
2. W1, W2 or W3 for the Advice wording, after GP-R2 delivers a cap.
3. Add the new bug class "documented input not wired in the live mapper" to `docs/dev/bug-classes.md` and search the
   other `Inventory` and `*Signals` fields for the same placeholder (the `rated_bytes_per_s`, `learned_p999_bps`,
   `pagefile` placeholders of `mapper.rs:653-665` are the same class and documented as missing in `analytics.md`
   §3.1).

## 8. Open questions

1. Which option, A, B, C or D? Recommendation: C with A as fallback.
2. Is the stopgap (A only, one commit) wanted before the review of C? Recommendation: yes only if the tag is needed for
   run B of the calibration; otherwise go straight to C.
3. Which advice wording, W1, W2 or W3? Recommendation: W2 with the rollback sentence.
