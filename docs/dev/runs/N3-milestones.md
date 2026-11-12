# N3 milestone close-out: agent-side parts of M2a, M2b, M2c, M6b, M0b.7, M8 (VR spike) and M5 (LB)

Check of the open milestones' done-when criteria ([testing.md §17](../testing.md#17-done-when-per-milestone-v3))
against the code, tests and records, in the worktree `..\Perfy-wt-n28-ms` (branch `wt/n28-ms`, from main at
fd5b76cc). One commit per item, each after `cargo xtask check` exits 0. The orchestrator alone edits PROGRESS.md.

Status: done (2026-10-16): items 1 to 5; what the orchestrator can mark done is in §6.

## Plan and state

| # | Item | State | Commit |
|---|---|---|---|
| 1 | M2a, M2b, M2c: done-when criteria (§1) | done | f1e4d0d6 |
| 2 | M6b: offline = online on the fixtures (§2) | done | 0559267a |
| 3 | M0b.7: capabilities.md up to date (§3) | done | b076a3ef |
| 4 | M8 VR spike report ([N3-vr-spike.md](N3-vr-spike.md), §4) | done | 1324f853 |
| 5 | M5 LB: LB-01 to LB-21 re-check, small fixes (§5) | done | 337be2df (LB-13), this commit (LB-11) |

Out of bounds (another agent): the crates/perfy UI pages for Compare, Now disks, the Advice top line, the Bottlenecks
label and the Measurements cursor; History (parked by the user); docs/dev/PROGRESS.md.

## 1. M2a, M2b, M2c against testing.md §17

