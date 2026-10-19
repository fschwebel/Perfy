# N3 review, 2026-10-15: CPU support classifier and COOLING-REF

Read-only diff review of the classifier and advice-worker changes that run inside the collector service: CPU-SUPPORT
A4-A8 and COOLING-REF on `main` (7998921d, c75f08c4, 2ca63417, 02447d51, c6b042d3, bf0edd7b) and the cool-start
clock commit ada9f703 on `wt/n12-a`. No panic path was found on stored, OS or broker data, state is bounded, and the
online classifier and a full offline recompute give the same tags. Result: three Medium findings (Explain disagrees
with the stored tags inside long all-core runs; DEC-152 part 2 missing on `main`; the learned clock is compared
across loads), nine Low, three Info. The code may run as a service on this machine.

Status: done, 2026-10-15; review of `main` at bf0edd7b and of ada9f703. Nothing in the repository was built, run or
edited. A `git archive` copy of bf0edd7b in the session scratch folder built `perfy-analyze` (debug) and ran its
tests plus six scratch demonstrations (D1-D6, §5); the copy was deleted afterwards. ada9f703 was read, not built.
Fixes: F01, F04-F11, F14 and F15 on `wt/n15-clsfix` (efc11b93..the N3C-F11 commit, 2026-10-15, not integrated);
F02 on `main` by 722fd095; F03 and F12 with another track; the statuses below name the commits.
Severity uses the scale the review was asked for (High, Medium, Low, Info); High and Medium correspond to Major and
Minor-with-wrong-advice in [report-style.md](../../dev/report-style.md#6-findings-and-severity).

## 1. Scope and method

| Area | Files (at bf0edd7b unless stated) |
|---|---|
| Tag codes | `crates/perfy-analyze/src/label.rs` (codes 38-43, `gated_on_cpu_all`), `pipeline.rs` (`resource_tags`) |
| Inputs | `mapper.rs` (group facts, `cpu.vendor`, `cpu.name`, IntelMSR series, `cpu.htc.limit`, `ccd_unparked`), `signals.rs` (`MsrSignals`, `throttle_bits`), `inventory.rs` (`CpuFacts`, `GroupKind`), `score.rs`, `synth.rs` |
| Tag rules | `tags.rs` (`EpisodeClock`, `PlateauState`, `package_temperature`, `thermal_limit`, `clock_deficit`, `probable_power_limit`, `infer_power_limit`, `hybrid_busy`, `ccd_split`, the throttle window) |
| Version | `record.rs` (`CLASSIFIER_VERSION` 6), `crates/perfy-collector/src/compare_cmd.rs` (`LABEL_CHANGES`) |
| Advice | `advice/workload_rules.rs` (X.cooling texts), `crates/perfy-collector/src/workload_cmd.rs` (cross scan clocks; ada9f703: `cool_start_clock`, `learned_clock`, `CrossCount::hour`, `cool_line`) |
| Tests | `tests/cpu_support.rs` (F16-F21, CS-F01), `tests/fixtures.rs`, `tags.rs` and `workload_cmd_tests.rs` unit tests |
| Specification | AGENTS.md §15; [cpu-support.md](../../design/cpu-support.md) §2, §6, §7.1, §8.3; [analytics.md](../../design/analytics.md) §6; DEC-150 to DEC-152 |

Method: each commit's diff read in full with the surrounding code (`recompute.rs`, `timeline::render_explain`,
`pipeline::handle_gap`, `record::StoredLabel`, `advice_cmd::checkpoint`, `ipc/advice_bg.rs` deadline,
[overhead.md](../../dev/overhead.md) §8). `cargo test -p perfy-analyze --locked --offline` on the scratch copy:
all suites pass (lib 453, advice 18, ai_inference 16, cpu_support 7, explain 7, fixtures 31, frame_inputs 5,
game_focus 4, game_lowfps 6, game_spin_cap 8, properties 10, workload_advice 8). ada9f703 sits on 72ccbc2f, whose
`perfy-analyze` and `workload_cmd.rs` match bf0edd7b except `advice/inputs.rs` (2 lines from a later `main` commit).

