# N3 review, 2026-10-15: follow-ups of the Intel MSR review and next step 60

Security review of `git diff 75133dc6..8e468439` (52dcb8b9 N3B-F01, 25c29bd3 N3B-F12, f5e87085 N3B-F05/F06/F09,
6d7e678f CPU-TELEMETRY, 8e468439 N3B-F11). On this AMD machine the helper's behaviour is unchanged: there is no
IntelMSR lane, the start sends the same four statuses, and the AMD golden passes with its fixture unchanged since B2
(measured). Result: no High finding, one Medium, two Low, three Info. The Medium finding is N3F-F01: on Intel, the new
`msr failed=` status makes the helper's start exceed the supervisor's status burst. The diff may ship in a release run
as SYSTEM on this AMD machine.

Status: done, 2026-10-15; review of `main` at 8e468439 against 75133dc6. Nothing in the repository was edited, built
or committed apart from this report (not committed). Tests, probes and measurements ran on a `git archive` copy of
8e468439 in a scratch folder outside the repository, deleted afterwards. Severity uses the scale the review was asked
for (High, Medium, Low, Info). High and Medium correspond to Critical/Major and Minor-with-impact in
[report-style.md](../../dev/report-style.md#6-findings-and-severity). A statement is inferred from the code unless it
says measured. Follow-ups on `wt/n31-broker` (next step 66, 2026-11-01): F01 to F04 fixed; F05 named in checklist
item CP2G-07 (N4-BRK-04). Follow-ups on `wt/n31-collect` (2026-11-01): F05 and F06 fixed (CP2-10). The finding
texts below are those of the review.

## 1. Scope and method

| Area | Files (at 8e468439) |
|---|---|
| Staged runner | `scripts/admin/PerfyAdmin.psm1` (`Get-PerfyLibtestName`, `Select-PerfyElevatedTestName`, `Invoke-PerfyElevatedTestStep`), `scripts/admin/tests/ElevatedRunner.Tests.ps1`, the step scripts under `scripts/admin/steps/`, `crates/perfy-elevated-tests/src/lib.rs` |
| Helper and lane | `crates/perfy-broker/src/broker/pawnio_helper.rs` (`Budget`, `Session`, `Hardware::msr_cycle`, `start`, `sample_loop`, `load`), `intel_msr.rs` (`Failing`, `readable`, `failed`, `failures`, `read_cores`, `read_cycle`), `pawnio_calls.rs` (`Call::module`), and their tests |
| Supervisor | `crates/perfy-broker/src/broker/supervisor.rs` (`supervise`, `StatusBucket`), read for the status checks; not changed by the diff |
| Collector | `crates/perfy-collector/src/broker_client.rs` (`CoreEntities::of_this_machine`, `stored`), `crates/perfy-collect/src/providers/cpu.rs` (`core_entities`), `crates/perfy-model/src/board.rs` (`throttle::from_value`) |
| Advice | `crates/perfy-collector/src/advice_cpu.rs` (new), `advice_cmd.rs` (`evaluate`), `crates/perfy-analyze/src/advice/inputs.rs` |
| Documents and xtask | security-architecture.md §6-§6.1, threat-model.md TM-76, dependencies.md §11.2, testing.md, bug-classes.md BC-1190, `xtask/src/pawnio.rs` and `licence.rs` (`NEVER_COMMITTED`) |
| Rules | AGENTS.md §6, §9, §15; security-architecture.md §6-§7; ipc.md §9 (flood limits); TM-92 |

Method: the diff was read in full, together with the supervisor's status handling and the helper's start sequence.
Measurements (evidence in §7):

1. Focused tests of the tip: broker PawnIO, IntelMSR, pins and supervisor tests (the AMD golden included), collector
   advice and broker-client tests, `perfy-collect` layout tests, `perfy-model` board tests, xtask licence tests.
2. A scratch supervisor test (in the scratch copy only) that runs the real supervisor against the fake helper
   process sending the helper's start statuses back to back: the AMD sequence and the Intel sequence with one failed
   MSR.
3. The runner's own selection functions, from the tip's `PerfyAdmin.psm1`, in Windows PowerShell 5.1 and
   PowerShell 7: on the tip's elevated-test binary list, on adversarial names, and with an abbreviated or splatted
   switch. `ElevatedRunner.Tests.ps1` in both shells; PSScriptAnalyzer with the repository settings; ASCII and CRLF
   checks of the two changed PowerShell files.
4. The ADVICE-BG measurement test (`slow_the_advice_of_14_days_...`, debug build) on its 14-day store, then on the
   same store with a `gpu.util.3d` series for the reference facts' integrated GPU (1002:7551), so that the new D12
   read runs.

## 2. Checks

| # | Check | Result |
|---|---|---|
| 1 | The runner's skip rule `(\A|::)(user|pawnio)_` | Holds for the current crate. Measured: the tip's elevated binary lists 11 tests, and the runner's selection keeps the 5 `v9_*` tests in both shells. The rule is case-sensitive (`-cnotmatch`), and it matches only a segment that starts with `pawnio_`. Measured in both shells: `tests::Pawnio_upper`, `tests::PAWNIO_UPPER`, `tests::pawnio::hw_in_a_module` and any other name are selected; `pawnio_mod::any_test` is skipped (fail-safe). A mixed-case function name needs `#[allow(non_snake_case)]` to pass clippy `-D warnings`. Names are parsed by `\A([A-Za-z0-9_]+(::[A-Za-z0-9_]+)*): test\z` and passed one by one with `--exact`, so no name can widen the run. A line with a trailing `\r` or other text is dropped. See N3F-F03. |
| 1 | No elevated step passes `-IncludePawnio` | Yes. `Select-PerfyElevatedTestName` has one call site (PerfyAdmin.psm1:3149), without the switch. `IncludePawnio` appears nowhere in `scripts/admin/steps/`, `xtask/` or the bootstrap; the three callers of `Invoke-PerfyElevatedTestStep` (`run-elevated-tests.ps1`, `m0b5-batch.ps1`, `m0b5b-batch.ps1`) pass no switch. The Pester tripwire `-not $runner.Contains('IncludePawnio')` misses `-Inc` and a splatted key; measured in both shells that both bind the switch (N3F-F03). |
| 1 | AGENTS.md §9 | Measured: `PerfyAdmin.psm1` and `ElevatedRunner.Tests.ps1` have 0 non-ASCII bytes and CRLF on every line in the working tree (`i/lf w/crlf`, `text eol=crlf`). `ElevatedRunner.Tests.ps1` passes in 5.1.26100 and 7.6.6. PSScriptAnalyzer 1.25.0 with `PSScriptAnalyzerSettings.psd1`: 0 diagnostics on both files. The change adds no path, no execution and no import, so nothing under a user-writable path is executed elevated. |
| 2 | The second `Starting` status cannot be used to avoid the supervisor's checks | Yes. Before `Running`, a `Starting` status neither moves the init deadline (`init_timeout`, 30 s) nor admits samples: a sample before `Running` ends the run. The side-effect check runs at `Running` whatever came before. After a verified `Running`, a `Starting` without a `Resume` kills the helper. Every status takes from the status bucket, and the detail is cut to 64 printable characters (`Status::new`). The new status does trip that bucket for an honest helper on Intel (N3F-F01). |
| 3 | Hold-back and retry: none on AMD, bounded on Intel | On AMD there is no lane: `intel_lane` returns `None` unless `Module::IntelMsr.serves(vendor)`, so `msr_cycle` returns `Nothing` before any call, and `msr_due` is `None`. Measured: `os_the_real_cpu_identity_chooses_the_lane_and_the_modules` passes on this machine. On Intel the rate is bounded: per MSR (per core for 0x19C and 0x198), at most 3 failed reads in a row, then 1 per 60 s. Each start and `Resume` creates a new `IntelCpu` and allows 3 more. With 24 cores there are at most 53 keys, so at most 53 failed reads a minute after the first 3 per key, within the 2000-calls-per-second fuse. The number of reads over a session has no limit (N3F-F02). The `failing` map is bounded by 7 MSRs × 24 ranks. |
| 4 | Start-time cycle: no bus mutex, no change on AMD | Yes. `msr_cycle` builds `Session::new(exec, None, ...)` outside `locks.with_bus`, after the bus detections; a bus call in it is refused as fatal (`wrong_bus`). Without a lane it makes no call and `failures()` gives `None`, so the AMD start still sends four statuses (load, detecting, devices, Running). Measured: `the_amd_run_matches_the_golden_recorded_before_the_intel_work` passes on the tip. The fixture `pawnio-amd-run.txt` was last changed by 5ba8520b (B2) and keeps sha256 `2C5E6B83...1818`, the value of the previous review. |
| 5 | Session and budget constructors (N3B-F05) | Fixed. `Session::new` and `Budget::new` are private. The only production sessions are pawnio_helper.rs:770 (no bus, `msr_cycle`) and :787 (inside `locks.with_bus`). `for_tests` constructors are `#[cfg(test)]`. `Call::module` is an exhaustive match without a wildcard, so a new variant does not compile until it names its module. A test asserts `call.module().bus() == call.bus()` for every expressible call. `Bus::module` is now `#[cfg(test)]`. |
| 6 | `advice_cpu.rs`: bounded in time and size, no panic on stored data | Time is bounded by construction: the worker interrupts the evaluation at 60 s (advice_bg.rs `Schedule::deadline`), SQLite statements are interrupted, and `checkpoint()` runs before each read. At most 8 slices × (1 + GPU series) reads per integrated GPU, plus at most 32 reads for D14. Measured (debug build): the D12 and D14 part takes 0.00 s on the ADVICE-BG store and 0.32 s with a 1 Hz integrated-GPU series (7 days of `label.state` and `gpu.util.3d`), against totals of 13.5 s and 19.1 s. Size: one read holds at most one day of one series, which is 86 400 points at 1 Hz; `read_series` itself has no cap (N3F-F06). No panic path: only `get`/`get_mut`, saturating integer arithmetic, `div_euclid` by a constant, `clamp(0.0, 1.0)` on finite values, a division only when `seconds > 0`, and `Timestamp::from_micros` is a plain constructor. `optional()` turns a read error into an Inputs line, except an interrupt. On AMD the D14 reads never start: no `pawnio` series on `cpu/pkg0` has an Intel power-limit or throttle metric. |
| 7 | Collector changes | `stored()` accepts a throttle mask only as an exact integer from 0 to 2^24 - 1 (`from_value`: finite, in range, `fract() == 0`; `-0.0` gives 0), on the measured and the estimated path. `CoreEntities::of_this_machine` reads the topology through the existing `Layout::from_topology`, which returns errors and does not panic, and falls back to no entities. Measured: `core_entities_follow_the_rank_of_the_pawnio_helper`, `os_the_shipped_pawnio_provider_maps_intel_core_ranks_to_this_machines_cores`, `a_throttle_value_that_is_not_a_mask_is_a_source_error`, `only_exact_integers_below_2_pow_24_are_throttle_masks` pass. The collector does not parse PawnIO status details, and the PawnIO batch's console parser matches only `pawnio: Starting (devices .+)`. |
| 8 | No wire format, dependency or allow-list change | Yes. No change under `crates/perfy-wire`, `crates/perfy-win`, `.cargo`, any `Cargo.toml`, `Cargo.lock`, `deny.toml` or `supply-chain/`. In `pawnio_calls.rs` only `Call::module` (same mapping, explicit arms) and the `cfg(test)` attribute on `Bus::module` change. `FUNCTIONS`, `allowed`, `encode` and the checked input types are unchanged, and `every_call_is_an_allow_listed_function_with_allowed_inputs` and `intel_msr_calls_are_reads_of_the_seven_addresses_only` pass. |
| 9 | Documents (N3B-F11) | TM-76 (14 variants over 11 functions), dependencies.md §11.2 (IntelMSR allow-listed, not pinned; 20 other modules) and security-architecture.md §6 and §6.1 match the code. `NEVER_COMMITTED` holds `IntelMSR.bin`, and the test covers a fixture path outside a PawnIO folder and rejects `intelmsr.bin.txt` (measured). security-architecture.md §6.1 does not say that the 60 s hold-back repeats for the whole session (N3F-F02). The comment on `StatusBucket` ("3 at once at its start") is no longer true on Intel (N3F-F01). |

## 3. Findings

### N3F-F01 On Intel, the failed-MSR status makes the helper's start exceed the supervisor's status burst (Medium)

- Status: fixed on `wt/n31-broker` (`N3F-F01`, 2026-11-01) with the suggested fix (1): the failed MSRs are a mask
  on the devices line (`msr=<cores>!<mask>`), so the first start sends four statuses with load's and a `Resume`
  three; regression tests at helper and supervisor level (BC-2650). Before, unreachable while IntelMSR has no pin:
  the lane's device is `Absent`, so `failures()` returns `None`.
- Location: `crates/perfy-broker/src/broker/pawnio_helper.rs:966-972` (`start`: devices line, `msr failed=` line,
  `Running`) and `:1414-1421` (`load`: "PawnIOLib loaded and audited"); `crates/perfy-broker/src/broker/supervisor.rs:1020`
  (`statuses.take`) and `:1220-1224` (`StatusBucket = Bucket<4, 4>`, "3 at once at its start"); ipc.md:560; TM-92.
- Finding: the first start of the helper now sends five status records: load's "PawnIOLib loaded and audited",
  "detecting the devices", the devices line, `msr failed=<count>:<addresses>` and `Running`. The supervisor charges
  every status to a bucket of 4 a second with a burst of 4. A status beyond the bucket ends the run as malformed
  (T5-F01). The five statuses fit only if about 250 ms pass between the first status and the devices line, which is
  the time of the module loads, the bus detections and the first MSR cycle.
- Evidence (measured): the scratch supervisor test ran the real supervisor (`FAST` timings) against the fake helper
  process. With the AMD sequence of four statuses, the source reached `Running`. With the Intel sequence of five, the
  events read "pawnio: the helper sent statuses faster than 4 a second and was stopped" and "pawnio: Unavailable
  (Transient): ...". The helper's own tests (`a_model_without_one_msr_names_it_after_the_devices_line`,
  `a_failing_or_garbage_msr_module_leaves_the_other_buses_working`) send through `FakeChannel`, which has no bucket,
  so they cannot detect this.
