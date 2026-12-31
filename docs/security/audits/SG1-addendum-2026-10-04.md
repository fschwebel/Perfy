# SG1 addendum: SG1 fixes and M0b.5 batch components

Verdict: the M0b.5 batch passes with conditions. The SG1 fixes F02 to F10, F13, F14 and F17 hold, and each has a
regression test that would fail without its fix. One Major finding is new: the PATH fix writes subtree DACLs by path
outside the held chain (SG1A-F01). The other conditions are the rm_probe pins (`SdkDir` must name the `bin` folder,
SG1A-F02), side-effect and module-audit coverage (SG1A-F03, -F04), and the lifetime of staged tasks (SG1A-F05). Nothing
has run elevated.

As of: 2026-10-04 (repository `main` at `8f5e0ca`; scope `4d02f13..8f5e0ca` limited to `scripts`, `xtask`,
`crates/perfy-win`, `crates/perfy-probe`, `crates/perfy-broker`, `crates/perfy-elevated-tests`, `.cargo` and
`docs/design/security-architecture.md`).
Status: every finding is fixed, closed or accepted (SG1A-F16, DEC-88), as of 2026-12-31; decided 2026-10-04:
SG1A-F01 option A, SG1A-F03 and -F04 option A (fixed before the batch).

## 1. Scope and method

- **Scope**:
  - the fixes of SG1-F02 to SG1-F10, SG1-F13, SG1-F14 and SG1-F17 (commits `2e712d3` to `7c899bc`);
  - the M0b.5a components (`7338870`, `31c9817`, `9f6a808`, `8c360df`, `c7058c0`):
    - the probe-service step, the staged task runner, the probe folder and image functions in `PerfyAdmin.psm1`;
    - `perfy-win` `privilege`, `service`, `outfile`, `scm`, `helper`, `comsec` and the `vendor` additions;
    - `rm_probe` with its shim calls, the elevated test runner, the V9 tests in `perfy-elevated-tests`;
    - `m0b5-batch.ps1`, `rm-probe.ps1`, `probe-service.ps1`, `run-elevated-tests.ps1` and the bootstrap rewrite.
  - every `unsafe` added in `perfy-win` in the range, including `pipe`, `token`, `sddl`, `sched`, `suspend`,
    `devnotify` and `clock` from M2a and M3a.
- **Method**:
  1. Code review at `8f5e0ca` against the SG1 checklist items left open by the first review (SG1-04 to SG1-09,
     SG1-12) and against the fixes. A separate read-only agent reviewed the unsafe blocks of `pipe`, `token`, `sddl`,
     `sched`, `suspend`, `devnotify`, `clock`, `nt`, `pdh`, `storage`, `d3dkmt` and `process`; its findings are
     included as SG1A-F10 to SG1A-F12 and SG1A-F18.
  2. Non-elevated runs on 2026-10-04:
     - all five `scripts/admin/tests/*.Tests.ps1` in `pwsh` and `powershell.exe` (10 of 10 passed);
     - a scratch script (`demo-hold.ps1`, scratchpad) importing `PerfyAdmin.psm1` against a temporary tree.
  3. Read-only queries of the installed SDKs and drivers (2026-10-04):
     - `Get-ChildItem` of the public Monitoring SDK folder;
     - the service keys of `AMDRyzenMasterDriverV32` and `AMDRyzenMasterDriverV29`, and `sc.exe query` of both;
     - `fsutil hardlink list`, `Get-Acl` and `Get-FileHash` of the driver images;
     - an ASCII and UTF-16 string scan of `Device.dll` and `Platform.dll`, read as bytes and never loaded;
     - the `HKLM\SOFTWARE\AMD\RyzenMasterMonitoringSDK` values and their ACL;
     - the `AMDRMSDKPATH` variable.
- **Not done**:
  - no elevated execution, no service or task creation, no network;
  - no cargo build: the cargo gate was not re-run for this addendum;
  - the regression tests of the fixes were reasoned about, not re-run against reverted code.

## 2. Results per SG1 finding