## 2. Checks

| Check | Result |
|---|---|
| No panic on stored, OS or broker data (AGENTS.md §15) | Yes. No `unwrap`, `expect`, indexing or unchecked integer arithmetic in the added shipped code. `throttle_bits` accepts only a finite whole number in 0 to 2^24 − 1 and masks unknown bits (signals.rs, property test of 20 000 cases). Medians read with `get` and `mid - 1` only for an even count ≥ 2 (`EpisodeClock::reference_mhz` needs ≥ 5 readings; `cooling_median` handles 0). `learned_clock` indexes with `idx.min(n - 1)` for n ≥ 5. `BTreeMap::range(s0..s0 + 10)` never has start > end. Everything else is f64 arithmetic. |
| NaN, infinities, absurd values | NaN and infinities are dropped by `Values::put` and `finite`. Finite absurd values pass: a 0 °C cHTC sets `thermal_limit` (F04, D2); a 0 MHz clock sets `clock_deficit` (F05); a group busy of 1e300 gives an infinite mean that satisfies the `ecore_misplaced` thresholds (no panic). |
| Missing facts | Without EfficiencyClass facts `hybrid_busy` is `None`; without kind facts `ccd_split` is `None`; without `cpu.name` TjMax is `None` and `thermal_limit` needs cHTC (CS-F02 as intended). F16 asserts the first case. |
| Throttle mask | Window of the last 5 ACTIVE seconds, a missing sample counts as no hit; reset at a gap and at IDLE (`evaluate_idle` resets `TagState`). |
| Bounded state | `EpisodeClock.first` ≤ 10 values, plateau window 20, throttle window 5; cross scan clocks per 4 h block plus 15 min, at most 48 scanned hours (`MAX_SCAN_HOURS`), so `CoolingCount` ≤ 3 × 172 800 values; ada9f703 at most 100 runs, one UTC day of points held at a time. |
| Determinism, online and full recompute | Same code path; `handle_gap` resets `TagState` on any tick not exactly 1 s after the previous; IDLE resets it; engine rebuilds on new facts happen in both paths. Explain is not a full recompute: F01. |
| Append-only codes | `EcoreMisplaced` 38 to `Prochot` 43 appended; the label test checks codes and names; `Tags::from_bits` drops unknown bits; `every_tag_survives_the_stored_label_tags_series` covers 43 at the stored resolution; rollups and episode rows keep 64 bits. |
| `CLASSIFIER_VERSION`, `LABEL_CHANGES` | 6, row `(6, &[])` (tags only): correct, as no rule of A6, COOLING-REF or A7 moves a second between workloads. One version for three commits is acceptable because no v6 build has run as a service; the comments omit A7 (F14). |
| Thresholds against cpu-support.md §6.3 | `ecore_misplaced` (.40, 2 ×, ≤ .30, ≥ 50 % P unparked, foreground, ≥ 60 % CPU share, 30 s), `ccd_split_game` (AMD, ≥ 2 kind `ccd`, no V-Cache CCD, every CCD ≥ .25, least ≥ .5 × busiest, 30 s), `pl1_limit` (bit 3 or bit 2 within ± 3 % of PL1), `pl2_limit` (bit 4 or bit 2 at ≥ .97 × PL2), `current_limit` (bit 5), `prochot` (bit 1 with bit 0 clear, not gated), 3 of 5, gate S̃ ≥ .6 for the three limit tags: all as specified. Plateau rule (after 10 s, 20 s, CV ≤ 3 %, clock ≤ .92 × reference, u ≥ .9, temperature < limit − 5 °C when known): as specified. |
| Mutual exclusion with `x3d_misplaced` | `ccd_split_game` excludes parts with a V-Cache CCD. `ecore_misplaced` does not check it (F08). |
| X.cooling texts | SI units with a space (`95 °C`, `4.8 GHz`), the clocks measured, the hot-start limitation stated. Wording issue in ada9f703 (F12). |