- Failure scenario: after the IntelMSR pin, take an Intel model without one of the seven MSRs (for example 0x64F),
  which is the case N3B-F06 is for. If the module loads and detections take less than about 250 ms (estimated: tens of
  milliseconds without mutex contention, not measured on Intel hardware), every start ends as a status flood. That
  counts as a crash, so the supervisor restarts with backoff until `CrashLoop`. The whole PawnIO source is then lost,
  Super I/O and DIMM series included. On `Resume` the helper sends four statuses, which fit only when no other status
  arrived in the preceding second, for example a failed or recovered cycle just after the wake.
- Impact: none on this AMD machine (four statuses, as at 75133dc6). On Intel it turns a per-MSR failure into a
  helper-wide failure, which contradicts AGENTS.md §15.
- Suggested fix (recommendation first): (1) keep the start at four statuses by carrying the failures on the devices
  line in a compact form, for example ` msr=<cores>!<mask>` with a 7-bit hexadecimal mask of the failed MSRs (3
  characters). The addresses can then go to the channel chosen in the run notes' open question. (2) Raise the
  status burst to 6 with the rate unchanged, and update TM-92, ipc.md §9 and `the_flood_limits_fit_the_subscriber_queue`.
  This changes a security limit and needs its own review. (3) Drop "detecting the devices" at the first start.
  Recommendation: (1).