As of: 2026-10-16, code at fd5b76cc. Method: the M2 row of testing.md §17 and the "Required" column of the three
PROGRESS rows, checked against the tests (by name, in the tree), the gate and the run records. Runs today, in this
worktree, non-elevated: the gate (`cargo xtask check`, all 13 steps, 4 426 tests passed, 0 failed) and the `hw` tier
(`cargo nextest run --profile hw --workspace --no-capture`, serial). The machine was at 100 % CPU load during the
`hw` run (other agents' builds; `Win32_Processor` LoadPercentage 100).

### 1.1 Criteria

| Criterion (testing.md §17, PROGRESS "Required") | State | Evidence |
|---|---|---|
| Parsers on scrubbed captures: SMBIOS | partly met | The item decoder runs on this machine's SMBIOS shape with serials replaced (`perfy-collect` `inventory_platform_tests::this_machine`, test `smbios_gives_the_keys_and_formats_the_advice_rules_parse`; `serials_asset_tags_and_unread_strings_never_reach_the_items`). The byte parser `perfy_win::smbios::parse`: synthetic tables (`structures_strings_and_fields`, `truncated_strings_and_short_headers_are_errors`), 3 000 arbitrary inputs, 10^6 mutations (`slow_smbios_campaign`), the live table (`os_table_has_bios_and_processor_structures`). No raw table capture is committed |
| PDH instance names | partly met | The instance formats seen on this machine as literals: `cpu_tests::instance_names_are_parsed` ("0,5", "0,_Total"), `gpu.rs` `engine_instance_names_parse_with_spaces_in_the_type` ("engtype_Video Codec 0"), `adapter_memory_instances_parse_and_partitions_are_rejected`, `process_memory_instance_names_parse`, `disk.rs` `instance_names_give_disk_numbers`; 20 000 arbitrary names and 10^6 in `slow_arbitrary_instance_names_never_panic_in_a_million_cases`; the raw item parser `pdh.rs` `raw_items_carry_names_statuses_and_both_values` with `slow_pdh_items_campaign`; live `os_` reads. No recorded PDH buffer is committed |
| NVMe log 0x02 | partly met | `perfy_win::storage` `nvme_health_fields_are_at_spec_offsets` (synthetic page at the specification's offsets), `storage_parsers_survive_arbitrary_bytes`, `slow_storage_campaign`; `perfy-collect` `disk_health_tests` (conversions, deltas, sentinels, wrap); live `hw_nvme_and_sata_health_in_physical_ranges` (passed today). No captured log page is committed |
| ATA statistics | partly met | `ata_statistics_need_supported_and_valid_bits`, `smart_attributes_skip_empty_slots`, the same campaigns; `ata_values_read_statistics_and_smart_attributes`; live `hw_nvme_and_sata_health_in_physical_ranges`. No captured log is committed |
| NtQSI buffers | partly met | `perfy_win::nt` class 5: `class5_entries_threads_and_names_are_decoded` and five bound tests (name pointer outside the buffer, truncated threads, backward links, overlap, name past the end), `class5_survives_arbitrary_bytes`, `slow_class5_campaign`; class 80 `memory_lists_follow_the_phnt_layout`; live `os_process_snapshot_contains_this_process`, `os_a_reader_reuses_its_buffer_across_snapshots`, `os_memory_lists_and_own_image_name`. No captured buffer is committed |
| `os` invariants | met | 115 `os_` tests in `perfy-win`, 36 in `perfy-collect`, 71 in `perfy-collector`, in the default tier of every gate; gate of 2026-10-16: 4 426 passed |
| Console-host smoke | met | `perfy-collector` `tests/console.rs`: `the_host_runs_for_the_given_duration_and_stops_cleanly`, `os_the_native_source_records_this_machine`, `q_on_standard_input_stops_the_host`; `host_fault_tests::os_with_every_optional_source_absent_the_host_serves_the_pipe_and_stores_native_data` |
| `doctor` golden with redacted values | met | `doctor_tests::the_report_of_a_fixture_matches_its_golden` against `tests/golden/doctor-report.txt` (file sizes and efficiency redacted, `redact`); `a_healthy_fixture_has_no_problem_and_the_command_succeeds`; `cli.rs` `doctor_exit_codes` |
| `hw` machine-profile and cross-source checks | partly met | Run 2026-10-16: 42 `hw_` tests, 40 passed at the first run. The two failures are timing-sensitive and were re-run once: `net::tests::hw_wifi_interface_is_known_to_both_sources_and_fits_the_budget` (mean sample above 20 ms under the load) passed at 0.638 ms; `analytics::hw_tests::hw_a_3d_window_in_the_foreground_is_named_the_frame_target` (M8, not M2) failed twice: the test window's 3D use per second was 0.094, 0.412, 0.245, 0.376, ... under 100 % CPU load, so the 2 s debounce restarted and the window was named from the 5th or 6th second instead of the 2nd (load, inferred; re-run on a quiet machine, §1.3 action 3). Every M2 `hw_` test (CPU layout and clocks, memory, EMI channels and ranges, GPU, disks, NVMe and SATA health, Wi-Fi with both sources, self-cost, inventory, CPU facts) passed. The machine profile of that time (`tests/machines/`, now `example-desktop.toml` plus a profile outside the repository, #201) was read by no code: the `hw_` tests carry their ranges in their own code (search of `crates/` and `xtask/`, 2026-10-16; capabilities.md §7) |
| Benchmarks | met | `slow_` benchmark tests (in-house harness, DEC-77): `perfy-store` `bench_tests.rs` (`slow_bench_chunk_codec`, `slow_bench_stage_commit`, `slow_bench_queries`, `slow_bench_rollup_and_compaction`, `slow_bench_shared_open_block`), `perfy-collector` `runtime::tests::slow_native_providers_cpu_per_sample` and `slow_process_rows_of_this_machine_cost_bytes_per_row`, `gpu.rs` `slow_process_memory_counters_cpu_per_sample`; results recorded in [overhead.md](../overhead.md) §2 (CPU per provider sample, 2026-10-04) and M2c-capture.md §6.2. Note: testing.md §13 says the harness was added to `perfy-testkit` at M1b; `perfy-testkit` has no benchmark module, each test times its closure itself |
| V5 overhead | met (console host) | [overhead.md](../overhead.md) §4.6, `slow_v5_overhead_of_the_console_host`, 2026-10-06: mean 12.62 ms/s, p95 18.50 ms/s, private bytes at most 13.2 MB at V5.7 (budget 15 ms/s, 20 ms/s, 100 MB, DEC-81). The installed service is measured by the M10 soak (M10-soak.md: 13.6 ms/s on 0.1.313) and LC-20 (re-measure on a quiet machine): M10, not M2 |
| M2c: run record | met | [M2c-capture.md](M2c-capture.md): command, timing, end criteria, stop procedure; ended 2026-10-11T20:00:00Z (`reason=end_time_reached`) |
| M2c: storage targets measured | met | M2c-capture.md §6.2, `cargo xtask bench-format --from-capture --include-newest` on the whole capture (95.71 h, 74 784 603 samples): default 0.861 B/sample (4 h blocks), 16.39 MB/day raw, 1.33 GB after one year, the three §9 targets met; about 30 MB/day and 2.0-2.2 GB/year at the service's 402 series |
| M2c: format v1 frozen with golden and migration tests | met | Merged 86202081 (2026-10-13), approved by the user (DEC-133, FZ-1 to FZ-6); goldens `crates/perfy-store/tests/golden/schema-v1.sql` and the blob goldens (stage v0-v3, process blocks v0-v3, session summaries v1-v2, chunk, ticks, rollups); migration tests `migrate_tests.rs` (`every_golden_moves_to_the_current_version_with_the_same_values`, `a_v0_database_moves_to_v1_once_with_the_same_values`, `a_crash_in_the_schema_step_leaves_version_0`, the quarantine, newer-blob and restart cases); the capture's store migrated, idempotent, 35 query outputs identical before and after (M2c-capture.md §7.2). storage-format.md's status line still said "subject to the user's approval": corrected in this commit |
| M2a open note: EMI read time over the 20 ms lane budget under load | resolved by design; re-measured | The power provider runs on a 1 s lane of its own since 4137140f (2026-10-04, BC-09; test `os_the_power_provider_runs_on_its_own_one_second_lane`): the 20 ms fast-lane budget no longer applies; a sample is LATE after 300 ms and hung after 2 s (sensors.md §14). Re-measured 2026-10-16 under 100 % CPU load (`hw_emi_sequential_and_parallel_read_latency`, 40 reads of the 16 meters each, twice): sequential median 91 and 127 ms, p90 212 and 204 ms, maximum 309 and 246 ms; read from 16 threads at once: median 59 and 52 ms, p90 133 and 139 ms, maximum 255 and 187 ms. The provider reads the meters one after the other (`power.rs` `sample`), so under full load about 1 read in 80 passed the 300 ms LATE limit (1 of 80 measured). Not measured today: an idle machine (the 2026-10-04 figure was 0.467 ms of CPU per sample, overhead.md §2) |

### 1.2 Verdict per row

- **M2c: can be marked done.** Every criterion is met (run record, targets measured, v1 frozen and approved with
  goldens and migration tests).
- **M2b: can be marked done**, with the orchestrator's acceptance of the parser evidence (§1.1: synthetic inputs at
  the documented layouts, this machine's shapes, 10^6-case campaigns and live `os_`/`hw_` reads, but no committed raw
  capture) and of the unread machine profile (the `hw_` ranges are in code). Its own column (doctor golden, `hw`
  checks, benchmarks, V5) is met.
- **M2a: can be marked done** under the same two acceptances; its open EMI note is resolved by the separate 1 s lane
  (re-measured above).
- If the orchestrator does not accept the parser evidence: §1.3 action 1 is the remaining work for M2a and M2b.

### 1.3 Actions

1. Raw scrubbed captures (if wanted for M2a and M2b): NVMe log page 0x02 and the ATA device statistics log hold no
   identifier (a 512-byte page each; one fixture and one test each, about 1 commit); the SMBIOS table needs a
   byte-level scrub of the serial, UUID and asset-tag strings (about 1 commit); the NtQSI class 5 and PDH buffers hold
   absolute pointers and image names (relocation and scrub, about 2 commits). Recommendation: accept the current
   evidence for the freeze of M2, and add the NVMe and ATA captures only (cheap, no identifier).
2. Machine profile: either a test helper that reads `tests/machines/*.toml` and the `hw_` tests take their ranges
   from it, failing when no profile matches the machine (testing.md §3), or testing.md §3 is changed to say that the
   ranges are in the tests and the profile documents them. Recommendation: the second (42 tests already carry the
   ranges; the profile has no reader).
3. Re-run `hw_a_3d_window_in_the_foreground_is_named_the_frame_target` on a quiet machine; if it fails there, it is
   an M8 finding.
4. EMI under full load: reading the 16 meters from parallel threads halves the median and keeps the measured maximum
   under the LATE limit (255 ms against 309 ms). Optional; LATE samples keep their values.
5. testing.md §13: say that the benchmark harness is per-test (`slow_` tests timing their closure), not a
   `perfy-testkit` module.

## 2. M6b: offline = online on the fixtures

As of: 2026-10-16, code at fd5b76cc plus this commit. Criterion (testing.md §5 and §17 M6): the offline
recomputation of a trace gives the same per-second records as the online run.

### 2.1 What existed

- `perfy-collector` `recompute_tests::the_offline_recompute_equals_the_online_records_on_fixtures_f1_to_f15`: every
  trace of `traces::all()` (F1-F15 and variants, 27 traces) goes through the online path (the frame sink's online
  classifier, the writer thread, the store), and the offline recompute (`recompute::read`) must give the stored record
  of every second and the stored episodes. It passed in the baseline gate of 2026-10-16.
- `replayed_fixtures_give_the_records_the_offline_recompute_gives`: F1, F2, F6 and F14 through `--source replay:`.
- `relabel_tests::an_aged_f10d_store_is_relabelled_to_the_live_labels` (DEC-153): F10d relabelled from version 4
  labels equals the live labels, episodes and sessions.
- At analyzer level, without the collector: `ai_inference::the_ai_labels_are_the_same_through_the_store`,
  `frame_inputs::a_low_frame_rate_game_in_flip_mode_is_game_through_the_store`.

### 2.2 Gap found

The fixtures written for the classifier changes after M6b.1-M6b.9 were not in `traces::all()`, so the collector's
offline = online test never saw them: F10d (DEC-150, spin-waiting limiter; only in the relabel test), the COOLING-REF
runs (DEC-152 per-run reference clock, stored as `label.clock.reference` since N3C-F01), the seven AI fixtures
(DEC-135), a low frame-rate game (DEC-140) and the CPU support fixtures F16-F21 with CS-F01 and N3C-F06 (tag codes
38-43). F16-F21 could not go through the store at all: the fixture machine of `perfy_analyze::synth` was the
reference 9950X3D only (two CCDs, no IntelMSR series), and the CPU support fixtures run on a 7950X and an i9-13900K
layout. Neither test recomputed with the stored reference clocks ignored, the relabel's mode (DEC-153). LUI-12 (F3b)
and LUI-35 are covered: F3b is in `traces::all()`, LUI-35 is a unit test of the workload tagger (BC-316).

### 2.3 Change

- `perfy_analyze::synth::Machine` (test support, no shipped behaviour): the reference machine, the Ryzen 9 7950X
  (two CCDs, equal L3) and the i9-13900K (P-cores with SMT, four E-core clusters without SMT, efficiency classes,
  the IntelMSR series of `mapper::INTEL_READS`); `Synth::on(machine)` encodes the per-group busy values, the
  per-processor values (a core without SMT reads `u`) and the broker's MSR values. `reference_series` and
  `reference_facts` are the reference machine's, unchanged in content (unit test
  `the_reference_machine_gives_the_reference_inventory_groups`).
