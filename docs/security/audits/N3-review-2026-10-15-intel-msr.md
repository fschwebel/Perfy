# N3 review, 2026-10-15: track B of cpu-support.md (IntelMSR lane, wire groups 7-9, Zen 2-4 layouts)

Security review of `git diff 7811c584..aff4ac38` (branch `wt/n12-b`: B1 28d39f27, B2 9a006ec3, B4 fd9d59e9,
B3 f42f2c04, B5 0d7bab5c, B6 aff4ac38). The AMD helper path on this machine is unchanged, and this was measured: the
golden transcript gives the same SHA-256 on the base and on the tip. No write was added, IntelMSR is never loaded
without a pin, and no new DLL is imported. Result: no High finding, one Medium (a staged elevated batch would run the
new broker test), five Low, six Info. The diff may ship to this AMD machine with IntelMSR unpinned.

Status: done, 2026-10-15; review of `wt/n12-b` at aff4ac38 against 7811c584. Nothing in the repository was edited,
built or committed apart from this report. Tests and builds ran on `git archive` copies of both trees in a scratch
folder outside the repository. Severity uses the scale the review was asked for (High, Medium, Low, Info). High and
Medium correspond to Critical/Major and Minor-with-impact in [report-style.md](../../dev/report-style.md#6-findings-and-severity).
A finding is inferred from the code unless it says measured. Follow-ups on `wt/n14-bfollow`, 2026-10-15
([N3-bfollow.md](../../dev/runs/N3-bfollow.md)): F01, F05, F09, F11 and F12 fixed, F06 partly fixed; F02, F03, F04,
F07 and F10 open before CP.2; F08 open. Follow-ups on `wt/n31-broker` (next step 66, 2026-11-01): F02, F03 and
F08 fixed, F04 partly fixed (the gating; the #GP part is checklist item CP2G-05), F10 written as the CP.2 checklist
(gate-checklists.md §13), and F07 its item CP2G-12 (N4-BRK-04). Follow-ups on `wt/n31-win` (2026-11-01): F07 fixed
(CP2-07); the restore with more than 64 logical processors stays CP2G-12 (b). The finding texts below are those of
the review.

## 1. Scope and method

| Area | Files (at aff4ac38) |
|---|---|
| Allow-list | `crates/perfy-broker/src/broker/pawnio_calls.rs` (`IntelMsr`, `Call::ReadMsr`, `FUNCTIONS`, `allowed`, `Call::bus() -> Option<Bus>`, `Call::module`) |
| Pins | `crates/perfy-broker/src/broker/pins.rs` (`Module::IntelMsr`, `Module::bus`, `Module::serves`) |
| Lane | `crates/perfy-broker/src/broker/intel_msr.rs` and `intel_msr_tests.rs` |
| Helper | `crates/perfy-broker/src/broker/pawnio_helper.rs` (`Session`, `detect_cpu`, `Devices::ccd_offset`, `msr_cycle`, `sample_loop`, `load`, `close_under_mutex`, `ModuleExec::call`, `intel_lane`, `modules_to_load`) and `pawnio_helper_tests.rs` |
| OS FFI | `crates/perfy-win/src/affinity.rs` |
| Wire and collector | `crates/perfy-wire/src/broker.rs` (`BoardGroup` 7-9), `crates/perfy-collector/src/broker_client.rs` (`board_series`, `CoreEntities`) |
| Decoders | `crates/perfy-model/src/board.rs` (`intel_msr`, `zen_thermal::CCD_LAYOUTS`) |
| Elevated tests | `crates/perfy-elevated-tests/src/lib.rs` (B6), with `scripts/admin/PerfyAdmin.psm1` (`Select-PerfyElevatedTestName`, `Invoke-PerfyElevatedTestStep`) |
| Specification | cpu-support.md §4.2-§4.5 and §9.2; security-architecture.md §6-§7; AGENTS.md §6, §7, §15; threat-model.md TM-76; gate-checklists.md SG5-02, SG5-03, SG5-05 |

Method: the diff was read in full, together with the surrounding helper, collector, broker server and staged runner
code. Measurements (evidence in §6):

1. The AMD golden (`the_amd_run_matches_the_golden_recorded_before_the_intel_work`, added in B2) was run on a copy
   of 7811c584 that held only that test and its fixture. It was then run on a copy of aff4ac38.
2. The tip's PawnIO, IntelMSR and pins tests were run, with `perfy_win::affinity` and the collector's Intel mapping
   tests.
3. The release `perfy-broker.exe` was built from both trees, and its imports were listed per function.
   `cargo xtask hardening --list-imports` was run on the tip.
4. The tip's elevated-test binary was listed, and the staged runner's own selection function was applied to the
   list. Nothing was executed.

## 2. Checks

| # | Check | Result |
|---|---|---|
| 1 | IntelMSR calls are `ioctl_read_msr` on the seven addresses only; no write can be expressed | Yes. `IntelMsr` has seven variants with constant addresses (pawnio_calls.rs:255-295). `Call::ReadMsr` encodes `ioctl_read_msr` with one input and one output (pawnio_calls.rs:438). The exhaustive test (`every_call_is_an_allow_listed_function_with_allowed_inputs`) still ends in a catch-all `panic!`, and its new arm restricts the address to the seven. `intel_msr_calls_are_reads_of_the_seven_addresses_only` checks that all seven are reachable and that no function name contains `write`. |
| 1 | `FUNCTIONS` per module and the executor's check | `FUNCTIONS` is now `(Module, &CStr)` and `allowed(module, function)` is checked in `ModuleExec::call` (pawnio_helper.rs:1192). This is stricter than the old name-only check: AMDFamily17 cannot get `ioctl_read_msr`. The executor does not re-check input values; their types are the only barrier, as for SMN and SPD (unchanged design). |
| 1 | No mutex for MSR reads | Acceptable. `RDMSR` is one instruction with no index or data register, and none of the seven MSRs changes state when read. The sticky log bits of 0x19C, 0x1B1 and 0x64F are cleared only by writes, which Perfy never makes. A concurrent write by another tool (for example a tuning tool writing PL1 into 0x610) gives either the old or the new value. The well-known `Global\Access_*` names cover ISA, SMBus, PCI and EC, and none covers MSRs *(from knowledge, unverified)*. On AMD the lane does not exist, so nothing changes for HWiNFO, MSI Center or Ryzen Master on this machine. A session without a bus refuses every bus call, and a bus session refuses `ReadMsr` (fatal, `wrong_bus`, pawnio_helper.rs:216-225; tested by `a_fatal_error_still_restores_the_affinity`). |
| 1 | DEC-107 write allow-list unchanged in effect | Yes. The diff changes no encoder arm and no checked type of the LpcIO, AMDFamily17 or SmbusPIIX4 calls. Measured: the golden hashes every call with the mutex held at that moment, plus every record, over a 5.5 s simulated AMD run, and it is identical on 7811c584 and aff4ac38 (1530 calls, 17 records, SHA-256 `2C5E6B83...1818`). |
| 2 | IntelMSR has no pin and is never loaded | Yes. `PAWNIO.modules` still holds three pins. `modules_to_load` filters the pins, so a module without a pin is never read or loaded (pawnio_helper.rs:1448). `loaded` is false, so `IntelLane::detect` gives `Absent("NotPinned...")` and the lane makes no call. Tested by `intel_msr_is_not_pinned_and_serves_intel_only` and `os_the_real_cpu_identity_chooses_the_lane_and_the_modules`; the second passed on this machine and found `[LpcIo, AmdFamily17, SmbusPiix4]` for `AuthenticAMD`. |
| 2 | AMDFamily17 only on `AuthenticAMD` (Hygon excluded) | Acceptable. Hygon family 18h was admitted only because the family check matched, and its SMN layout was never checked. Excluding it removes an untested privileged path, at the cost of Tctl on a CPU sold mainly in one market. The detail text names the vendor through `sanitize::text` (pawnio_helper.rs:538-543). See F03 for the modules that are still loaded on every vendor. |
| 2 | Modules without a bus | `load` and `close_under_mutex` now use `Module::bus()`. For the three AMD modules this gives the same buses as the old `Bus::ALL.find(..).unwrap_or(Bus::Isa)`, so the dead `Isa` fallback is gone. IntelMSR would load and close without a mutex. Its module initialisation is *(unverified)* (F10). |
| 3 | Session separation; per-core pinning; verification before and after | Yes. Per-core MSRs (0x19C, 0x198) are read only in `read_cores`, after `pin` and after a `current() == lp` check. A move during the reads discards that core's values (`a_read_off_its_processor_is_discarded`). Package MSRs are read on whichever processor the thread runs on, which is correct for package scope. The scope of 0x64F is *(unverified)* (F10). Unlisted addresses cannot be expressed. |
| 3 | Affinity always restored | On every return path of the sequence, a fatal error included (intel_msr.rs:411). On a panic it is not restored, but the helper has no `catch_unwind`, so the process ends and the thread affinity ends with it. A failed restore loses the saved affinity (F02). |
| 3 | Failure per MSR, budgets | A non-fatal module error marks the MSR unsupported for the session (F06). Each cycle reserves `2 × cores + 5` calls, at most 53 with 24 cores, against the existing fuse of 2000 per second. A core whose reads take longer than 5 ms twice in a row is held back for 60 s (`a_slow_core_is_skipped_for_a_minute`). |
| 4 | `perfy-win/src/affinity.rs` unsafe blocks | Each of the seven `unsafe` blocks has one call and a `// SAFETY:` comment that matches it: the `GetCurrentThread` pseudo-handle is never closed; `GROUP_AFFINITY` has zeroed `Reserved` words and outlives the call; `GetLastError` and `GetCurrentProcessorNumber` have no preconditions. `pin_thread` refuses a processor number of 64 or more (`checked_shl`). `core_first_lps` takes `trailing_zeros` of a non-zero mask (at most 63). The module denies `indexing_slicing`, `arithmetic_side_effects` and `unwrap_used`. Systems with more than 64 logical processors: see F07. |
| 5 | Wire groups 7-9 without a `PROTO_VERSION` bump | Consistent with ipc.md §2.3: the broker admits a client only when both `proto_version` and `build_id` are identical (server.rs:262), so a mixed broker and collector from an MSI upgrade never exchange records (F08). Unknown codes (10 and above) are still refused (`from_code`), as are a presence bit beyond the group's capacity (broker.rs:733; capacity at most 24 < 32, so the shift cannot overflow) and every non-finite value. `BoardSample::new` truncates to the capacity and drops non-finite values. The collector maps by `get`, never by indexing. The 2^24 integer rule for the throttle mask is enforced nowhere (F09). |
| 6 | SMN only on AMD; the lane in the loop | `detect_cpu` returns `Absent` before any call on a non-AMD vendor (`the_cpu_bus_reads_smn_on_amd_only`). On AMD, `intel_lane` returns `None` before it reads CPUID leaf 6 or the topology, `msr_due` is `None`, and the loop's wake time gets no extra term. |
| 6 | B5's `cfg(test)` flag | It cannot enable the Zen 2-4 offsets in a release build. The field `unchecked_ccd_layouts` and its branch in `Devices::ccd_offset` exist only under `cfg(test)`, and the broker modules are in the binary crate, so no other crate can set them. As a second barrier, `SmnRegister::ccd` accepts only offset 0x308 and `address()` always uses `CCD_OFFSET`, so 0x154 is refused even in test builds. `only_the_checked_layout_gives_an_offset` pins Zen 5 desktop as the only checked row. The behaviour on this machine is unchanged: (0x1A, 0x44) gives 0x308. |
| 7 | The AMD golden pins this machine's behaviour | Yes for the simulated board of this machine's CPU (`AuthenticAMD`, family 1Ah, model 44h), measured on both trees. It does not cover `load` (module selection and load under the mutexes), `close_under_mutex` or `main`. Those paths are covered by `os_the_real_cpu_identity_chooses_the_lane_and_the_modules`, by the close tests and by reading the code (row 2). |
| 8 | Dependencies, network and DLL imports | No `Cargo.toml`, `Cargo.lock`, `deny.toml` or `supply-chain/` change. Measured on the release broker: no new DLL. Five new functions come from DLLs already imported: `kernel32!GetCurrentProcessorNumber`, `GetLogicalProcessorInformationEx`, `GetThreadGroupAffinity`, `SetThreadGroupAffinity`, and `api-ms-win-crt-math!pow`. `cargo xtask hardening` passes on the tip. |

## 3. Findings

### N3B-F01 The staged elevated runner would run the new broker test in any elevated-test batch (Medium)

- Status: fixed on `wt/n14-bfollow` (`N3B-F01`): `pawnio_*` tests run only with `-IncludePawnio`, which no step passes
- Location: `crates/perfy-elevated-tests/src/lib.rs:401-439` (`cs_intel_msr_is_never_loaded_without_its_pin`);
  `scripts/admin/PerfyAdmin.psm1:2964-2974` (`Select-PerfyElevatedTestName`) and 3141-3150.
- Finding: the staged runner runs every test of the elevated binary except `user_*` tests. The B6 test is not
  `user_*`. It starts `payload\perfy-broker.exe --console --pawnio-dir "C:\Program Files\PawnIO" --duration-s 20`,
  which supervises the PawnIO helper. The helper loads PawnIOLib and the AMD modules and touches the Super I/O, SMN
  and SMBus buses for 20 s. Every earlier non-`user_` test in this crate works only on the staging folder.
- Evidence (measured): the tip's elevated binary lists 11 tests. The runner's own `Select-PerfyElevatedTestName`
  keeps 6 of them, among them `tests::cs_intel_msr_is_never_loaded_without_its_pin`. The test's comment says it runs
  "only in a staged PawnIO batch after the CP.2 gate", but nothing in the runner enforces this.
- Failure scenario: the next `run-elevated-tests` batch, for any other item, has one of two outcomes. (a) The bundle
  has no `perfy-broker.exe` or no admin-only `payload\pawnio\` with pinned modules: the test panics ("the staged
  broker runs" or "no devices line") and the batch reports a failure unrelated to its item. (b) The bundle has them:
  the changed broker and helper run elevated on real hardware before CP.2. That contradicts AGENTS.md §6 (staged
  requests state what runs and for how long) and cpu-support.md §9.2 ("nothing runs elevated ... before any staged
  run: a security-review ..., the IntelMSR pin ..., and the CP.2 gate items").
- Suggested fix (recommendation first): (1) give hardware tests a prefix the runner skips by default, for example
  `pawnio_`. Extend `Select-PerfyElevatedTestName` with an explicit `-Include` that only the PawnIO batch step
  passes, and add a behaviour test in `scripts/admin/tests/`. (2) Mark the test `#[ignore]`. The runner calls
  `--exact` without `--ignored`, so libtest would skip it, but the result would show "ignored" and not "not
  selected". (3) Move the check into the PawnIO batch's result checks (`m9-pawnio-batch.ps1`) and drop the Rust
  test.
- Regression test: a Pester case asserting that `Select-PerfyElevatedTestName` drops `tests::pawnio_*` unless
  `-Include` is given. Bug class: new; suggested name "staged runner runs a test meant for another batch".

### N3B-F02 A failed affinity restore drops the cycle, marks the whole helper Unavailable and keeps the thread pinned (Low)

- Status: fixed on `wt/n31-broker` (`N3B-F02`, 2026-11-01) with the suggested fix: the thread's affinity before
  the lane's first pin is kept and retried after a failed restore, the cycle's samples are returned, and the failure
  is counted in `IntelCpu::restore_failures` and named by bit 7 of the devices line's mask; no status (BC-2651)
- Location: `crates/perfy-broker/src/broker/intel_msr.rs:72-79` (`ThreadPinning::restore`), 411-417 (`read_cycle`);
  `crates/perfy-broker/src/broker/pawnio_helper.rs:1062-1087`; `crates/perfy-collector/src/broker_client.rs:296-300`.
- Finding: when `SetThreadGroupAffinity` fails on restore, three things happen. (a) `read_cycle` returns a non-fatal
  `CallError`, and the cycle's values are discarded although each one was verified on its processor. (b) The loop
  sends `Unavailable{Transient}` for the whole PawnIO helper. The collector then clears every board group (`s.boards.clear()`)
  and the provider reports Absent until the next `Running`, so the Super I/O and DIMM series also get no value for
  that period. (c) `saved.take()` has already emptied the saved affinity, so the next cycle's first pin saves the
  single-processor affinity as "previous". The thread then stays on one logical processor for the rest of the
  session, bus cycles included.
- Impact: none on AMD (no lane). On Intel, once pinned, a rare OS refusal turns into a helper-wide status flap,
  which goes against AGENTS.md §15 ("one failure, one source"). security-architecture.md §6.1 states that the
  affinity "is restored after every cycle, on every path", which (c) contradicts. Inferred from the code; no test
  makes `restore` fail.
- Suggested fix: save the thread's affinity once, when the lane is created, and keep it after a failed restore so
  that it is retried. Return the verified samples even when the restore fails. Count the failure in the lane, for
  example `IntelCpu::restore_failures` shown on the devices line or by `doctor`, instead of setting a helper-wide
  status. Add a fake `Pinning` whose `restore` fails once and assert: samples sent, no `Unavailable`, original
  affinity restored on the next cycle.

### N3B-F03 On Intel the helper still loads SmbusPIIX4 and LpcIO, any load failure ends it, and the PCI mutex is taken every second for nothing (Low)

- Status: fixed on `wt/n31-broker` (`N3B-F03`, 2026-11-01) with option (a) of open question 2: SmbusPIIX4 serves
  `AuthenticAMD` only, and a bus whose module does not serve the CPU is never waited for (its device absent with
  the reason; BC-2653). A module load failure stays fatal; a per-module failure is for the CP.2 gate
- Location: `crates/perfy-broker/src/broker/pins.rs:141-147` (`Module::LpcIo | Module::SmbusPiix4 => true`);
  `pawnio_helper.rs:1384-1431` (`load`: `if let Some(f) = failure { ...; return Err(f) }` at 1426);
  `pawnio_helper.rs:763-801` (the `Bus::Pci` cycle).
- Finding: `serves` admits SmbusPIIX4 on every vendor. SmbusPIIX4 is the AMD FCH SMBus module, and Perfy reads
  through it only after `ioctl_identity` returns 1022:790B (`smbus_ready`). Its module initialisation reads the
  controller at PCI 00:14.0 (security-architecture.md §6.1), which on Intel PCHs is the xHCI controller. Whether the
  module initialises or refuses on such a board is *(unverified)*. Any module load failure ends the whole helper, so
  on an Intel board the IntelMSR lane (once pinned) and the Super I/O would depend on an AMD-only module loading.
  Separately, on a non-AMD CPU the `Bus::Pci` cycle still waits for `Global\Access_PCI` every second
  (`CPU_PERIOD`) and makes no call, which contends with other tools' PCI accesses for no reading.
- Impact: none on this machine. It does not affect SYSTEM safety. It blocks the purpose of CP.2 on Intel and adds
  needless contention there.
- Suggested fix: restrict SmbusPIIX4 to `AuthenticAMD` in `serves` (and AMDFamily17's bus with it). Skip a bus
  cycle without its mutex when its device is `Absent` for a vendor or family reason, and detect it again only on
  `Resume`. Consider making a module load failure per module (that module's device `Absent`) instead of fatal for
  the helper, in line with AGENTS.md §15. Tests: `modules_to_load("GenuineIntel") == [LpcIo]`; an Intel run makes no
  `with_bus(Pci)` call.

### N3B-F04 0x198 is read on every Intel model without a CPUID gate, and per-MSR failure assumes PawnIO traps #GP (Low)

- Status: partly fixed on `wt/n31-broker` (`N3B-F04`, 2026-11-01): 0x198 is read on listed models only, so an
  unlisted model reads 0x19C and 0x1B1 behind their CPUID bits, and none without them (the lane is then absent;
  BC-2652). The #GP part stays open before CP.2: the module's and the driver's handling of a faulting `RDMSR` is
  read at the gate, item CP2G-05 of gate-checklists.md §13 (unreachable while IntelMSR has no pin)
- Location: `crates/perfy-broker/src/broker/intel_msr.rs:118-131` (`msrs_for`: `IntelMsr::PerfStatus => true`);
  cpu-support.md §4.2 ("a general-protection fault on an MSR the model lacks makes that MSR Unavailable").
- Finding: the "failure per MSR" design relies on PawnIO turning a #GP raised by `RDMSR` in its kernel executor into
  an error code. This is *(unverified)*: neither the IntelMSR module source nor the PawnIO driver has been read (T5).
  0x19C and 0x1B1 are gated by CPUID.06H:EAX[0] and [6], but 0x198 is read on every `GenuineIntel` model, including
  unlisted models and hypervisor guests that may not implement it. The listed-only MSRs (0x1A2, 0x606, 0x610, 0x64F)
  rely on the model list, whose model numbers are *(unverified)*.
- Failure scenario: if the driver does not trap the #GP, one read of an unimplemented MSR stops the machine
  (bugcheck) at the first cycle.
- Suggested fix: make it a CP.2 precondition to confirm at the source, and on a test machine, that a #GP becomes an
  error. Until then, read 0x198 on listed models only, or behind a CPUID bit the SDM documents for it. Treat an
  unlisted model as "architectural thermal MSRs only" (0x19C, 0x1B1 behind their bits). Test: `msrs_for(false, f)`
  does not contain `PerfStatus`.

### N3B-F05 `Session::new` and `Budget::new` widened to `pub(super)` (Low)

- Status: fixed on `wt/n14-bfollow` (`N3B-F05`): private constructors, `cfg(test)` ones, explicit `Call::module`
- Location: `crates/perfy-broker/src/broker/pawnio_helper.rs:138`, `:199`; uses outside `pawnio_helper.rs`: only
  `intel_msr_tests.rs:265, 279, 609, 614`.
- Finding: before the diff, only `pawnio_helper.rs` could construct a `Session`, and it did so only inside
  `locks.with_bus`, which is the invariant "a `Session` exists only while that mutex is held" (security-architecture.md
  §6.1). Now every module under `broker` can construct `Session::new(exec, Some(Bus::Isa), ...)` without holding the
  mutex. Production code does not do this today. A related point: `Call::module()` maps "no bus" to IntelMSR
  implicitly (pawnio_calls.rs:371-376), so a future call variant without a bus would be routed to IntelMSR by
  default.
- Suggested fix: keep `Session::new` private. Add a `pub(super) fn without_bus(exec, budget, now)` for the lane, or
  call it only from `Hardware::msr_cycle`, plus `#[cfg(test)]` constructors for the tests. Make `Call::module` an
  explicit `match` on the variant, like `encode`.

### N3B-F06 A failed MSR is silent and disabled on every core for the session (Low)

- Status: partly fixed (`N3B-F05`): per core, retried after 60 s, named at start; no `doctor` channel
- Location: `crates/perfy-broker/src/broker/intel_msr.rs:158-163` (`MsrState::Unsupported(String)`), 286-302 (`read`),
  226-232 (`unsupported`); reset only by `IntelLane::detect` at start and `Resume` (pawnio_helper.rs:924-926).
- Finding: one non-fatal error from any core disables that MSR on every core until the next `Resume` or restart.
  The error can be a refusal, any HRESULT (including a transient one) or a short output (`written < outputs`). The
  reason string is stored but never sent: no status, no devices-line part, no `doctor` line. cpu-support.md §4.5
  expects an `Unavailable{NotSupported}` state per MSR. `discarded` and `held_back` are also not reported (track B
  run notes). On hybrid parts, if one core type lacks a register, the other cores lose it too *(unverified whether
  any of the seven differs by core type)*.
- Impact: missing Intel series with no stated reason. Not a safety issue.
- Suggested fix: keep per-core MSRs per core (unsupported on that rank), retry a transient failure after a backoff
  (for example 60 s, as for slow cores), and add the unsupported MSRs to the devices line
  (`msr=8 unsupported=64F`). The broker's status then carries them to `doctor`.

### N3B-F07 The processor check takes the group from the thread's affinity, not from `GetCurrentProcessorNumberEx` (Info)

- Status: fixed 2026-11-01 (CP2-07): `current_processor` reads the group and the number from one
  `GetCurrentProcessorNumberEx` call (feature `Win32_System_Kernel`, dependencies.md §2.3); the deviation from
  cpu-support.md §4.2 is closed. Open before CP.2: the restore with more than 64 logical processors, item CP2G-12 of
  gate-checklists.md §13 (N4-BRK-04); the restore to the thread's previous affinity is otherwise unchanged (N3B-F02).
- Location: `crates/perfy-win/src/affinity.rs:130-138`; `intel_msr.rs:53-80`.
- Finding: `current_processor` combines the group of `GetThreadGroupAffinity` with `GetCurrentProcessorNumber`.
  After a pin, the group part only repeats the group that was pinned. The number part is an independent reading.
  With 64 or fewer logical processors (every model on the list) this changes nothing. With more, the kernel keeps a
  thread that has a single-group affinity in that group, so the check is weaker but the pin still holds. The
  "restore" returns to the thread's previous single-group affinity, not to the process default. On Windows 11 with
  more than 64 logical processors these can differ *(unverified)*.
- Suggested fix: enable the `Win32_System_Kernel` feature of windows-sys for `GetCurrentProcessorNumberEx` (a
  `perfy-win` manifest change, so a dependency-policy entry and a separate commit) and use its `PROCESSOR_NUMBER`.

### N3B-F08 Groups 7-9 without a `PROTO_VERSION` bump are covered by the build-id rule (Info)

- Status: fixed on `wt/n31-broker` (`N3B-F10`, 2026-11-01): ipc.md §8 states that new `BoardGroup` codes follow the
  §2.3 exception (an identical `build_id`)
- Location: `crates/perfy-broker/src/broker/server.rs:262`; `crates/perfy-wire/src/broker.rs:419-421`; ipc.md §2.3
  and the broker channel paragraph of §9.
- Finding: a package build's `BUILD_ID` holds the commit, and the broker admits only an identical `build_id`. During
  an MSI upgrade an old collector is refused at `Hello` until both services run the new build, so no group-7 record
  reaches an old decoder. Development builds share `BUILD_ID = 0.1.0`. An old development collector would refuse a
  group-7 record with a decode error and reconnect, without panicking (broker_client.rs:280-322). No group-7 record
  is ever produced while IntelMSR has no pin. ipc.md §2.3 states the enum-value exception for the UI protocol only.
- Suggested fix: state in the broker channel paragraph of ipc.md that new `BoardGroup` codes follow the §2.3
  exception (identical `build_id`).

### N3B-F09 The throttle mask's "exact integer below 2^24" is enforced nowhere (Info)

- Status: fixed on `wt/n14-bfollow` (`N3B-F05`, `CPU-TELEMETRY`): collector and advice accept exact masks only
- Location: `crates/perfy-broker/src/broker/intel_msr.rs:428-432`; `crates/perfy-wire/src/broker.rs:582, 733`;
  `crates/perfy-collector/src/broker_client.rs` (`board_entry`, `f64::from`).
- Finding: the helper produces masks below 2^9, which are exact in `f32`. The decoder accepts any finite value at
  index 2 of `IntelPackage`, and the collector stores it as read. No code consumes `cpu.throttle` yet.
- Suggested fix: the consumer (the mapper of track A5) accepts only a finite integer in 0 to 2^24 - 1 and ignores
  bits beyond `throttle::ALL`, with no `as` cast on an unchecked value. Add a property test with fractional,
  negative and huge masks.

### N3B-F10 IntelMSR module semantics are unverified: CP.2 preconditions (Info)

- Status: open, before CP.2 (gate items; T5). The six properties are items CP2G-01 to CP2G-06 of the CP.2
  checklist (gate-checklists.md §13, written on `wt/n31-broker`, 2026-11-01)
- Location: pawnio_calls.rs:23-31 (module table), cpu-support.md §4.2.
- Finding: the design depends on six properties of the module and driver that no one has checked:
  1. `ioctl_read_msr` takes exactly one input (the address) and returns one value.
  2. It runs `RDMSR` on the calling thread's processor. The helper's before-and-after check proves where the thread
     ran, not where the module executed (an IPI or an internal affinity change would read another core).
  3. Whether the module has its own address list.
  4. What its initialisation does, since it loads and closes without a mutex.
  5. The #GP handling of F04.
  6. Whether 0x64F is package-scoped, since it is read on an arbitrary processor.
- Suggested fix: CP.2 reads the module source of the pinned release and the driver's MSR path, and records each
  property with its source. On an Intel test machine it checks that two cores under different loads report
  different 0x19C readouts.

### N3B-F11 Security documents and supply-chain lists not refreshed for the fourth module (Info)

- Status: fixed on `wt/n14-bfollow` (`N3B-F11`); the IntelMSR pin itself stays for CP.2
- Location: threat-model.md TM-76 ("13 call variants over 10 functions", now 14 over 11);
  dependencies.md §11.2 ("Not used: the other 21 modules"); security-architecture.md §6 (the module list in its
  second bullet and the bus-lock rule, whose no-mutex exception for MSR reads appears only in §6.1);
  `xtask/src/pawnio.rs:59` (`NEVER_COMMITTED` lists the three pinned modules; `IntelMSR.bin` committed outside a
  path that contains "pawnio" would not be refused by name).
- Suggested fix: update these when the pin is taken. Add `IntelMSR.bin` to `NEVER_COMMITTED` in the same commit as
  its pin.

### N3B-F12 The Intel per-core groups give no series in the shipped collector (Info)

- Status: fixed on `wt/n14-bfollow` (`N3B-F12`): `pawnio()` maps the ranks to the `cpu` provider's cores
- Location: `crates/perfy-collector/src/broker_client.rs:574` (`pawnio()` uses empty `CoreEntities`), callers
  `broker_client.rs:728` and `main.rs:136`.
- Finding: `cpu.temp.core` and `cpu.voltage.core` map only through `pawnio_with_cores`, which nothing calls. The
  package series map. This is safe, since an unknown rank is not a series, but the per-core Intel series stay off
  until track A exposes its layout's core entities in rank order.

## 4. Verdict

The diff may ship in a release whose broker runs as SYSTEM on this AMD machine, with IntelMSR unpinned:

- The AMD helper's calls, mutex holds and records are identical to 7811c584 (measured on both trees).
- No hardware write is added.
- IntelMSR cannot be loaded without a pin.
- On `AuthenticAMD` the lane is never constructed.
- The binary imports no new DLL, and hardening passes.

None of the findings changes the shipped AMD behaviour. N3B-F01 concerns the staged test flow, not the release
binaries. Fix it before the next `run-elevated-tests` batch. N3B-F02 to N3B-F06 and N3B-F10 must be closed before
CP.2 enables IntelMSR.

## 5. Actions

1. Fix N3B-F01 (runner prefix and `-Include`, with a Pester test) before any staged elevated-test batch.
2. Restrict SmbusPIIX4 to `AuthenticAMD` and skip mutex waits for absent vendor devices (N3B-F03).
3. Rework the affinity restore and the lane's error reporting (N3B-F02, N3B-F06).
4. Narrow the MSR set of unlisted models and add the #GP check to CP.2 (N3B-F04, N3B-F10).
5. Narrow `Session::new` and make `Call::module` explicit (N3B-F05).
6. At CP.2: refresh TM-76, dependencies.md §11.2, security-architecture.md §6 and `NEVER_COMMITTED` (N3B-F11);
   state the build-id exception for broker groups in ipc.md (N3B-F08).
7. Track A5: validate the throttle mask at its consumer (N3B-F09). Integration: pass the core entities to
   `pawnio_with_cores` (N3B-F12).
8. Later, as a separate dependency-policy commit: `GetCurrentProcessorNumberEx` (N3B-F07).

## 6. Open questions

1. How should hardware tests in `perfy-elevated-tests` be kept out of unrelated batches (N3B-F01)? Options: (a) a
   prefix plus an explicit `-Include` in the runner; (b) `#[ignore]`; (c) move the check into the PawnIO batch
   script. Recommendation: (a). It keeps one test binary, and each batch's request states its hardware tests.
2. Should a module load failure end the PawnIO helper (N3B-F03)? Options: (a) keep it fatal and restrict modules
   by vendor; (b) make it per module (that device `Absent`). Recommendation: (a) now, because it is the smaller
   change to audited code, and (b) at CP.2 if an Intel tester reports a refused board module.

## 7. Evidence

Commands ran on 2026-10-15, on `git archive` copies of the two commits in a scratch folder, each with its own
`CARGO_TARGET_DIR`. The repository and the worktree were not modified.

| Measurement | Command | Result |
|---|---|---|
| Golden on the base | 7811c584 plus only the B2 test function and `tests/fixtures/pawnio-amd-run.txt`: `cargo test -p perfy-broker --bin perfy-broker --locked -- the_amd_run_matches_the_golden` | `the_amd_run_matches_the_golden_recorded_before_the_intel_work ... ok`; 1 passed |
| Tip tests | aff4ac38: `cargo test -p perfy-broker --bin perfy-broker --locked -- pawnio intel_msr pins::` | 88 passed, 0 failed, 1 ignored (`fake_pawnio_helper`, a helper process); includes the golden, `intel_msr_calls_are_reads_of_the_seven_addresses_only`, `per_core_reads_run_pinned_to_their_core`, `a_read_off_its_processor_is_discarded`, `a_fatal_error_still_restores_the_affinity`, `os_the_real_cpu_identity_chooses_the_lane_and_the_modules` |
| Affinity on this machine | `cargo test -p perfy-win --lib --locked -- affinity` | `os_a_thread_is_pinned_and_restored ... ok`, `cores_are_ranked_by_their_lowest_logical_processor ... ok` |
| Collector mapping | `cargo test -p perfy-collector --locked -- intel` | `intel_inputs_map_to_the_package_and_the_core_of_their_rank ... ok`, `the_pawnio_provider_maps_the_intel_groups_to_their_series ... ok` |
| Imports | `cargo build --release -p perfy-broker --bin perfy-broker --locked` on both trees; by-name imports read from the PE import directory | base 180, tip 185 imports; the same 13 DLLs; added `kernel32.dll!GetCurrentProcessorNumber`, `!GetLogicalProcessorInformationEx`, `!GetThreadGroupAffinity`, `!SetThreadGroupAffinity`, `api-ms-win-crt-math-l1-1-0.dll!pow`; none removed |
| Hardening | aff4ac38: `cargo xtask hardening --list-imports` | exit 0; `perfy-broker ok`; `perfy_elevated_tests-20ff9cc2e13bca7d ok` |
| Runner selection | the tip's `perfy_elevated_tests-*.exe --list --format terse`, then `Get-PerfyLibtestName` and `Select-PerfyElevatedTestName` from the tip's `PerfyAdmin.psm1` (non-elevated, nothing run) | 11 listed, 6 selected, including `tests::cs_intel_msr_is_never_loaded_without_its_pin` |
| Golden content | `crates/perfy-broker/tests/fixtures/pawnio-amd-run.txt` | `exit 0`, `calls 1530`, `records 17`, `ReadSmn 27`, `SpdRead 14`, `EcPage 738`, sha256 `2C5E6B830E8C6B068AD5880740F40643F1CCBB6E9786540B06F73C17350E1818` |