- Regression test: a supervisor test that replays the helper's real start sequence: the statuses `run_intel` sends
  with a module that refuses one MSR, preceded by load's status, through the fake helper process. It asserts
  `Running` and no flood event. Add a helper test asserting that the statuses up to `Running`, plus one for `load`,
  are at most `StatusBucket::BURST`. Bug class: new; suggested name "a status added to a helper's start sequence
  exceeds the supervisor's status burst". Searched: the rmsdk helper sends 2 statuses at its start
  (rmsdk_helper.rs:248, 254), and the PawnIO helper on AMD sends 4 at the first start and 3 on `Resume`.

### N3F-F02 A failing MSR is read again every 60 s for the whole session (Low)

- Status: fixed on `wt/n31-broker` (`N3F-F02`, 2026-11-01) with the first suggested fix: the hold-back doubles
  after each failed retry, from 60 s up to 1 h (8 reads in the first hour, then one an hour; BC-91). Classifying a
  #GP code as unsupported until `Resume` waits for the module's error codes at the CP.2 gate (N3B-F10)
- Location: `crates/perfy-broker/src/broker/intel_msr.rs:245-268` (`readable`, `failed`: `until` is set again after
  every failure once `failures >= FAIL_LIMIT`), `:47-49` (`FAIL_LIMIT`, `FAIL_RETRY`); security-architecture.md:473.