## 3. What changes on this machine (9950X3D)

Inferred from the code and the capability readings of [capabilities.md](../../hardware/capabilities.md) §5 batch 3
(Tctl load mean 93.7 °C, `fcHTCLimit` constant 95 °C, RAPL package power 180.7 W mean under load, PPT up to
198.7 W of 200 W). Not measured on the stored data.

| Tag or item | Before (v5) | After (v6) | Expected change |
|---|---|---|---|
| `thermal_limit` | Tctl ≥ 95 − 2 °C for 3 samples (the constant; `cpu.htc.limit` was never mapped) | Tctl against `cpu.htc.limit` (95 °C), else the facts table TjMax of `9950X3D` (95 °C) | None while the SDK reports 95 °C; follows the configured limit if it changes (CS-F02 as intended) |
| `probable_power_limit` | seconds without `cpu.ppt`: RAPL ≥ 194 W (0.97 × 200 W prior) | seconds without `cpu.ppt`: the SDK's PPT limit, else the plateau rule | Few seconds: RAPL averaged 180.7 W under load, and the plateau rule needs Tctl < 90 °C when Tctl is read. With the SDK running nothing changes (the tag is not evaluated while `cpu.ppt` is present) (CS-F01 as intended) |
| `clock_deficit` | never set (`freq_reference_mhz` was never filled) | clock < 0.9 × the median of the first 10 s of the S̃ ≥ .6 run | New tag in long all-core runs whose clock falls by more than 10 %; feeds X.cooling (DEC-152 as intended) |
| X.cooling | silent on stored data | can fire; with ada9f703 also against the learned cool-start clock | New advice item possible; see F03 |
| Codes 38-43 | - | cannot fire: no IntelMSR series, every EfficiencyClass 0 (sensors.md §3), the V-Cache CCD excludes `ccd_split_game` | None |
| Coverage, missing sources | SDK | SDK (vendor AMD), RyzenMasterSdk listed only without `sdk` series | None |

## 4. Findings

### N3C-F01 Explain recomputes the episode clock from its 300 s warm-up, not from the run's start (Medium)

- Status: fixed on `wt/n15-clsfix` (efc11b93), option (a) of question 1 (orchestrator, 2026-10-15): the
  reference is stored as `label.clock.reference` (0.5 MHz, exact for a median of 1 MHz readings); the recompute
  takes it for the run under way when its range begins, and the `clock_deficit` and plateau lines say so; the
  cross scan and the cool-start read use it; the "differs" check compares tags and prints the stored ones.
  Bug class BC-1500; open instances of the class: `smr_cliff` B0 and the AI `offload` and `kv_growth` references
  (Explain now notes their difference). Regression test: the D1 case in `timeline_tests.rs`
- Location: `crates/perfy-analyze/src/tags.rs:350-364` and `:427-440` (episode clock, plateau, `clock_deficit`);
  `crates/perfy-collector/src/recompute.rs:27` (`WARM_UP_SECONDS` 300), `timeline.rs:589` (Explain reads from
  300 s before the second), `timeline.rs:633-636` (the "differs" check compares state, dominant and workload, not
  tags)
- Finding: `EpisodeClock` keeps the median of the first 10 s of the current S̃ ≥ .6 run for the whole run. Explain
  replays only the 300 s before the explained second, so inside a run longer than about 300 s it takes the reference
  from the warm-up's first 10 s. `clock_deficit` and the plateau rule of `probable_power_limit` can then differ
  from the stored label, and the Explain line states "the median of this all-core run's first 10 s" for a value
  that is not.
- Evidence: D1 (§5): a 900 s all-core run at 5400 MHz for 15 s, then 4800 MHz. Stored label at 700 s:
  `clock_deficit` set; Explain on the 300 s before: not set. The full recompute and the online classifier agree.
- Impact: a user who opens Explain on a thermally limited second of a long render, the case X.cooling is about,
  sees no lost clock speed while the timeline shows the tag, without a "differs" note. No effect on stored labels or
  advice.