| Finding | Result | Evidence |
|---|---|---|
| SG1-F02 | fixed for the chain; see SG1A-F01 for the subtree | `Open-PerfyPathHold` (`PerfyAdmin.psm1:693-722`) holds the first regular file below the target with `FileShare.Read` from before the plan until after the read-back. `Get-PerfyChainIdentity` and `Assert-PerfyChainIdentity` (`:655-691`) compare the volume serial and the fsutil file IDs before and after every write (`:909-911`, `:1089-1091`). Regression `PathAcl.Tests.ps1:196-215`: the hook tries 9 renames before 3 writes and expects all refused; without the hold the renames succeed and the assertion fails. Scratch run: renaming the chain top while held was refused |
| SG1-F03 | fixed | `stage.rs:221-222` calls `hardening::payload_problems`: image flags, the per-binary DLL list from the stem (case-insensitive), the manifest and test-double markers (`hardening.rs:148-203`). Tests `payload_dll_lists_follow_the_binary_name` and `payload_manifest_is_checked_for_shipped_names` exercise the new function; with the old `image_problems(&data, &[])` the probe's list would be refused |
| SG1-F04 | fixed; see SG1A-F04 | `VENDOR_LOAD_FLAGS = LOAD_LIBRARY_SEARCH_SYSTEM32` (`vendor.rs:66`). `preload_vc_runtime` loads by name from System32 and checks the path. `load_all` checks dependencies first, then `audit_modules`. `a_planted_dependency_next_to_a_vendor_dll_is_not_used` loads with the old flags and asserts error 193 (planted file reached), then asserts that the new flags resolve from System32 |
| SG1-F05, SG1-F09 | fixed | `outfile::create_new`: `CREATE_NEW`, `FILE_FLAG_OPEN_REPARSE_POINT`, share 0, then a final-path equality check; a redirected file is deleted through the handle. Tests cover an existing file, a planted hard link, a junction under the name and a junction on the way. The probe and `rm_probe` use `write_new`; the steps create the folder protected (`Initialize-PerfyProbeFolder`) |
| SG1-F06 | fixed | `build.rs:84-99`: `perfy_rm_fake` is a separate library with `cargo_metadata(false)`, linked only by the `#[link]` in the cfg(test) block. `the_production_shim_library_has_no_fake_symbols` and `test_double_problems` (stage and hardening) refuse images with the fake's markers |
| SG1-F07 | fixed | bootstrap line 6 and `New-PerfyProtectedFolder` (`:176-189`): creation under a random name, then `Directory.Move`, which fails on an existing name; owner and DACL read-back kept. `bootstrap_creates_the_staging_folder_by_rename` checks the text |
| SG1-F08 | fixed; see SG1A-F14 | bootstrap line 1 refuses a non-Core edition or arguments without `-NoProfile` before any import. `Assert-PerfyHost` repeats the check in every step, and `StepScripts.Tests.ps1` checks its position. `bootstrap_parses_as_one_statement` parses the 11 lines as one statement |
| SG1-F10 | fixed | `.cargo/config.toml`: `/DEPENDENTLOADFLAG:0x800`. `pe.rs` reads `DependentLoadFlags` at offset 0x4E of `IMAGE_LOAD_CONFIG_DIRECTORY64` (layout checked against the field sizes). `image_problems` refuses an image without the flag. `planted_dll.rs` plants 6 non-PE DLLs next to a copy of the probe; with the default search the copy would fail to start |
| SG1-F13 | fixed | `json.rs:117-125` checks the rounded value; `huge_finite_values_stay_valid_json` fails on the old code (`inf`) |
| SG1-F14 | fixed for the SYSTEM and service runs | `--redact` names come from `Get-PerfyReaderName` (reader SID: account, domain, profile leaf); `short_name_prefix` covers 8.3 forms. Residual of SG1-F14 unchanged: ASCII-only case folding and names under 3 characters; the probe reads none of these |
| SG1-F17 | fixed | `perfy_win::service::run` (`StartServiceCtrlDispatcherW`, START_PENDING, RUNNING, STOPPED with a service-specific code; panics caught). `service_mode_outside_the_scm_fails_without_writing` expects 1063 and no file |

## 3. Checklist items left open by the first review

| Item | Result | Evidence |
|---|---|---|
| SG1-04 | pass with SG1A-F05 | `Invoke-PerfyStagedTask`: payload-only exe, principal `S-1-5-18` by SID, logon type 5, no trigger, staging folder as working folder, `TASK_CREATE`, random name, deleted in `finally`. The wait loop can end before the task starts (SG1A-F05); a failed deletion is recorded but does not fail the step |
| SG1-05 | pass (mechanism level), SG1A-F16 | V9 tests in `perfy-elevated-tests`: planted `VCRUNTIME140.dll` and `userenv.dll`; swapped payload refused by `Assert-PerfyBundle`; results junction refused with an untouched target; protected folder owner and pre-created refusal |
| SG1-06 | pass, with SG1A-F08 | the crate has no dependencies. The runner lists tests with `--list --format terse` and runs each test with `--exact`, one thread, from `payload`. The environment is built from scratch, and output files are created with CreateNew |
| SG1-07 | pass with SG1A-F06, SG1A-F07 | `New-PerfyProbeService`: `New-Service`, then `sc.exe config obj= "NT SERVICE\Perfy"`, `sidtype unrestricted` and `privs SeChangeNotifyPrivilege`. The registry read-back (`Test-PerfyProbeServiceConfig`) checks image path, account, type 0x10, start 3, SID type 1, exact privileges and no failure actions. Three runs use three fresh services; membership is read back by SID; the final assertions are `no-service-sid-member`, `service-removed` and `folders-removed` |
| SG1-08 | pass | `privilege::remove_all_except` (`SE_PRIVILEGE_REMOVED`; fails on `ERROR_NOT_ALL_ASSIGNED`). It runs first in `perfy-probe --drop-privileges`, in the `rm_probe` coordinator and in the helper before COM and any vendor DLL, and the token dump goes into each result. Test `drop_privileges_leaves_change_notify_only` |
| SG1-09 | pass | `Initialize-PerfyProbeFolder`: quarantine by rename (at most 3), protected descriptors at creation, owner and DACL read back. Fixtures cover a pre-created folder and a junction (`ProbeBatch.Tests.ps1:64-82`) |
| SG1-12 | pass with SG1A-F02, -F03, -F04 | The SDK folder comes only from the audited command-line pins; `rm_probe` reads no environment variable except `SystemRoot`, and the helper environment is built from scratch. The driver pre-flight goes through `HeldFile` (ACL, links, SHA-256). The COM preset comes before any vendor DLL. SCM snapshots are taken before and after; reads are at most 1 per second |

## 4. Findings

