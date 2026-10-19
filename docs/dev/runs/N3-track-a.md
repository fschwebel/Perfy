# N3 track A: CPU topology groups, facts and series (CS-A1 to CS-A3)

Resume record of track A of [cpu-support.md](../../design/cpu-support.md) §9.1, items CS-A1 to CS-A3 only (CS-A4 to
CS-A8 wait for the DEC-150 change to `perfy-analyze`). Worktree `..\Perfy-wt-n12-a`, branch `wt/n12-a`, from `main`
at `7811c584`.

Status: CS-A1 to CS-A3 done and integrated on `main` (cb1b8f84..4751a8ea); CS-A4 to CS-A8 in progress, 2026-10-15,
on branch `wt/n12-a` reset to `main` at `ba0291fc`.

## Done

- CS-A1 (committed, `CPU-SUPPORT A1`): grouping rule in `Layout::from_topology` (`GroupKind`), eight fixtures (the seven of §8.1 and
  `ryzen-9-9950x3d`, which a `hw_` test matches against this machine), goldens, raw-buffer round trip, property and
  fault tests. AMD goldens differ from the pre-change code only in the new group kind columns.

- CS-A2 (committed, `CPU-SUPPORT A2`): `cpu.vendor`, `cpu.family`, `cpu.model`, `cpu.stepping` (`0x` + upper-case hex, no padding),
  `cpu.pkgP.ccdC.{kind,efficiency_class,cores,lps,l2_bytes,l3_bytes}`, `cpu.hybrid`, `cpu.smt` (`yes`/`no`) from
  `inventory_platform::cpu_topology` (replaces `l3`; `l3.error` kept). Goldens gained the `fact` lines.

- CS-A3 (committed, `CPU-SUPPORT A3`): EMI `RAPL_Package<P>_PP0` -> `cpu.power.cores@cpu/pkgP` when no core channel (and
  `cpu.power.noncore` = PKG - PP0), `_PP1` -> `cpu.power.graphics` and `cpu.energy.graphics`; other names listed as the
  inventory fact `emi.unknown_channels`; PDH `cpu.performance.limit` (min, ratio) and `cpu.performance.limit.flags`
  (OR) per package, optional counters, appended last. Catalogue rows flipped to `Implemented("CS")`.

## Next

Plan for CS-A4 to CS-A8 (one commit each, gate first):

1. CS-A4 (committed, `CPU-SUPPORT A4`): `Tag` codes 38-43 (`ecore_misplaced`, `ccd_split_game`, `pl1_limit`, `pl2_limit`, `current_limit`,
   `prochot`; the last code on `main` is `cpu_split` 37), names, CPU_ALL gate for pl1/pl2/current,
   `pipeline::resource_tags`, analytics.md §6. Never set yet: no classifier version change.
2. CS-A5 (committed, `CPU-SUPPORT A5`): mapper and signals. `Inventory.cpu` (vendor, name, TjMax from `advice::cpus`), `CcdInfo.kind`,
   `efficiency_class`, `lps`; `CpuSignals.msr` (Intel package temperature and limit, throttle mask validated as an
   exact integer in 0..2^24 then masked with `throttle::ALL`, N3B-F09; PL1, PL2, Tau), `sdk.chtc_limit_c` from
   `cpu.htc.limit`, `ccd_unparked` per group. P/E busy derived in tags from `ccd_busy` and the group facts.
3. CS-A6 (committed, `CPU-SUPPORT A6`): thermal limit = SDK cHTC, else facts TjMax, else none (CS-F02); Intel bit 0 in 3 of 5; `ppt_prior_w` and
   `learned_power_plateau_w` removed (CS-F01); plateau rule with a reusable `EpisodeClock` (median actual frequency
   over the episode's first 10 s; `clock_deficit` untouched). CLASSIFIER_VERSION 6 and its `LABEL_CHANGES` row.
4. CS-A7 (committed, `CPU-SUPPORT A7`): `ecore_misplaced`, `ccd_split_game`, `prochot`, `pl1_limit`, `pl2_limit`, `current_limit`.
5. CS-A8 (committed, `CPU-SUPPORT A8`): Explain wording (§6.4) and fixtures F16-F21 plus the CS-F01 regression.
7. COOLING-LEARN (committed, `COOLING-REF Learn a cool-start clock`; user decision 2026-10-15, same DEC-152): X.cooling's learned cool-start clock: P90 of the
   first-10-s medians of the CPU_ALL episodes of the last 30 days that started ≥ 15 °C below the limit (≥ 5 such
   episodes), reset at the last CPU or BIOS change event; per thermal_limit episode the reference is
   max(own first-10-s median, learned clock). Advice only (no classifier state). Reads: stored CPU_ALL episodes and
   the first 10 s of `cpu.freq.actual` and the temperature series, bounded. Order: after A8.
6. COOLING-REF (committed, `COOLING-REF`; user decision for next step 61, option 1; DEC-152): `clock_deficit` against the per-episode
   reference of A6 (median actual frequency over the episode's first 10 s), `freq_reference_mhz` filled from it;
   X.cooling texts with measured clocks; analytics.md §6, advisor.md; fixtures cooled, weak, starts hot, NaN.
   Order: after A6, before A7. Classifier version 6 covers A6 and COOLING-REF (one row, workloads extended).

## Open questions

- Gate flakes seen under load (passed alone and on the gate re-run): `perfy-agent::agent
  os_closing_the_supervisor_closes_its_worker`, `perfy-collect providers::gpu::tests::os_pdh_provider_samples_twice_
  with_an_invalid_first_rate`, `perfy-store migrate::tests::a_maintenance_pass_rewrites_older_blobs`.
- `doctor` does not list unknown EMI channels (that is `perfy-collector`, not this track's files); the inventory fact
  `emi.unknown_channels` carries them instead. The capability reason `UnknownChannels` of §4.5 is not added (a
  `ReasonCode` is a wire value): the provider stays Supported with the known channels.
- `perfy_win::cpu::CpuIdentity` gained a `stepping` field (CS-A2 needs it): a struct literal in another track
  (B, broker tests) needs the field added at integration.

## How to resume

Environment for every cargo command: `CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=10`, `NEXTEST_TEST_THREADS=10`. Commit
each item after `cargo xtask check` exits 0, subject prefix `CPU-SUPPORT A<n>`. Do not edit `docs/dev/PROGRESS.md`,
the root `Cargo.toml` or `crates/perfy-analyze`.