- Finding: before the diff, an MSR that failed once was not read again in the session. Now each MSR (per core for
  0x19C and 0x198) is read up to 3 times, then once every 60 s for as long as it fails, and each start and `Resume`
  allows 3 more. Every error is treated alike: a refusal, an unimplemented MSR and a transient HRESULT. The design
  still relies on PawnIO turning a #GP into an error, which is *(unverified)* (N3B-F04, N3B-F10).
- Impact: the rate is bounded. With 24 cores, at most 53 failed reads a minute in steady state after the first 3 per
  key, far below the fuse. The total over a session grows with time. If the driver traps the #GP, this is harmless.
  If it does not, the first read already stops the machine, so the retry adds no new failure mode. It does repeat any
  cost or side effect of a trapped fault in the driver once a minute *(unverified)*. None on AMD (no lane).
- Suggested fix: double the hold-back after each failed retry, from 60 s up to 1 h, or mark the MSR unsupported
  until `Resume` after a set number of hold-backs. Once N3B-F10 establishes the module's error codes, treat a #GP
  code as unsupported until `Resume` and retry only the other codes. State the retry rule in security-architecture.md
  §6.1.
- Regression test: an `intel_msr_tests` case where a refusing module runs for a simulated hour and each key makes
  at most the stated number of calls.

