# SG2 part B2: collector service mode, data folder, agent stub

Summary: the service-mode code (SCM adapter, start checks, ProgramData verification, admin-only `config.toml`,
no-follow logging, ReaderSid) matches the design and its tests pass, but two items fail: the collector applies none
of its process mitigations (SG2-16, B2-F01, Major) and `docs/hardware/capabilities.md` does not exist (SG2-13,
B2-F02, Major). The agent is still a stub, so SG2-41 and SG2-55 cannot pass at M3b.7 (B2-F03, Minor).
Findings: 0 Critical, 2 Major, 3 Minor, 5 Info.

As of: 2026-10-04, commit 2bbe1f1 (main). Status: complete.

## 1. Scope and method

- Read-only review at 2bbe1f1. No build, no test run, nothing elevated. Test results are taken from the gate log
  `OUT\check.log` (run 2026-10-04T11:32:03Z, `check: all 13 steps passed`, `1527 tests run: 1527 passed, 44
  skipped`, EXIT=0).
- Code read: `crates/perfy-collector/src/` main.rs, cli.rs (service parsing), service.rs, service_tests.rs (names),
  layout.rs, startcheck.rs, programdata.rs, config_file.rs, logging.rs, host.rs (`run_with`), datadir.rs,
  runtime.rs (`providers`), store_thread.rs (header), doctor.rs (grep); `crates/perfy-win/src/` service.rs,
  fsobj.rs, vendor.rs (`ancestors`, `open_folder`, `HeldFile`), secdesc.rs (`writable_only_by`, `WRITE_RIGHTS`),
  outfile.rs (`open_append`), eventlog.rs (`EventSource::open`), reg.rs (`hklm_strings`), process.rs
  (`COLLECTOR_MITIGATIONS`), dll.rs; `crates/perfy-ipc/src/sddl.rs`; `crates/perfy-broker/src/setup/tree.rs`,
  plan.rs (comparison of descriptors); `crates/perfy-agent/src/main.rs`; `crates/perfy/src/main.rs`;
  `installer/perfy.wxs`, `installer/expected/tables.txt` (sequence only).
- Documents: AGENTS.md 6-9, gate-checklists.md section 5, threat-model.md 4, 8.5, 8.6, 8.11, 9.1, 9.3, 9.6,
  architecture.md 3.1 and 3.1.1, PROGRESS.md rows M0b.2, M0b.5, M0b.7, M3a.8-M3a.12, M3b.1-M3b.8, M3b.11-M3b.15,
  DEC-80 to DEC-83, bug-classes.md.
- Read-only system probes (2026-10-04, filtered per AGENTS.md section 10): ACL of `HKLM\SOFTWARE` (non-admin
  entries only); existence of `HKLM\SOFTWARE\Perfy`, `C:\ProgramData\Perfy`, `C:\Program Files\Perfy` (all
  absent); names and summary fields of the M0b.5 batch 1 probe results in
  `C:\ProgramData\PerfyAdmin-20261004T093058Z-0127b927\results\probe-vaccount-{none,558,559}.json` (source ids, ok
  flags, error codes, token privileges only).
- No instruction-like text aimed at agents was found in the files read.

### 1.1 Console host versus service mode

| Behaviour | Console host | Service | Evidence |
|---|---|---|---|
| Entry | `--console ...` | `--service` as the only argument; anything else is a usage error | cli.rs:341, tests cli.rs:639-641 |
| Commands | standard input (`host::watch_stdin`) | SCM handler through an mpsc channel | main.rs:93, service.rs:293 |
| Ctrl+C handler, `PERFY_PIPE` | yes | not reached | main.rs:76-90 |
| Data directory | created if missing | `Mode::Existing`, fixed `C:\ProgramData\Perfy\data` | layout.rs:64-91, 116 |
| Log folder | created if missing, plain open | must exist, no reparse point, no-follow file open | logging.rs:76-117 |
| `config.toml` | plain read next to the db | `Access::AdminOnly` (SY, BA) at the root | layout.rs:83-84, config_file.rs:75-81 |
| Pipe | `--pipe perfy-dev-*`/`perfy-test-*`, user DACL | `PipeSpec::Service { readers }`, `args.pipe = None` | service.rs:174, 263 |
| Source, record | any source, `--record` | `Source::Native`, `record: None` | service.rs:176, 265, 271 |
| Power events | `PowerRegisterSuspendResumeNotification` | SCM POWEREVENT | layout.rs:88 |
| `query`, `client`, `doctor` | separate commands | not reachable from `--service` | cli.rs:337-352 |