- `perfy-collector` `analytics::tests::Harness::on(name, facts, machine)`.
- The CPU support inputs moved to `perfy-analyze/tests/common/cpu.rs`, shared by `cpu_support.rs` (its tests
  unchanged in behaviour) and the collector's test.
- `recompute_tests`: one helper runs every fixture online and recomputes it with the stored reference clocks read
  (`read`, Explain) and, for every fixture whose labels store a reference clock, also with them ignored
  (`InputStream::open(.., References::Ignore)`, the relabel; without a stored reference both reads give the same
  inputs); each recompute must equal the stored record of every second and the stored episodes. Labels and
  episodes come from one pass of the label engine (the existing test took two). The F1-F15 test uses the helper.
  Three new tests, each also asserting that the stored labels show the rule the fixture was written for:

| Test | Fixtures (machine) | Stored labels show |
|---|---|---|
| `the_offline_recompute_equals_the_online_records_on_the_limiter_and_cooling_fixtures` | F10d (2 597 s); cooling weak cooler, well cooled, hot start; GAME-LOWFPS 15 fps in flip mode (reference) | CAPPED with `CAPPED_SPIN`; `clock_deficit` with `thermal_limit` and a stored reference clock; `thermal_limit` without `clock_deficit` (twice); GAME |
| `the_offline_recompute_equals_the_online_records_on_the_ai_fixtures` | the seven AI fixtures (reference) | the AI workload |
| `the_offline_recompute_equals_the_online_records_on_the_cpu_support_fixtures` | F16, F17, F18, F19, F19 TVB step, CS-F01, F21, N3C-F06 (i9-13900K); F20 (7950X) | `ecore_misplaced`; GAME without it; `pl1_limit`; `probable_power_limit`; none; no power tag; `prochot` without `thermal_limit`; `pl1_limit` then `probable_power_limit`; `ccd_split_game` without `x3d_misplaced` |