### N3F-F03 The runner's selection depends on test names only, and its regression check is a text search (Low)

- Status: fixed on `wt/n31-broker` (`N3F-F03`, 2026-11-01) with the suggested fixes (1) and (3), and (2) as
  defence in depth: the runner selects the `v9_*` tests only and has no switch; a default-tier test checks every
  test name and the `pawnio_` prefix of a test that starts the broker; the Pester check reads the parsed call site;
  the `pawnio_` test refuses to start the broker outside a step of `PAWNIO_TEST_STEPS` (empty; BC-1190)
- Location: `scripts/admin/PerfyAdmin.psm1:2964-2982` (deny-list `(\A|::)(user|pawnio)_`, case-sensitive),
  `:3149` (the call site); `scripts/admin/tests/ElevatedRunner.Tests.ps1:41-42` (`-not $runner.Contains('IncludePawnio')`);
  bug-classes.md BC-1190 "Prevention".
- Finding: a test runs elevated in every batch unless its name has a skipped prefix. Nothing checks that a test
  which starts a payload executable, the broker or a helper carries `pawnio_`. Measured in both shells: these
  names are selected by default: `tests::pawnio::hw_in_a_module` (a hardware test in a module named `pawnio`),
  `tests::Pawnio_upper` and `tests::PAWNIO_UPPER` (with `#[allow(non_snake_case)]`), and any name with another
  prefix. The tripwire for the switch searches the step's text for `IncludePawnio`. PowerShell also binds the
  abbreviation `-Inc` and a splatted key built at run time, and both keep the `pawnio_*` tests (measured in 5.1 and
  7.6). Neither form contains the searched text.
