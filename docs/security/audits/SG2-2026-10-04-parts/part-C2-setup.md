# SG2 part C2: custom-action DLL `perfy_setup.dll`

Review of the installer's custom-action code against the SG2 checklist and the threat model, before the first MSI
install. 9 findings: 0 Critical, 0 Major, 8 Minor, 1 Info. No path from a standard user to SYSTEM or to the new data
tree was found; the gaps concern rollback completeness, linked-library behaviour, test evidence and documentation.

Status: complete (reviewer C2, main at 2bbe1f1, 2026-10-04). Read-only review; nothing built, run elevated or installed.

## 1. Scope and method

Files read in full at 2bbe1f1: `crates/perfy-broker/src/setup/{lib,data,plan,system,tree,jobs}.rs`,
`crates/perfy-broker/Cargo.toml`, `crates/perfy-broker/build.rs`, workspace `Cargo.toml` profiles,
`.cargo/config.toml`, `installer/perfy.wxs` (custom actions, setters, conditions), and the semantics of the
perfy-win functions the DLL calls: `fsobj.rs`, `groups.rs`, `svcsetup.rs` (set/read-back/restart), `regsetup.rs`,
`account.rs`, `msi.rs` (Session). The unsafe blocks themselves are reviewed by another part. Cross-checked with
`crates/perfy-collector/src/{programdata,config_file,service}.rs` (what the service expects at start),
`xtask/src/{msi,stage}.rs`, docs (AGENTS.md 6-9, gate-checklists.md section 5, architecture.md 3.1, 4, 7.3-7.10,
threat-model.md 9.3, bug-classes.md, report-style.md 6).

Evidence also used:

- Gate log `OUT\check.log` (run ending 2026-10-04T11:34:33Z, "all 13 steps passed", EXIT=0): the 24 setup tests
  pass (lines 388-425), including `tests::os_exports_refuse_a_foreign_handle`, `tests::sources_use_no_forbidden_api`,
  `data::tests::random_texts_never_panic_and_accepted_ones_are_clean` (10^5 cases) and all `jobs::tests::*`. The
  slow test `data::tests::slow_customactiondata_campaign_of_a_million_cases` is excluded by the default profile
  (`.config/nextest.toml:8`) and is not in the log.
- `OUT\msi.log` (`cargo xtask msi`, EXIT=0): `perfy_setup.dll ok, sha256 834CDD19...79D7`.
- Read-only inspection of that built DLL (`target\msi\cargo\x86_64-pc-windows-msvc\release\perfy_setup.dll`): import
  table parsed with a PowerShell PE reader; byte search for strings. Results in C2-F02.
- Read-only ACL reads (`Get-Acl`): `HKLM:\SOFTWARE` =
  `O:SYG:SYD:PAI(A;CI;KA;;;CO)(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KR;;;BU)(A;CI;KR;;;AC)(A;CI;KR;;;S-1-15-3-1024-...)`;
  `C:\ProgramData` = `O:SYG:SYD:PAI(A;OICIIO;GA;;;CO)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;CI;DCLCRPCR;;;BU)`.
  `HKLM\SOFTWARE\Perfy` and `C:\ProgramData\Perfy` do not exist on this machine.

No instruction-like text aimed at agents was found in the files reviewed.

## 2. Checklist table