No console-only behaviour is reachable in service mode.

### 1.2 Exit codes and events (service mode)

Service-specific codes (STOPPED with ERROR_SERVICE_SPECIFIC_ERROR): 1 host failure, 2 extra privilege, 3 image,
4 `UnsafeDirectoryAcl`, 5 no valid reader, 0xDEAD panic in the body (service.rs:55-69, perfy-win service.rs:57,
455). Outside the SCM the process exits 1063 before touching a file (service.rs:292-305; test
`service_mode_outside_the_scm_exits_1063_without_touching_the_tree`, PASS). A refusal is one Error event (id 3)
`service: start refused: <reason>` (service.rs:252-259) through `ReportEventW`, used only when the source's
`EventMessageFile` equals `C:\Program Files\Perfy\perfy-collector.exe` (eventlog.rs:101-115). Insertion strings
are redacted and sanitized (perfy-model log.rs:342-347).

## 2. Checklist table

| Item | Result | Evidence |
|---|---|---|
| SG2-11 image rule, no override | partial (code pass; SCM test at M3b.7) | startcheck.rs:49-63: path must equal `C:\Program Files\Perfy\perfy-collector.exe` (ASCII case-insensitive, `\\?\` stripped), then `HeldFile::open` (no reparse point, one link, final path, share read only, vendor.rs:377-405) and `check_acl` (file and every ancestor admin-only, volume root allowance for `(A;;LC;;;AU)`, vendor.rs:414-423). No override: `rg "dev-path\|dev_path"` finds nothing; `INSTALL_DIR` is a constant (startcheck.rs:18). Tests PASS: `an_image_outside_the_install_folder_is_refused`, `the_file_and_ancestor_checks_run_on_the_expected_path`, `start_checks_refuse_extra_privileges_then_a_foreign_image`. The checklist's "copied exe started in service mode elsewhere" needs a registered service (elevated); no such test exists yet in `perfy-elevated-tests` (lib.rs has V9 staging tests only). |
| SG2-12 control handler, failure actions, event source (code part) | pass (code); post-install SG2-48 to SG2-50 | Codes of 128 and above decode to `Control::Other`, whose `accept_bit` is `Some(0)`, so `Core::control` answers ERROR_CALL_NOT_IMPLEMENTED before the handler (perfy-win service.rs:113-147, 309-324); tests `only_accepted_controls_reach_the_handler`, `raw_controls_decode_with_their_event_data` (codes 128, 200, 255 at service.rs:633), PASS. PARAMCHANGE = reload, PRESHUTDOWN/SHUTDOWN = preshutdown, power suspend/resume, session change (service.rs:112-124); test `scm_controls_drive_the_host_like_its_standard_input_commands` PASS. Failure actions RESTART 5/30/60 s, reset 86 400 s, non-crash flag, empty command and reboot message: setup plan.rs (`RESTART_DELAYS_MS`, `RESET_PERIOD_S`), svcsetup.rs:117-159. Event source `EventMessageFile` = installed exe, `TypesSupported` 7 (perfy.wxs:73-74); the collector checks the value before use (eventlog.rs:106-107). See B2-F06, B2-F07. |
| SG2-13 capabilities.md placement from virtual-account results | fail | `docs/hardware/capabilities.md` does not exist at 2bbe1f1 (`docs/hardware` absent; PROGRESS.md:63 M0b.7 `pending`). The results exist (B2-F02). |
| SG2-15 verify-only at start | pass (code and tests) | Root, `data`, `logs` opened with `FILE_FLAG_OPEN_REPARSE_POINT \| FILE_FLAG_BACKUP_SEMANTICS`, reparse attribute and final path checked (fsobj.rs:100-115, vendor.rs:335-349); owner SY or BA, protected DACL, ACEs equal in order including type, flags, mask and SID (programdata.rs:123-146, secdesc.rs:72-83); mismatch = exit 4 with `UnsafeDirectoryAcl:` (service.rs:223-226). Folders held without `FILE_SHARE_DELETE` (vendor.rs:338). `config.toml`: no-follow, one link, final path, owner SY/BA, no other writer, read through the same handle, bound `MAX_INPUT_BYTES` (config_file.rs:85-110); failure = defaults + ConfigError at start, last good on reload (config_file.rs:139-185). No ACL write, no create in service code (grep for `SetSecurityInfo`, `SetNamedSecurityInfo`, `fsobj::create`, `create_dir` outside tests: only console paths datadir.rs:44 and logging.rs:78). Expected SDDL identical to the custom action's (programdata.rs:89-114 vs tree.rs:96-121; same masks 0x1200A9, 0x1301BF, 0x120089, same SID constant sddl.rs:18 = plan.rs:17). Tests PASS: `a_pre_created_or_altered_tree_is_refused_untouched`, `reparse_points_in_the_tree_are_refused`, `an_installed_tree_verifies_and_stays_held`, `a_tree_owned_by_a_user_fails_the_production_check`, `an_unverified_tree_refuses_the_start_with_unsafe_directory_acl`, `a_missing_tree_stops_the_service_without_creating_anything`, `config_file::tests::admin_only::*` (4), `a_config_file_that_is_not_admin_only_is_ignored_with_config_error`. See B2-F08 (Info). |
| SG2-16 process mitigations first in `main()` | fail | B2-F01. `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` is first (main.rs:42); no mitigation policy is set. |
| SG2-41 agent reader and elevation check, supervisor, end-session | fail (not implemented) | B2-F03. `perfy-agent.exe` is `stub_main`: `--supervise` exits with code 2 (agent main.rs:9-19, perfy-model cli.rs:8-29). |
| SG2-48 to SG2-56 | post-install (M3b.7) | Section 2.1. |

UI binary (scope item 6): `perfy.exe` calls `SetDefaultDllDirectories` before argument parsing and window creation
(perfy main.rs:10-14). The Start-menu shortcut starts it without the `ui` argument (B2-F04).

ReaderSid (scope item 4): `RegGetValueW` on `HKLM\SOFTWARE\Perfy` `ReaderSid`, REG_SZ, REG_EXPAND_SZ or REG_MULTI_SZ,
size bounded by `MAX_VALUE_BYTES` (reg.rs:127-171); entries trimmed, empty ones dropped, at least one required, each
must be SID text (`S-1-` + 1 to 16 numeric parts of at most 10 digits, token.rs:96-106) starting `S-1-5-21-` or
`S-1-12-1-` (sddl.rs:52-58); one bad entry refuses all; any read error, absence or bad value = exit 5
(service.rs:77-109). Fail-closed. Test `readers_must_be_user_account_sids` PASS. See B2-F09.

### 2.1 SG2-48 to SG2-56: verifiable only at M3b.7, and what the code already guarantees

All nine items are post-install checks; none can be verified before the staged install. No elevated test for them
exists yet (`crates/perfy-elevated-tests/src/lib.rs` contains the V9 staging tests only).

| Item | Verifiable only at M3b.7 | What the code guarantees now |
|---|---|---|
| SG2-48 `qprivs` + doctor token dump | `sc.exe qprivs Perfy`; live token | `RequiredPrivilege SeChangeNotifyPrivilege` (perfy.wxs:67), CA read-back of required privileges (svcsetup.rs:248-270); the collector refuses to run with any other privilege, exit 2 (startcheck.rs:26-46; M0b.5 virtual-account token shows SeChangeNotifyPrivilege only). The doctor has no live token dump (B2-F05). |
| SG2-49 `qsidtype`, `showsid`, `sdshow` | SCM output | `ServiceSid="unrestricted"` (perfy.wxs:62); one SID constant in collector and setup (sddl.rs:18, plan.rs:17); service SDDL constant plan.rs:40 (part C). |
| SG2-50 `qfailure`, `qfailureflag`, `qc` | SCM output | Failure actions and flag from the CA (svcsetup.rs:117-159); `--service` argument (DEC-82, perfy.wxs:60); account `NT SERVICE\Perfy`, auto start (perfy.wxs:55-59). Note B2-F06: a refused start is reported RUNNING first, then STOPPED with its code. |
| SG2-51 group membership by SID | membership after install, feature change, uninstall | CA (part C). Collector: PDH needs 558 (M0b.5: without 558, 10 PDH sources fail with 0x800007D5). |
| SG2-52 ProgramData planting | planting fixtures by a standard user | Collector: refuses any tree that differs, never repairs (programdata.rs:1-4, 163-173). Quarantine is the CA's (tree.rs:279-335, part C). |
| SG2-53 uninstall and purge | real uninstall | Collector holds the tree without delete sharing while it runs (programdata.rs:116-120); `PerfyUnconfigure` runs after `StopServices` (perfy.wxs:179-180). Purge is the CA's (part C). |
| SG2-54 upgrade with agent and UI running | MSI-T14, MSI-T15 | The agent stub exits at once (B2-F03), so "while the agent runs" cannot be exercised; the UI needs `perfy ui` (B2-F04). |
| SG2-55 agent kill test | V6 | Cannot pass with the stub (B2-F03). `NoAgentInSession` exists as a reason code (perfy-model status.rs:17). |
| SG2-56 no network for 24 h | V6 run record | Collector, broker and agent pass the per-binary import check (check.log:1737-1742, `manifests: ... ok`); no networking crate in the collector graph (check.log:1729). |

## 3. Findings by severity

### B2-F01 Collector sets none of its process mitigations (Major)

- Status: fixed in 23795cab
- Location: crates/perfy-collector/src/main.rs:41-45 (at 2bbe1f1)
- Finding: `main()` calls only `restrict_dll_search_to_system32`; it never applies the collector mitigation set
  (MicrosoftSignedOnly, dynamic code prohibited, extension points disabled, image load NoRemote + NoLowLabel +
  PreferSystem32, strict handle checks, font disable, RedirectionTrust enforce) required by threat-model.md 9.6,
  architecture.md 3.1 ("set first thing in `main`") and SG2-16.
- Evidence: `rg "COLLECTOR_MITIGATIONS|process::apply|Mitigation::" crates` outside perfy-win and perfy-probe
  returns nothing; the set and `apply()` exist (perfy-win process.rs:51-60, 103-114) and are used only by
  `perfy-probe --mitigations` (probes.rs:1384). No deferral is recorded (no hit for mitigation deferral in
  PROGRESS.md, decisions.md or the audits; architecture.md 3.1.1 lists other pending items only). M0b.2 ran the
  probe as the user with the set applied: same results (PROGRESS.md:48). The M0b.5 virtual-account runs have phase
  `baseline` only, so compatibility as the service is not measured.
- Impact: (b) third-party code registered on the machine (for example a Perflib v1 provider DLL that PDH loads,
  BC-28) runs in the service without the Microsoft-signed-only block; a memory-safety defect reachable from pipe
  input of a reader (a) or from data the collector parses has no dynamic-code or handle-check containment; TM-41
  lists RedirectionTrust enforcement as a mitigation for link planting in `data\` and `logs\`, and it is absent.
  No direct exploit was found; a control the plan requires is missing.
- Recommended fix: apply `perfy_win::process::COLLECTOR_MITIGATIONS` right after `SetDefaultDllDirectories` in
  `main()` (all modes, or at least `--service`), fail closed (exit with an event in service mode) if a policy does
  not read back; add a test that reads the policies of a spawned `perfy-collector --console` with
  `GetProcessMitigationPolicy`; include `--mitigations` in a virtual-account probe run (or verify with
  `Get-ProcessMitigation` at M3b.7 as SG2-16 states). Apply the same in the broker before it ships.
- Bug class: none fits; proposed new class "Control specified in the design but never called from the entry
  point" (search: for every "set first in main" or "at start" control in threat-model.md 9, find its call site in
  each binary's `main`).

### B2-F02 `docs/hardware/capabilities.md` does not exist (Major)

- Status: fixed in 1dc85c21
- Location: docs/hardware/capabilities.md (absent); docs/dev/PROGRESS.md:63 (M0b.7 pending)
- Finding: SG2-13 requires this document to place every source according to the virtual-account results in three
  group states. It has not been written, so the item cannot pass.
- Evidence: `ls docs/hardware` fails at 2bbe1f1. The results exist (read-only, 2026-10-04): virtual account with no
  group: 35 ok, 11 failed (10 PDH sets with 0x800007D5, `storage.temperature_adapter` with 0x45D); with 558: 45 ok,
  1 failed (`storage.temperature_adapter`, 0x45D); with 559: the same as 558; token privileges
  `SeChangeNotifyPrivilege` only. The run on the development PC had the same single failure (PROGRESS.md:48).
- Impact: TM-38: without the placement record, a source that needs more than the service has could later lead to
  an unreviewed privilege or group addition. From the results above, every native source used by the collector
  works as the virtual account with 558, which the MSI always grants; the risk is a missing gate record, not a
  known wrong placement *(inferred from the summary fields only; provider-by-provider mapping not checked)*.
- Recommended fix: write capabilities.md (M0b.7) from the three result files before M3b.7, stating that
  Performance Monitor Users is required for PDH and that `storage.temperature_adapter` fails for every account;
  or record in the SG2 report that the user accepts SG2-13 as deferred to M0b.7 with these results attached.
- Bug class: none (gate prerequisite).

### B2-F03 Agent registered for every logon is a stub; SG2-41 and SG2-55 cannot pass (Minor)

- Status: fixed in 49403cf3
- Location: crates/perfy-agent/src/main.rs:9-19; installer/perfy.wxs:79-80
- Finding: the MSI writes `HKLM\...\Run\Perfy = "C:\Program Files\Perfy\perfy-agent.exe" --supervise`; the agent
  is `stub_main`, which answers `--supervise` with "not implemented yet" on standard error and exit code 2. It has
  no reader check, no `TokenElevation` check, no supervisor and no end-session handling.
- Evidence: perfy-model cli.rs:24-28; tests `perfy-agent::cli unknown_command_exits_with_usage_error` PASS
  (check.log:174). PROGRESS.md:112 notes "agent still a stub".
- Impact: no attack surface found: the process runs as the signed-in user from the admin-only install folder,
  restricts the DLL search to System32 first (agent main.rs:10), uses only statically imported system DLLs
  (manifests check ok, check.log:1741), reads no file, pipe or registry value and exits. The gate items SG2-41 and
  SG2-55 cannot be met, and MSI-T14 cannot test "upgrade while the agent runs".
- Recommended fix: options: (1) keep the Run value and record SG2-41, SG2-55 and the agent part of SG2-54 as
  deferred to M4a, accepted in writing by the user; (2) remove the agent and its Run value from the M3b.7 package;
  (3) implement the reader and elevation check and a minimal supervisor now. Recommendation: (1), because the Run
  value is needed to test its removal at uninstall (SG2-53) and the stub adds no surface.
- Bug class: none.

### B2-F04 Start-menu shortcut starts `perfy.exe` without the `ui` command (Minor)

- Status: fixed in 3d2fc1ef
- Location: installer/perfy.wxs:93; crates/perfy/src/main.rs:16, 33-38
- Finding: the shortcut target is `[#PerfyExe]` with no arguments; `perfy.exe` without arguments runs `stub_main`,
  prints its help and exits. `perfy.exe` has no `windows_subsystem` attribute (main.rs:1-7), so a console window
  opens and closes; the UI never appears.
- Evidence: code paths cited above; not run *(unverified at runtime)*.
- Impact: functional only; no security impact. The SG2-54 step "while the UI runs" needs the UI started by hand.
- Recommended fix: add `Arguments="ui"` to the shortcut, or make `perfy.exe` without arguments open the UI; decide
  whether the UI binary uses the Windows subsystem (an open design choice).
- Bug class: none.

### B2-F05 SG2-48's "doctor live token dump of the collector" is not implemented (Minor)

- Status: open
- Location: crates/perfy-collector/src/doctor.rs (no token code); docs/security/gate-checklists.md (SG2-48)
- Finding: SG2-48 requires the doctor to dump the running collector's token and fail on SeImpersonatePrivilege.
  No such dump exists: `rg -i "token|privilege" crates/perfy-collector/src/doctor.rs` returns nothing, and no
  IPC message carries the service token's privileges (`rg -il privileges` in perfy-wire, perfy-ipc and the
  collector's ipc module returns nothing).
- Evidence: commands above. The collector's own start check covers the same property at run time (exit 2 on any
  privilege other than SeChangeNotifyPrivilege, startcheck.rs:34-46).
- Impact: the post-install verification as written cannot be performed; the property itself is enforced by the
  start check, so no security gap results.
- Recommended fix: either add the service's privilege list to Diagnostics and show it in `doctor`, or amend SG2-48
  to accept `sc.exe qprivs` plus an elevated M3b.7 test that reads the running service's token.
- Bug class: none.

### B2-F06 RUNNING is reported before the start checks (Info)

- Status: fixed in 4e05733c (observation)
- Location: crates/perfy-win/src/service.rs:447-455; installer/perfy.wxs:71
- Finding: `service_main` reports START_PENDING and RUNNING, then runs the body, whose first steps are the privilege,
  image, tree and reader checks. A refused start therefore appears as RUNNING, then STOPPED with a
  service-specific code.
- Impact: `StartServices` (`ServiceControl Start="install" Wait="yes"`) returns success for a service that then
  refuses; with the non-crash failure-action flag the SCM restarts a refused service after 5 s, 30 s, then every
  60 s, writing one Error event each time. No security impact; M3b.7 must check the state and
  `SERVICE_EXIT_CODE` with `sc.exe query Perfy` some seconds after the install, not the install exit code alone.
- Recommended fix: none required; optionally run the checks before reporting RUNNING (START_PENDING with a wait
  hint), so that the install fails visibly.
- Bug class: none.

### B2-F07 Start refusals reach only the event log, without a message table (Info)

- Status: fixed in 0bcf3989.
- Location: crates/perfy-collector/src/service.rs:229-261; host.rs:149
- Finding: the file log is attached in `host::run_with`, after the checks; a refusal is written only through
  `ReportEventW`. The executable has no message-table resource, so Event Viewer shows a "description cannot be
  found" preamble; without a registered source the refusal is kept only in memory.
- Impact: diagnosis at M3b.7 relies on the event's insertion string or the service-specific exit code.
- Recommended fix: add the message-table resource (already on the M3b list, PROGRESS.md:112), or attach the
  verified `logs` folder right after `verify_tree`.
- Bug class: none.

### B2-F08 Files the service creates in `data\` and `logs\` give it WRITE_DAC as owner (Info)

- Status: open (observation)
- Location: crates/perfy-collector/src/programdata.rs:97-104; crates/perfy-broker/src/setup/tree.rs:106-113
- Finding: the design grants the service "modify without WRITE_DAC or WRITE_OWNER" (0x1301BF). Objects the service
  creates (database, WAL, log files) are owned by its token's default owner, expected to be `NT SERVICE\Perfy`
  *(unverified)*; Windows grants an owner READ_CONTROL and WRITE_DAC implicitly unless an OWNER RIGHTS (S-1-3-4)
  entry limits it (documented Windows behaviour).
- Impact: a compromised collector could widen the DACL of its own files. No incremental impact found: it already
  holds the data and chooses its pipe's DACL; SYSTEM purge does not follow links (part C).
- Recommended fix: read the owner of `perfy.v0.db` at M3b.7; if wanted, add an inheritable OWNER RIGHTS entry with
  the modify mask to the `data` and `logs` SDDL in both tree.rs and programdata.rs.
- Bug class: BC-14 (related).

### B2-F09 `HKLM\SOFTWARE\Perfy` DACL is not verified; reader SIDs are checked by prefix (Info)

- Status: fixed in 842d9711.
- Location: crates/perfy-collector/src/service.rs:246-248; crates/perfy-ipc/src/sddl.rs:52-58
- Finding: the collector reads `ReaderSid` without checking the key's owner or DACL. The reader check accepts any SID
  text starting `S-1-5-21-` or `S-1-12-1-`, which includes local and domain group SIDs.
- Evidence: probed read-only 2026-10-04: `HKLM\SOFTWARE` grants non-admins only CREATOR OWNER (applies to keys they
  create), BUILTIN\Users ReadKey, ALL APPLICATION PACKAGES ReadKey and one capability SID ReadKey, so a standard user
  cannot create `HKLM\SOFTWARE\Perfy`; the custom action creates the key with an explicit protected DACL through
  `RegSetKeySecurity` (plan.rs:42-47, regsetup.rs:70-101).
- Impact: none for adversaries (a)-(f); the value is admin-written.
- Recommended fix: none before SG2; keep the open point for a later key-descriptor check.
- Bug class: none.

### B2-F10 Collector hard-codes `C:\ProgramData\Perfy`; the installer uses `[CommonAppDataFolder]Perfy` (Info)

- Status: open (observation)
- Location: crates/perfy-collector/src/layout.rs:116; installer/expected/tables.txt:59
- Finding: if the ProgramData folder were relocated, the custom action would create the tree elsewhere and the
  service would refuse to start (exit 4). The same holds for `INSTALL_DIR` versus `[INSTALLFOLDER]`.
- Impact: fail-closed availability issue only; on this machine both resolve to `C:\ProgramData` *(inferred from the
  existing `C:\ProgramData\PerfyAdmin-*` folders)*.
- Recommended fix: none required; optionally make the custom action refuse a root other than
  `C:\ProgramData\Perfy` so the mismatch fails the install instead of the service.
- Bug class: none.