- Fix: store the episode reference clock (for example a `label.cpu.reference_mhz` series written while the run
  lasts), which Explain and the cross scan then read instead of rebuilding it; or extend Explain's read back to the
  start of the current S̃ ≥ .6 run from the stored `label.score.cpu_all` (capped, for example at 4 h) and say in the
  trace when the run began before the read. Compare the tags in the "differs" check as well. Bug class (new): state
  whose history exceeds the offline replay's warm-up; `smr_cliff` (its 60 s baseline of the write run) is an older
  instance.
- Regression test: an Explain of a second 600 s into an all-core run gives the stored `clock_deficit`.

### N3C-F02 DEC-152 part 2 (learned cool-start clock) is missing on `main` while texts say it exists (Medium)

- Status: addressed on `main` by 722fd095 (ada9f703 integrated); not part of the fix branch
- Location: `crates/perfy-analyze/src/tags.rs:427-428` ("the advice adds a learned cool-start clock"),
  `docs/design/analytics.md:292` ("X.cooling adds a learned cool-start clock"), `crates/perfy-analyze/tests/fixtures.rs:252`
  ("the advice's learned cool-start clock covers it")
- Finding: at bf0edd7b X.cooling counts lost clock speed only against each run's own first 10 s. DEC-152 (2) asks for
  the 90th percentile of the cool starts of 30 days and the reference max(own, learned); no code computes it.
- Impact: a run that starts hot (after a previous run, or in a warm room) shows little or no deficit, so X.cooling
  under-reports on `main`; three texts describe a component that does not exist there.
- Fix: integrate ada9f703 with the fixes of F03 and F12, or, if it is deferred, change the three texts to say the
  cool-start clock is not implemented yet.

### N3C-F03 The learned cool-start clock is compared with seconds of other loads, including measured power limits (Medium)

- Status: open on `main` (722fd095); another track (with N3C-F12)
- Location: ada9f703 `crates/perfy-collector/src/workload_cmd.rs:740-794` (`CrossCount::hour`, `reference =
  own.max(learned)` at :778), `:568` (`learned_clock`)
- Finding: the learned clock is the 90th percentile of the first-10-s clocks of the cool starts of any all-core load
  (a compile, a render, a stress tool). Every `thermal_limit` second is then counted as lost clock speed when its
  clock is below 0.9 × that value, also when a measured power or current limit holds in the same second
  (`ppt_limit`, `tdc_limit`, `edc_limit`, `pl1_limit`, `pl2_limit`, `current_limit`). The per-episode reference of
  02447d51 compared seconds of the same run, so of the same load.
- Evidence: inferred from the code. On this machine all-core loads reach about 95 °C and up to 198.7 W of the 200 W
  PPT (capabilities.md §5 batch 3), so `thermal_limit` and `ppt_limit` can hold together; a lighter load that
  starts cool runs at a higher clock than a heavy vector load at the same temperature *(unverified magnitude)*.
- Impact: X.cooling can say "the cooler could not remove the heat fast enough" and "Check the cooler mounting and
  the thermal paste" for clock that the power limit or the load type cost. Wrong advice under a specific condition.
- Fix: count a second against the learned clock only when no measured power or current limit tag holds in it (fall
  back to its own run reference); optionally learn the cool-start clock per package-power band. Test: a heavy run at
  `ppt_limit` and 95 °C at 4.8 GHz, with cool starts of a light load at 5.4 GHz, is not counted.

### N3C-F04 Temperature limits are not range-checked; a 0 °C cHTC makes every all-core second a thermal limit (Low)

- Status: fixed on `wt/n15-clsfix` (a111a486): `signals::temperature_limit_c` (50-150 °C) for cHTC, the Intel
  limit, TjMax, the GPU hotspot limit, the NVMe WCTEMP and the cool-start read's limits (BC-1501; D2 test)
- Location: `crates/perfy-analyze/src/tags.rs:398-405` (`amd_limit`), `:215-234` (`package_temperature`); ada9f703
  `workload_cmd.rs:683` (limits 0-200 °C accepted)