| Item | Status | Evidence |
|---|---|---|
| SG2-14 (code side) | pass, with C2-F05 (owner) | Root, `data`, `logs` created with `CreateDirectoryW` and a protected descriptor at creation (`fsobj.rs:158-168`, `tree.rs:306-317`, `252-265`); `config.toml` with `CreateFileW(CREATE_NEW, FILE_FLAG_OPEN_REPARSE_POINT)` and its descriptor (`fsobj.rs:171-195`). Descriptors `tree.rs:96-123` equal threat-model 9.3 ACEs. Owner is the token default, not forced to BA (C2-F05). The MSI-table side (no Directory/CreateFolder row) belongs to the table-lint part. |
| SG2-23 (code side) | pass | Every export checks `MsiGetMode` for its own mode before reading anything (`lib.rs:41-47`, modes `lib.rs:84-114`, `msi.rs:152-155`); a foreign handle returns 1603 (`os_exports_refuse_a_foreign_handle`, PASS). The engine truth table is not run (architecture.md 7.10 "Pending"). |
| SG2-24 (code side) | partial (C2-F01, C2-F06) | Journal only in `HKLM\SOFTWARE\Perfy\Setup`, value `Journal` (`jobs.rs:55-57`, `70-91`); rollback twins take only their action's prefix, newest first, and never fail (`jobs.rs:94-111`, `243-276`, `307-346`, `386-404`); purge only in a commit export gated by setter and condition `PERFY_PURGE="1"` (`lib.rs:113`, `perfy.wxs:154-156`, `182`); commit deletes `Setup` or, after a real uninstall, the key (`jobs.rs:419-427`). Gaps: a first-install rollback leaves `HKLM\SOFTWARE\Perfy\Setup` (C2-F01); a membership change is journaled after it happens (C2-F06). |
| SG2-33 | partial (C2-F07) | Only `CustomActionData` and `MsiGetMode` are read (`lib.rs:44-53`); read cap 1024 UTF-16 units, larger is an error, not a truncation (`msi.rs:66-87`, `147-149`); parser: 1024 characters, `v=1` first, declared keys once each, values at most 260 characters from `[A-Za-z0-9 \:._-()]` (`data.rs:11-68`). Reader: S-1-5-21 shape with four 32-bit parts (`jobs.rs:116-129`), `SidTypeUser` (`jobs.rs:142`), `ProfileList\<sid>\ProfileImagePath` non-empty (`system.rs:33-42`), shape excludes S-1-5-18/19/20 and S-1-5-80/90/96 (`reader_shapes`, PASS); value only from `[READER_SID]` (`perfy.wxs:152`) or the stored HKLM value on upgrade (`jobs.rs:202-210`), never from `UserSID`/`LogonUser`; account logged (`jobs.rs:212`). The 10^6 campaign exists (`data.rs:183-186`) but has no recorded run; the SID parser has no campaign (C2-F07). |
| SG2-34 | partial (C2-F02) | Setup sources name none of the forbidden APIs (`sources_use_no_forbidden_api`, `lib.rs:131-158`, PASS). The built DLL nevertheless imports `LoadLibraryA`, `GetEnvironmentVariableW`, `GetCurrentDirectoryW` and contains `RUST_BACKTRACE` and `dbghelp.dll` (std panic hook and backtrace); the scan does not see linked code and `xtask msi` checks DLL names only (C2-F02). No `panic = "abort"` anywhere (`Cargo.toml:25-28`, `.cargo/config.toml:10`), so `catch_unwind` is effective. |
| SG2-35 | pass (code side), with C2-F04 | Canonical paths are the compiled layout (choice 4), compared with CustomActionData, mismatch fails (`jobs.rs:157-176`, `paths_other_than_the_fixed_layout_fail_configure`). Classification opens with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS` and compares the final path (`fsobj.rs:223-253`, `tree.rs:148-159`); quarantine renames by handle with `DELETE`, no follow, `ReplaceIfExists = FALSE` (`fsobj.rs:257-317`); `config.toml` with more than one link makes the tree untrusted (`tree.rs:220`, `a_hard_linked_config_makes_the_tree_untrusted`); purge re-classifies the whole tree first (`tree.rs:386-393`) and uses std `remove_dir_all`, which removes junctions and symbolic links without following them (std documentation; implementation not re-read), test `uninstall_purge_and_their_rollback` (junction in `data\`, target intact). `catch_unwind` at every export (`lib.rs:44`). Rollback `undo` deletes by path (`tree.rs:349-356`) only inside a root it has just re-classified as trusted. |
| SG2-36 (code side) | pass | Members passed as SIDs (`LOCALGROUP_MEMBERS_INFO_0`), group names resolved from well-known SIDs, Administrators refused for changes (`groups.rs:41-100`); `ERROR_MEMBER_IN_ALIAS` returns `false` and is not journaled, so rollback undoes only this transaction's additions (`groups.rs:84-89`, `jobs.rs:235-238`, `rollback_keeps_what_existed_before`); a running collector is stopped and started after a 559 change (`jobs.rs:283-331`, `svcsetup.rs:387-410`); uninstall checks 544/558/559 (`jobs.rs:369-373`, `a_stale_membership_fails_unconfigure`). Real-machine behaviour: MSI-T1/T12 (M3b.7). |
| SG2-39 | deferred to M3b.7, not implemented | `scripts/admin/steps/` holds no MSI wrapper at 2bbe1f1 (files: fix-path-acl, m0b5-batch, m0b5b-batch, probe-service, restore-path-acl, rm-probe, run-elevated-tests, selftest); no script mentions `AlwaysInstallElevated` or `msiexec`. Must be written and reviewed before the M3b.7 bootstrap (section 5). |
| SG2-40 | deferred to M3b.7, not implemented | As SG2-39. `cargo xtask stage` checks a non-PE payload by hash only (`xtask/src/stage.rs:205-229`). |
| SG2-43 to SG2-53 | deferred to M3b.7 | Post-install checks; see section 5 for what each needs. |

Deferral list (SG2-43 to SG2-53), with what each depends on:

| Item | Depends on |
|---|---|
| SG2-43 MSI-T1 | install wrapper (SG2-39/40); verbose log; the DLL is streamed from the Binary table, so the log shows a `C:\Windows\Installer\MSI*.tmp` path, not the install folder |
| SG2-44 MSI-T2 | wrapper variants without `READER_SID`, non-elevated with UAC, standard user with `ALLUSERS=""` / `MSIINSTALLPERUSER=1` |
| SG2-45 MSI-T3/T4/T5 | the test-only injected-failure package (not built, architecture.md 7.10 "Pending"); pre/post state snapshots; C2-F01 fixed, or T3's "restores the pre-state" fails on `HKLM\SOFTWARE\Perfy\Setup` |
| SG2-46 MSI-T6 | a standard-user `msiexec /fa` run (non-elevated session), source present, deleted, modified |
| SG2-47 MSI-T7 to T9 | standard-user maintenance runs with each restricted property |
| SG2-48 to SG2-50 | V6 `sc.exe` queries after MSI-T1; doctor token dump of the running collector |
| SG2-51 | membership read by SID after T1, after a FrameTiming change and after T12 |
| SG2-52 MSI-T10/T11 | a non-elevated helper that plants and holds objects while the elevated install runs; expectations per C2-F03 |
| SG2-53 MSI-T12/T13 | uninstall wrapper with and without `PERFY_PURGE=1`; junction in `data\`; tampered-root case |

## 3. Export table

All exports: `extern "system" fn(u32) -> u32` (`lib.rs:74-82`), body in `run` (`lib.rs:41-69`): `catch_unwind` around
mode check, `CustomActionData` read (cap 1024) and job; returns 0 or 1603; never exits or aborts. The built DLL exports
exactly these 11 names (`xtask/src/msi.rs:35-47`, `dll_problems`; msi.log "perfy_setup.dll ok").

| Export | Mode required | CustomActionData accepted | Setter / condition (perfy.wxs) | Job (jobs.rs) |
|---|---|---|---|---|
| `PerfyConfigure` | Scheduled | `v=1;root=;install=;reader=` | `SetPerfyConfigure`, `NOT Installed` (151-153, 167) | paths, reader, key + descriptor, journal reset, tree, 558, collector failure actions and read-back (199-240) |
| `PerfyConfigureRollback` | Rollback | empty | none; `NOT Installed` (166) | undo `configure:*` newest first (243-276) |
| `PerfyFrameTimingOn` | Scheduled | empty | none; FrameTiming added (170-171) | 559, restart if running (297-305) |
| `PerfyFrameTimingOnRollback` | Rollback | empty | same (168-169) | remove 559 if journaled, restart (307-320) |
| `PerfyFrameTimingOff` | Scheduled | empty | none; FrameTiming removed with `PERFY_RECONFIGURE="1"` (174-175) | remove 559, restart (323-331) |
| `PerfyFrameTimingOffRollback` | Rollback | empty | same (172-173) | re-add 559 if journaled, restart (333-346) |
| `PerfyBrokerOn` | Scheduled | empty | none; Broker added (176-177) | broker failure actions and read-back (350-353) |
| `PerfyUnconfigure` | Scheduled | empty | none; `REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE` (180) | remove 558/559 by SID, check 544/558/559, remove `ReaderSid` (361-384) |
| `PerfyUnconfigureRollback` | Rollback | empty | same (179) | re-add memberships, restore `ReaderSid` (386-404) |
| `PerfyPurge` | Commit | `v=1;root=` | `SetPerfyPurge` with `PERFY_PURGE="1"` (154-156, 182) | delete a trusted tree, else keep and log; always returns success (407-416) |
| `PerfyCommit` | Commit | `v=1;remove=0` or `1` | `SetPerfyCommitKeep` / `SetPerfyCommitRemove` (157-162, 183-184) | delete `Setup`, or the whole key after a real uninstall (419-427) |

Notes: `log("done")` and the failure logs run outside `catch_unwind` (`lib.rs:55-67`); `log_safe` removes control
characters and the formatting brackets (`msi.rs:117-128`), so a panic there is not expected; a panic that did occur
there would abort the custom-action server process (BC-18), which the engine reports as a failed action.

## 4. Verdicts on the 10 choices of architecture.md 7.10

| # | Choice | Verdict | Reason |
|---|---|---|---|
| 1 | READER_SID validated first in the deferred `PerfyConfigure` | accept with condition | Validation precedes every write (`jobs.rs:200-212`); a bad reader fails with 1603 and the rollback runs. Condition: C2-F01 (that rollback leaves `HKLM\SOFTWARE\Perfy\Setup`). |
| 2 | Quarantine by rename with `DELETE` only, no ownership; rollback renames back; trusted-root definition; missing entry created | accept with condition | Rename by handle, no follow, no replace (`fsobj.rs:257-317`); SYSTEM's delete-child on `C:\ProgramData` (`(A;OICI;FA;;;SY)`, ACL read above) grants `DELETE` even when the planted DACL denies SYSTEM, and an unreadable root is classified untrusted and renamed (`tree.rs:186-190`). The trusted definition (exact protected DACL, owner SY/BA, `data`/`logs` likewise, `config.toml` one link, no other writer) is stricter than threat-model 9.3. Rollback rename-back restores the pre-state only: it runs only when the root name is absent (`tree.rs:367-381`), the restored tree is the attacker's own and the collector refuses it at start (`programdata.rs:123-171`); if the attacker re-occupies the name first, the rename-back is skipped and the outcome is the same. A newly created root cannot be touched by a standard user (no delete-child for BU on `C:\ProgramData`; the new DACL grants BU nothing). Condition: C2-F03 (a holder without `FILE_SHARE_DELETE` makes the install fail; SG2-52's expected result must say so). |
| 3 | `config.toml` from `Config::default().to_toml()` with `(A;;0x120089;;;<Perfy SID>)`; existing trusted one kept | accept | Matches the service policy: owner SY/BA, only SY/BA write, one link, read through the checked handle (`config_file.rs:65-101`); the default text is pinned by `perfy-model` `default_file_matches_the_golden` and the round-trip campaign (`config.rs:621-651`). |
| 4 | Canonical paths are the compiled layout, compared with CustomActionData, not read from HKLM | accept | A compiled constant is a stronger source than an HKLM value (no input at all); the collector uses the same layout. SG2-35's wording ("come from HKLM") needs updating to this choice. A relocated ProgramData fails the install (fail closed). |
| 5 | Source-scan test replaces clippy `disallowed-methods` | accept with condition | The reason (a package `clippy.toml` would also bind the broker binaries) holds. Condition: C2-F02 (the scan sees six source files only; add an import-function check of the built DLL and a panic hook). |
| 6 | Shortcut KeyPath `HKMU\Software\Perfy`; WriteRegistryValues creates the key before `PerfyConfigure` re-applies its descriptor | accept with condition | The window is harmless: a key created under `HKLM\SOFTWARE` inherits SY/BA full and Users read only (`CO` resolves to the creator), and a standard user cannot pre-create it (Users have `KR` on `HKLM\SOFTWARE`). `create_key` re-applies the protected DACL to the existing key (`regsetup.rs:70-102`). Condition: C2-F01, which this choice causes (`existed` is always true on a first install, `jobs.rs:215-222`). |
| 7 | MsiServiceConfig for SID type, privileges, preshutdown, flag; failure actions by `ChangeServiceConfig2W`; read-back fails on any difference | accept | Failure actions: three `SC_ACTION_RESTART` 5/30/60 s, reset 86400 s, empty reboot message and command (empty strings delete, `svcsetup.rs:116-162`), non-crash flag 1. Read-back compares type, start type, error control, quoted command line, account, delayed start, privileges = exactly `SeChangeNotifyPrivilege`, SID type 1, preshutdown 10000, failure actions, flag and the service DACL (`plan.rs:94-163`; `the_designed_settings_pass_and_each_deviation_is_named`). Read-back runs at first install/upgrade and broker add only, not on repair (no custom action on repair, by design). |
| 8 | Restart Manager at engine default until MSI-T14 | accept, deferred to MSI-T14 | Not in the DLL; no evidence either way before MSI-T14. |
| 9 | Minimum OS condition `VersionNT64 AND VersionNT >= 603` only | accept | Not a security control: it admits Windows 10 (603 is reported on 10 and 11); the services' own checks are unaffected. Keep the open item. |
| 10 | Uninstall membership check covers 544, 558, 559 only | accept | The installer only ever adds 558/559 (`groups.rs:41-53` refuses 544 for changes); 544 is the membership that would matter. |

## 5. M3b.7 needs (what the staged install step still requires)

Absent at 2bbe1f1 and required before the first bootstrap is printed:

1. `scripts/admin/steps/msi-install.ps1` and `msi-uninstall.ps1` (thin entry scripts; ASCII, CRLF; parse and run under
   Windows PowerShell 5.1 and pwsh 7; PSScriptAnalyzer clean), calling new `PerfyAdmin.psm1` functions that support
   `-WhatIf`:
   - policy re-read before every msiexec run: `HKLM` and `HKCU` `Software\Policies\Microsoft\Windows\Installer`;
     abort when any of `AlwaysInstallElevated`, `EnableUserControl`, `DisableLUAInRepair`, `SecureRepairPolicy`,
     `SecureRepairAllowlist`, `SecureRepairWhitelist`, `AllowLockdownBrowse`, `AllowLockdownMedia`,
     `AllowLockdownPatch`, `DisableRollback`, `Logging` is present (any data). Under Administrator protection the
     elevated `HKCU` is the system-managed admin account's hive (TM-06), so the user's own policy hive should also
     be read through `HKU\<ReaderSid>` *(proposal)*;
   - `msi.dll` file version (`[Diagnostics.FileVersionInfo]` of System32 `msi.dll`) and the OS UBR
     (`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` `UBR`, DWORD) in the result JSON (invariant culture, explicit
     UTF-8);
   - `-ReaderSid` checked against `^S-1-5-21-\d+-\d+-\d+-\d+$` (the DLL is stricter: no leading zero, each part at
     most 2^32-1, `jobs.rs:116-129`; matching it in the wrapper fails earlier);
   - `<System32>\msiexec.exe` by absolute path (from `[Environment]::SystemDirectory`), package path
     `<staging>\bundle\payload\perfy-<version>-x64.msi` (already verified against STAGE.txt), working folder the
     staging folder; never the repository, `target\`, `%TEMP%` or Downloads;
   - argument lists: install/upgrade `/i <pkg> /qn /norestart /l*vx <staging>\results\msi-install.log
     READER_SID=<sid>`; feature change adds `PERFY_RECONFIGURE=1` and `ADDLOCAL=`/`REMOVE=`; uninstall `/x <pkg or
     {ProductCode}> /qn /norestart /l*vx <staging>\results\msi-uninstall.log [PERFY_PURGE=1]`. An explicit
     `ADDLOCAL=Broker,FrameTiming` on a first install may leave Core absent *(unverified; Windows Installer applies
     ADDLOCAL lists instead of the default levels)*; the wrapper should list `Core` explicitly. A Core-less install
     fails closed anyway (`PerfyConfigure` read-back: "service Perfy does not exist");
   - exit codes 0 and 3010 accepted (3010 recorded as reboot required); every other code is a failure in the JSON;
   - result JSON: operation, exit code, policy values found, `msi.dll` version, UBR, package SHA-256, ProductCode,
     start and end UTC; Claude reads the JSON, not the transcript.
2. `-WhatIf` behaviour tests in `scripts/admin/tests/*.Tests.ps1` (both shells): an injected policy reader (each
   listed value aborts, an empty key passes), `-ReaderSid` accept/refuse cases, the exact msiexec command line and log
   path, the exit-code mapping, and that `-WhatIf` starts no process.
3. `cargo xtask stage` accepts an `.msi` payload only when `cargo xtask msi` linted that exact file (for example a
   record of the linted package SHA-256 written by step 7/7 and compared at stage time); today a non-PE payload is
   accepted by hash only (`stage.rs:221-229`).
4. The reader SID printed by Claude from the user's non-elevated session and passed as `-ReaderSid` (never inferred
   while elevated, AGENTS.md 6).
5. MSI-T1 to MSI-T15 scripts and the V6 checks, with pre/post state snapshots filtered to Perfy objects (services
   `Perfy*`, groups 544/558/559 by SID, `HKLM\SOFTWARE\Perfy`, the Run value, the event-source key, `C:\ProgramData\Perfy*`).
   Dependencies: the engine truth table for SG2-23 (non-elevated `MsiOpenPackageEx`) before the batch; the test-only
   injected-failure package and its rejection by the release lint (SG2-42) for MSI-T3; a non-elevated planting helper
   that holds handles while the elevated install runs (MSI-T10/T11, C2-F03); a non-elevated standard-user session for
   MSI-T6 to T9 (how these runs fit "at most one staged batch per sub-milestone" is open).
6. The expected duration stated to the user with the bootstrap.

Checklist items that depend on these: SG2-39, SG2-40, SG2-42 to SG2-56 (SG2-43 to SG2-53 detailed in section 2).

## 6. Findings by severity

No Critical or Major findings.

### C2-F01 First-install rollback leaves `HKLM\SOFTWARE\Perfy\Setup` behind (Minor)

- Location: `crates/perfy-broker/src/setup/jobs.rs:78-85`, `94-111`, `215-222`, `272-274`; `installer/perfy.wxs:94`.
- Finding: every rollback twin calls `journal_take`, which rewrites the remaining journal through `journal_write`,
  which always calls `create_key(<key>\Setup)` (creating it, with intermediate keys, if absent) and then only deletes
  the `Journal` value. `configure_rollback` deletes `HKLM\SOFTWARE\Perfy` only when `key-created` was journaled, but on
  a real first install the key already exists when `PerfyConfigure` runs, because WriteRegistryValues wrote the
  shortcut KeyPath `HKMU\Software\Perfy\StartMenuShortcut` earlier in the script (choice 6). After any failed first
  install (including a refused `READER_SID`), `HKLM\SOFTWARE\Perfy\Setup` remains, and with it `HKLM\SOFTWARE\Perfy`,
  which the engine cannot remove while it has a subkey *(engine rollback of the key itself unverified)*.
- Evidence: code path above. Test `configure_rollback_restores_the_pre_state` (`jobs.rs:711-724`) passes because its
  scratch HKCU key does not exist before `configure`, so `key-created` is journaled; no test models the production
  order (key present, holding only the shortcut value).
- Impact: no security impact (the key keeps the protected `D:P` descriptor; admin-only write). The pre-state is not
  restored, so MSI-T3 (SG2-45, "restores the pre-state") would fail; a later successful uninstall removes the key.
- Recommended fix: in `journal_take`, do nothing when the journal value is absent, and delete the `Setup` subkey
  (not just the value) when no entry remains; in `configure_rollback`, delete `ReaderSid` and `Setup` and leave the key
  to the engine's rollback of WriteRegistryValues. Regression test: pre-create the key with only a
  `StartMenuShortcut` value, run `configure` then `configure_rollback` (and `configure` with a bad reader then the
  rollback) and assert that only that value remains.
- Bug class: none fits; proposed new class "Rollback keyed on 'existed before this action' when an earlier step of
  the same transaction created the object".

### C2-F02 Linked std code reads the environment and loads `dbghelp.dll` by bare name on a panic; the SG2-34 checks do not see it (Minor)

- Location: `crates/perfy-broker/src/setup/lib.rs:41-69`, `129-158`; `xtask/src/msi.rs:50-57`, `125-160`.
- Finding: the DLL relies on std's default panic hook. That hook reads `RUST_BACKTRACE` from the environment and, when
  it is set, captures a backtrace, which loads `dbghelp.dll`. The source scan covers only the six setup files, and
  `dll_problems` checks imported DLL names, not functions, so neither sees this. The import allow-list also admits
  `ole32.dll` and `oleaut32.dll`, which the DLL does not import.
- Evidence: import table of the built `perfy_setup.dll` (sha256 834CDD19...79D7, read-only parse): `KERNEL32.dll` 69
  functions including `LoadLibraryA`, `GetEnvironmentVariableW`, `GetEnvironmentStringsW`, `GetCurrentDirectoryW`;
  `kernel32.dll` 25 functions including `LoadLibraryExW`, `GetProcAddress`; other imports `advapi32`, `ntdll`,
  `netapi32`, `msi`, `api-ms-win-core-synch-l1-2-0`, `bcryptprimitives`; no `ole32`/`oleaut32`. The ASCII strings
  `RUST_BACKTRACE` and `dbghelp.dll` are present. Which imports come from std and which from the static C runtime is
  *(unverified)*; the two strings identify std's panic hook and backtrace code.
- Impact: reachable only after a panic (already caught and turned into 1603) with `RUST_BACKTRACE` set in the
  custom-action server's environment, which is the machine environment, writable by administrators only. No path for
  a standard user. It is a deviation from the SG2-34 rules "no environment reads" and "no bare-name LoadLibrary" and
  a gap in the check that is meant to prove them.
- Recommended fix: in `run`, install once (`std::sync::Once`) a panic hook that records the message for the MSI log
  and does nothing else, so the default hook's environment read and backtrace never run; add a function-level import
  check of the DLL to `xtask msi` (deny `CreateProcess*`, `ShellExecute*`, `WinExec`, `MessageBox*`,
  `LoadLibraryW`, `SetCurrentDirectory*`, `GetTempPath*`, with a reasoned allow-list for the C runtime and std
  imports that remain); remove `ole32.dll` and `oleaut32.dll` from `SETUP_DLL_IMPORTS`.
- Bug class: BC-21 (a check that inspects less than the property it proves); BC-13 for the bare-name load.

### C2-F03 A standard user can make every install fail by holding the planted root open; SG2-52's expected result does not cover this (Minor)

- Location: `crates/perfy-win/src/fsobj.rs:264-269`; `crates/perfy-broker/src/setup/tree.rs:318-330`;
  `docs/security/gate-checklists.md` SG2-52; `docs/security/threat-model.md:549` (AR7).
- Finding: the quarantine opens the planted root with `DELETE`. A standard user who pre-created
  `C:\ProgramData\Perfy` (owner, so full control) can hold a handle on it without `FILE_SHARE_DELETE`; the open then
  fails with a sharing violation, `ensure` returns an error and `PerfyConfigure` fails with 1603. An open file inside
  the folder may also block a directory rename *(unverified)*. A re-creation race loop also ends the install after
  three quarantines (`tree.rs:319-323`). Both fail closed: nothing is followed, re-ACLed or deleted.
- Evidence: code path above; standard Windows sharing semantics *(not run here; MSI-T10/T11)*.
- Impact: denial of the install by any local standard user, repeatable, until an administrator ends the holding
  process. No integrity or confidentiality impact. SG2-52 expects for "pre-created folder with a held WRITE_DAC
  handle" that "the old root is quarantined untouched, the new root is correct"; that holds only if the attacker's
  handle shares delete.
- Recommended fix: record this DoS in AR7 as accepted; make the error text name the cause and the remedy (sign out
  the user or restart, then remove or rename the folder as an administrator); split SG2-52 into "held handle with
  `FILE_SHARE_DELETE`: quarantined, new root correct, handle cannot affect it" and "held handle without
  `FILE_SHARE_DELETE`, or a race of more than three re-creations: install exits 1603, rollback leaves the planted
  folder untouched and nothing else changed".
- Bug class: BC-14.

### C2-F04 The ProgramData descriptors are defined twice, with no test tying setup to the collector (Minor)

- Location: `crates/perfy-broker/src/setup/tree.rs:29-34`, `96-123`; `crates/perfy-collector/src/programdata.rs:30-36`,
  `88-112`.
- Finding: the masks `0x1200A9`, `0x1301BF`, `0x120089` and the ACE order of the root, `data`/`logs` and
  `config.toml` descriptors are written independently in the custom action and in the collector's start check. They
  agree at 2bbe1f1 (read side by side), but no test compares them.
- Evidence: the two files above; the collector's own test `the_production_descriptors_are_the_design_strings` pins its
  strings only; the setup tests check the tree with the setup's own `classify`.
- Impact: a later edit on one side only would make the first service start refuse with `UnsafeDirectoryAcl`
  (availability), or make the installer accept a tree the collector would not.
- Recommended fix: one definition (for example in `perfy-ipc::sddl` or `perfy-model`, both already dependencies of
  the collector; the setup would need the dependency allowed by the graph test), or a shared golden of the three SDDL
  strings asserted by both crates.
- Bug class: none fits; proposed new class "Security constant duplicated across components".

### C2-F05 Documents specify owner BA and "root ACEs plus" for `data`/`logs`; the code differs (Minor)

- Location: `docs/design/architecture.md` section 4 table; `docs/security/threat-model.md` 9.3;
  `crates/perfy-broker/src/setup/tree.rs:52-54`, `63`, `105-113`.
- Finding: the documents give the root as `O:BAD:P...` and `data`/`logs` as "root ACEs plus" the modify ACE. The code
  leaves the owner to the custom-action server's token default (SYSTEM or Administrators) and accepts either, as the
  collector does; `data`/`logs` carry SY and BA full control and the service modify ACE, without the root's
  folder-only read ACE.
- Evidence: `Trust::production` (`create_owner: None`), `sub_sddl`; collector `root_sddl`/`sub_sddl`
  (`programdata.rs:88-104`), which match the code.
- Impact: none on security (both owners are trusted, and the code is the stricter reading); a reviewer checking
  MSI-T1's `Get-Acl` output against `O:BA` would see `O:SY` and report a false mismatch.
- Recommended fix: align the documents with the code (owner SY or BA; the exact `data`/`logs` SDDL), or set `O:BA`
  explicitly in the created descriptors.
- Bug class: none (documentation).

### C2-F06 Membership changes are journaled after they happen; a failed journal write leaves an unrecorded membership (Minor)

- Location: `crates/perfy-broker/src/setup/jobs.rs:235-238`, `299-301`, `325-327`, `364-366`.
- Finding: `add_member` (or `remove_member`) runs first and the journal entry is written afterwards. If the registry
  write fails after a successful change, the job returns an error, the rollback twin finds no entry, and the change
  stays (for `configure`: `NT SERVICE\Perfy` left in 558 after a failed first install).
- Evidence: code order above; the module comment states the order deliberately (`jobs.rs:5-7`) so that a membership
  that existed before is never removed.
- Impact: a residual 558/559 membership of a service SID that has no service; no privilege beyond Performance
  Monitor/Log Users, and only after an HKLM write failure as SYSTEM right after successful writes to the same key.
- Recommended fix: when `journal_append` fails after a change that really happened, undo that change before
  returning the error (`remove_member` / `add_member`), and log both.
- Bug class: BC-33.

### C2-F07 SG2-33 fuzz evidence missing: the 10^6 campaign has no recorded run, and the SID parser has no campaign (Minor)

- Location: `crates/perfy-broker/src/setup/data.rs:151-186`; `crates/perfy-broker/src/setup/jobs.rs:116-129`.
- Finding: `slow_customactiondata_campaign_of_a_million_cases` is in the slow tier, which the per-commit gate does not
  run, and no run record was found. Its generator (random text over a 27-character alphabet, at most 84 characters)
  rarely forms a complete valid text, so accepted inputs are barely exercised. `valid_reader_shape`, a second parser
  of setter input, has fixed cases only (`reader_shapes`).
- Evidence: `.config/nextest.toml:8` (default filter excludes `slow_`); check.log has the 10^5 default campaign only
  (line 424).
- Impact: SG2-33's "fuzzed with at least 10^6 cases" cannot be shown from the record; no defect was found in the parser
  by reading it.
- Recommended fix: run `cargo nextest run --profile slow -E 'test(slow_customactiondata)'` and record the result in the
  SG2 report; add a mutation campaign seeded from the valid setter text (insert, delete, replace characters around
  `;` and `=`); add a campaign for `valid_reader_shape` against a reference implementation.
- Bug class: BC-17.

### C2-F08 A membership change on a service in START_PENDING is not followed by a restart (Minor)

- Location: `crates/perfy-win/src/svcsetup.rs:387-393`; `crates/perfy-broker/src/setup/jobs.rs:283-288`.
- Finding: `restart_if_running` restarts only a service in `SERVICE_RUNNING`. A collector in `START_PENDING` already
  has its token, built with the old group list, and keeps it.
- Evidence: the state test `state(&service)? != SERVICE_RUNNING` returns `Ok(false)` without action.
- Impact: after an admin feature change during a service start, FrameTiming capture lacks (or keeps) 559 until the
  next restart; no security impact. SG2-36 asks for a restart after a change on a running service.
- Recommended fix: treat `START_PENDING` like running (wait for `RUNNING`, then stop and start).
- Bug class: BC-30.

### C2-F09 Microsoft Entra ID users cannot be the reader (Info)

- Location: `crates/perfy-broker/src/setup/jobs.rs:116-129`; SG2-40 regex.
- Finding: accounts whose SID is `S-1-12-1-...` (Entra ID sign-in) fail the S-1-5-21 shape, by design of SG2-33/40.
- Evidence: `reader_shapes` refuses `S-1-12-1-1-2-3-4`.
- Impact: none on this machine if the user's account is local or a Microsoft account (S-1-5-21) *(the user's account
  type is not checked here)*. Recorded for context.
- Recommended fix: none needed now.
- Bug class: none.
