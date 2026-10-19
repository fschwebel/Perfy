# N3 track C: CPU advice rules (CS-C1 to CS-C6)

Track C of [cpu-support.md](../../design/cpu-support.md) §9.3 in the worktree `..\Perfy-wt-n12-c` (branch `wt/n12-c`).
CS-C1 to CS-C3 were integrated on main; CS-C4 to CS-C6 run on `wt/n12-c` reset to main at `bf0edd7b` (track A's
A4-A8, the collector wiring of `CpuTelemetry` 6d7e678f, COOLING-REF part 1), with main merged at ce573a55 for
COOLING-REF part 2 (722fd095) before the review fixes N3C-F03 and N3C-F12.

Status: CS-C1 to CS-C6, N3C-F03 and N3C-F12 committed on `wt/n12-c` (2026-10-15).

## Done

- CS-C1 (33a4b89b): `advice/cpus.rs` (32 rows), `advice/cpus_tests.rs` (10 tests), advisor.md §6.4, §11.
- CS-C2 (9c0a5fe4): D1 Intel microcode (Info while unverified, Intel flash wording), D5 scope from L3 facts or the
  table; `rules_cpu_tests.rs` (9 tests), five CPU fixtures with goldens `advice-cpu-*.txt`.
- CS-C3 (9b59cecc): D12, D13, D14 in `advice/cpu_rules.rs` (14 tests), `CpuTelemetry`, `advice::evaluate_with`.
- CS-C4 (9171d93a): GAME.ecores in `advice/workload_cpu.rs` (a child module of `workload_rules`), four tests, golden
  `workload-advice-intel-hybrid-ecores.txt`; fixtures `cpu-ryzen-9-7950x`, `cpu-ryzen-7-7700x`, `cpu-core-ultra-9-285k`.
- N3C-F03 (5f9f3e7a): thermal-limit seconds at a measured power or current limit leave X.cooling's deficit (cross
  scan and rollup bound), Inputs line, BC-1400, two regression tests.
- N3C-F12 (98af42ff): "From a cool start it reaches about 5.4 GHz (the 90th percentile of ...); held at 95 °C, it ran
  at 4.8 GHz.", DEC-152's example corrected.
- CS-C5 (bac1d27f): X.power, X.vrm, X.cooling family notes (one line in the shared rule), GAME.cpu1t family hook,
  BUILD.cpu purchase category; five tests, goldens `workload-advice-intel-hybrid-week.txt` and
  `workload-advice-ryzen-9-7950x-week.txt` (power-limit and thermal seconds on different days, since N3C-F03 leaves a
  day's power seconds out of its cooling count); this machine's goldens unchanged.
- CS-C6: `words::problems` refuses values for PL1, PL2, Tau, ICCmax, PBO, Curve Optimizer, voltage offsets,
  Vcore and undervolts; `Item::family_title` (D2 "Memory profile (XMP)", D3 "Resizable BAR" on Intel); XMP instead
  of EXPO on Intel in D1, D2, D9, the post-BIOS check, the stability watch and AI.membw; D2 without the UCLK step and
  the SoC note on Intel; D5 "Core placement for games" not applicable without a word about V-Cache; goldens of the
  eight CPU fixtures (D1, D2, D3, D5, D12-D14), never-say tests for day-0 and telemetry texts; the
  `edge-rebar-off` golden (a 9700X) changes its D5 card only; this machine's goldens unchanged. The first gate run
  failed once on `perfy-store` `a_maintenance_pass_rewrites_older_blobs` (unrelated; passed alone and on the re-run).

## Next

1. Integration by the orchestrator (cherry-pick, combined gate).

## Open questions

- GAME.ecores names no clock difference: the per-group frequencies of cpu-support.md §7.3 are not in
  `WorkloadTelemetry` (adding a field needs the collector's `workload_cmd.rs`).
- N3C-F03 leaves the power-limit seconds out of the deficit (the coordinator's fix); the review's alternative (their
  own run reference for those seconds) is not used.
- The `MSR_PKG_POWER_LIMIT` lock bit has no series (cpu-support.md §4.3), so D14 does not show it.
- Facts to confirm at the facts review (all offline knowledge): every row of `advice::cpus`, Intel's fix 0x12F and
  its model list (CPUID 0xB7, 0xBF), the 2024 default profiles (253 W i7/i9, 181 W i5), the 9950X3D2 row (PPT and
  TjMax unknown).