- Finding: `cpu.htc.limit`, `cpu.temp.limit` and the facts table TjMax are used when finite. DEC-125 stores an
  implausible reading flagged but passes it on, and the mapper does not read the flag.
- Evidence: D2 (§5): Tctl 55 °C with cHTC 0 °C gives `thermal_limit` in 58 of 60 seconds.
- Impact: none on this machine (cHTC constant 95 °C). On a machine whose SDK reports 0 or another placeholder,
  every all-core second becomes a thermal limit and X.cooling advice follows. A 200 °C limit in ada9f703 makes every
  run a cool start.
- Fix: accept a temperature limit only in a plausible range (for example 60-115 °C [P]) and otherwise fall back to
  the next source (cHTC, Intel limit, TjMax, none), with the same range in `tags.rs` and the cool-start read.

### N3C-F05 Clock validity differs between the tag rules, the episode clock and the cross scan (Low)

- Status: fixed on `wt/n15-clsfix` (a111a486): `signals::clock_mhz` (above 0, at most 20 GHz) for the tag
  rules, `EpisodeClock`, the stored reference, the cross scan and the cool-start read (BC-1501)
- Location: `tags.rs:350` (`freq = finite(...)`), `:356` (plateau `clock_low`), `:433` (`clock_deficit`), against
  `tags.rs:148` (`EpisodeClock`: > 0) and `workload_cmd.rs:456` (cross scan: 0 < f ≤ 20 000 MHz)
- Finding: `clock_deficit` and the plateau clock test accept any finite value, so a 0 MHz or negative reading sets
  `clock_deficit` for that second (0 < 0.9 × reference) and passes the plateau clock condition, while the episode
  clock and the cross scan treat it as no reading.
- Impact: a PDH glitch second shows a lost clock speed in the timeline and counts for X.cooling through the stored
  tag (the scan finds no clock for it and falls back to the tag).
- Fix: one helper (for example `signals::clock_mhz`, 0 < f ≤ 20 000 MHz) used by the tag rules, `EpisodeClock` and
  `ClockSeries::read`.

### N3C-F06 On Intel, a second without an MSR sample sets `probable_power_limit` next to `pl1_limit` (Low)

- Status: fixed on `wt/n15-clsfix` (3d0bcc78): the broker's limits and the SDK's PPT value count for 5 s after
  their last sample (BC-1502; D3 test, and the SDK case of the same class)
- Location: `tags.rs:369-381` (`msr_limits` decided per second)
- Finding: "the broker gives limits" is tested on the current second's `input.cpu.msr`. When one sample is missing
  (stale or contended), the plateau window, which kept running, sets `probable_power_limit` (inferred) for that
  second while `pl1_limit` still holds from the window of 5.
- Evidence: D3 (§5): PL1-limited run at 125 W with the clock 16 % below its first 10 s; 79 s: `probable` false,
  `pl1` true; 80 s (no MSR sample): both true.
- Impact: isolated inferred power-limit seconds on Intel machines with the broker; the timeline shows two tags for
  one limit. No advice reads `probable_power_limit` yet.
- Fix: decide it from the bound series (`Layout::has("msr")`, exposed in `SecondInput` or the inventory) or from the
  throttle window holding any reading, not from the current second.

### N3C-F07 Inferred PL1 or PL2 samples are explained as reported by the processor (Low)

- Status: fixed on `wt/n15-clsfix` (3d0bcc78): reported and inferred hits kept apart and inferred ones worded
  "(inferred)"; PL1 and PL2 within 3 % of each other count as PL1 only (BC-1503; D4 test)
- Location: `tags.rs:460-480` (Explain text), `:889-911` (`infer_power_limit`)
- Finding: a sample with only the unnamed power bit (no 0x64F reasons) gets the PL1 or PL2 bit added from package
  power, and the Explain line then says "the processor reported PL1 limiting in N of the last 5 samples". With
  PL1 = PL2 (a common board profile) both bits are added and both tags are set.
