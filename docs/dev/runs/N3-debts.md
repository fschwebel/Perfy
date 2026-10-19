# N3 smaller debts: FLAKY-LOAD, ADVFIX-FOLLOW, FILL-HARDEN, TIMED-SLOT

Resume notes of four items of [PROGRESS.md](../PROGRESS.md) "Next steps" (#78, #72, #57, #56), worked in the worktree
`..\Perfy-wt-n28-debt` on branch `wt/n28-debt`. Nothing runs elevated or as a service: tests and the console host only.

Status: resumed and committed, 2026-10-17. The subscription test fix, TIMED-SLOT, FILL-HARDEN (L1, I3, I2, I1) and
ADVFIX-FOLLOW (F05, F01, F04, F07, F02, F03, F06, F09, F10, F12) are committed on this branch, each after
`cargo xtask check` exited 0 in the gate worktree. Integrated into `main` 2026-10-17 (0914ddea..70624126, each cherry-pick gated on `main`; 9251d71c's content was
already on `main`). Still open: the FLAKY-LOAD load proof after the fixes.

## Rules

- One commit per finding or item (subject prefix = the item or finding id), each after `cargo xtask check` exits 0
  (`CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=10`, `NEXTEST_TEST_THREADS=10`), started from Bash
  (`ProbeBatch.Tests.ps1` fails in Windows PowerShell 5.1 under a parent without a console, the SG6 track's note).
- Bug classes from BC-2500 on (parallel tracks take other ranges).
- Service code (collector, store, broker) is reviewed by the orchestrator before a release: listed below.
- `docs/dev/PROGRESS.md` is not edited here (the orchestrator does it).

## Plan

| # | Item | Status |
|---|---|---|
| 1 | #78 FLAKY-LOAD | 8 commits (below); the subscription test committed (9207dc7e); load proof after the fixes not run |
| 2 | #72 ADVFIX-FOLLOW: N3V-F05 (Medium), N3V-F01, N3V-F04, N3V-F07; Info N3V-F02, F03, F06, F09, N3A-F10 to F12 | committed 441c982e..9213695d, one commit per finding, each gated; N3A-F11: no change |
| 3 | #57 FILL-HARDEN: L1, I2, I3, I1 | committed fafc5aad, a812a8d4, 30d1ba29, 08c11b9a, each gated |
| 4 | #56 TIMED-SLOT | committed 111d0b57, gated |

## Item 1: FLAKY-LOAD

| Test | Cause found | Fix (bug class) | Commit |
|---|---|---|---|
| perfy-store `slow_kill_harness_200_iterations` | a store bug: a seal stores unstaged ticks without the labels and events queued with them; a kill before the next stage commit lost an episode | `seal_group` stages first (BC-2500), deterministic test (failed "0 episodes stored, 1 expected" before) | 9251d71c |
| perfy-store `a_maintenance_pass_rewrites_older_blobs` | the 200 ms rewrite budget can end the pass after one row | rows budget, unlimited time (BC-2501) | 887efc2e |
| perfy-broker `a_helper_that_keeps_flooding_is_ended` and its settle twin | the drop allowance refills while a spread-out flood arrives: the end count is above 241 | assert more than `MAX_DROPPED` (BC-2502) | e79c5516 |
| perfy-broker and perfy-ipc `os_connections_above_the_limit_are_closed` | broker: the third Hello's write races the server's close (error 232: once in 50 runs 12 at a time under load, and every time with a 300 ms pause); IPC: a 5 s wait that gave up silently | write may fail; asserted wait (BC-2503) | 1e7450ae |
| perfy-agent `os_closing_the_supervisor_closes_its_worker` | the worker closes its pipe before its process ends | poll the process snapshot (BC-2504) | chain (see git log) |
| perfy-collector `the_pacer_keeps_the_work_within_its_budget` | not load: the process's CPU time under `cargo test` counts every test thread | `perfy_win::sched::thread_cpu_time_us` (BC-2505) | chain |
| perfy-collector heavy-gamer 2 s bound | the slow tier runs one test per CPU, not alone; the 5 s default twins bound the wall time | `threads-required` for the slow twins; CPU-time bounds for the default twins, AI placement and X3D reads (BC-1050) | chain |
| perfy-collect `a_slow_on_event_under_the_event_limit_is_not_a_hang` | the late frames close with the reports that reached the supervisor first | read until the frame of 6 s (BC-2506) | chain |
| perfy-collector `tests/ipc.rs` `os_subscribe_continues_without_hole_or_duplicate` (SG6 track) | inferred, not reproduced: the runtime skips a tick when a lane wakes more than 1 s late (`schedule.rs`), so the push and the store both miss it and "consecutive ticks" fails | rising ticks equal to the store's, the skipped seconds logged (BC-2510, `bc-2510.md`) | 9207dc7e; the load proof is still to run (`before2\ipc-*.exe` holds the old test) |

The "chain" commits are those of `chain1.sh` after 1e7450ae (FLAKY-LOAD agent, thread CPU, bounds, on_event); if
the chain stopped at a failure, `logs\chain1.out` and `logs\gate-<name>.log` in the scratch folder say where.

## Load proof

Load: `load.sh` loops `cargo build -j32 --workspace --all-targets --locked --offline` and `cargo clean` of a target
dir of its own (about 60 s per build); `proof.sh BINDIR OUT 50 N LIST` runs each test 50 times, N at a time, from
copies of the test binaries.

- Before the fixes (baseline binaries, 4 at a time): every listed test passed 50 of 50 except the slow heavy-gamer
  twin (48 of 50 failed, 2.02 s to 3.31 s, median 2.14 s); the default twin reached 3.9 s of its 5 s wall bound.
- Before the fixes, 12 at a time, the eight quick tests: one failure in 400 runs, the broker's third connection
  (`WriteFile` error 232 in `connect`'s write, the race fixed by 1e7450ae).
- After the fixes: not run (stopped). Next: build the test binaries of the branch, copy them, start `load.sh`, run
  `proof.sh` with `list-quick.txt`, `list-heavy.txt` and `list-kill.txt` (the kill harness 50 times), 12 at a time
  for the quick list; the slow twin is expected to fail under an external build (BC-1050: it holds alone).

## Next (in this order)

Scratch tools in `<session scratch>\n28\` (a shared folder; this track's files only there): `gate.sh NAME MSG BCFILES
PATH[=SOURCE]...` (gates in `..\Perfy-wt-n28-gate`, commits there, then resets this branch to the commit), `bcadd.py`
(appends a class, or applies `REPLACE` specs), `pick.py WORKTREE FILE OUT START...` (HEAD plus the `git diff -U0`
hunks with these old start lines), `i3only.py`, `spec\*.md` (one `REPLACE` spec per commit for the files several
commits change; `rm-*` specs remove a later commit's edit), `msg\*.txt` (commit messages), `bc\*.md` (classes, in
order 2509 / 975 / 1610 / 1640-f01 / 2507 / 1650-f07 / 1640-f02 / 2508 / 1610-f06 / 1650-f09 / 2510). A file that
several commits change is built per commit from HEAD with that commit's hunks or specs only.

1. FLAKY-LOAD subscription test: run the old and new test under load; commit with `msg\8b-subscribe.txt`, `bc-2510`.
2. FLAKY-LOAD load proof, then this record.
3. TIMED-SLOT: advice_bg.rs, ipc.md, threat-model.md, advisor.md (spec `timed-advisor`); `bc-2204`.
4. FILL-HARDEN L1 (volume.rs, sensors.md spec `l1-sensors`, `bc-74`); I3 (`i3only.py` outputs, advice_cmd.rs with
   spec `rm-i2-advice-cmd`, advisor.md spec `i3-advisor`, `bc-2509`); I2 (the work tree's files, spec `i2-advisor`,
   `bc-975`); I1 (sensors.md spec `i1-sensors`, documentation only).
5. ADVFIX-FOLLOW: N3V-F05 (workload_cmd.rs without the `scan_hours` hunk, workload_cmd_tests.rs without the F04
   test, workload_rules.rs, spec `f05-advisor`, `bc-1610`); N3V-F01 (words.rs without the `doubled_words` hunks,
   `bc-1640-f01`); N3V-F04 (`bc-2507`); N3V-F07 (workload_cpu.rs F07 hunks with spec `rm-f09-cpu`, the F07 test,
   specs `f07-advisor`, `f07-cpusupport`, `bc-1650-f07`); N3V-F02 (`bc-1640-f02`); N3V-F03 (specs `f03-*`, goldens,
   `bc-2508`); N3V-F06 (spec `f06-advisor`, `bc-1610-f06`); N3V-F09 (spec `f09-cpusupport`, `bc-1650-f09`); N3A-F10
   and N3A-F12 (specs `f10-cpusupport`, `f12-cpusupport`, documentation of the implemented choices kept by the user's
   decision of 2026-10-15). N3A-F11: no change (review: none required). Before gating them, run perfy-analyze's
   tests: the value check (F01) and the doubled-word check (F02) read every golden and may need a description verb
   or a phrasing more.
6. A next step to propose (not done): D2's and D3's mandatory reads (`soc_voltage`, `disks`) end the Advice
   evaluation at one series' store error (BC-2509 "Kept").

## Service code changed (for the orchestrator's review)

Committed:

- `perfy-store` `writer.rs` `Writer::seal_group`: stages everything pending before a seal when labels or events are
  pending (9251d71c, BC-2500).
- `perfy-win` `sched.rs` `thread_cpu_time_us` (new, `GetThreadTimes`; used by tests only, linked into every binary;
  the chain's thread-CPU commit).

Committed 2026-10-17 (to review at integration): `perfy-win` `volume.rs` `letter_space` (L1); `perfy-collector`
`ipc/advice_bg.rs` (TIMED-SLOT), `advice_drive.rs` and `advice_cmd.rs` (I2, I3), `workload_cmd.rs` (N3V-F05, F04);
`perfy-analyze` advice texts run inside the collector's Advice evaluation (N3V-F03, F06, F07, F09; F01 and F02 are
test-time checks). Also `perfy-store` `writer.rs` (9251d71c, above) is not in `main` yet.

## Log

- 2026-10-16: worktree created from `main` at fd5b76cc; baseline gate passed (12 min 49 s, 4426 tests).
- 2026-10-16: the scratch folder is shared with other sessions: this track's files moved to `<scratch>\n28\`; an older
  `gate.sh` of an earlier session at the top level was overwritten by this track's first version (no current session
  used it).
- 2026-10-16: commits 9251d71c, 887efc2e; paused 09:45 to 12:40; e79c5516, 1e7450ae, then the chain of four; stopped
  at the orchestrator's request (usage budget).
- 2026-10-17: resumed. The mixed work tree was split into unitary commits, each gated green in
  `..\Perfy-wt-n28-gate` before it moved this branch: 2f1328d3 (OS build 26300, patch-equivalent to `main`'s
  a2f1e580), TIMED-SLOT, FILL-HARDEN L1/I3/I2/I1, ADVFIX F05/F01/F04/F07/F02/F03/F06/F09/F10/F12, and the
  subscription test. Two test corrections of the track's own edits were needed: F01's first gate failed on F02's
  doubled-word cases (split out), and F07's purchase test still expected the pre-F03 wording (updated, with the two
  week goldens; F03's own commit then holds its documents and BC-2508). A copied file kept its old mtime once and
  cargo reused a stale build (F09); copies are touched since. The load proof after the fixes is still to run.