### 2.4 Result

All three new tests and the two existing ones pass (2026-10-16, `cargo nextest run -p perfy-collector -E
'test(/recompute::/)'` at 48 % CPU load from other work: AI 5.4 s, limiter and cooling 8.0 s, CPU support 8.3 s,
replay 8.8 s, F1-F15 24.0 s; in the gate of the previous commit, before the one-pass change, F1-F15 took 79.0 s,
and in the gate run before it, with both reads on every fixture, it reached the 120 s limit under 100 % machine
load, as did the unrelated `workload_cmd::tests::power_limit_seconds_under_a_stress_tool_are_not_a_power_item`).
No second differs between the online records and
either recompute, and every fixture's rule reaches the store, including the IntelMSR tags through the broker's
series. Offline = online holds on every fixture after the changes of LUI-12, LUI-35, DEC-135, DEC-140, DEC-150,
DEC-152 (`label.clock.reference`), the CPU support tags and the DEC-153 relabel mode: M6b's criterion is met.

## 3. M0b.7: capabilities.md

[../../hardware/capabilities.md](../../hardware/capabilities.md) is brought up to date and marked final
(2026-10-16): the installed service's providers as `NT SERVICE\Perfy` (§3.3, SG2R-F08), agent and broker placement
(§3.2), ADL PMLog (§6), the batch-3 Ryzen Master fields in production (§5), the PawnIO modules, pins, allowed calls
and staged batches (§8), NVML (§6.1), the CPU support beyond this machine and the IntelMSR state, unpinned and never
run elevated (§9), open points (§10) and a table of the changes since 2026-10-04 (§11). Leakcheck: ok.