- Evidence: D4 (§5): bit 2 only, package power 125 W, PL1 = PL2 = 125 W: `pl1_limit` and `pl2_limit`, both lines
  "the processor reported ... limiting in 5 of the last 5 samples".
- Impact: Explain states a measurement the processor did not make (cpu-support.md §6.4 asks to name the bit).
- Fix: keep named and inferred hits apart in the window; word inferred ones as "a power limit with package power
  within 3 % of PL1 (inferred)"; with PL1 = PL2 set `pl1_limit` only, or say the two limits are equal.

### N3C-F08 `ecore_misplaced` is not limited to parts without a V-Cache CCD or to Intel (Low)

- Status: fixed on `wt/n15-clsfix` (3d0bcc78): Intel hybrid parts without a V-Cache CCD only (BC-1504; D5
  test)
- Location: `tags.rs:536-570`, `:925-954` (`hybrid_busy`)
- Finding: the rule needs only two EfficiencyClasses. Its exclusion with `x3d_misplaced` rests on X3D parts reporting
  one class (measured on this machine only, sensors.md §3). On AMD parts that report two classes (Zen 4c or Zen 5c
  hybrids such as the 8500G class *(unverified class reporting)*) the Explain line says "E-cores" and "P-cores",
  which cpu-support.md §7.1 excludes for AMD.
- Evidence: D5 (§5): the reference inventory with classes 1 and 0 and a game on CCD1 gives `x3d_misplaced` and
  `ecore_misplaced` in the same second.
- Fix: require `inv.vcache_split().is_none()`, and either vendor Intel or AMD wording ("the slower cores") from the
  group facts. Test: the D5 case gives `x3d_misplaced` only.

### N3C-F09 Without a temperature reading the plateau rule names a thermal plateau a power limit (Low)

- Status: fixed on `wt/n15-clsfix` (6556d022), option (a) of question 2 (orchestrator, 2026-10-15): the rule is
  kept and its line ends "without a package temperature against its limit, a power or a temperature limit"
  (BC-1505; D6 test)
- Location: `tags.rs:358-361` (`cool` is true without a temperature)
- Finding: as specified (cpu-support.md §6.3, "when a package temperature is known"), a run without the SDK and
  without PawnIO whose clock falls at a constant power, which is also what a thermally limited part does at
  equilibrium, gets `probable_power_limit` (inferred).
- Evidence: D6 (§5): AMD, no SDK, 150 W steady, clock 5300 then 4800 MHz: `probable_power_limit` at 100 s.
- Impact: Explain and the timeline name a power limit that may be a temperature limit, on L0 machines only.
- Fix: word the Explain line for this case as "power steady and clock lower; no temperature reading, so power or
  temperature" or require a temperature reading; a design choice for the user (open question 2).

### N3C-F10 Intel without the broker lists the Ryzen Master SDK as unavailable (Low)

- Status: fixed on `wt/n15-clsfix` (3d0bcc78): `Source::IntelMsr`, named by Explain on an Intel CPU
  (BC-1504)
- Location: `crates/perfy-analyze/src/mapper.rs:1472-1475`
- Finding: without `sdk` and `msr` series the missing source is `Source::RyzenMasterSdk` whatever the vendor.
- Impact: Explain and coverage name an AMD tool on an Intel machine, where the missing source is the broker's
  IntelMSR reads (PawnIO).
- Fix: push the IntelMSR source (a new `Source` code, appended) when the inventory vendor is Intel.

### N3C-F11 The cool-start read cost is not measured and holds whole day spans for ten seconds per run (Low)

- Status: fixed on `wt/n15-clsfix`: only the seconds around each run start are kept (efc11b93); measured with
  CPU_ALL runs in the measure store, 0.05 s against 0.14-0.15 s for 722fd095 in a release console host
  ([overhead.md](../../dev/overhead.md) §8.4, N3C-F11 commit)
- Location: ada9f703 `workload_cmd.rs:606-724` (`cool_start_clock`), `:679` (`ids.read(view, lo, hi)` over the first
  to the last run of a day), `:445-471` (`ClockSeries::read` keeps every second of the range)