- Impact: none today. The crate holds 5 `v9_*`, 5 `user_*` and 1 `pawnio_*` tests, the runner selects the 5 `v9_*`
  (measured), and the one call site passes no switch. A future hardware test named otherwise would repeat N3B-F01:
  it would run elevated in an unrelated batch, before its gate.
- Suggested fix (recommendation first): (1) select by allow-list, so that the default runner keeps only
  `(\A|::)v9_` and a batch names any further prefix explicitly. Add a default-tier test in `perfy-elevated-tests` (or
  an xtask check) that fails on a test name outside `\A(v9|user|pawnio)_`, and on a test not named `pawnio_*`
  whose body names `perfy-broker.exe` or `--pawnio-dir`. (2) Make the
  `pawnio_*` test read the step name from `bundle\STAGE.txt` and fail without starting the broker outside the PawnIO
  batch. (3) Replace the text tripwire: move the switch into a separate function that only a future PawnIO step
  calls, or check the call site's bound parameters with the PowerShell parser. Recommendation: (1) and (3); (2) as
  defence in depth.
- Regression test: Pester cases with a module-named and a mixed-case hardware test, and the name check in the
  default tier. Bug class: BC-1190 (extend its "Prevention" and "Search").

### N3F-F04 The start ignores a non-fatal error of its MSR cycle, so a failed affinity restore at the start is silent (Info)

- Status: fixed on `wt/n31-broker` (`N3B-F02`, 2026-11-01): the cycle's only errors are fatal; a failed restore is
  counted in the lane and named by bit 7 of the start's devices line (`msr=<cores>!80`)
- Location: `crates/perfy-broker/src/broker/pawnio_helper.rs:947-960`; `intel_msr.rs:488-494`.
- Finding: `start` returns only on a fatal error of the first IntelMSR cycle. The only non-fatal error of
  `read_cycle` is a failed affinity restore, which the start drops without a status. N3B-F02 (c) then applies: the
  saved affinity is lost and the thread can stay on one logical processor. Before the diff, the first MSR cycle ran
  in the loop, where the same error sent `Unavailable{Transient}`.
- Suggested fix: with the N3B-F02 rework (restore failures counted in the lane), name them on the start's line as
  well.

### N3F-F05 The D14 Inputs line counts seconds with any mask as "seconds with throttle reasons" (Info)

- Status: fixed 2026-11-01 (CP2-10): the Inputs line reads "{n} s with the package registers read"
  (`advice_cpu_tests.rs` `the_inputs_line_counts_the_seconds_with_the_package_registers_read`, a store whose masks
  are all 0). Was: open (unreachable while IntelMSR has no pin: no `cpu.throttle` series exists); item CP2G-07
  of gate-checklists.md §13 checks this status at the pin (N4-BRK-04)
- Location: `crates/perfy-collector/src/advice_cmd.rs:1239`; `advice_cpu.rs:218-225`; `crates/perfy-analyze/src/advice/inputs.rs:261`;
  `cpu_rules.rs:435`.
- Finding: `throttle_seconds` counts the samples that are a valid mask, 0 (no reason) included. That matches
  `PowerLimitSummary` ("the seconds with a `cpu.throttle` sample") and D14's evidence ("with the processor's
  registers read"). The Inputs paragraph instead writes "{n} s with throttle reasons", which reads as throttled
  time.
- Suggested fix: write "{n} s with the package registers read", or count non-zero masks separately if a throttled
  time is wanted. Test: the Inputs line for a store whose masks are all 0.

### N3F-F06 The D12 read's size assumes 1 Hz series, and the ADVICE-BG store does not exercise it (Info)

- Status: fixed 2026-11-01 (CP2-10): the ADVICE-BG store holds a 1 Hz `gpu.util.3d` series of its integrated GPU
  (1002:7551) and `slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline` asserts that D12
  read it; the `advice_cpu` module comment says "24 h slices ending now; at most 86 400 points of a 1 s series"