| ID | Severity | Finding | Status |
|---|---|---|---|
| SG1A-F01 | Major | PATH fix: subtree items are written by path and are not held; a planted subfolder can redirect a DACL write that keeps the adversary's own ACE | fixed in d7cdebfb |
| SG1A-F02 | Minor | `rm_probe` pins: `Device.dll` and `Platform.dll` are in `...\RyzenMasterMonitoringSDK\bin`, not in the folder measured as `SdkDir` | fixed in 191b30ae |
| SG1A-F03 | Minor | SCM side-effect check: state changes and other drivers' configuration are ignored; no snapshot between the two helpers; no kill | fixed in aee00519 |
| SG1A-F04 | Minor | Module audit: any path under System32 passes (user-writable subfolders included), and the audit runs only before SDK initialisation | fixed in bc44251d |
| SG1A-F05 | Minor | Staged task wait can end before the task starts; the task is then deleted while its process may run | fixed in cbb5f238 |
| SG1A-F06 | Minor | Group membership is removed by localized name only while the service exists; a failed removal can leave an orphan S-1-5-80 member | fixed in b5302ef5 |
| SG1A-F07 | Minor | Cleanup gaps: a failed image install leaves `C:\Program Files\Perfy` unreported; a failure between the two ProgramData folders leaves `Perfy` | fixed in 5bf117f2 |
| SG1A-F08 | Minor | Elevated runner timeout kills the test process but not its children | fixed in eb8050cf |
| SG1A-F09 | Minor | `m0b5-batch.ps1` does not check the pins before the PATH fix runs; two tests assert empty pins | fixed in 191b30ae |
| SG1A-F10 | Minor | `pipe.rs` `write_all` reuses the write buffer while a write can still be pending (agent review U-1) | fixed (sign-off §3) |
| SG1A-F11 | Minor | `pipe.rs` `connect` overwrites a pending read OVERLAPPED in release builds (U-2) | fixed (sign-off §3) |
| SG1A-F12 | Minor | `suspend.rs`, `devnotify.rs`: a panicking callback poisons the mutex and later events are dropped (U-3) | fixed (sign-off §3) |
| SG1A-F13 | Info | `%VAR%` expansion in the service ImagePath and task arguments; reader names in event 7045 | fixed (sign-off §3) |
| SG1A-F14 | Info | `-NoProfile` check: abbreviations refused, position not checked | fixed (sign-off §3) |
| SG1A-F15 | Info | `outfile`: a redirected create briefly creates an empty file in the redirect target | closed (SG2-open-findings §2) |
| SG1A-F16 | Info | V9 tests exercise the mechanisms in synthetic folders, not a swap of the real bundle between audit and paste | accepted (DEC-88) |
| SG1A-F17 | Info | `service.rs`: the handler may report STOP_PENDING after STOPPED | fixed (sign-off §3) |
| SG1A-F18 | Info | Agent review Info items I-1 to I-5 (pipe, sddl, token, suspend, devnotify) | fixed (sign-off §3) |
| SG1A-F19 | Info | SCM snapshot: transient driver services from other software can produce exit 5 | closed (SG2-open-findings §2) |

### SG1A-F01 PATH fix writes subtree DACLs by path outside the held chain (Major)

- Status: fixed in d7cdebfb.
- Locations in `scripts/admin/PerfyAdmin.psm1` at `8f5e0ca`:
  - `:754-809`: `Get-PerfyPathAclPlan` marks any tree item with an explicit non-admin write ACE as `rewrite`.
  - `:881-916`: `Invoke-PerfyPathAclFix` writes every `protect` and `rewrite` item.
  - `:851-879`: `Set-PerfyItemDacl` checks the reparse attribute with `Get-Item`, then writes by path (`SetNamedSecurityInfoW` follows junctions).
  - `:693-722`: `Open-PerfyPathHold` holds one file in the target folder.
- Finding: the hold protects the chain folders only. Folders of the target's subtree that are not ancestors of the
  held file can still be renamed. `ConvertTo-PerfyNoUserWriteSddl` removes the write rights of AU, BU, WD and IU only
  and keeps every other ACE.
- Evidence:
  - Scratch run in `pwsh` on 2026-10-04 (`demo-hold.ps1`). While `Open-PerfyPathHold` held `bin\a.txt`, renaming the chain top was refused and renaming `bin\sub` was allowed.
  - The race window, between `Get-Item` (`:862`) and `SetAccessControl` (`:873`), was not measured *(inferred)*.
  - Directory oplocks as a way to widen the window *(unverified)*.
- Impact: before the batch, a standard user (adversary a or f) creates a folder `x` below `Bin`, which the inherited
  Modify right allows. The user owns `x` and gives it the DACL `(A;;FA;;;AU)(A;;FA;;;<own SID>)`. The plan then lists
  `x` as `rewrite`. If `x` is renamed and replaced by a junction (or by a junction to `\RPC Control` with an
  object-manager link, for a file) after `Set-PerfyItemDacl`'s check and before its write, the elevated process writes
  `(A;;FA;;;<own SID>)` plus the read rights into the explicit DACL of a file or folder chosen by the adversary. That
  gives the adversary full control of a SYSTEM-owned object. The step reports `owners-trusted` false only after
  writing. The real plan read on 2026-10-04 had no `rewrite` item (SG1 report §2), so the path exists only if an
  adversary prepares it.