- Finding: per UTC day with runs, one read per series (the frequency, `cpu.tctl` of each source, `cpu.temp.package`,
  `cpu.htc.limit`, `cpu.temp.limit`: 4 on this machine, up to 6) over [first run, last run + 10 s], and every point of
  that span goes into a per-second map, although only the 10 s after each run start are used. The read repeats on
  every worker evaluation. The slow-tier measure store (`advice_measure_tests.rs`) has no CPU_ALL runs, so its 60 s
  assertion does not exercise the read; the commit says it was not measured on a 30-day store.
- Evidence (estimated, not measured): worst case 30 days × 6 series × 6 blocks of 4 h, at about 0.8 ms per block
  decode of a 1 Hz series (overhead.md §8.3: 0.58 s for 720 reads), gives about 0.9 s of decoding, plus up to about
  15 million map updates (about 1-2 s in a release build, several times that in debug). This stays well inside the
  worker's 60 s deadline (`ipc/advice_bg.rs:206`) next to the measured 2.1-2.2 s evaluation, and the interrupt is
  checked per day. Memory: about 5-8 MB per day held at once.
- Fix: keep only the points inside the run windows while reading (at most 100 × 10 entries); add CPU_ALL runs spread
  over each day to the measure store and record the part's time in overhead.md §8; optionally keep the learned clock
  per UTC day between evaluations.

### N3C-F12 X.cooling says "usually" for a 90th percentile (Low)

- Status: open on `main` (722fd095); another track (with N3C-F03)
- Location: ada9f703 `crates/perfy-analyze/src/advice/workload_rules.rs:3094`; DEC-152 (`docs/decisions.md`)
- Finding: "It usually runs at 5.4 GHz from a cool start (the 90th percentile of 12 all-core runs that started cool
  over 30 days) and held 4.8 GHz at 95 °C at the limit." Nine in ten cool starts ran at or below the 90th percentile,
  so "usually" overstates it; "at 95 °C at the limit" repeats "at". DEC-152 itself says 90th percentile and gives
  the example "(median of 12 starts over 30 days)".
- Fix: for example "From a cool start it reached up to 5.4 GHz (90th percentile of 12 all-core runs that started
  cool over 30 days); at the temperature limit it held 4.8 GHz at 95 °C." Correct the DEC-152 example to the
  statistic it chose.

### N3C-F13 Cool-start runs come from the stored pipeline episodes, not the classifier's run definition (Info)

- Status: no change needed; for labels with the stored reference the cool-start read now takes the run start
  from the classifier's run (efc11b93); the Inputs wording is left to the X.cooling texts track
- Location: ada9f703 `workload_cmd.rs:646` (stored CPU_ALL episodes: raw S ≥ .4, gaps ≤ 15 s merged), against
  `EpisodeClock` and `episode_references` (S̃ ≥ .6, contiguous ACTIVE seconds)
- Finding: a run's first 10 s may start up to a few seconds earlier than the classifier's run. With S ≥ .4 needing
  u ≥ .87 or u_core ≥ .93 (score.rs `cpu_all`) these are all-core seconds, so the clock and first temperature differ
  little. The Inputs line "N started at least 15 °C below the temperature limit" counts only those with a clock
  reading.
- Fix: none needed; optionally take the run start from the stored `label.score.cpu_all` as `episode_references`
  does, and say "with a clock reading" in the Inputs line.

### N3C-F14 The version 6 comments omit the A7 tag rules (Info)

- Status: fixed on `wt/n15-clsfix` (cd4d63a2): both comments and analytics.md §11.1 list A6, A7, COOLING-REF and
  N3C-F04 to F08 (BC-1506)
- Location: `crates/perfy-analyze/src/record.rs:31-34`, `crates/perfy-collector/src/compare_cmd.rs:41-44`
- Finding: version 6 also introduced the conditions of codes 38-43 (c6b042d3) without a raise, which is correct
  because no v6 build has run as a service, but both comments list only A6 and COOLING-REF.