- Location: `crates/perfy-collector/src/advice_cpu.rs:1-3` ("one UTC-day slice at a time (at most 86,400 samples of
  one series per read)"), `:43-53` (`days`), `:63-82` (`read`); `crates/perfy-collector/src/advice_measure_tests.rs`
  (`build`).
- Finding: `read_series` has no point cap, so the 86 400 bound holds only for series of 1 s or slower. `label.state`,
  `gpu.util.3d` and the PawnIO series are 1 s today. The slices are 24 h windows that end at `now`, not UTC days. The
  ADVICE-BG store has the integrated GPU in its inventory (`gpu.1`, 1002:7551) but no `gpu.util.3d` series for it, so
  the slow-tier deadline test measures 0.00 s for "CPU telemetry (D12, D14)". On this machine, whose CPU has
  integrated graphics, the D12 read does run once the store holds that series (advisor.md D12).
- Evidence (measured): the same test with a 1 Hz `gpu.util.3d` series for 1002:7551 gave "CPU telemetry (D12, D14)
  0.32 s", total 19.10 s against 13.53 s without it (debug build, 60 s deadline). Most of the total difference is in
  the cross scan (13.66 s against 9.83 s), which the new code does not touch, so it is not attributed to D12. The
  Inputs line read "integrated GPU gpu.1 over the last 7 days: 151200 s in use", which is 7 days × 6 h of
  GAME and AI.
- Suggested fix: add the integrated GPU's `gpu.util.3d` series to the ADVICE-BG store, so that the deadline test
  covers D12. Correct the module comment ("24 h slices ending now; at most 86 400 points for a 1 s series").

## 4. Verdict

The diff may ship in a release whose broker runs as SYSTEM on this AMD machine:

- On `AuthenticAMD` there is no IntelMSR lane. The start-time MSR cycle makes no call and takes no mutex. The start
  sends the same four statuses, and the AMD golden passes with its fixture unchanged (measured).
- No hardware write is added, the call allow-list is unchanged in effect, and IntelMSR still has no pin.
- No wire format, dependency, manifest or DLL-import change (no `perfy-win` change).
- The staged runner now skips the only hardware test, and no step passes `-IncludePawnio` (measured on the tip's
  binary list).
- The collector and advice changes run non-elevated, are panic-free on stored data and stay within the 60 s advice
  deadline (measured).

N3F-F01 must be fixed before CP.2 enables IntelMSR: otherwise the per-MSR reporting of N3B-F06 ends the PawnIO
helper on Intel models that lack an MSR. Close N3F-F02 and N3F-F04 with N3B-F02 and N3B-F04 before CP.2 as well.

## 5. Actions

1. Keep the PawnIO start at four statuses, and add the supervisor-level start-sequence test (N3F-F01).
2. Make the MSR hold-back grow or end, and classify the module's errors at CP.2 (N3F-F02, with N3B-F04 and N3B-F10).
3. Switch the runner to an allow-list, add the test-name check, and replace the text tripwire (N3F-F03, BC-1190).
4. Report a failed affinity restore at the start, with the N3B-F02 rework (N3F-F04).
5. Fix the D14 Inputs wording (N3F-F05).
6. Add the integrated GPU's `gpu.util.3d` series to the ADVICE-BG store and correct the `advice_cpu` comment
   (N3F-F06).

## 6. Open questions

1. How should the failed MSRs reach the console host without a fifth status (N3F-F01)? Options: (a) a compact mask
   on the devices line (` msr=<cores>!<mask>`); (b) a larger status burst (6) with TM-92 updated; (c) drop
   "detecting the devices" at the first start. Recommendation: (a). It changes no security limit, and the addresses
   can follow through the channel chosen in the run notes' open question 1.
2. Should the staged runner select by allow-list (N3F-F03)? Options: (a) allow-list `v9_` plus per-batch prefixes;
   (b) keep the deny-list and add the name check only. Recommendation: (a). An unknown test then never runs elevated.

## 7. Evidence