- Fix (recommended): before the backup and the first write, stop the step (no DACL written) when any item of the
  plan is owned by a SID other than SYSTEM, Administrators or TrustedInstaller, or when an item outside the chain
  needs `rewrite`. This moves the existing `owners-trusted` check ahead of the writes and also refuses a DLL that a
  standard user planted earlier (it would keep its owner's write right after the fix). Alternative: write through a
  handle opened with `FILE_FLAG_OPEN_REPARSE_POINT` (`SetSecurityInfo`), which needs an audited payload.
- Regression test: a `PathAcl.Tests.ps1` case with a user-owned subfolder that carries an explicit AU-write ACE and a
  second ACE for another SID. The fix must refuse before `backup-written`, and the tree must be unchanged. Bug class:
  BC-22, the same class as SG1-F02, applied to the subtree.

### SG1A-F02 `rm_probe` pins: the SDK DLLs are in the `bin` folder (Minor)

- Status: fixed in 191b30ae.
- Location: `crates/perfy-broker/src/rm_probe.rs:635-636` (`{sdk_dir}\Device.dll`, `{sdk_dir}\Platform.dll`); the
  `$Pins` blocks of `scripts/admin/steps/rm-probe.ps1:16-25` and `m0b5-batch.ps1:18-27`.
- Finding: the orchestrator measured `SdkDir = C:\Program Files\AMD\RyzenMasterMonitoringSDK`. The files are in
  `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin`, and copies sit under `RyzenMasterMonitoringSampleApp\bin-prebuilt`
  (`Get-ChildItem`, 2026-10-04).
- Impact: with the measured value, `HeldFile::open` fails, the helper exits 1 and `rm_probe` exits 6. This fails
  closed, but the one M0b.5 batch would end without SDK data.
- Pin values confirmed read-only on 2026-10-04:
  - System32 driver hash `2580552296BF...1070`; link count 1; owner SYSTEM.
  - `AMDRyzenMasterDriverV32` ImagePath `\??\C:\WINDOWS\system32\AMDRyzenMasterDriver.sys`; Start 2; RUNNING.
  - `Device.dll` names the device `\\.\AMDRyzenMasterDriverV32`, which matches the `DriverService` pin.
  - Hashes of `Device.dll` and `Platform.dll`: not re-measured here.
- Fix:
  - Set `SdkDir = C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin`.
  - Recommended: a non-elevated `rm_probe --check-pins` mode that runs `HeldFile` open, ACL, hash, version and signer on both DLLs and the driver image without loading anything. Run it before staging; every file is readable by Users.

### SG1A-F03 SCM side-effect check misses driver starts and other drivers' configuration (Minor)

- Status: fixed in aee00519.
- Location: `crates/perfy-win/src/scm.rs:249-277` (`diff`, `config_diff`); `crates/perfy-broker/src/rm_probe.rs:545-575`.
- Finding:
  - `diff` reports only names that appear or disappear, and type changes. `config_diff` covers only the pinned driver.
  - Both helpers run before the second snapshot, so the strict run happens even after a side effect of the first.
  - Nothing is killed on a difference.
  - SG1-12 and threat model §9.5 ask for "any difference" and a kill.
- Impact:
  - `StartServiceW` needs no privilege, only `SERVICE_START` on the service, which SYSTEM holds. `Device.dll` imports `StartServiceW` and `CreateServiceW` (SG1 string scan, 2026-10-04). If the SDK starts an existing stopped driver, or changes another driver's ImagePath, the SG1-15 side-effect record shows nothing.
  - The Ryzen Master drivers start with Windows, so a start of one of them is not the likely case.
- Fix:
  - Report state changes of kernel and file-system driver entries.
  - Compare ImagePath and Start of every driver service (or of every entry that is not a Win32 service).
  - Take a snapshot after each helper and skip the strict run after a difference.
- Regression test: pure tests of `diff` with a driver changing from STOPPED to RUNNING.

### SG1A-F04 Module audit trusts all of System32 and runs once (Minor)

- Status: fixed in bc44251d.
- Location: `crates/perfy-win/src/vendor.rs:633-647` (`audit_modules`); `crates/perfy-broker/src/rm_probe.rs:657-675`.
- Finding: `is_under(path, System32)` accepts any depth. Standard users can create files in some System32 subfolders,
  for example `spool\drivers\color` *(not re-read on this machine)*. The audit runs once, after `load_all` and before
  `GetPlatform` and `GetCPUParameters`. `Device.dll` imports `LoadLibraryW` (string scan), so modules it loads during
  initialisation are never audited.
- Impact: defence in depth. A vendor `LoadLibraryW` with a full path into a writable System32 subfolder, or any load
  during initialisation, passes unrecorded. The SG1-15 record would be incomplete.
- Fix: accept System32 modules only directly in System32, plus `DriverStore` if needed, or apply the §9.4 step-3
  owner and ACL check to every module path. Repeat the audit after initialisation and after the last sample, and
  write the module list into `helper-*.json`.

### SG1A-F05 Staged task wait can end before the task runs (Minor)

- Status: fixed in cbb5f238.
- Location: `scripts/admin/PerfyAdmin.psm1:1683-1693`.
- Finding: the loop sleeps 500 ms and then waits only while `State -eq 4` (running). If the task is still queued (2)
  or ready (3) after 500 ms, it is recorded as `finished` with `LastTaskResult` 0x41303 and deleted in `finally`.
  Deleting a registered task does not stop an instance that is starting *(unverified)*. A task deletion failure is
  appended to `state` but does not fail the step.
- Impact:
  - `perfy-probe` or `rm_probe` (with vendor code) can keep running as SYSTEM after the step.
  - The step then removes the probe folder under it, and later batch parts run concurrently.
  - SG1-04 "no leftover task" is not asserted.
- Fix: keep the `IRunningTask` returned by `Run`. Wait first for the task to start, with a bounded wait, then for it
  to end. After `Stop`, wait for the end. After `DeleteTask`, read `GetTask($name)` back, expect "not found", and add
  a failed step otherwise.
- Regression test: a -WhatIf-free non-elevated test is not possible (registration needs admin); add a pure test of
  the wait function with a fake task object.

### SG1A-F06 Orphan group membership after a failed removal (Minor)

- Status: fixed in b5302ef5.
- Location: `PerfyAdmin.psm1:1591-1613`, `:1756-1762`, `:1778-1783`.
- Finding: removal uses `net localgroup <name> "NT SERVICE\Perfy" /delete`, which resolves the account by name, and
  runs only while the service exists. If removal fails in the run's `finally` and again in the step's cleanup,
  `Remove-PerfyProbeService` still deletes the service. After that, the member cannot be removed by name. The step
  reports `no-service-sid-member` false but does not remove the member.
- Impact: the SID `S-1-5-80-571165717-...` stays in Performance Monitor Users or Performance Log Users. The
  production `NT SERVICE\Perfy` (M3b) would inherit that membership silently, against the least-privilege design (559
  only with FrameTiming).
- Fix: remove by SID through ADSI (`WinNT://<SID>` path), and do not delete the service while a membership removal
  failed. The M3b install should assert the memberships of the service SID.

### SG1A-F07 Cleanup gaps for created folders (Minor)

- Status: fixed in 5bf117f2.
- Location: `PerfyAdmin.psm1:1735-1738` with `:1787-1788` and `:1805`; `:1303-1306`.
- Finding:
  - If `Install-PerfyProbeImage` throws after creating `C:\Program Files\Perfy` (hash mismatch, copy failure), `$image` stays `$null` and the image folders are not removed.
  - `folders-removed` checks only `C:\ProgramData\Perfy`.
  - `Initialize-PerfyProbeFolder` runs outside the `try`; a failure between the root and the probe folder leaves the root.
- Impact: admin-only residue, not reported. A later probe run or the M3b install stops on the existing
  `C:\Program Files\Perfy`.
- Fix: record each created folder as soon as it exists and remove it in `finally`. Check both roots in
  `folders-removed`.

### SG1A-F08 Elevated runner does not kill child processes on timeout (Minor)

- Status: fixed in eb8050cf.
- Location: `PerfyAdmin.psm1:1965-1966` (`$process.Kill()`).
- Finding: V9 tests start System32 `powershell.exe` and `cmd.exe`. At a timeout only the test process is killed.
- Impact: elevated children can outlive the step and run during later steps.
- Fix: start each test in a job object with `KILL_ON_JOB_CLOSE`, or use `Kill($true)` (process tree, .NET Core 3.0
  and later; the batch runs in `pwsh`).

### SG1A-F09 Batch does not check the pins up front; two tests assert empty pins (Minor)

- Status: fixed in 191b30ae.
- Location: `scripts/admin/steps/m0b5-batch.ps1:35-46`; `scripts/admin/tests/StepScripts.Tests.ps1:57`;
  `scripts/admin/tests/ProbeBatch.Tests.ps1:204`.
- Finding:
  - With empty or malformed pins the batch still runs the PATH fix and the probe service, and the rm-probe part fails as `rm-probe-exception`. This fails closed for `rm_probe`, but the one batch of M0b.5 is spent.
  - Two tests assert that the committed pins are empty, so the audited pin commit fails the gate unless it changes them.
  - Pins are verified on open handles before use. `Device.dll` and `Platform.dll` are checked for SHA-256, version and signer through `HeldFile`. The driver image is checked for SHA-256 through `HeldFile`.
  - Malformed values are refused by `Test-PerfyRmProbePin` or by `rm_probe`'s parser (exit 2): `..` in `SdkDir`, version parts above 65 535, wrong hash length.
  - Both pin blocks are compared as text.
- Fix: call `Test-PerfyRmProbePin` in the batch preconditions (exit 2). Change both tests to "pins are all empty or
  all valid, and the two blocks are equal".

### SG1A-F10 to SG1A-F12 `perfy-win` unsafe review (Minor)

From the read-only agent review of 2026-10-04, re-read for this report. None of this code runs in the M0b.5 batch.

- **SG1A-F10** (`crates/perfy-win/src/pipe.rs:401-424`):
  - `write_all` clears and refills the write buffer without checking `pending`.
  - If `Op::wait` fails after `WriteFile` returned pending, the `?` leaves the I/O in flight. The next call can free the buffer while the kernel reads it, a use-after-free read.
  - `ERROR_IO_INCOMPLETE` also clears `pending`.
  - Reachable only if `WaitForSingleObject` on the operation's own event fails.
  - Fix: cancel and wait before reuse, and keep `pending` on 996.
- **SG1A-F11** (`pipe.rs:152-159`, `:274-275`): `connect` reuses the read slot through `fresh()`, guarded by a `debug_assert` only. A pending read from a timed-out `read()` would have its OVERLAPPED overwritten. `perfy-ipc` does not do this today. Fix: cancel a pending operation in `fresh()`.
- **SG1A-F12** (`suspend.rs:119,176`, `devnotify.rs:93,165`): `catch_unwind` around a locked `Mutex` poisons it on a callback panic, and every later notification is dropped silently. Fix: `lock().unwrap_or_else(PoisonError::into_inner)`, or catch around the user callback only.

### Info findings

- **SG1A-F13 Environment-variable expansion**:
  - `New-Service` stores ImagePath as `REG_EXPAND_SZ`, and Task Scheduler expands `%VAR%` in action arguments. A `%` in a `--redact` name would be expanded, so the redaction would miss that name.
  - The reader's names also appear in the System log event 7045 for the temporary service, on this machine only.
  - Optional fix: refuse `%` in `ConvertTo-PerfyCommandLine`.
- **SG1A-F14 `-NoProfile` check** (`stage.rs:95`, `PerfyAdmin.psm1:145-147`):
  - The check refuses `-nop` and other accepted abbreviations, which fails closed.
  - It accepts `-NoProfile` anywhere in the arguments, including after `-File` or `-Command`, where pwsh treats it as a script argument. Under Administrator protection a standard user cannot write the admin account's profile *(inferred, SG1-F08)*.
- **SG1A-F15 Redirected result file** (`outfile.rs:154-176`): a redirected `CREATE_NEW` creates an empty file at the junction target before deleting it. The output folders are admin-only, so no standard user can place the junction.
- **SG1A-F16 V9 tests** (`perfy-elevated-tests/src/lib.rs`): the tests run in synthetic folders inside the staging folder. A swap of `target\stage\*.tar` between `cargo xtask stage` and the paste is caught by the bootstrap hash check, but no automated test exercises it (creating a BA-owned folder needs elevation).
- **SG1A-F17 Stop after STOPPED** (`service.rs:109-123`): a STOP or SHUTDOWN arriving after the service function returned makes the handler call `SetServiceStatus(STOP_PENDING)` after `STOPPED`. No effect expected for the probe.
- **SG1A-F18 Agent review Info items**:
  - I-1: `Box<UnsafeCell<OVERLAPPED>>` moved while the kernel holds its address (`pipe.rs:129`).
  - I-2: the `sddl.rs` documentation says aliases are refused; the filter accepts them.
  - I-3: `sddl::attributes()` returns a raw pointer without a lifetime.
  - I-4: `RevertToSelf` does not restore nested impersonation (`token.rs:274-287`).
  - I-5: dropping a `suspend` or `devnotify` registration from inside its callback deadlocks.
- **SG1A-F19 Snapshot false positives**: driver or Win32 services created by other software during the run of about 4 minutes produce exit 5, which fails closed and loses the run. Transient Defender driver services are one example *(inferred)*. Record the names in the result so the cause is visible.

## 5. Elevated components: other review results

- **What runs where**:
  - `perfy-probe` (SYSTEM task) and `rm_probe` (SYSTEM task, coordinator and helper) run from `<staging>\bundle\payload`, with the staging folder as the task working folder; the helper's working folder is `payload`.
  - The probe service runs from `C:\Program Files\Perfy\probe\` (created `O:BA`, protected, service SID read and execute).
  - `sc.exe`, `net.exe`, `fsutil.exe`, `tar.exe`, `cmd.exe` and `powershell.exe` are called by full System32 path.
  - Nothing is executed from `target\`, the repository, `%TEMP%` or a profile.
  - The bootstrap reads the bundle from `target\stage` once, then checks its copy by hash; this is by design.
  - The PATH fix writes in `C:\Tools` (DEC-66).
- **Quoting**:
  - `ConvertTo-PerfyCommandLine` refuses empty values, control characters, double quotes and trailing backslashes, and quotes values that contain spaces. It builds the service binPath (passed to `New-Service` as one string), the task arguments and the test runner arguments.
  - `sc.exe` and `net.exe` arguments contain no quote; `NT SERVICE\Perfy` is quoted by PowerShell's native argument passing.
  - `helper::quote` applies the same rules for `CreateProcessW`, with `lpApplicationName` set.
- **SIDs and localized names**:
  - Group names are resolved from S-1-5-32-558 and S-1-5-32-559 at run time, and membership is read back as SIDs.
  - The task principal is a SID.
  - The service account is `NT SERVICE\Perfy`, the only form the SCM accepts. Its SID is computed and compared with the threat model value (`Get-PerfyServiceSid`, tested).
- **Helper job and policy** (`helper.rs`):
  - Every `PROCESS_CREATION_MITIGATION_POLICY_*_ALWAYS_ON` bit used matches winbase.h (bits 12, 16, 20, 24, 28, 32, 36, 44, 48, 52, 56, 60; policy 2 bit 28 for CET compatibility mode).
  - The job uses KILL_ON_JOB_CLOSE, one active process, 256 MiB, DIE_ON_UNHANDLED_EXCEPTION and a 25 % hard cap.
  - The child-process policy is restricted, no handles are inherited, the process is `DETACHED_PROCESS`, and the environment is exactly `SystemRoot` plus a System32-only `PATH`.
- **COM preset** (`comsec.rs`): absolute descriptor via `MakeAbsoluteSD`; `O:SYG:SYD:(A;;0x1;;;SY)`; `PKT_PRIVACY`, `IMP_LEVEL_IMPERSONATE`, `EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL`. A later call returns `RPC_E_TOO_LATE` (tested).
- **Unsafe** in `outfile`, `service`, `privilege`, `scm`, `helper`, `comsec` and the `vendor` additions:
  - Every SAFETY argument holds.
  - Buffers are 8-byte aligned (`AlignedBuf`, `Vec<u64>`); returned lengths are bounded by the buffer.
  - Handles are owned once; FFI callbacks catch panics; `LocalFree` is called once after the absolute copy.
  - `rm_probe`'s `Shim::init` keeps the modules loaded until the shim is dropped, and the drop order is shim, then modules.
- **Older SDK (`C:\Program Files\AMD\RyzenMasterSDK`, driver V29)**: nothing picks it up by accident.
  - The machine variable `AMDRMSDKPATH` may point to it. `rm_probe` reads no variable other than `SystemRoot`, and the helper environment does not carry `AMDRMSDKPATH`.
  - The coordinator inherits it but loads no vendor DLL.
  - DLL search is System32 only: `SetDefaultDllDirectories`, `/DEPENDENTLOADFLAG`, the vendor load flags and the module audit, which refuses any other folder.
  - The V29 image (`F5035CE8...`) does not match the V32 driver pin, so a wrong service name fails the pre-flight (exit 4).
  - `Device.dll` 3.1.1.5478 contains `\\.\AMDRyzenMasterDriverV32` and `Software\AMD\RyzenMasterMonitoringSDK`. Its `InstallationPath` value is the public SDK; the key is `KR` for Users and `KA` for Administrators and SYSTEM.
  - Neither DLL contains the string `AMDRMSDKPATH` (scan of ASCII and UTF-16, 2026-10-04; an obfuscated read is not excluded).
  - Both SDK flavours share `Global\AMDRyzenMasterMutex` and `Global\AMDRyzenMasterSemaphore` *(names from the 3.1.1.5478 scan only)*. Contention would show as a helper timeout.

## 6. Assumptions confirmable only elevated

Source: security-architecture.md §8.1 choices and the code. "Fail closed" means that nothing privileged continues
and the result JSON records the failure.

| # | Assumption | If wrong |
|---|---|---|
| 1 | `New-Service` followed by `sc.exe config obj= "NT SERVICE\Perfy"` gives a working virtual-account service; `sc.exe sidtype`/`privs` apply | `Invoke-PerfySc` throws; the run's `finally` deletes the service: fail closed |
| 2 | `net localgroup` resolves `NT SERVICE\Perfy` while the service exists | throws before the start; cleanup runs: fail closed (see SG1A-F06 for removal) |
| 3 | The virtual account can traverse `C:\ProgramData` and write `Perfy\probe` (root grants RX, probe grants 0x1301bf to the service SID) | probe exits 3; the run step fails: fail closed |
| 4 | The probe reports RUNNING through the dispatcher within the SCM timeout | `sc.exe start` fails (1053); cleanup: fail closed |
| 5 | Task Scheduler accepts `UserId = S-1-5-18` with logon type 5 and `RegisterTaskDefinition(..., $null, $null, 5)` | registration throws; nothing runs: fail closed |
| 6 | A registered task reaches the running state within 500 ms | not fail closed: SG1A-F05 |
| 7 | `AdjustTokenPrivileges(SE_PRIVILEGE_REMOVED)` removes every SYSTEM privilege, including SeTcb and SeCreateToken | coordinator writes `Failed{PrivilegeRemoval}` before any vendor code; the probe exits 4: fail closed |
| 8 | The helper inherits the reduced token, and removes its privileges again itself | the helper's own removal fails and it exits 1 before COM and vendor code: fail closed |
| 9 | A job with a CPU-rate hard cap can be created inside the job Task Scheduler may place the task in *(unverified)*; `PROC_THREAD_ATTRIBUTE_JOB_LIST` nests | `Job::new` or `CreateProcessW` fails; exit 6 without loading the SDK: fail closed (data lost) |
| 10 | `CoInitializeSecurity` with owner and group SYSTEM succeeds as SYSTEM (tested with the user's own SID) | helper exits 1 before any vendor DLL: fail closed |
| 11 | `HeldFile` checks pass for `System32\AMDRyzenMasterDriver.sys` (owner SYSTEM, inherited ACL, 1 link on 2026-10-04) and for the SDK `bin` files and ancestors | `DriverNotRunning` (exit 4) or helper exit 1: fail closed |
| 12 | `WinVerifyTrust` returns the leaf name `Advanced Micro Devices` (simple display type) as SYSTEM, offline | `SignerMismatch`; exit 6: fail closed |
| 13 | The SDK initialises with privileges removed and the enabled mitigation set; the strict variant (dynamic code prohibited, Win32k disabled) is a record only | exit 6 for the enabled set (data lost); a strict-run failure is recorded and does not fail the run |
| 14 | The SDK starts no driver and changes no driver configuration | not detected: SG1A-F03 |
| 15 | No module is loaded from outside System32 during initialisation | not detected: SG1A-F04 |
| 16 | NTFS refuses to rename a folder whose subtree holds an open file without delete sharing, whoever renames (shown for the same user on 2026-10-04) | the identity check after each write detects a swap, but after the write: not fail closed for that write |
| 17 | `DependentLoadFlags` is honoured when the SCM or Task Scheduler starts the image (shown for user starts) | exe folders are admin-only, so no standard user can plant there |
| 18 | Windows PowerShell 5.1 starts with the runner's minimal environment (no `USERPROFILE`, `APPDATA`) for the V9 tests | V9 tests fail and are reported: fail closed |

## 7. Threat-model refresh: proposed text changes (not applied)

1. Status line: `Status: v1 design, 2026-10-03 (from the planning phase); refreshed for the SG1 addendum, 2026-10-04`.
2. §7, new row after "Staged admin scripts and one-shot tasks":
   `| perfy-probe and rm_probe (M0b.5 only) | as NT SERVICE\Perfy: the service SID's rights, write in C:\ProgramData\Perfy\probe; from a SYSTEM task: SYSTEM identity without privileges (SeChangeNotifyPrivilege only), and for rm_probe the Ryzen Master SDK and its driver | privileges other than SeChangeNotifyPrivilege; write to C:\Program Files\Perfy (read and execute only) | temporary: service, tasks, memberships and folders removed by the step, which asserts it (§9.7); results copied with CreateNew, at most 16 MiB, no reparse point |`
3. TM-07, Mitigations, append: `the step waits for the task to start and to end, stops it at the time limit and waits for its end, deletes it and reads the deletion back (SG1A-F05)`.
4. TM-16, Mitigations, replace "holds a file below the chain during its writes so that no chain folder can be renamed, and compares the volume serial and file IDs of the chain around every write, SG1-F02" with:
   `holds a file below the chain during its writes so that no chain folder can be renamed, and compares the volume serial and file IDs of the chain around every write (SG1-F02); refuses to write when any item is owned by a SID other than SYSTEM, Administrators or TrustedInstaller or when a subtree item needs a rewrite, because subtree folders are not held (SG1A-F01)`.
5. TM-20, Mitigations, replace "SCM snapshot before and after `Init`" with:
   `SCM snapshot before and after each helper run: new or vanished services, type changes, driver state changes, and ImagePath or Start changes of any driver service (SG1A-F03)`.
6. §9.4 step 7, replace "finds nothing outside System32, WinSxS, the install folder and the verified vendor files" with:
   `finds nothing outside System32 itself (no subfolder other than an allow-listed one), WinSxS, the install folder and the verified vendor files, run after loading, after initialisation and after the last call, with the module list recorded (SG1A-F04)`.
7. §9.5, first bullet, append: `M0b.5 rm_probe: the SDK folder (the SDK's bin folder), the driver service name, and the SHA-256, version and signer of each file come only from command-line pins written in the audited step script; there is no default and no environment variable.`
8. §9.5, new bullet: `The 3.1.1.5478 Device.dll opens \\.\AMDRyzenMasterDriverV32, reads HKLM\SOFTWARE\AMD\RyzenMasterMonitoringSDK\InstallationPath (admin-only) to build bin\AMDRyzenMasterDriver.sys, imports LoadLibraryW, CreateServiceW and StartServiceW, and uses Global\AMDRyzenMasterMutex and Global\AMDRyzenMasterSemaphore (string scan, 2026-10-04). Platform.dll imports Device.dll; their other imports are NETAPI32, SETUPAPI, ADVAPI32, ole32, MSVCP140 and VCRUNTIME140_1 (SG1, dumpbin).`
9. §10 AR5, Acceptance column: `recorded at SG1 (2026-10-04): the M0b.5 run executes Device.dll and Platform.dll 3.1.1.5478 as SYSTEM without privileges, in a job, with the enabled mitigation set; to be accepted in the SG1 addendum after M0b.5 (SG1-15) and again at SG3b`.
10. §10 AR11, Residual risk column, append: `the PATH fix leaves the risk that the path named an adversary's folder before the hold was taken (its DACL is backed up and restorable)`.
11. §11, replace the `AMDRyzenMasterDriverV32` sentence with: `AMDRyzenMasterDriverV32 3.2.0.0 runs from \??\C:\WINDOWS\system32\AMDRyzenMasterDriver.sys (one link, owner SYSTEM, SHA-256 2580552296BFDF750DF74E5FCD7AC6FF50286D5F076AFD03436B5F2345A51070, identical to the public SDK's bin copy). The public Monitoring SDK 3.1.1.5478 keeps Device.dll and Platform.dll in its bin folder.`
12. §12, replace the SG0-F17 bullet with: `SG0-F17 (Minor): fixed with SG1-F10 (a74cfd6): every binary is linked with /DEPENDENTLOADFLAG:0x800, checked by cargo xtask hardening and at stage time, and covered by planted_dll.rs and the V9 planted-DLL test.`
13. §12, append: `Open findings of the SG1 addendum: SG1A-F01 (Major) and SG1A-F02 to -F12 (Minor), see audits/SG1-addendum-2026-10-04.md.`

## 8. Gate verdict for the M0b.5 batch

**Pass with conditions.** Stage the batch only after:

1. SG1A-F01 is fixed (owner and subtree-rewrite refusal before the first DACL write, with its regression test), or
   accepted in writing by the user (Major).
2. An audited pin commit sets both `$Pins` blocks:
   - `SdkDir = C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` (SG1A-F02);
   - `DriverService = AMDRyzenMasterDriverV32`;
   - the measured hashes, versions and signer.
   The same commit adds the pin check to the batch preconditions and updates the two empty-pin tests (SG1A-F09).
   Recommended: a non-elevated pin check (`--check-pins`) before staging.
3. SG1A-F05 is fixed, so that no staged SYSTEM process outlives its step.
4. SG1A-F03 and SG1A-F04 are fixed, or the user accepts in writing that the M0b.5 side-effect record (SG1-15) does not
   cover driver starts and modules loaded during SDK initialisation. M0b.5 allows one staged batch.
5. SG1 actions 5 and 6 remain: the threat-model refresh (section 7) and the user's re-approval of the four trusted
   entries (G-04).

These may be scheduled: SG1A-F06 to SG1A-F08 before the batch if cheap, otherwise before M3b; SG1A-F10 to SG1A-F12
with the next `perfy-win` change, before SG2.

## 9. Actions

1. Fix SG1A-F01 in `PerfyAdmin.psm1` with a regression test in `PathAcl.Tests.ps1` (both shells).
2. Write the pin commit and the batch pin check (SG1A-F02, SG1A-F09); optionally add `rm_probe --check-pins`.
3. Fix SG1A-F05 (task start and end wait, deletion read-back).
4. Fix SG1A-F03 and SG1A-F04, or ask the user to accept the narrower record.
5. Fix SG1A-F06, SG1A-F07, SG1A-F08.
6. Apply the threat-model text changes of section 7.
7. Fix SG1A-F10 to SG1A-F12 with the next `perfy-win` change.
8. After the fixes: run `cargo xtask check`, then rebuild and hash the payloads for staging.

## 10. Open questions

1. SG1A-F01, how to close it:
   - A. Refuse untrusted owners and subtree rewrites before writing. This is a small module change, testable non-elevated, and also refuses planted DLLs.
   - B. Write DACLs through handles in an audited payload.
   - C. Accept the finding in writing.

   Recommendation: A. Decided: A (2026-10-04).
2. SG1A-F03 and SG1A-F04, whether to fix them before the batch:
   - A. Fix before the batch. The record is then complete with one batch.
   - B. Run as is and accept a narrower SG1-15 record.

   Recommendation: A. Decided: A (2026-10-04).

## 11. Evidence appendix

- Behaviour tests, 2026-10-04: `PathAcl`, `ProbeBatch`, `StepScripts`, `ElevatedRunner` and `PerfyAdmin` `.Tests.ps1`
  in `pwsh` and `powershell.exe` all printed "... tests passed", with exit 0.
- `demo-hold.ps1` (scratch, `pwsh -NoProfile`, 2026-10-04): `chain top rename: refused`; `tree subfolder rename while
  held: allowed`.
- Read-only, 2026-10-04:
  - `HKLM\...\Services\AMDRyzenMasterDriverV32`: `ImagePath=\??\C:\WINDOWS\system32\AMDRyzenMasterDriver.sys`, `Start=2`, `Type=1`.
  - `HKLM\...\Services\AMDRyzenMasterDriverV29`: `ImagePath=\??\C:\Program Files\AMD\RyzenMasterSDK\bin\AMDRyzenMasterDriver.sys`, `Start=2`, `Type=1`.
  - `sc.exe query`: both `4 RUNNING`.
  - `fsutil hardlink list` of the V32 image: one name.
  - `Get-Acl` of the V32 image: `O:SYG:SYD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)...`.
  - SHA-256: V32 image `2580552296BF...1070`; V29 image `F5035CE8584D...D8EC`.
  - The SDK `bin` folder holds `Device.dll` (636 680 B), `Platform.dll` (28 936 B) and `AMDRyzenMasterDriver.sys`.