- Fix: add "and the CPU support tags 38-43 (A7)" to both comments.

### N3C-F15 Limits of the cross scan's rebuilt episode reference (Info)

- Status: fixed on `wt/n15-clsfix` (efc11b93) for labels written with `label.clock.reference`; the rebuild (with
  its 15 min preroll) stays for older labels
- Location: `crates/perfy-collector/src/workload_cmd.rs:407` (15 min preroll), `:472-494` (`episode_references`)
- Finding: a run that began more than 15 min before a 4 h block has no reference there (documented); an engine
  rebuild on a new inventory snapshot resets the online state mid-run while the scan continues the run; the gate
  reads the stored S̃ at its stored resolution, so a second at the 0.6 boundary can fall on the other side. The
  counted seconds then fall back to the stored tag or are left out; no wrong count beyond those seconds.
- Fix: none required; the stored reference of F01 would remove all three.

## 5. Evidence: scratch demonstrations

Scratch test file `crates/perfy-analyze/tests/review_n3c.rs` in the deleted copy of bf0edd7b, run with
`cargo test -p perfy-analyze --locked --offline --test review_n3c -- --nocapture` on 2026-10-15; all six passed.

| Test | Output |
|---|---|
| D1 `d1_explain_mid_episode_differs_from_the_stored_tags` | `stored clock_deficit at 700 s: true; Explain (300 s warm-up): false` |
| D2 `d2_a_zero_chtc_limit_sets_thermal_limit` | `thermal_limit seconds at Tctl 55 C with cHTC 0: 58 of 60` |
| D3 `d3_a_missing_msr_second_sets_probable_power_limit_on_intel` | `79 s: probable false pl1 true; 80 s: probable true pl1 true` |
| D4 `d4_an_inferred_pl1_sample_is_explained_as_reported` | `pl1_limit: the processor reported PL1 limiting in 5 of the last 5 samples [P]`; the same for `pl2_limit` |
| D5 `d5_x3d_and_ecore_are_not_exclusive_by_condition` | `tags at 100 s: x3d_misplaced,ecore_misplaced` |
| D6 `d6_no_temperature_plateau_is_called_a_power_limit` | `probable_power_limit` at 100 s |

## 6. Verdict

The changes may run as a service on this machine. No finding is a crash, a hang or unbounded growth; the new tags
38-43 cannot fire on this AMD part; `thermal_limit` keeps its 95 °C limit; `probable_power_limit` changes only on
seconds without the SDK's PPT value; `clock_deficit` and X.cooling become active as DEC-152 intends. F01-F03 affect
Explain consistency and X.cooling advice and should be fixed before X.cooling is relied on.

## 7. Actions

1. Fix F03 and F12 in ada9f703 before integrating it (closes F02 on `main`).
2. Fix F01 by storing the episode reference clock (also closes F15) or by extending Explain's read to the run start.
3. Fix F04 and F05 with shared range helpers for temperature limits and clocks, with regression tests.
4. Fix F06, F07, F08 and F10 in `tags.rs` and `mapper.rs`, with the D3, D4 and D5 cases as regression tests.
5. Measure the cool-start read (F11) on a measure store with CPU_ALL runs and record it in overhead.md §8.
6. Correct the version comments (F14) with the next classifier commit.

## 8. Open questions

Decided 2026-10-15 by the orchestrator: question 1 (a), question 2 (a).

1. F01: store the episode reference as a label series, or extend Explain's read to the run start? Options: (a) a
   stored series (one value per second while a run lasts; Explain, the cross scan and the cool-start read use it);
   (b) a longer Explain read from the stored CPU_ALL score, capped at 4 h. Recommendation: (a), because it also
   removes the 15 min preroll and the engine-rebuild difference of F15.
2. F09: without a temperature reading, (a) keep the plateau rule and word the Explain line as "power or temperature",
   or (b) require a temperature reading for the plateau rule. Recommendation: (a), because AMD without the SDK and
   PawnIO otherwise has no power-limit inference at all.