Commands ran on 2026-10-15 between 10:40 and 11:05 UTC, on a `git archive 8e468439` copy in the session scratch
folder with its own `CARGO_TARGET_DIR` (`CARGO_BUILD_JOBS=16`, `--locked --offline`). The repository was not
modified.

| Measurement | Command | Result |
|---|---|---|
| Broker tests | `cargo test -p perfy-broker --bin perfy-broker -- pawnio intel_msr pins:: review_scratch --test-threads 8` | 92 passed, 0 failed, 1 ignored (`fake_pawnio_helper`); includes `the_amd_run_matches_the_golden_recorded_before_the_intel_work`, `os_the_real_cpu_identity_chooses_the_lane_and_the_modules`, `a_failing_msr_is_held_back_after_three_failures_and_read_again_a_minute_later`, `a_per_core_msr_failing_on_one_core_is_held_back_on_that_core_only`, `a_model_without_one_msr_names_it_after_the_devices_line`, `every_call_is_an_allow_listed_function_with_allowed_inputs`, the supervisor PawnIO tests |
| Status burst (scratch test, not in the repository) | fake helper modes `review-amd` (4 statuses) and `review-intel-failed` (5 statuses), back to back, through `Supervisor::start` with `FAST` | `review-amd: flooded=false` ("Running after a passed side-effect check"); `review-intel-failed: flooded=true` ("the helper sent statuses faster than 4 a second and was stopped") |
| Golden fixture | `git log -- crates/perfy-broker/tests/fixtures/pawnio-amd-run.txt` | last change 5ba8520b (B2); `sha256 2C5E6B830E8C6B068AD5880740F40643F1CCBB6E9786540B06F73C17350E1818` |
| Collector tests | `cargo test -p perfy-collector -- advice_cpu broker_client advice_cmd` | 36 passed; includes the four `advice_cpu` tests, `a_throttle_value_that_is_not_a_mask_is_a_source_error`, `os_the_shipped_pawnio_provider_maps_intel_core_ranks_to_this_machines_cores` |
| Layout, model, xtask | `cargo test -p perfy-collect --lib -- cpu_layout core_entities`; `-p perfy-model --lib -- board`; `-p xtask -- licence pawnio` | 3, 38 and 16 passed; includes `core_entities_follow_the_rank_of_the_pawnio_helper`, `only_exact_integers_below_2_pow_24_are_throttle_masks`, `pinned_vendor_modules_are_refused_by_name` |
| Runner selection | tip's `perfy_elevated_tests-*.exe --list --format terse`, then `Get-PerfyLibtestName` and `Select-PerfyElevatedTestName` (5.1.26100, 7.6.6; nothing run) | 11 listed, 5 selected (`v9_*` only) |
| Selection probes | adversarial names; `-Inc`; a splat with key `'Include' + 'Pawnio'` (both shells) | selected by default: `tests::Pawnio_upper`, `tests::PAWNIO_UPPER`, `tests::pawnio::hw_in_a_module`, `tests::xpawnio_y`, `tests::hw_starts_the_broker`; skipped: `tests::pawnio_*`, `pawnio_mod::any_test`, `tests::user_x`; `-Inc` and the splat both keep `tests::pawnio_x` |
| PowerShell rules | non-ASCII byte count, lines without CR, `git ls-files --eol`; `ElevatedRunner.Tests.ps1` in both shells; `Invoke-ScriptAnalyzer -Settings PSScriptAnalyzerSettings.psd1` | 0 non-ASCII bytes, 0 LF-only lines, `i/lf w/crlf`; "ElevatedRunner tests passed" (exit 0) in both shells; 0 diagnostics on both files |
| Advice time | `slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline` (debug, `--nocapture`), without and with `PERFY_REVIEW_IGPU=1` (scratch edit adding a 1 Hz `gpu.util.3d` series for 1002:7551) | without: total 13.53 s, "CPU telemetry (D12, D14) 0.00 s"; with: total 19.10 s, "CPU telemetry (D12, D14) 0.32 s", Inputs "integrated GPU gpu.1 over the last 7 days: 151200 s in use"; both passed (< 60 s) |