- The document part of M0b.7 can be marked done.
- Not met in the row's "Required" column: "machine profile used by the `hw` tier": the profile exists
  (`tests/machines/`, written at 1dc85c21, SG2 B2-F02, not SG2-fix-1 as the row says) but no code reads it
  (capabilities.md §7; §1.3 action 2 here).
- Found and left open (capabilities.md §10): no `Get-ProcessMitigation` readback of the installed collector or
  agent (SG2-16, SG6D-F05); SG2-11, SG2-43, SG2-48 and the Perflib event check of SG2R-F08 are recorded nowhere;
  PawnIO's Tctl reads 3.8-5.6 °C above the SDK's, cause unknown; the batch-3 date is 2026-10-10 in its results
  folder and commit, 2026-10-11 in DEC-118 and BC-430; sensors.md §5.5 still marks RDNA 4 PMLog support
  *(unverified)* and cpu-support.md's status line still says "Not implemented".

## 4. M8 VR spike

[N3-vr-spike.md](N3-vr-spike.md): what VR support would need per runtime (Meta LibOVR, OpenVR, OpenXR, Windows Mixed
Reality, streaming apps), what exists, risks, effort and the options A build (Meta only, 30-45 commits, a gate, three
exceptions to the loader and mitigation rules, an API Meta stopped supporting on 2022-08-31), B drop, C drop
headset timing and fix the existing VR path (5-8 commits, no new gate). Recommendation: C. No implementation. Two
defects of the existing path are recorded there: VRS-F01 (Major, only Meta Link is detected as VR) and VRS-F02
(Minor, PresentMon still captures a VR game whose frames are dropped). The M8 row waits for the user's pick
(question 1 of the report).

