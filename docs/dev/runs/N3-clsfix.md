# N3 classifier review fixes (N3C-F01, F04-F11, F14)

Resume notes of the fixes of the classifier review
([N3-review-2026-10-15-classifier.md](../../security/audits/N3-review-2026-10-15-classifier.md)), worked in the
worktree `..\Perfy-wt-n15-clsfix` on branch `wt/n15-clsfix`. Nothing runs elevated or as a service.

Status: done, 2026-10-15 (six commits on `wt/n15-clsfix`, not integrated; the report's copy on this branch has the
updated Status lines).

## Plan (one commit each, after `cargo xtask check` exits 0)

| # | Item | Status |
|---|---|---|
| 1 | `N3C-F01` (and F15): store the CPU_ALL episode reference clock as `label.clock.reference`; Explain, the cross scan and the cool-start read use it; Explain's "differs" check compares tags | done, efc11b93 |
| 2 | `N3C-F04`, `N3C-F05`: shared range helpers for temperature limits (50-150 °C) and clocks (above 0, at most 20 GHz) | done, a111a486 |
| 3 | `N3C-F06`, F07, F08, F10: tags.rs and mapper.rs, with the review's D3, D4, D5 cases | done, 3d0bcc78 |
| 4 | `N3C-F09`: the plateau rule without a temperature reading says "power or temperature" | done, 6556d022 |
| 5 | `N3C-F14`: version 6 comments in record.rs and compare_cmd.rs (and analytics.md §11.1) | done, cd4d63a2 |
| 6 | `N3C-F11`: cool-start read measured on a measure store with CPU_ALL runs, overhead.md §8.4 | done (this commit) |

Not in this brief: N3C-F02 (integrated on `main` with 722fd095), N3C-F03 and N3C-F12 (another agent:
`advice/workload_rules.rs` texts and `CrossCount::hour`), N3C-F13 (no change needed).

## Environment

`CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=10`, `NEXTEST_TEST_THREADS=10`, target in the worktree's own `target\`.
The gate takes about 20-25 minutes here (nextest about 4-5 minutes, the PowerShell checks most of the rest).

## Decisions (orchestrator, 2026-10-15)

- F01 option (a): a stored label series, one value per second while a run lasts; no store schema change.
- F09 option (a): keep the plateau rule without a temperature reading; word its Explain line "power or temperature".
- `CLASSIFIER_VERSION`: the installed release 0.1.333 has version 4; no v5 or v6 build has run as a service, so the
  tag changes of items 2 and 3 stay in version 6 (its comment lists them).

## Notes

- The review report is untracked in the main tree; the last commit adds a copy with updated Status lines.
- Bug classes: BC-1500 to BC-1506 (new classes of this brief).
- Item 1 design: `label.clock.reference` (CPU package, Hz, 0.5 MHz: a median of 1 MHz readings is exact, so a
  recompute taking it gives the online tags; storage.md §9 notes the exception) is written every second (missing
  outside a run and in its first 10 s). `CpuSignals::stored_reference_mhz` is filled only by `recompute::read`;
  `TagState` takes it for the run that began at the first second it evaluated (`opening`; a reset keeps `seen`).
  The cross scan uses the stored value from the series' `first_ts` on and rebuilds before it (labels of older
  builds), without the 15 min preroll when the block is after `first_ts`. The cool-start read takes the first
  stored reference that starts a run within 15 s before to 70 s after the episode start (the run began 10 s before
  that second; temperature and limit from those 10 s) and keeps only those seconds while reading (N3C-F11's memory
  part); runs before `first_ts` keep the frequency median. BC-1500 also lists `smr_cliff` B0 and the AI `offload`
  and `kv_growth` references (not fixed; Explain now notes a tag difference).
- Item 6: a release `cargo nextest --release` run is refused (`fault-battery` compile error), so the release figures
  come from console hosts (this branch and a temporary detached worktree of 722fd095, removed afterwards) on copies
  of the store kept with `PERFY_ADVICE_MEASURE_DIR` in the session's scratch folder (§8.4). The measure store now
  takes about 5 minutes to write in the debug slow test.
