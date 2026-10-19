# N3 review, 2026-10-15: fixes of the classifier review

Read-only diff review of the seven commits that fix the findings of
[N3-review-2026-10-15-classifier.md](N3-review-2026-10-15-classifier.md) (N3C-F01, F04-F11, F14). The code runs inside
the collector service (online classifier, advice worker). Each fix does what its finding asks, no panic path on stored,
OS or broker data was found, and online and offline give the same labels with and without the new series. Result: no
High or Medium finding, one Low (a residual case of the N3C-F01 class) and four Info. The changes may run as a service
on this machine.

Status: done, 2026-10-15; review of `main` at df4ac7d8 (commits b3ec1a6e, 40a96a2c, 6b895479, ec2d091d, 36259a43,
df4ac7d8; 0f2acd1b adds only documents). Nothing in the repository was built, run or edited. A `git archive` copy of
df4ac7d8 in the session scratch folder built and ran the tests of section 2 plus two scratch tests (K1, K2, section 6);
the copy was deleted afterwards. Severity uses the scale High, Medium, Low, Info (High and Medium correspond to Major in
[report-style.md](../../dev/report-style.md#6-findings-and-severity), Low to Minor).

## 1. Scope and method

| Commit | Finding | Files read (code) |
|---|---|---|
| b3ec1a6e | N3C-F01 (also F15) | `record.rs`, `pipeline.rs`, `signals.rs`, `tags.rs`, `perfy-model/src/metrics.rs`, `perfy-collector/src/recompute.rs`, `timeline.rs`, `workload_cmd.rs`; `storage.md` §9, `metrics.md` |
| 40a96a2c | N3C-F04, F05 | `signals.rs`, `tags.rs`, `record.rs`, `recompute.rs`, `workload_cmd.rs` |
| 6b895479 | N3C-F06, F07, F08, F10 | `tags.rs`, `explain.rs`, `mapper.rs`, `pipeline.rs`, `signals.rs` |
| ec2d091d | N3C-F09 | `tags.rs` |
| 36259a43 | N3C-F14 | `record.rs`, `compare_cmd.rs` |
| df4ac7d8 | N3C-F11 | `advice_measure_tests.rs`, `overhead.md` §8.4 |

Method: AGENTS.md §15 and the review report first; `git show` of each commit; the surrounding code that the diffs rely
on (`TagState::evaluate`, `Classifier::handle_gap`, `Mapper::map` and `Mapper::slow`, `broker_client.rs` sample ages,
`analytics.rs` series registration and `write`, `label_rollup::read_seconds`, `ui/format.rs`, `cli/export.rs`,
`advice/cpus.rs` facts table). The installed version was read from `docs/dev/PROGRESS.md` (0.1.333, package at 9e34ac5)
and from the git history (9e34ac5 has `CLASSIFIER_VERSION` 4; 43d8a5e7, the version 5 commit, is not an ancestor of it).

## 2. Tests run (scratch copy of df4ac7d8, debug, Windows, 32 logical processors)

| Suite | Result |
|---|---|
| `cargo test -p perfy-analyze --locked --offline` (lib 462, advice 19, ai_inference 16, cpu_support 12, explain 7, fixtures 31, frame_inputs 5, game_focus 4, game_lowfps 6, game_spin_cap 8, properties 10, workload_advice 19) | all pass |
| `cargo test -p perfy-model --lib` | 202 passed |
| `cargo test -p perfy-store --lib` | 295 passed, 1 failed on the first run: `recovery_tests::slow_kill_harness_200_iterations` ("56 episodes stored, 57 expected", iteration 34, seed 1263094860). No commit under review touches `perfy-store`. Run alone afterwards it passed (54.6 s). A flake of the slow tier under load is the likely cause *(unverified)*; it is not attributed to the diffs |
| `cargo test -p perfy-collector --bins`, without `slow_` and `hw_` tests | 420 passed, 0 failed, 9 filtered out (including `recompute::tests::the_offline_recompute_equals_the_online_records_on_fixtures_f1_to_f15`, `replayed_fixtures_give_the_records_the_offline_recompute_gives`, `timeline::tests::explain_takes_the_stored_reference_of_a_run_that_began_before_its_range`, `a_tag_difference_is_noted_with_the_stored_tags`, `workload_cmd::tests::a_run_that_began_before_a_block_keeps_its_reference_in_the_cross_scan`, `the_scan_takes_the_stored_reference_and_rebuilds_it_only_for_older_labels`, `an_implausible_limit_makes_no_cool_start`) |
| K1, K2 (scratch tests added to `tags.rs` in the copy) | section 6 |

## 3. Checks requested

| Check | Result |
|---|---|
| Each fix does what its finding asks | Yes for F01, F04, F05, F06, F07, F08, F09, F10, F11, F14. F01 covers Explain, the cross scan and the cool-start read; the residual case is N3K-F01. F10 changes Explain only; no other code reads `SecondInput::unavailable` (grep: `explain.rs:79`, `mapper.rs:1209`) |
| No panic on stored or broker data | Yes. Added code: `BTreeMap::range` bounds are `s0 - 15 .. s0 + 70` and `s - 10 .. s` built with saturating arithmetic (start is never above end, also at the `i64` limits); `in_windows` uses `partition_point` and `get`; `Recent::observe` uses `saturating_add` and `try_from`; `episode_references` and `StoredLabel::from_values` take every stored value through `clock_mhz`; `infer_power_limit` divides nothing and guards `pl1`/`pl2` > 0 (`tags.rs:1066`); no `unwrap`, `expect` or indexing was added. A stored reference outside 0 to 20 GHz or not finite is dropped |
| Bounded state and cost | `Recent` is one `Option<u32>`; the throttle window keeps 5 samples of two `u32`; the cool-start read keeps at most 100 runs times 86 seconds per series (measured 0.05 s, `overhead.md` §8.4); the recompute map holds one entry per stored second of the range, next to one `SecondInput` per second |
| Series `label.clock.reference`, resolution 0.5 MHz | Consistent with `storage.md` §9 (note added, "One derived series is finer"), `metrics.md` (regenerated row: pkg, Hz, 500000 Hz, 0 GHz to 15 GHz, gauge) and `metrics.rs:1302` (test `resolutions_are_never_finer_than_the_storage_table`, exception by metric name; the other Hz rows keep the 1 MHz floor). Round trip: online values are quantized at the series resolution before the classifier sees them (`analytics.rs:611`), so readings are whole MHz; the median of 5 to 10 whole values is a whole or half MHz, `x * 1e6 / 5e5` is an integer; test `the_reference_clock_survives_its_series_exactly` covers 400 to 10 000 MHz in 0.5 MHz steps. Catalogue: row in `METRICS` and `PLAUSIBLE` (`P_CLOCK`), UI label in `METRIC_LABELS`; classifier series stay out of the Other card (`is_classifier`). Registered on first use (`analytics.rs:1125`), so an existing store gains the series without a migration. Not read as a role or score by `label_rollup::read_seconds` (default arm, `role_of` is `None`), `cli/export.rs` and `ui/format.rs` (default arm `None`) |
| Online and offline give the same labels, with and without the series | With the series: the replay takes the stored value only for a run under way at its first evaluated second (`tags.rs:472-478`), and that value is the one the online classifier used, so the tags agree (test `a_run_under_way_when_a_recompute_starts_takes_the_stored_reference`, D1 in `timeline_tests.rs`). Without the series (labels of version 4, or a series that starts later): `stored_reference_mhz` is `None`, the replay computes the reference as before the change, and the cross scan rebuilds it before `reference_since` (`workload_cmd.rs:507-545`, preroll kept for those blocks). A gap or an IDLE second resets the replay and the online state alike (`handle_gap`, `evaluate_idle`). Residual cases: N3K-F01 |
| 5 s validity of broker limits (F06) | A stale limit cannot be kept alive across a broker restart. `Recent` counts seconds since the last value in the input; it holds no value. The collector writes no value from a dead link (`broker_client.rs:433-440`, `Absent`) and none older than 2.5 s (`MAX_AGE`, `board_max_age`: STALE, stored as missing); both providers sample on the 1 s lane, and `Mapper::slow` holds values only for groups slower than 1 s, so the mapper adds no age. After the last value the plateau rule is suppressed for at most 5 s (K2: last SDK PPT value at 39 s, first `probable_power_limit` at 44 s), then it decides again. A gap or IDLE resets `Recent`. During the hold neither a measured tag (no value) nor the inferred tag is set (N3K-F04) |
| Range helpers against real parts | `temperature_limit_c` accepts 50 to 150 °C, `clock_mhz` above 0 up to 20 000 MHz. The facts table holds TjMax 95 (AMD), 100 and 105 (Intel) (`advice/cpus.rs`); real parts: TjMax 89 to 110 °C, cHTC 70 to 105 °C, clocks to 6.2 GHz: all accepted (`signals.rs` test covers 50, 95, 150 and 20 000). Rejected values: 0 °C, 49.9 °C, above 150 °C, 0 MHz, negative, above 20 GHz. Residual: N3K-F03 (Intel limit with a large TCC offset) and N3K-F05 (bounds) |
| `CLASSIFIER_VERSION` 6 | Correct. 0.1.333 writes version 4; no version 5 or 6 build has run as a service (9e34ac5 has 4, 43d8a5e7 is not in it), so one raise for the tag changes of A6, A7, COOLING-REF and N3C-F04 to F08 holds. `LABEL_CHANGES` row `(6, [])` stays right: the fixes change tags and Explain text, not state, workload or reason; the AI limiter is derived from stored tags (`ai.rs:127-150`), so a GPU hotspot limit now out of range can change a derived limiter, not a label. The comment in `record.rs:30-41` and `compare_cmd.rs` lists A7 and the fixes; test `the_design_names_the_current_classifier_version` ties `analytics.md` §11.1 to the constant. F09 changes only wording |
| Tag codes, wire and storage | No tag code added; `Source::IntelMsr` appended to a name-only enum (no stored or wire code); one catalogue series added; no store schema change |

## 4. Findings

### N3K-F01 The stored reference is ignored when the replay's first seconds are not yet in the run, or when none was stored (Low)

- Status: fixed, 2026-10-15 (commit "N3K-F01 ..."): `TagState` takes a run that begins within the first `SMOOTHING_WINDOW` evaluated seconds, with no gap or IDLE second before it, as under way; `SecondInput::stored_reference_mhz` is `Option<Option<f64>>` (`None`: no series for that second, rebuild; `Some(None)`: stored without a reference, none). Tests `a_run_that_starts_in_the_first_seconds_of_a_replay_takes_the_stored_reference`, `a_label_without_a_stored_reference_is_told_from_a_missing_series` (`tags.rs`), `the_recompute_reads_a_missing_reference_apart_from_a_missing_series` (`timeline_tests.rs`). Bug class BC-1500. Residual: a store whose first reference series value is the first run ever has no series for that run first seconds, the replay rebuilds there (older-label behaviour)
- Location: `crates/perfy-analyze/src/tags.rs:469-479` (`opening`, `stored`), `crates/perfy-collector/src/recompute.rs:108-139`
- Finding: `opening` is set only when the first evaluated second is also the first second of a gate-true run
  (`1 => self.opening = first`). The gate is `S̃ ≥ .6` with `S̃` the median of the last 5 raw scores
  (`pipeline.rs:30`), which in a cold replay is the median of 1 to 4 values. A raw score below .6 in the replay's first
  seconds (a bursty compile, a render stage) makes the gate false there although the online `S̃` was above .6; the run
  then "starts" one or more seconds later with `first` false, `opening` stays false, and the stored reference is never
  used for the rest of the run. The reference is again the median of the replay's first 10 s of that segment, which is
  the N3C-F01 failure. The same happens when the online classifier had no reference (fewer than 5 clock readings in
  the run's first 10 s, so the series is missing) while the replay, starting later in the run, has them: the replay
  computes a reference, the online classifier set no `clock_deficit`. A missing stored value cannot be told from a
  label of an older build.
- Evidence: K1 (section 6): stored reference 5400 MHz, clock 4800 MHz for 60 s, `S̃` 1.0 throughout: `clock_deficit`
  in 60 of 60 seconds. The same input with `S̃` 0.5 in the first second only: 0 of 60 seconds, reference 4800 MHz.
  Second case: inferred from the code, not run.
- Impact: Explain of a second inside a long, uneven all-core run (the X.cooling case) can show no lost clock speed,
  or the plateau line can differ from the stored tag. Since N3C-F01 the "differs" note and the stored tags are printed,
  so the difference is visible. Stored labels, the cross scan and advice are not affected (they read the series).
- Fix: treat a run as opening when it begins within the first `SMOOTHING_WINDOW` (5) evaluated seconds of the replay,
  not only at the first second; and, for the second case, let `stored_reference_mhz` carry whether the series has a
  value for the label (`Some(None)` for a v6 label with no reference) so that the replay uses "no reference" for it.
- Regression test: a replay whose first second has `S̃` 0.5 and a stored reference gives the stored `clock_deficit`
  (K1 with the dip). Bug class: BC-1500.

### N3K-F02 The cool-start read finds the classifier's run only within 70 s after the episode start (Info)

- Status: no change needed
- Location: `crates/perfy-collector/src/workload_cmd.rs:659-660` (`RUN_BEFORE_S`, `RUN_AFTER_S`), `:809-815`
- Finding: a stored episode (raw `S ≥ .4`, gaps up to 15 s merged) whose S̃ ≥ .6 run starts more than 60 s after the
  episode start has its stored reference outside the window; the run is read with `clock_mhz` `None` and is not a cool
  start. A reference of an earlier run cannot be taken for it: the window is searched for a reference second without a
  predecessor, and a run that ended before the episode started ends at least 15 s before it (episodes are merged below
  15 s), so its first reference second lies below the window start.
- Impact: under-counting of cool starts for slow ramps; no wrong count, no panic.
- Fix: none required.

### N3K-F03 An Intel limit below 50 °C is dropped (Info)

- Status: no change needed
- Location: `crates/perfy-analyze/src/signals.rs:387`; `mapper.rs:1308` (`cpu.temp.limit` is TjMax minus the TCC
  offset)
- Finding: a TCC offset of more than TjMax - 50 °C (more than 50 °C on a 100 °C part) gives a limit under 50 °C; it is
  treated as no limit and the facts table TjMax takes its place, so `thermal_limit` and the plateau test use the
  part's TjMax, not the user's offset. Such an offset sets a limit near idle temperature; BIOS offsets in use are far
  smaller *(unverified)*.
- Impact: none expected. The GPU hotspot limit and the NVMe WCTEMP checks guard fields that the mapper never fills
  (`mapper.rs:1462`, no assignment of `hotspot_limit_c` outside tests), so they cannot change a label today.
- Fix: none required; widen the range if a part with a lower limit is reported.

### N3K-F04 During the 5 s hold neither the measured nor the inferred power tag is set (Info)

- Status: no change needed (as designed by N3C-F06)
- Location: `crates/perfy-analyze/src/tags.rs:283-296` (`Recent`), `:457-465`
- Finding: after the last SDK PPT value (or broker limit), `probable_power_limit` is not evaluated for 5 s, and
  `ppt_limit` needs a value, so a second at a real power limit right after a source dropout carries no power tag.
  Before the change the inferred tag could be set in those seconds (the source of the N3C-F06 duplicate).
- Evidence: K2: last PPT value at 39 s, first `probable_power_limit` at 44 s.
- Impact: up to 5 s of missing tag per dropout; no advice reads the inferred tag alone.
- Fix: none required.

### N3K-F05 Two clock bounds and one measured path (Info)

- Status: no change needed
- Location: `signals.rs:395-397` (`CLOCK_MAX_MHZ` 20 000), `metrics.rs:732` (`P_CLOCK` 15 GHz, also for
  `label.clock.reference`), `advice_measure_tests.rs`
- Finding: (a) the classifier accepts a clock up to 20 GHz while the store flags values above 15 GHz as implausible;
  the mapper does not read the flag (DEC-125), so online and offline still agree; real parts stop at about 6.2 GHz.
  (b) The N3C-F11 measure store has stored references for all 112 runs, so it measures the path for new labels
  (0.05 s); the path for runs written before the series (frequency series read through `read_kept`) is not measured.
  Its cost is the 722fd095 read with the per-second filter, at most 0.15 s on that store per `overhead.md` §8.4 *(not
  measured for the filtered path)*.
- Impact: none expected.
- Fix: none required; use one bound when `P_CLOCK` is next revised.

## 5. Verdict

The changes may run as a service on this machine. No finding is a crash, a hang or unbounded growth; the stored
reference series, its resolution and its catalogue row agree with `storage.md` and the metrics tests; the tag changes
do not alter any label on this machine (cHTC 95 °C, TjMax 95 °C, clocks above 0, SDK present, no IntelMSR series);
version 6 is still unreleased as a service. The one Low (N3K-F01) leaves Explain able to differ from the stored tag in
uneven long runs, with a visible note.

## 6. Evidence: scratch tests in the copy

Added to the `tags::tests` module of the copy of df4ac7d8 (not in the repository), run with
`cargo test -p perfy-analyze --lib scratch_k -- --nocapture` on 2026-10-15:

| Test | Output |
|---|---|
| K1 `scratch_k1_gate_dip_at_first_second` | `dip=false: clock_deficit seconds 60 of 60; reference Some(5400.0)`; `dip=true: clock_deficit seconds 0 of 60; reference Some(4800.0)` |
| K2 `scratch_k2_sdk_hold` | `last SDK ppt at 39, first probable at Some(44)` |

## 7. Actions

1. Fix N3K-F01 (open the run for the first 5 evaluated seconds; distinguish "no reference stored" from "no series"),
   with the K1 dip case as regression test.
2. Look into the one failure of `slow_kill_harness_200_iterations` under load (seed 1263094860: 56 episodes stored,
   57 expected) with `PERFY_TEST_SEED`; it passed on a second, quiet run and no commit under review touches
   `perfy-store`.
3. Optional: measure the cool-start read on a store whose labels pre-date the series (N3K-F05 b).

## 8. Open questions

1. N3K-F01: widen `opening` to the first 5 seconds (recommended: small, local to `TagState`), or let the recompute
   always prefer the stored reference when present (simpler, but a recompute with a changed configuration would then
   keep the online run segmentation)?