## 5. M5 LB: the findings of the 0.1.228 live audit against today's code

As of: 2026-10-16, code at fd5b76cc plus this series. Method: each finding of
[live-audit-0.1.228-2026-10-10.md](../../design/review-notes/live-audit-0.1.228-2026-10-10.md) was located in the
code by its UI strings and compared with the later audits (LC-* of
[live-audit-0.1.352-2026-10-15.md](../../design/review-notes/live-audit-0.1.352-2026-10-15.md), fixed per
the N3 live-fix track (commits of 2026-10-16); LD-* of the 0.1.361 audit, untracked in the main working tree), git history and the
tests. Counts: 10 fixed; 3 fixed except one part (LB-11 and LB-13 by this series, LB-17); 8 open or partly open
(LB-02, LB-03, LB-09, LB-15 and LB-19 in History, which the user parked; LB-06, a decision; LB-12 and LB-16 partly,
in the other track's pages); 0 obsolete.

| ID | Finding | Status | Evidence |
|---|---|---|---|
| LB-01 | Now CPU card in its narrow form at 1600 px | fixed | d1763439 removed the "sources differ" cell that latched `WideForm`; 228c722f fixed-width value cells; the 0.1.352 audit saw the wide card. Tests `ui_now_cpu` `the_cpu_tables_keep_their_shape_when_a_load_gains_a_digit`, `extreme_cpu_values_keep_the_shape_of_the_tables`. Residual: `WideForm::fits` does not measure again once latched, no kittest at 1067 pt |
| LB-02 | History: one series' missing seconds not counted, line bridges them | open, History (parked) | lines break at gaps (`history/chart.rs` `envelope_lines`); the gap line counts only intervals every series lacks (`history/gaps.rs` `chart_lacking`); re-reported as LC-04; parked with next step 75 |
| LB-03 | History legend tables show about 2 rows | open, History (parked) | `history/legend.rs` `table` unchanged; re-reported as LC-03 |
| LB-04 | Compare anchor names agent placeholders, more than 4 subjects | fixed | eec4bdf7, 5e60e0e3 (LC-05: `compare.rs` `anchor_text`, `ANCHOR_SUBJECTS` 4, minor changes counted); tests `ui_compare` `a_change_names_what_can_affect_performance_first_and_no_ids_in_both_themes`, `an_agent_restart_is_not_the_default_change_in_both_themes` |
| LB-05 | Tctl "sources differ" in the warning colour | fixed | d1763439 (DEC-127): 60 s means with a 3 °C tolerance, lasting gaps only, on Sensors & coverage and never on Now; tests `ui_now` `a_lasting_gap_is_reported_on_sensors_and_never_on_now`, `a_short_gap_is_not_reported` |
| LB-06 | Top-bar workload label changes every 4.6 s (LA-11) | open, needs a decision | no label hysteresis or minimum display time (`app.rs` `limiter_line` shows `Model::current_label`); not measured in the LC and LD audits. Options in §5.2, question 1 |
| LB-07 | Compare change selector and Units chips run past the window | fixed (selector) | 5e60e0e3 `anchor_row` width capped and wrapped; the Units row was not re-reported at 1000 px (6890e903 offers only the workloads the user runs). Not checked: all 8 workloads at 667 pt (Compare: other agent) |
| LB-08 | Raw rule codes in the Build advice | fixed | 3762ef56, 30220b88 (LC-08); test `ui_advice` `after_and_the_collapsible_headers_name_items_by_title_in_both_themes` |
| LB-09 | History empty Frame rate chart: gap shorter than the range, no text in the plot | open, History (parked) | `history/gaps.rs` `chart_lacking` counts over the answer's range; re-reported as LC-04 |
| LB-10 | Advice: two D5 cards, red Alert for a change, D4 decimals, confidence case | fixed | 9ac2575e (test `a_resolved_x3d_change_is_information_on_the_configuration_card`), b3a8bf05 |
| LB-11 | Half-width cards, ragged right edges (Now board card, Sensors cards) | Sensors part fixed by this series; Now board card open (other agent's files) | Sensors & coverage cards: see §5.1. Now's board card in its one-column form (`now/mod.rs` `fit.board_single`) ends at its content: Now is the other agent's |
| LB-12 | Timeline lane names cut, no "No workload" swatch, nested colons, a legend word wraps alone | partly fixed | swatch: 3aa8f5ff (LC-17, test `the_legend_names_the_colours_of_the_lanes_in_both_themes`); colons: d99ec973 (DEC-128). Open: lane names cut (`lanes.rs` `label_width`, re-reported as LD-08) and swatch and word in separate wrapped widgets (`timeline.rs` `legend_entry`); the Bottlenecks page is the other agent's |
| LB-13 | Inventory: SID in a PATH entry, "unknown medium", disks E:, D:, C:, three page-file rows, WSL line | fixed except "unknown medium" | page file: 331eb9e4 (LC-19). SID, disk order and WSL wording: this series (§5.1). Open: a USB stick reads "unknown medium" because the inventory has no bus-type fact (a collector change, question 3) |
| LB-14 | Amber series colour close to the warning colour | fixed | 23c90a30 (DEC-134 P3a), test `palette` `the_palettes_stay_apart_from_the_warning_colour`; 3aa8f5ff workload colours |
| LB-15 | History busiest-thread line draws vertical streaks | open, History (parked) | `history/cpu.rs` dashed `cpu.thread.max_busy` unchanged |
| LB-16 | Now drive tables: Min and Max not aligned, headings name no window | partly fixed | alignment: 228c722f (fixed-width cells), seen on 0.1.352. Open: `RING_HEADINGS` "Min", "Max" with the window in the hover only (`now/cards.rs`); Now's drive tables are the other agent's (related: LD-03) |
| LB-17 | Units: GPU clocks below 1 GHz, "0 bit/s" in Settings, operation-rate decimals | fixed except the decimals | 07a618c3, b3a8bf05 (tests `the_units_list_names_every_symbol_the_formats_write`, `clocks_read_in_ghz_and_mhz_on_request`). Open: `format.rs` `scale_value` writes "3.0 /s" beside "933 /s" (07a618c3 left it as a product choice; question 2) |
| LB-18 | Two duty values for one pump, a duty for a header without fan | fixed | 7f6a2246, test `ui_now` `the_duty_of_a_header_with_no_fan_reads_a_dash` |
| LB-19 | History overview dates drawn over the bars | open, History (parked) | `history/navigator.rs` `show`; re-reported as LC-21 and LD-10 |
| LB-20 | Sensors source name and id wrap | fixed | d1763439 (BC-561, `layout_no_wrap`); `ui_widths` sweep |
| LB-21 | Top-bar text moves when the limiter dot appears | fixed | b3a8bf05 (BC-571, `widgets::dot_space`), test `ui_shell` `the_workload_text_does_not_move_when_the_limiter_dot_appears` |

### 5.1 Fixed in this series

| Finding | Commit | Bug class | Tests |
|---|---|---|---|
| LB-13 Components inventory: a PATH entry writable by a service account says so without the SID (the received value with the SID stays in the hover text); the disks are numbered and listed by their first drive letter, as Now and History name them (disks without a letter after them); "WSL configuration: no user profile" reads "not read: the service has no user profile" | 337be2df | none (polish) | `ui_sensors` `inventory_values_are_written_in_words_in_both_themes` (failed before: SID shown, disks E:, D:, C:, the WSL value as received); unit `disks_are_numbered_by_their_first_drive_letter` |
| LB-11 Sensors & coverage: every card of the page is as wide as the page, so the right edges line up; each card frame is named `Card: <title>` for AccessKit, as Now's card rows | this commit | none (polish) | `ui_sensors` `the_cards_of_sensors_and_coverage_share_one_right_edge` (failed before: the cards ended at their content) |

### 5.2 Open questions

1. LB-06, the top-bar label changes every few seconds. Options: A a minimum display time of the top-bar label in the
   window (for example 10 s, the label changes only when the new one has held that long), no classifier change; B
   label hysteresis in the classifier (a `CLASSIFIER_VERSION` raise and a relabel, changes the Bottlenecks lanes);
   C no change (the label is per second by design). Recommendation: A, because it changes only what the top bar
   shows and keeps the stored labels and the other pages as they are.
2. LB-17, operation rates: "3.0 /s" beside "933 /s". Options: A integers from 10 /s, one decimal below (as the
   other rates); B always integers; C no change. Recommendation: A, the rule the byte rates already follow.
3. LB-13, a USB stick reads "unknown medium". Options: A the collector stores the storage bus type
   (`disk.N.bus`, read with the storage descriptor it already queries) and the window writes "USB"; B the window
   writes "unknown medium" as today. Recommendation: A at the next inventory change (the wire carries inventory keys
   as text, no format change).

## 6. For the orchestrator

| Row | Can be marked done | Condition or what remains |
|---|---|---|
| M2c | yes | every criterion met (§1) |
| M2a | yes, with two acceptances | parser evidence without a committed raw capture, and the unread machine profile (§1.2, §1.3 actions 1 and 2) |
| M2b | yes, with the same two acceptances | as M2a |
| M6b | yes | offline = online on every fixture, the later ones included (§2) |
| M0b.7 | the document part, yes | the row's "machine profile used by the `hw` tier" is not met (§3, §1.3 action 2) |
| M8 | no | the VR spike report is written; the row waits for the user's pick of option A, B or C (§4) |
| M5 | no | LB re-checked (§5): 5 open findings in the parked History, LB-06 and two other questions for the user (§5.2), LB-12 and LB-16 parts in the other track's pages |

New next-step candidates found by this run: §1.3 actions 1 to 5, the capabilities.md §10 open points, the VR report's
actions 1 to 7 (VRS-F01, VRS-F02), §5.2 questions 1 to 3, and the M8 test
`hw_a_3d_window_in_the_foreground_is_named_the_frame_target` re-run on a quiet machine.
