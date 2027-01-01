# Architecture: processes, accounts, folders and installer

Perfy runs as four least-privilege binaries: a collection service under the virtual account `NT SERVICE\Perfy`, an
optional LocalSystem broker hosting vendor hardware libraries in helper processes, a per-user agent and the UI, all
installed, upgraded and removed by one per-machine MSI. This document fixes accounts, privileges, folders and their
security descriptors, the development console host, the installer design and the inputs for decision DD3.

Status: v1 design of 2026-10-03, built and in use; §7.10 describes the package as built; checked against the code
2026-12-31 (0.3.485)

Sources: approved plan §3-§4; detailed plan §3.0, §3.8-§3.10 and its MSI edits; security review LP-1 to LP-8 and
ADV-01 to ADV-12 (`wf_e7219b8e-765`); MSI tooling and MSI security research (`wf_fb9cc75b-d0d`). Where they differ,
the approved plan wins; §9 lists the points settled at M3b. Related documents: [sensors.md](sensors.md),
[storage.md](storage.md), [ipc.md](ipc.md), [analytics.md](analytics.md), [../decisions.md](../decisions.md),
[../security/threat-model.md](../security/threat-model.md), [../security/gate-checklists.md](../security/gate-checklists.md),
[../security/dependencies.md](../security/dependencies.md), [../security/tools.md](../security/tools.md).

## 1. Process model

```
Session 0                                                 Reader session (reader SID only)
 perfy-collector  service "Perfy", NT SERVICE\Perfy   <--agent pipe---  perfy-agent --supervise (HKLM Run value)
   no admin; Performance Monitor Users (S-1-5-32-558)                     ADLX/ADL and NVML GPU sensors, AIO cooler,
   + Performance Log Users (S-1-5-32-559) with FrameTiming                foreground app, input idle, Windows settings
   required privileges: SeChangeNotifyPrivilege only   <--UI pipe------  perfy (egui UI + CLI clients)
   native providers, PresentMon child (M8), SQLite writer,
   maintenance, analytics, UI and agent pipe servers
        ^ broker pipe (owner SYSTEM; only client: NT SERVICE\Perfy; fixed-layout records)
 perfy-broker  optional service "PerfyBroker", LocalSystem, SeChangeNotifyPrivilege only (Broker feature)
   child --helper rmsdk   Ryzen Master Monitoring SDK   (job object + mitigations)
   child --helper pawnio  PawnIOLib + signed modules    (job object + mitigations)

Executables: C:\Program Files\Perfy\ (admin-only)    Data: C:\ProgramData\Perfy\ (owner SY or BA, protected DACL)
```

Rules:

- SYSTEM code exists only in the optional broker and its helpers and, while Windows Installer runs, in the custom
  actions of `perfy_setup.dll` (§7.4). A helper starts only when its vendor folder is configured (the Ryzen Master SDK,
  PawnIO). The helpers run only while a collector listens: one minute after the last one left they are stopped, and the
  next one starts them again (RS-3, DEC-185; [security-architecture.md](security-architecture.md) §4).
- Vendor DLLs load only in the broker helpers (Ryzen Master SDK, PawnIOLib) and in the agent (ADLX, ADL, NVML). The
  collector loads no vendor DLL; it starts PresentMon as a child process. Loading rules: [sensors.md](sensors.md) §9.
- No network listener, URI scheme, file association or COM activation exists. Pipes reject remote clients
  ([ipc.md](ipc.md)). No HTTP, no telemetry.
- Readers: only the user's account may read Perfy data or run an agent (decision in [../decisions.md](../decisions.md)).
- Any change to privileged code, the wire format, permissions, the installer or dependencies gets a diff review
  (`security-review`) before it runs elevated or as a service. Gates SG0-SG6 are listed in
  [../security/gate-checklists.md](../security/gate-checklists.md).

## 2. Binaries

| Binary | Runs as | Role | Shipped third-party crates |
|---|---|---|---|
| `perfy-collector.exe` | service `Perfy`, virtual account `NT SERVICE\Perfy`, no admin | native providers, storage, analytics, UI and agent pipe servers, broker client, PresentMon child | `windows-sys` + `windows-link`, `rusqlite` (bundled SQLite): 13 crates, no proc-macro |
| `perfy-broker.exe` | optional service `PerfyBroker`, LocalSystem | starts `--helper rmsdk` and `--helper pawnio` children; forwards their fixed-layout records to the collector only | `windows-sys` + `windows-link` only, plus a C++ shim compiled against the user's SDK headers (feature `rmsdk`) |
| `perfy-agent.exe` | the reader account, started by the HKLM Run value | ADLX/ADL and NVML GPU sensors, foreground app (image name only), input idle (Interactive flag), Game Mode, BitLocker state, the `.wslconfig` state, the connected displays, the Xbox Game Bar's installation, the refresh rate Windows runs the display that shows the foreground window at (item 406) and which display that is (item 466), a supported AIO cooler (M9): what the service cannot read from session 0 ([ipc.md](ipc.md) §7.2); no tray icon is built | `windows-sys`, `amd-adlx` (types and vtables only; Perfy's own verified loader) |
| `perfy.exe` | the reader account | egui UI (the state of the sources on Components, Perfy's health on About); CLI clients `report`, `export`, `mark`, `run` | `eframe` (glow), `egui`, `egui_plot`, `windows-sys` (107 crates on normal edges, UI only) |
| custom-action DLL (`perfy_setup.dll`, the `[lib]` of `perfy-broker`, `src/setup/`) | inside the Windows Installer custom-action server (SYSTEM), only at first install, admin reconfigure, major upgrade and real uninstall; never on repair | installer jobs of §7.4 | `windows-sys` + `windows-link` only, static CRT |

Build and binary rules (details in [../security/dependencies.md](../security/dependencies.md)):

- Workspace crates: the four binaries' `perfy-collector`, `perfy-broker`, `perfy-agent` and `perfy`; the libraries
  `perfy-model`, `perfy-win`, `perfy-wire`, `perfy-replay`, `perfy-collect`, `perfy-store`, `perfy-analyze`,
  `perfy-ipc`, `perfy-gpu-amd` and `perfy-gpu-nvidia` (CP.1, DEC-123); not shipped: `perfy-probe`, `perfy-testkit`,
  `perfy-elevated-tests` and `xtask`. The installer's custom actions are `perfy_setup.dll`, the `[lib]` of
  `perfy-broker`. OS FFI lives only in `perfy-win`, vendor FFI only in `perfy-gpu-amd`, `perfy-gpu-nvidia` and
  `perfy-broker`. `unsafe` is allowed only in those four crates (the custom actions' `#[unsafe(no_mangle)]` exports
  are in `perfy-broker`).
- All binaries carry the product version of the MSI that installed them (§7.6).
- Hardening on every release exe: Control Flow Guard, `/CETCOMPAT`, overflow checks, `target-cpu=x86-64-v2` (DEC-195). `main()`
  first turns the loader's error dialogs off (`perfy_win::errormode::turn_off_dialogs`, next item), then calls
  `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`. `cargo xtask hardening` verifies DYNAMIC_BASE,
  HIGH_ENTROPY_VA, NX, GUARD_CF, CETCOMPAT and a per-exe import allow-list: named System32 DLLs only, no VC runtime DLL
  (it is linked into every executable, DEC-186) and, for every binary, no network DLL (`ws2_32`, `wsock32`, `winhttp`,
  `wininet`, `urlmon`, `dnsapi`, `webio`).
- Error mode (item 414): with Windows' default error mode, a DLL the loader cannot map (not a valid image: a planted
  or damaged file, a vendor library's broken dependency) or an import missing when a process starts makes Windows show
  a modal dialog, and the thread waits until someone clicks; nobody does in session 0, in a helper or in a test run
  nobody watches. Every binary's first statement adds `SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX` to the error
  mode it inherited and keeps the inherited bits (Microsoft's `SetErrorMode` page: "Best practice is that all
  applications call the process-wide SetErrorMode function with a parameter of SEM_FAILCRITICALERRORS at startup");
  the failing call then returns its error (193 for a file that is not a PE image). `SEM_NOGPFAULTERRORBOX` is never
  added: Windows Error Reporting still reports a crash. A child inherits its parent's error mode unless it is created
  with `CREATE_DEFAULT_ERROR_MODE`, and the inherited mode also covers its imports before its own `main` runs: the
  broker's helpers, the PresentMon child, the agent's worker and the probes' helpers inherit it. A program of the
  user, `perfy run`'s command and the programs the window starts (Explorer, Task Manager, the agent), gets the error
  mode it would get without Perfy (`perfy_win::errormode::user_program_flags`): Windows' default when Perfy was
  started with it (cmd starts programs so), so its own dialogs show as usual; Perfy's mode, which keeps the shell's
  bits, when the starting shell had turned the dialogs off itself (Git Bash and PowerShell 7 start programs with
  0x0003, Windows PowerShell 5.1 with 0x8001; measured 2026-11-22), so a run does not stop on a dialog where it
  would not without Perfy. The elevated setup is created by Windows' elevation service and inherits nothing of
  Perfy; the custom-action DLL never changes the error mode of Windows Installer's process. `perfy-probe`
  `tests/first_in_main.rs` checks the first statement of each `main()`.
- Manifests are embedded per binary through MSVC linker arguments (`cargo:rustc-link-arg-bin=<name>=/MANIFEST:EMBED` and
  `/MANIFESTINPUT:<absolute path>`; no `trustInfo` in the input, so the linker default asInvoker applies):
  longPathAware, UTF-8 active code page. `perfy.exe` adds PerMonitorV2 and
  `<consoleAllocationPolicy xmlns="http://schemas.microsoft.com/SMI/2024/WindowsSettings">detached</consoleAllocationPolicy>`
  (documented for Windows 11 24H2 and later; behaviour measured on 2026-10-04, R8, DEC-98 item 3). `perfy-agent.exe`
  uses the windows subsystem.

## 3. Accounts, groups and privileges

### 3.1 Collector service `Perfy`

- **Account**: virtual account `NT SERVICE\Perfy`, SID
  `S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743` (derived from the service name; re-checked with
  `sc showsid Perfy` at M3b). Service SID type: unrestricted.
- **Groups** (well-known SIDs, never localized names):
  - Performance Monitor Users `S-1-5-32-558`, always. A non-interactive logon must be in this group to read PDH
    counters; the Perflib key ACL here grants read only to IU, LS, NS, BA, MU, LU and SY.
  - Performance Log Users `S-1-5-32-559`, only while the FrameTiming feature is installed (PresentMon ETW session). The
    group also allows enabling most ETW providers, so it is tied to the feature. A reader's account does not
    need this group once PresentMon works in the service (DD2, DEC-96): the staged step `dd2-user-log-users` records the
    membership it finds in the admin-only marker `C:\ProgramData\PerfyAdmin-state\dd2-log-users-<SID>.json`, then
    removes the reader SID by SID (`Set-PerfyUserLogUsersMember`: net.exe with names resolved from the SIDs, ADSI by
    SID as fallback, read back through CIM and ADSI, fail closed); `dd2-user-log-users-revert` restores that record: it
    adds the reader back only when it was a member, and changes nothing without a marker that passes its checks
    (BC-2620). Both support `-WhatIf`, only read the service's own membership, and take effect at the account's next
    sign-in (M8.8).
  - Never Administrators.
  - Memberships are added by SID with `NetLocalGroupAddMembers` (`LOCALGROUP_MEMBERS_INFO_0` holding the service SID;
    group name from `LookupAccountSidW` of the well-known SID). Group membership is fixed when the token is created, so
    the service restarts after any membership change. Uninstall removes memberships by SID and asserts that no
    `S-1-5-80-571165717-…` member remains in any local group.
- **Required privileges**: exactly `SeChangeNotifyPrivilege`, as an explicit list (never empty). Services started by
  the SCM get the SERVICE group, which carries SeImpersonatePrivilege and SeCreateGlobalPrivilege; the explicit list
  removes them. Never kept: SeImpersonate, SeCreateGlobal, SeAssignPrimaryToken, SeLoadDriver, SeDebug, SeTcb,
  SeBackup, SeRestore, SeTakeOwnership, SeSystemProfile. Any addition needs an M0b probe result and a gate note.
  `sc qprivs` must list only SeChangeNotifyPrivilege; the collector's start check refuses to run with any other
  privilege in its token (`startcheck.rs`), the broker checks its helpers' tokens, and SeImpersonatePrivilege in any
  Perfy token is a gate failure.
- **Start and shutdown**: automatic start (not delayed), quoted image path under `C:\Program Files\Perfy\`, preshutdown
  timeout 10 s (10 000 ms).
- **Failure actions**: RESTART only, after 5 s, 30 s and 60 s; reset period 1 day (86 400 s); also applied to
  non-crash failures (failure-actions flag); no command, no reboot. The host exits with an error when its runtime,
  its writer or too many provider threads fail (AGENTS.md §15); after 3 exits for the same cause within an hour
  (`host-exits.txt` in the data directory) it stays up degraded instead, its status naming the failed part (`host-runtime` or `host-store`, Unavailable
  with reason `PartRestarting` = 24, D30, DEC-136) (R28-F02),
  until the oldest of those exits leaves the hour: it then exits again (recorded), so the part is tried about once
  every 20 minutes rather than never again (R28b-F01). `doctor` lists the exits of the last 24 hours and reports a
  degraded cause as a problem (R28b-F02).
- **Service DACL** (both services):
  `D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCLORC;;;IU)(A;;CCLCLORC;;;SU)`.
  Interactive users (IU) and services (SU) can query configuration and status and read the security descriptor. They
  get no start, stop or user-defined-control right (no CR). Control handlers also ignore codes ≥ 128. The status right
  lets pipe clients compare the pipe server PID with `QueryServiceStatusEx` ([ipc.md](ipc.md) §4).
- **Event log**: source `Perfy` under `HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\Perfy`,
  `EventMessageFile` = .NET's `%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll` (REG_EXPAND_SZ, every event ID as "%1"; #145: the
  executables have no message table), `TypesSupported` = 7. Start, stop, fatal and configuration
  errors are written with `ReportEventW`. Perfy never reads its own status from Application-log events, because any
  interactive user and AppContainer app can write that log.
- **Image rule**: service mode refuses to start unless its image is under `C:\Program Files\Perfy\` and passes the file
  and ancestor checks of [sensors.md](sensors.md) §9. There is no development override; development uses the console
  host (§5).
- **Process mitigations**, set first thing in `main` with `SetProcessMitigationPolicy`: MicrosoftSignedOnly binary
  signature, dynamic code prohibited, extension points disabled, image load NoRemote + NoLowLabel + PreferSystem32,
  strict handle checks, font disable, RedirectionTrust enforce (each verified in M0b).
- **Blast radius** if compromised: all stored data, ETW tracing as Performance Log Users (with FrameTiming), responses
  to every reader, junctions planted inside `data\` and `logs\`. This is why the collector has no impersonation
  privilege. Full model: [../security/threat-model.md](../security/threat-model.md).

#### 3.1.1 Service mode: implemented and pending (M3b)

Built, and run as a service since MSI-T1 (2026-10-04).

- SCM adapter (M3b.1, `perfy_win::service`): `run_with` starts the dispatcher; `Core` is the status state machine
  without FFI (START_PENDING with checkpoint 1, RUNNING with the accepted controls, STOP_PENDING with a wait hint of
  10 s and a checkpoint advanced every 2 s for at most 60 s, STOPPED with the exit code as a service-specific
  error, nothing after STOPPED). Controls are decoded (`Control`: stop, shutdown, preshutdown, interrogate,
  PARAMCHANGE, power event with its `PBT_*` type, session change with its session id); a control outside the
  accepted set and every unknown or user-defined code (128 and above) get ERROR_CALL_NOT_IMPLEMENTED and never
  reach the service. The probe service (`perfy_win::service::run`) keeps STOP and SHUTDOWN only. The body reports
  RUNNING itself once its start checks passed (SG2 B2-F06, `service::start_then_serve`): a refused start goes from
  START_PENDING to STOPPED with its code, so the installer's `ServiceControl Start` fails visibly instead of
  succeeding for a service the SCM then restarts. A pipe squatted after the checks still fails after RUNNING (code 1).
- Entry point (M3b.2, `perfy-collector --service`, `perfy-collector/src/service.rs`): accepts STOP, SHUTDOWN,
  PRESHUTDOWN, PARAMCHANGE, POWEREVENT and SESSIONCHANGE and maps them to the console host's standard-input
  commands, sent to the same host code (`host::run_with`): STOP = `q`, PRESHUTDOWN and SHUTDOWN = `preshutdown`,
  PARAMCHANGE = `reload`, SESSIONCHANGE = `session-change`, `PBT_APMSUSPEND` = `suspend` (the handler holds the
  suspend until the host flushed, at most 1.8 s), `PBT_APMRESUMEAUTOMATIC` = `resume` (`PBT_APMRESUMESUSPEND` is
  ignored, as for the console host). The service layout (`perfy-collector/src/layout.rs`) uses
  `C:\ProgramData\Perfy\data`, `C:\ProgramData\Perfy\config.toml` and `C:\ProgramData\Perfy\logs` and creates none of
  them; the runtime does not register `PowerRegisterSuspendResumeNotification` there. A host failure stops the
  service with service-specific code 1. Started outside the SCM, `--service` exits with code 1063 and a message
  naming the console host, before touching any file. Tests: a fake dispatcher (the real `Core` with a recording
  reporter) drives the real handler and host on a scratch tree.
- Process mitigations (SG2 B2-F01, `perfy-collector/src/main.rs`): every mode applies
  `perfy_win::process::COLLECTOR_MITIGATIONS` right after `SetDefaultDllDirectories` and reads each policy back
  (`perfy_win::process::apply_set`); a policy that cannot be set fails closed (console commands: exit code 1; service:
  an `Error` event and service-specific code 6). The console host runs under the same set; no test harness needs an
  exemption. Measured 2026-10-04 with the native source as the user: 12 providers ok, 32 modules loaded, every one
  Microsoft-signed except the main image (loaded before the policy; MicrosoftSignedOnly applies to later loads).
  Test: `perfy-collector` `tests/mitigations.rs` reads the console host's policies through its process handle.
  The broker applies `BROKER_MITIGATIONS` (the same set; no Win32k disable, because its rmsdk helper would inherit
  it: SG3B-F02, security-architecture.md §5). The installed service runs under the set, since a policy that does not
  read back stops its start; no `Get-ProcessMitigation` readback of it is recorded (SG2-16,
  [../hardware/capabilities.md](../hardware/capabilities.md) §4).
- Start checks (M3b.3, `perfy-collector/src/startcheck.rs`), before anything else: the token holds no privilege
  other than SeChangeNotifyPrivilege (exit code 2), and the image is `C:\Program Files\Perfy\perfy-collector.exe`,
  opened without following reparse points, with one link, the file and every ancestor admin-only (the vendor
  loader's `HeldFile` checks; exit code 3). The service refuses rather than drops extra privileges, so a wrong
  required-privilege list is seen. Each refusal is an `Error` event.
- Data tree (M3b.4, `perfy-collector/src/programdata.rs`, `perfy_win::fsobj`): after the start checks the service
  opens `C:\ProgramData\Perfy`, `data` and `logs` with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`
  (a reparse point, or a final path other than the expected one, is refused) and compares each descriptor exactly:
  owner SYSTEM or Administrators, protected DACL, entries equal in order to
  `D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;;0x001200A9;;;<Perfy SID>)` for the root and
  `D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)(A;OICI;0x001301BF;;;<Perfy SID>)` for `data` and `logs`. Any
  mismatch is the `UnsafeDirectoryAcl` event and exit code 4; nothing is created, changed or quarantined. The three
  folders stay open without delete sharing while the service runs, so they cannot be renamed or swapped after the
  check. The installer creates the folders from the same definition (`perfy_model::datatree`, §4): `data` and `logs`
  have the SYSTEM and Administrators entries plus the inheritable modify entry, without the root's read-only service
  entry (which the modify entry includes). Tests build scratch trees with these descriptors through a test-only trust
  (the test user as owner in place of Administrators), refused in an elevated process.
- `config.toml` (M3b.5, `config_file::Access::AdminOnly`): the service opens the file without following reparse
  points, with one link and the expected final path, checks that its owner is SYSTEM or Administrators and that no
  other trustee holds a write right, then reads it through the same handle (no check-then-open race). A file that
  fails is treated like a malformed one: compiled defaults and `ConfigError` at start, the last good configuration
  and `ConfigError` on PARAMCHANGE. The console host keeps the plain read.
- Logging (M3b.6): the service's log folder must exist (never created) and not be a reparse point; each log file
  is opened through `perfy_win::outfile::open_append` (`FILE_FLAG_OPEN_REPARSE_POINT`, created if missing, never
  truncated, refused when the name is a reparse point or has a second link, or when its final path differs from the
  requested path and from that path's long form, which only expands 8.3 short names, BC-2918), set as
  the opener of `perfy_model::log::RotatingFile`; a planted junction or hard link makes that record fail (counted as
  a write failure) and never redirects it. Events (`Logger::event`: start, stop, fatal, configuration errors and
  start refusals) go to `ReportEventW` through `perfy_win::eventlog::EventSource`, attached first in the service
  body. The source is used only when
  `HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\Perfy` exists with `EventMessageFile` equal to
  .NET's `EventLogMessages.dll` in the Windows folder the OS names (`perfy_win::eventlog::expected_message_file`,
  TM-39, #145); otherwise the service logs why and keeps the file log only
  (`RegisterEventSourceW` alone would accept any name). Event ids: 3 error, 2 warning, 1 information; the single
  insertion string is `<key>: <message>`, already redacted and sanitized. The executable has no message table: .NET's
  `EventLogMessages.dll` words every event ID as "%1", so Event Viewer shows the insertion string alone (#145).
- Production pipe (M3b.8): after the tree check the service reads the reader SIDs from `HKLM\SOFTWARE\Perfy`
  value `ReaderSid` (`REG_SZ` or `REG_MULTI_SZ`, written by the installer; at least one user account SID, otherwise
  exit code 5) and serves `\\.\pipe\Perfy.Ui.v1` with the descriptor of [ipc.md](ipc.md) §6.1
  (`collector::ipc::PipeSpec::Service`). The pipe is refused to any process whose token user is not
  `NT SERVICE\Perfy`, before it is created; the console host still refuses `Perfy.` names. Since M4a.1 the service
  also serves `\\.\pipe\Perfy.Agent.v1` with the same descriptor and readers ([ipc.md](ipc.md) §7). Since SG2 B1-F03 the service opens `HKLM\SOFTWARE\Perfy` once
  (`perfy_win::reg::hklm_key_strings`), requires its owner to be SYSTEM or Administrators and no other trustee to
  hold a key write right (`secdesc::key_writable_only_by`; otherwise exit code 7), reads `ReaderSid` through the
  same handle, and refuses duplicates, more than 4 readers and any reader SID that `LookupAccountSidW` resolves to
  something other than a user (a group such as `...-513`); a SID that does not resolve is accepted (a domain
  account may be unresolvable offline; the installer checked it).
- Pending in the entry point: time-change controls (the runtime detects clock steps itself). The inventory refresh
  after a resume is done: since item 462 the service's resume command (`HostCommand::Resume` in `host.rs`) requests
  an inventory snapshot, as the console host's power callback does.
- Decided 2026-10-04 (DEC-82): the ServiceInstall row carries the fixed argument `--service`; the collector
  started without arguments shows its help and never tries the service dispatcher.

### 3.2 Broker service `PerfyBroker` (Broker feature)

- LocalSystem. Installed with the Broker feature (§7.2), which needs neither the Ryzen Master SDK (M4b) nor PawnIO
  (M9): the helper of a vendor folder that is not configured does not start, and its source reports `NotPresent`.
- Same required-privilege list (SeChangeNotifyPrivilege only; IOCTLs to already-running drivers need no
  SeLoadDriverPrivilege), SID type, service DACL, failure actions and preshutdown as the collector.
- Mitigations as the collector. No Win32k disable: applied at run time it reaches the helpers, and the rmsdk helper
  needs `user32.dll` (SG3B-F02, security-architecture.md §5). The broker still imports no `user32`, `gdi32` or
  `win32u` (`cargo xtask hardening`).
- Item 217 (DEC-197): the service creates the helpers from a copy of its image in `C:\Program Files\Perfy\helpers\` (checked like a vendor file and held; `broker/helper_image.rs`), so that Windows Installer's Restart Manager never finds a non-service process in session 0 on a file of the package; the console host and any failure use `perfy-broker.exe` itself. The broker removes its copy and the empty folder at stop (2 s of retries); R475-F8: the uninstall's `PerfyUnconfigure` and the broker's removal (`PerfyBrokerOff`), after the services stopped, remove what stays (plain `perfy-broker-*.exe` and `*.tmp` files, after the broker's folder check) and the empty folder, and name in the MSI log what they cannot remove, since the package itself authors no RemoveFile or CreateFolder row.
- Helpers (`--helper rmsdk`, `--helper pawnio`) are created through `STARTUPINFOEX` with:
  - a handle list holding only the two pipe ends, a job list, CHILD_PROCESS_POLICY restricted;
  - mitigations EXTENSION_POINT_DISABLE, IMAGE_LOAD_NO_REMOTE, IMAGE_LOAD_NO_LOW_LABEL, IMAGE_LOAD_PREFER_SYSTEM32,
    STRICT_HANDLE_CHECKS, FONT_DISABLE, HEAP_TERMINATE, bottom-up and high-entropy ASLR, CET user shadow stacks in
    compatibility mode;
  - PROHIBIT_DYNAMIC_CODE and Win32k disable for the pawnio helper only: the Ryzen Master SDK's `Device.dll` works with
    neither (M0b.5), PawnIOLib needs neither (`supervisor.rs` `Launch::pawnio`);
  - never strict CFG, CET strict mode, BLOCK_NON_CET_BINARIES or BLOCK_NON_MICROSOFT_BINARIES: the AMD DLLs have
    neither GUARD_CF nor CETCOMPAT;
  - a job with KILL_ON_JOB_CLOSE, ACTIVE_PROCESS = 1, 256 MiB process memory, DIE_ON_UNHANDLED_EXCEPTION and a hard
    CPU-rate cap of 25 % of the PC.
- Each helper removes every privilege except SeChangeNotifyPrivilege (`AdjustTokenPrivileges` with
  `SE_PRIVILEGE_REMOVED`) before loading vendor code. No write-restricted token is used.
- Job limits and the child-process policy do not contain SYSTEM code. The real boundary is loading only allow-listed
  vendor code.
- `Get-ProcessMitigation -Id` must match this matrix for every Perfy process (V9).
- Implemented (M4b.2, `crates/perfy-broker/src/broker/host.rs`): `perfy-broker --service` runs only under the SCM
  as `PerfyBroker` (1063 otherwise). Before anything runs it refuses its start (event, service-specific code) when
  the mitigation set did not apply (6), the token user is not SYSTEM or holds a privilege other than
  SeChangeNotifyPrivilege (2), or the image is not `C:\Program Files\Perfy\perfy-broker.exe` with one link and
  admin-only ancestors (3); then it serves `Perfy.Broker.v1` and supervises the Ryzen Master and PawnIO helpers; STOP,
  SHUTDOWN and PRESHUTDOWN stop the helpers (`Stop`, then the job) and the pipe; `PBT_APMRESUMEAUTOMATIC` makes them
  re-initialise. Settings in `HKLM\SOFTWARE\Perfy`, each read through the handle whose admin-only descriptor was
  checked: `RmsdkDir` and `PawnioDir` (`REG_SZ`, the SDK's `bin` folder and PawnIO's folder, written by the installer)
  and `RmsdkDisabled` and `PawnioDisabled` (`REG_SZ`, written by the broker after a side effect of the SDK or of
  PawnIO; an administrator deletes the value to turn the source on again). Events go to the source `PerfyBroker`
  under the collector's rule: only when it is registered with .NET's `EventLogMessages.dll` as message file (event
  ids 1 to 5, 3 for errors: `broker/notice.rs`). The installer's Broker feature (M4b.6, §7.10) writes `RmsdkDir` from
  `RMSDK_DIR` and `PawnioDir` from `PAWNIO_DIR` (each accepted only when it is the pinned folder), registers the
  `PerfyBroker` event source and installs the service with the collector's settings (privileges, SID type, DACL, failure
  actions, preshutdown), automatic start, started on install; the service accepts stop, shutdown, preshutdown and power
  events (`host::ACCEPTED_CONTROLS`). The package's `perfy-broker.exe` has feature `rmsdk` when it was built with
  `PERFY_RMSDK_DIR` (M4b.7, §7.10). The console host (`--console --pipe <test or dev name> [--client-sid <SID>]
  [--rmsdk-dir <dir>] [--pawnio-dir <dir>] [--duration-s <n>]`) runs the same broker for development and
  non-elevated tests with an in-memory disabled state; its console output subscribes to the broker's hub, so its
  helpers never idle (RS-3).

### 3.3 Agent and UI

- Both run as the reader. The agent exits at start unless its token user is a configured reader and `TokenElevation`
  is 0; when opening the agent pipe is denied it runs that check again (§6).
- The agent's mitigation set (`AGENT_MITIGATIONS`) is the collector's whole set: ADLX and ADL work under it (measured
  2026-10-04, M4a).
- `perfy.exe` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` before creating its window, which also
  stops glow's EGL fallback from loading a planted `libEGL.dll`. The only address it opens is the compiled-in https
  address of the hardware support form (`perfy_win::helper::open_url`).

## 4. Folders, files and security descriptors

| Path | Security descriptor | Created by |
|---|---|---|
| `C:\Program Files\Perfy\` | inherited Program Files ACL (admin-only write) | MSI (INSTALLFOLDER) |
| `C:\ProgramData\Perfy\` | `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;<Perfy SID>)` (service: read and traverse on the root only); owner: the creating token's default, SYSTEM or Administrators, both accepted | installer custom action, never MSI tables |
| `C:\ProgramData\Perfy\data\`, `…\logs\` | `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;<Perfy SID>)` (modify, without WRITE_DAC or WRITE_OWNER; no read ACE of the root); owner as the root | same |
| `C:\ProgramData\Perfy\config.toml` | `D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x120089;;;<Perfy SID>)` (service: read); owner SYSTEM or Administrators | same |
| `HKLM\SOFTWARE\Perfy` | `D:P(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KR;;;BU)(A;CI;KR;;;<Perfy SID>)` (write: SYSTEM and Administrators only); owner SYSTEM or Administrators | custom action: `ReaderSid`, `RmsdkDir`, `PawnioDir` (from READER_SID, RMSDK_DIR, PAWNIO_DIR); MSI Registry rows: `FrameTiming` and `StartMenuShortcut` = 1; subkey `Setup` holds the rollback journal; the broker writes `RmsdkDisabled` and `PawnioDisabled` (its safety stops), which a real uninstall keeps since 484 (R475-F4): its commit deletes every other value and subkey, and the key only when neither mark is there |
| `C:\ProgramData\PerfyAdmin-<UTC>-<random>` | `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)` | staged admin bootstrap (§7.7) |

`<Perfy SID>` is the service SID of §3.1. The SQLite database and its WAL live in `data\` ([storage.md](storage.md)),
with `settings.toml` (the history size and the recording switch, written by the collector; "Service settings" below),
which inherits the `data\` DACL.
The three data-tree DACLs have one definition, `perfy_model::datatree`, used by the custom action that creates them and
by the collector that verifies them exactly at start (C2-F04). The owner is the custom-action server's token default
(SYSTEM or Administrators, no `O:` part in the created descriptor); both the installer's trust check and the
collector accept either (C2-F05).
Users have no access to `C:\ProgramData\Perfy`: clients read data only through the UI pipe.

A removal keeps the tree unless the purge is asked for, and a later install reuses a trusted tree as it is, so its
reader sees the history an earlier installation recorded (the foreground image names and times of whoever used the
PC then). 485 (R475-F6, decided 2026-12-06, option A): the setup page of a first install says so (since R475b-3 on
every first install, worded "If an earlier installation ... left recorded data", since the package no longer
searches that folder) and offers Start empty, which sets the earlier tree aside (`Perfy.quarantine-<UTC>-<hex>`, untouched, named
afterwards by the service log and About, see 487 below) instead of reusing it; the default keeps the data as before
(§7.1). A staged install or upgrade with another `READER_SID` still gives the new reader the stored history unless
it passes `PERFY_START_EMPTY=1`.

Creation rules (installer custom action, §7.4):

- All checks and operations use handles opened with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`;
  reparse points are rejected, and `GetFinalPathNameByHandleW` must return the expected path.
- The root, `data`, `logs` and `config.toml` are created with `CreateDirectoryW` / `CreateFileW` and the protected
  security descriptor at creation, so there is no inheritance window.
- Any user can pre-create the root: `C:\ProgramData` grants BUILTIN\Users add-file and add-subfolder, and CREATOR OWNER
  full control. The owner keeps implicit READ_CONTROL and WRITE_DAC, and a DACL change never affects handles opened
  earlier. Windows Installer tables (Directory, CreateFolder, MsiLockPermissionsEx) would reuse such a folder, so they
  never author it.
- If the root exists and is not exactly as the custom action creates it, the custom action renames it
  `Perfy.quarantine-<UTC>-<16 random hex>` through a `DELETE` handle, without taking ownership and without touching
  its contents (§7.10 choice 2), and creates a fresh tree. The rule is exact (`setup::tree::classify`, the same as the
  collector's start check below; aligned with the code for 487, R475-F3): the root, `data` and `logs` must each be a
  plain folder at its own final path (no reparse point), owned by SYSTEM or Administrators, with a protected DACL
  whose entries equal the design's (any added entry, a read-only one included, or a DACL that lost its protected
  flag is a difference); `config.toml`, when present, a plain file with one link, owned by SYSTEM or Administrators,
  writable by no one else. It never enumerates, re-ACLs or deletes inside untrusted content. Retry rule of the MSI
  security research, adopted: `ERROR_ALREADY_EXISTS` after quarantine means quarantine again, at most 3 times, then
  fail the install. 487 (decided 2026-12-06, option A): the exact rule stays, and a quarantine is no longer silent:
  the upgrade's last page says that a data folder whose permissions were changed was moved aside, with the name
  pattern (the client cannot know whether the server did it), the service logs each `Perfy.quarantine-*` folder next
  to its root at every start (`programdata::set_aside_warning`), and the window names them on About's Perfy health
  card (`local::set_aside_in`, `health::set_aside_text`; `C:\ProgramData` is listable by any user, and nothing inside
  is opened).
- At start the collector only verifies: owner SYSTEM or Administrators, the protected DACL above, no reparse point,
  `config.toml` owned by SYSTEM or Administrators with no non-admin write. A folder mismatch makes it refuse to start
  (event `UnsafeDirectoryAcl`); a `config.toml` mismatch makes it ignore the file (compiled defaults and `ConfigError`).
  It never changes ACLs. The service's data folder is fixed; the console host's `--data-dir` must be on a local drive
  and not a reparse point, and its drive's medium is not checked (storage.md §1, HDD-DOCS).
- Purge (uninstall with the purge property only): re-verifies the root's owner, DACL and absence of reparse points,
  then deletes without following reparse points or hard links (Rust `std::fs::remove_dir_all`, never PowerShell
  recursion). On any mismatch it keeps the data. A junction planted inside `data\` leaves its target intact.
  R475-F2 (2026-12-06): a tree kept (not Perfy's, or a deletion that failed) fails the commit action `PerfyPurge`, and
  its log line says the data was not deleted; Windows Installer documents that a failed commit action starts the
  rollback, so the removal ends with 1603 and Perfy stays installed, instead of a success whose exit page says that
  the data was deleted (measured in the Sandbox, MSI-T13). R475b-4 (2026-12-06): the trusted root is first renamed
  aside under a quarantine name through a handle that follows no link, which fails with nothing deleted (a file in
  use, for instance); only the renamed tree is deleted, and a deletion that fails partway leaves the root absent and
  the rest under that name, named in a warning, for the next purge (before, the commit failed with the root partly
  deleted, and the rollback restored Perfy over a tree the collector refuses). The rollback of a created root deletes
  it the same way. The purge then deletes the `Perfy.quarantine-<UTC>-<hex>` folders next to the root that pass
  the same checks, each classified as a root of its own (R475b-2: every one, read while the folder is listed; the
  64 lowest names before, which 64 folders stamped 1970, creatable by anyone, filled); any other is kept and named in
  the log (the first 16, the rest counted), and does not fail the action. The collector's start warning and About
  name the newest set-aside trees, at most 8, and count the others ("and 3 more"). A quarantine made because of a descriptor difference (R475-F3) fails these checks and
  stays.

Configuration and logs:

- `config.toml`: strict TOML subset parsed in `perfy-model` (tables, `key = value`, strings, integers, floats, booleans,
  arrays of scalars; dotted keys, inline tables, multi-line or literal strings, dates and `\u` escapes rejected with
  line and column). `config_version = 1`; unknown keys rejected; compiled defaults, so a missing file is valid;
  last-good configuration kept on a failed reload (SERVICE_CONTROL_PARAMCHANGE). Sections `[collect]`, `[storage]`,
  `[vendors]` (`rmsdk` / `adlx` / `presentmon` / `pawnio` = `auto` | `off`), `[analytics]`, `[ipc]`, `[log]`. No pipe
  request changes the configuration. The collector applies `adlx` (the agent's `Configure.gpu`) and `presentmon`
  (frame timing); the broker reads `rmsdk` and `pawnio` itself (item 499, DEC-260), with the collector's admin-only
  check (`perfy_win::fsobj::read_trusted`), before each helper start and every minute while a helper runs: `off`
  holds the source `Disabled{DisabledByConfig}` and stops a running helper; no helper starts before a read succeeded
  (security-architecture.md §4).
- Implemented in M1a.6: `perfy_model::toml_subset` (grammar, limits and canonical writer in its module documentation)
  and `perfy_model::config`. `config_version` is required and must be 1; the `[vendors]` keys default to `auto`;
  `[log] level` (M3a.9) is `error`, `warn`, `info` (default) or `debug`; `[analytics]` (M8.15) holds the app→workload
  map, one list of image names per workload plus `never` ([analytics.md](analytics.md) §4); the other three
  sections are accepted while empty, and any key in them is rejected as unknown. Default file:
  `crates/perfy-model/tests/golden/config-default.toml`.
- Loading and reload (M3a.9, `perfy-collector/src/config_file.rs`): the console host reads `<data-dir>\config.toml`
  (the service reads `C:\ProgramData\Perfy\config.toml`, M3b) through a reader bounded to 64 KiB. A missing file
  means the compiled defaults; a rejected file at start means the defaults and `ConfigError` (`Status.config_error`);
  the console host's stdin command `reload` (the service's PARAMCHANGE) reads it again: a changed configuration is
  forwarded to the runtime as `ConfigChanged`, an unchanged one is not, and a rejected one keeps the last good
  configuration and sets `ConfigError` until a good reload. Errors name the file, the line and the column. The owner
  and DACL check of the service's file: §3.1.1 (M3b.5). Open points of the schema:
  1. `[storage]`: the configurable data directory (this section) and the stage interval ([storage.md](storage.md) §6,
     1-30 s, default 5 s, research value) have no key name or type in the design. Proposal: `data_dir` (absolute
     drive path) and `stage_interval_s` (integer).
  2. `[analytics]`: the app→workload map is implemented (M8.15, keys `game`, `vr`, `build`, `ai`, `media`, `render`,
     `vm`, `other`, `never`, each a list of image names); the optional WAN speed (analytics.md §5.6) has no key, unit
     or range. Proposal: `wan_speed_mbit_s` (integer, Mbit/s).
  3. `[collect]`: no key is specified. Cadences are fixed per source ([sensors.md](sensors.md)); the retention is
     the history size chosen in Settings (#87, DEC-183), kept in `settings.toml` below, not in `config.toml`
     ([storage.md](storage.md) §10). `[log]` has `level` only (M3a.9); the
     file size cap and the number of files kept are compiled constants (§4 "Logs").
  4. `[ipc] readers`, `[vendors] rmsdk_dir` and `pawnio_dir`: not added; these settings live only in the admin-only
     HKLM key (M3b, M4b.6; SG3B-F08).
  5. A file without `config_version` is rejected (chosen in M1a.6; the alternative is to default it to 1).
  6. The differential test against the `toml` crate ([../dev/testing.md](../dev/testing.md), BC-17) is not done:
     `perfy-model` does not declare that dev-dependency
     ([../security/dependencies.md](../security/dependencies.md) §12); hand-checked expected outputs stand in for it. It
     should also confirm the acceptance of a leading byte order mark.
- Readers and vendor folders: one location (§9), the admin-only HKLM key. The installer writes READER_SID, RMSDK_DIR
  and PAWNIO_DIR there as `ReaderSid`, `RmsdkDir` and `PawnioDir`; the collector reads the first and the broker the
  other two, each through the checked key handle. The pre-MSI design kept them in `config.toml` (`[ipc] readers`,
  `[vendors] rmsdk_dir` and `pawnio_dir`).
- Service settings (#87, #88, DEC-183 to DEC-185; steps S5 and S6 of
  [history-and-recording-plan-2026-11-08.md](review-notes/history-and-recording-plan-2026-11-08.md),
  `perfy-collector/src/settings_file.rs`): what the window changes through the pipe (the history size and stop
  recording) is written by the collector to `<data dir>\settings.toml`, never to `config.toml`: the service's file is
  `C:\ProgramData\Perfy\data\settings.toml`, in the folder only SYSTEM, Administrators and the service can write
  (its DACL is verified at start, §3.1.1; the file inherits it and gets no descriptor check of its own); the console
  host's is in its `--data-dir`.
  - Format: the TOML subset above, root keys only, at most 4 KiB: `settings_version = 1`; `retention`, the stable
    code of `perfy_model::retention::Choice` (1 = 1 day, 2 = 1 week, 3 = 1 month, 4 = 1 year, 5 = 2 years, 6 = Keep
    summaries ("All" before DEC-193), 7 = Keep everything; the code the wire and the store's events carry, so no
    second table of names to keep stable); `recording`
    (`true` or `false`) and, when `false`, `stopped_since_us`; while a shortening waits (RS-1), `grace_kept` (the
    choice whose tiers stay kept) and `grace_not_before_us`, from which the store's `Grace` is rebuilt through
    `Choice::tiers` after a restart (so a restart within the 12 h never applies a shortening early; the collector
    computes `not_before` from its own clock, never from a pipe value); the last change as `changed_at_us` and `changed_by` (the caller's SID). Times are
    UTC microseconds. Example: `crates/perfy-collector/tests/golden/settings-file.toml`.
  - Reading at start: opened without following reparse points and refused when the name is a reparse point, a folder
    or a file with a second link (`perfy_win::fsobj::open_file`), then read through that handle. Rejected: more than
    4 KiB, invalid UTF-8 or TOML outside the subset, a table, an unknown or duplicate key, a missing required key or
    half of a pair, a choice code outside 1-7, a time before 2000-01-01 or after 2200-01-01, a stop or change time
    more than one day after the current time (a clock still wrong at boot is tolerated), a grace ending more than two
    days after it, a grace whose kept choice keeps nothing more than `retention`, a `changed_by` that is not a SID
    string. A missing file means the defaults, silently; a rejected file means the defaults, recording on and Keep
    summaries (RS-4), and the reason, redacted, in the `Settings` reply ([ipc.md](ipc.md) §6.3), the service log and the
    Windows event log (no store event). A rejection is all or nothing: a refused grace part never leaves the file's
    shorter choice in force without its grace, and Keep summaries keeps every tier at least as long as any choice but
    Keep everything; for that one (and a grace keeping it) the host runs the store with the longest history choice
    the store recorded (the newest `RetentionChange` and those of the last two days, 206b), and the first change
    saved after it turns that into a 12 h grace, so a rejected or unreadable file deletes nothing earlier than the
    file intended. Residual (DEC-193, TM-95): an older version without code 7, installed after an uninstall that
    kept the data, rejects such a file and prunes to its own defaults. One exception (plan review §3.2): a file refused
    only because the clock is more than a day behind its own `changed_at_us` (a reset real-time clock) is kept as of
    that time, with a warning in the logs, since RS-4's defaults would turn a stopped recording back on; later
    changes are validated, and dated, as of that time until the clock catches up (S6 review I3, accepted). A
    leftover `settings.toml.new` is removed and never read; one that cannot be removed is logged, and changes fail
    until it is gone.
  - Writing: validated by the reading rules, written to `settings.toml.new` (created new, never through a link),
    flushed and synced, then renamed over `settings.toml`. A failed write leaves the previous file and removes its
    `.new`; the request is answered with the error. The same settings always give the same bytes. Changes are
    applied one at a time under one lock, so reads and writes of the file never overlap (it is opened sharing reads
    only).
  - Use (plan step S6, `settings_control.rs`, `host.rs`): the host reads the file before its pipe serves agents and
    before its writer thread, runtime and broker client start; the writer takes the file's history size and grace,
    and a host whose file says stopped starts held. The pipe requests and the order of a stop and a start:
    [ipc.md](ipc.md) §6.2-§6.3; the store events: [storage.md](storage.md) §4. A replay console host is never held.
- Logs: own logger with levels, daily files, 14 files kept and a size cap; one record per line; every field escapes
  C0/C1 controls, bidi controls U+202A-202E and U+2066-2069, and CR/LF; user-profile paths redacted; panic hook. The
  collector writes to `C:\ProgramData\Perfy\logs`; the agent cannot write there and uses the per-user folder
  `%LOCALAPPDATA%\Perfy\logs` (§6); the UI writes no log file.
- Logger implemented (M3a.10): `perfy_model::log` (record `<UTC ms>Z <LEVEL> <key>: <message> k=v`, message and
  fields redacted and sanitized, levels from `[log] level` and applied on reload, at most 20 records per key and
  minute with a `suppressed=<n>` count, the last 64 records kept for a target added later) and `RotatingFile`
  (`<prefix>-<YYYYMMDD>-<nn>.log`, a new file each UTC day and at 4 MiB, 14 files kept, only names of that form
  deleted). The console host writes `<data-dir>\logs\perfy-collector-*.log` and shows warnings and errors on
  standard error; the runtime sink, the lifecycle records, the notification registrations, the pipe server (query
  pool, refused connections, error answers at debug level) and the writer thread's errors and disk-full transitions
  (read from its status every 5 s) go to it. `EventLog` is the interface of the `Perfy` source;
  `Logger::event` reports start, stop, fatal and configuration errors to it; the service reports them with
  `ReportEventW` when the source is registered (§3.1.1, M3b.6). A panic hook logs the panic before the default hook.
  The service's log files are opened without following reparse points (§3.1.1, M3b.6).

## 5. Development console host

```
perfy-collector.exe --console --data-dir <dir> [--pipe <name>] [--broker-pipe <name>]
                    [--source native|synthetic|none|replay:<trace>] [--replay-speed recorded|max]
                    [--record <trace> [--record-max-mb <n>]] [--lossless [--lossless-max-gb <n>]]
                    [--until <utc>] [--min-free-gb <n>] [--interval-s <n>] [--duration-s <n>] [--frame-target <pid>]
```

- Without `--pipe`, the environment variable `PERFY_PIPE` names the pipe, else the host serves none.
  `perfy-collector --help` describes every option.
- Runs non-elevated in the user session with the same service core as the SCM entry point. The SCM dispatcher is a
  thin adapter that maps control codes to runtime events ([sensors.md](sensors.md) §14).
- Pipe names must match `perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`; names starting with `Perfy.` are refused.
  Pipe owner and DACL: the creating user plus SYSTEM ([ipc.md](ipc.md) §5).
- The data directory is created, when it is missing, with the user's default ACL (`datadir.rs`); no owner-only DACL is
  built.
- Never registers services, Run values, scheduled tasks or event sources.
- Broker-backed providers report `Unavailable{BrokerNotRunning}` while a connected broker is absent or stopped;
  providers that need privileges report their reason code. The broker's sources have four absent cases
  ([ipc.md](ipc.md) §8, item 619): the service lists neither when the service manager says that the hardware sensors
  service is not installed, and both as `Unavailable{BrokerNotRunning}` "could not be queried" when that query fails;
  a console host lists both as `Unavailable{DisabledByConfig}` with `BROKER_NOT_CONNECTED` when started without
  `--broker-pipe`, and neither when started with a `--source` other than `native`.
- Lifecycle test commands arrive on stdin (`suspend`, `resume`, `preshutdown`, `session-change`); they are never
  exposed on a pipe. Under the SCM the service's controls send the same commands to the same host code (§3.1.1).
  `reload` reads `<data-dir>\config.toml` again, as PARAMCHANGE does
  for the service (§4, M3a.9). Power events come from `PowerRegisterSuspendResumeNotification`.
- The host loop (`host::run_with`, both hosts) waits for a command or for the next thing that is due: the
  publication of the provider statuses for the pipe (every 500 ms), the store check (5 s), the status line, the end
  of a timed run, the capture's watch (item 255; it slept 50 ms between two turns). A command (stop, suspend,
  reload) ends the wait at once. The console host also looks every 250 ms at what it can only poll (Ctrl+C, a
  replay's end; `Layout::stop_poll`); the service has no such flag and takes two turns a second.
  The collector's client of the broker (`perfy-broker-client`) waits parked between two connection attempts and
  while recording is stopped; a change of the recording switch and the client's stop unpark it.
- The console host starts no agent: development and tests start `perfy-agent --supervise --pipe <name>` in the same
  session.
- Every nextest end-to-end test uses it, with a random pipe name and a temporary data directory. Day-to-day work uses
  it; the installed service changes only through staged MSI runs (§7.7).
- Read-only queries without the runtime (M2a.C1): `perfy-collector query --data-dir <dir> series | now | stats |
  history <metric> [--entity <key>] [--minutes <n>] [--end <utc>]`. They open `perfy.db` with read-only flags next
  to a running host (WAL); `now` and `history` rebuild the writer's open block from the stage rows as
  `Writer::resume` does, so they see samples up to the last stage commit (5 s). The data directory must be an
  absolute path on a local drive and not a reparse point; queries never create it. Output: SI units with symbols
  (GiB/MiB for memory, GB/MB for storage, %, °C, W), decimal point, UTC times. M2a.32 adds `top [--minutes <n>]
  [--by cpu|memory|io] [--end <utc>]`: the 15 image names with the most CPU time, largest private bytes or I/O
  bytes over the range (instances, CPU share of every process's CPU time, mean logical processors busy, largest
  private bytes, I/O bytes), from the stored process rows ([storage.md](storage.md) §11; image names are printed
  through the `sanitize` module, at most 260 bytes), and `stats` shows the process blobs, bytes per
  process row and the raw and process MB per day. M2a.33: `history` labels each gap from the store events around
  it: `suspend`, `disk full`, `clock step`, or `no data` when nothing explains it. M7a.11 adds `advice [--end <utc>]`:
  the day-0 advice D1-D19 ([advisor.md](advisor.md) §11) from the last inventory snapshot, the inventory change
  events of 400 days, the stored memory, disk (model only, never the serial), network and power series, the System
  log's events of 30 days (source `eventlog`) and the classifier's NET episodes (`advice_cmd.rs` lists each input and
  its period), then the per-workload advice over the labels of the last 30 days. `timeline` lists the classifier's
  labels with the episodes and sessions of a range, `explain <utc>` recomputes one second's label from the stored
  data, and `compare` sets two windows of sessions or runs side by side.
- The host (M2a.C3, M2a.6): `perfy-collector --console --data-dir <dir>` opens or creates the database read-write,
  resumes the writer (stage-row replay), registers the sample groups of the `perfy_collect::groups` table (one per
  cadence period) and the series, and runs its own writer thread: frames from a bounded queue, a status answer, and maintenance at start
  and every 60 s (`Writer::seal_due(now)`, then `Writer::run_daily` when `jobs::is_due`). A status line follows
  every interval. Ctrl+C, Ctrl+Break, console close, logoff and shutdown (`perfy_win::console`) and the line `q` on
  stdin stop it: the runtime stops, then the writer commits the pending samples. `perfy-collector/src/runtime.rs` adapts
  the `perfy_collect` runtime (lanes, watchdog, assembler) to the store thread; `--source native` (default) runs
  the 16 native providers of `runtime.rs` `NATIVE` (a provider whose factory fails keeps an `Unavailable` status with
  its reason), `--source synthetic` two test series at 1 Hz, `--source none` the store only (tests). Each status line
  ends with the provider summary. The lifecycle commands on stdin (M2a.21): `suspend`, `resume`, `preshutdown` (stop
  path), `session-change` (prints which agent the console session has).
- Replay (M2a.42): `--source replay:<trace> [--replay-speed recorded|max]` plays a trace file through the replay
  providers ([sensors.md](sensors.md) §14), the runtime, the store and the pipe. Frames keep their recorded UTC
  ticks: the lanes and the store's maintenance run on a clock at the replayed time (recorded pace: UTC from the first
  trace tick, advancing with QPC; `max`: a manual clock moved from tick to tick once the lane is idle), series are
  registered at the first trace tick, and no suspend, resume or device notification of this machine reaches the
  runtime. The writer refuses ticks at or before its last one, so the host refuses a data directory holding data at
  or after the trace start (use a fresh one per replay). The host stops when the trace is played ("replay
  finished") and prints the frames replayed and skipped; with `--pipe` it keeps serving the pipe (the replayed store
  and the live ring's backlog) until stopped, for UI and pipe tests (M2a.46), and the online classifier's input ends
  with the trace's last second of the 1 s group, whatever id the trace gives that group (item 332): the last labels
  reach the live ring, and the analytics thread then has the writer commit them with the episodes and session they
  end, so that the pipe's store requests (Timeline, Sessions) show them while the pipe is served: the writer commits
  a stage row once 5 s of ticks are pending and no tick follows, so at maximum speed (no maintenance after the
  start) they would otherwise wait for the stop. A corrupt trace is an exit code 1 after the frames before the bad
  record.
- Recording (M2a.44): `--record <trace> [--record-max-mb <n>]` also writes the assembled frames (f64 values, before
  the store's quantisation) and their process rows to a new trace file (origin recorded, note `recorded by
  perfy-collector <version>, source <source>`), so that a real run can be replayed. The header holds the groups and
  series of the registration (store ids); samples of series registered later are left out and counted. Frames are
  written in (tick, group) order after a 5 s reordering window (a slow group's frame can close after the next 1 s
  frame); a frame later than that is dropped and counted. The file is created new (never overwritten, final component
  opened without following a reparse point, a parent folder that is a reparse point refused); the recording ends
  with a valid end record before the file would exceed the limit (default 1000 MB) and at the stop. The file is
  flushed every 10 s of trace time (M2c.7): a killed host leaves a file that streams every frame up to the last
  flush, then reports the missing end record. A rotating recording (used by `--lossless`) writes
  `<stem>-001.ptrace`, then `-002`, `-003`, ..., each with the same header, ending each file at the limit.
  Recordings go under the gitignored `target\captures\` by convention. Not yet: the owner-only DACL.
- Long unattended runs (M2c.8, `perfy-collector/src/capture.rs`): `--lossless [--lossless-max-gb <n>]` records
  every frame and its process rows (f64 values) to a rotating trace `<data-dir>\traces\capture-<start UTC>-NNN.ptrace`
  (256 MB per file) besides the store, and appends a `start`, `refused` or `stop` line per run to
  `<data-dir>\traces\runs.txt` (version, executable SHA-256, end time, first trace file; stop reason, uptime, data
  directory bytes). `--until <utc>` stops the host at that time; `--min-free-gb <n>` stops it when the data
  directory's volume has less free space for the user; `--lossless-max-gb` (default 20) stops it when the data
  directory (files one level deep) holds that much. The console host also stops when the file `<data-dir>\stop`
  appears (checked every second; the clean stop of a host without a console). Every host, the service too
  (R2-F02), holds `<data-dir>\perfy.lock` open without sharing, so a second host or `perfy-collector migrate` on
  the same data directory refuses to start. The same conditions
  are checked before anything runs: a planned end (stop file, end time) exits with code 0, a guard (free space,
  size) or a held lock with code 1, so a scheduled task that starts the host again cannot run past them.

## 6. Agent autostart and supervision

- The MSI writes one registry value under `HKLM\Software\Microsoft\Windows\CurrentVersion\Run`: the quoted installed
  `perfy-agent.exe` path followed by `--supervise`. The value is named `Perfy`; its text is fixed (no property
  reference).
- Consequences of a Run value: it starts at every user's logon, the shell may delay it, the command line is limited to
  260 characters, Windows does not restart a crashed process, and the user can disable it in Startup apps.
- `perfy-agent.exe --supervise` is a parent loop that starts the worker and restarts it with backoff after a crash. It
  needs no new privilege. Supervisor and worker exit at once if the token user is not a reader or if the token is
  elevated. A missing or unauthenticated pipe (service stopped, name squatted) only delays the connection
  ([ipc.md](ipc.md) §4). An access-denied open runs the start check again: the agent exits if it now fails, and
  otherwise retries after 60 s doubling to 10 min, since another account can hold the name with a DACL that leaves
  the reader out while the collector is down (SG3A-F01).
- One agent per session: mutex `Local\Perfy.Agent`. A second supervisor exits with code 4 (ALREADY_RUNNING), unless
  it was started with `--replace` (AGENT-UPGRADE, item 207: the UI's starts, made only while the service lists no
  agent in the session): it then posts `WM_CLOSE` to the supervisor window of the same class (`Perfy.Agent.Supervisor`
  for the service, `Perfy.Agent.Supervisor.<pipe>` for a console host) owned by the same user in the same session and
  not elevated (`perfy_win::window::user_windows`: the owner is held open and the window's owner checked again before
  the post), waits up to 10 s for the mutex and starts as usual, else exits 4 with the reason logged. Only a
  supervisor whose process has run 30 s or more is closed (review L3): a younger one is starting, for example the Run
  value's agent while a window opened at sign-in, and is left to connect; the new one exits 4 at once and the window
  waits for the service to list an agent. Every supervisor since M4a.1 stops on `WM_CLOSE`, so an agent left running
  by an upgrade gives way.
  The Run value and the restart registration keep `--supervise` alone.
- After an MSI upgrade or repair (SG3A-F07, SG3a decision D2, BC-185): Restart Manager closes both agent processes
  (exit 0). `perfy-agent` `supervisor::REGISTER_RESTART` (on since BC-185) registers the supervisor with
  `RegisterApplicationRestart` (after an update only: `RESTART_NO_CRASH`, `RESTART_NO_HANG`, `RESTART_NO_REBOOT`), so
  that Restart Manager starts it again with its own arguments at the end of the upgrade; it then starts its worker
  (test `os_restart_manager_starts_the_supervisor_again_after_closing_it`: an installer's Restart Manager session,
  same user, non-elevated). Until 0.1.123 it was off and the staged upgrade 0.1.113 to 0.1.123 left no agent running
  until the next sign-in. Restart Manager restarts only applications that ran as the signed-in user and not
  elevated; when the installer runs as the Administrator-protection account it did not restart the agent (seen after
  every staged upgrade, DEC-180), and the window starts it (below). A start as another account or elevated exits 5
  (`REFUSED`) at the start check, before any file is written (BC-191).
- Implemented (M4a.1, `crates/perfy-agent`): `main` restricts the DLL search, applies
  `perfy_win::process::AGENT_MITIGATIONS` and reads each back (failure: exit 1), then refuses an elevated token or
  an account that `HKLM\SOFTWARE\Perfy` `ReaderSid` does not list (the key read through one handle whose owner is
  SYSTEM or Administrators and that no other trustee may write): exit 5 (`REFUSED`; 3 until item 292 follow-up review
  I-8, the code of the C runtime's `abort` without fault reporting), never restarted. `--supervise` takes the
  mutex (another supervisor: exit 4), creates a hidden top-level window (`Perfy.Agent.Supervisor`) and starts
  `perfy-agent.exe --worker` from its own image path; worker exit 0 ends the supervisor, 5 ends it without restart,
  anything else (crash, kill, an `abort` with code 3 in a vendor library) restarts the worker after 1 s doubling to
  60 s (reset after a run of 60 s). The worker
  has its own window (`Perfy.Agent`) and connects to `Perfy.Agent.v1` after authenticating the server (owner
  `NT SERVICE\Perfy`, PID of the running service `Perfy`), retrying after 1 s doubling to 30 s; after an
  access-denied open it runs the start check again: exit 5 if it fails, else a retry after 60 s doubling to 10 min
  (a console-host target: 1 s doubling to 30 s). `WM_QUERYENDSESSION` is answered TRUE; `WM_ENDSESSION`,
  `ENDSESSION_CLOSEAPP` and `WM_CLOSE` stop both (the supervisor also closes its worker: `WM_CLOSE`, then a kill
  after 3 s), exit 0. The collector's `Shutdown{Stop}` makes the worker reconnect; `RecordingStopped` (#88, also sent
  in place of the `HelloAck` while recording is stopped, so a sign-in start loads no vendor library), `Maintenance`
  and `Duplicate` end it ([ipc.md](ipc.md) §7.2); the collector sends only `Stop` and `RecordingStopped`. After
  recording is turned on again, the window that turned it on starts the agent (RS-5, DEC-189); a start sent by any other
  pipe client (the CLI has no such command) leaves it to the next sign-in. `--pipe <console pipe>` targets a console
  host (mutex `Local\<pipe name>`, reader check by the pipe owner). Logs: standard error, and for the installed agent
  `%LOCALAPPDATA%\Perfy\logs\perfy-agent-*.log` and `perfy-agent-worker-*.log`, attached only once the start check
  passed: a refused start (exit 5) writes to standard error only and creates or touches no file (R9-F01, BC-191).
- Waits of the agent (item 255, P-F03, BC-2975): each source thread sleeps until its source's next due time
  (`Source::next_due`: input idle and the foreground every second, Game Mode 30 s, the displays 15 s, BitLocker and
  `.wslconfig` 10 min, the GPU at its read interval and module audit, the cooler every 100 ms while its interface is
  open and at its next open otherwise), never sooner than 100 ms after its last poll and never longer than 5 s (the
  clock is read again: a relative wait does not count the time the PC slept); a connection, the settings and the
  stop wake it at once. The periods and what each source reads are unchanged (DEC-216); before, every source thread
  woke every 100 ms. The worker's window waits for a message or the stop event without a time-out (it woke every
  100 ms), and the connection thread waits between connection attempts on the stop event (it looked every 50 ms).
  The connected session waits for a collector message, the stop event or a wake-up event that each source thread
  raises after it hands its messages over through its channel (it read the pipe with a 100 ms deadline); its
  deadlines are the heartbeat and, while a source is in a call, the moment that call would count as hung (every
  100 ms while a call reported hung has not returned, as before; a call that starts after a wait began is seen at
  the next turn, the heartbeat at the latest, so a hang is reported 30 to 35 s after it began). A call's length is
  its awake time (item 549, BC-2680): each look of the session adds the step since its previous look at that call,
  at most 6 s (`contain::AWAKE_STEP_MAX`, one second over the heartbeat that bounds the session's waits), and the
  next look comes at most that long after the last one. Between two connections the reconnection loop looks too, at
  the start of each wait and at least every heartbeat (`link::wait_between`): a hang found then is logged and told
  to the next connection at its first look, so the 30 to 35 s hold across a disconnection. `Instant` counts a sleep
  of the PC: before, a `poll()` frozen across a sleep was reported `Unavailable{Hung}` and logged at every wake,
  before the call returned; a sleep now counts one step. The cooler's 10 s without a status report are counted
  the same way, read by read, each step at most 1 s (`cooler::QUIET_STEP_MAX`). Without its wake-up event the
  session reads with the 100 ms deadline of before. The supervisor waits for its worker's process handle or the stop event
  (it looked every 100 ms), a restart delay ends on the stop event (it looked every 50 ms), and its window waits
  as the worker's does.
- One-shot commands, outside supervision (no start check, no pipe, no log file): `--probe-nvml <new file>`, the
  read-only NVML report ([sensors.md](sensors.md) §5.7), and `--preflight <new file>` (item 166,
  `crates/perfy-agent/src/preflight.rs`), run from the extracted package before installing. The preflight changes
  nothing and writes JSON `perfy-preflight/1`: the Windows build and product type; the token (elevated or not, the
  account class, whether the vendor loader would accept NVIDIA and AMD libraries by signer, with the reason when not);
  Perfy's verdict under its admin-only folder rule (`perfy_win::vendor::open_folder` and `check_folder`) on each
  folder a privileged part walks, with the check it feeds: the volume root and `C:\Program Files` (service image
  check, the ancestors of the fixed `C:\Program Files\Perfy\perfy-collector.exe`), `C:\ProgramData` (data folder
  check: the folder the data tree is created in; the service checks the tree's own descriptors), and for the vendor
  library loader System32, the Windows folder, their volume root, the Program Files folder HKLM names and
  `<Windows drive>:\ProgramData`; whether `nvml.dll` (System32, NVSMI) and the ADLX and ADL runtimes exist (no
  load); notes when Program Files or Windows is off `C:`; and `ok`, true when every folder passes. Each check
  fails on its own into its entry; no profile path or account SID is written (an `S-1-5-21-*` or `S-1-12-1-*` SID
  in a folder verdict becomes `<user account>`; well-known SIDs such as `S-1-5-32-545` stay). Exit 0 when the file is written, 1 when it
  cannot be (an existing file is never overwritten). It would have shown the 2026-11-08 Windows Server refusal of
  `C:\` (DEC-187) before the install.
- When `Status` reports `NoAgentInSession`, the UI offers to start the agent as the user. A window opened on the
  installed service starts it once by itself when its first status says so and the Run value is not turned off in
  Startup apps (DEC-180, `App::autostart_agent`).
- Shutdown: the agent exits cleanly on `WM_QUERYENDSESSION` / `WM_ENDSESSION`, on `ENDSESSION_CLOSEAPP` (Restart
  Manager) and on `WM_CLOSE`; the UI closes on `WM_CLOSE` and has no handler of its own for the end of the session.
- This replaces the planning-phase logon scheduled task (principal = reader SID, InteractiveToken, LeastPrivilege,
  ExecutionTimeLimit PT0S, Priority 4, RestartOnFailure PT1M × 999). Those task settings still apply to the M2c capture
  task ([storage.md](storage.md) §13). The MSI security research recommended the task, registered through
  `ITaskService`, because a Run value starts for every user; the approved decision is the Run value, and the table lint
  allows exactly one Run value (§7.8).

## 7. Installer (MSI)

### 7.1 Package

- `cargo xtask msi` builds `perfy-<version>-x64.msi` from a `--locked --offline` release build in a fresh target
  directory. From the first service install (M3b) on, every install, upgrade, repair and uninstall uses this MSI.
- Per-machine (`ALLUSERS=1`, no `MSIINSTALLPERUSER`), x64 (summary Template `x64;1033`), embedded cabinet, a new
  PackageCode per build, summary Security = 2, Word Count bit 0x8 clear.
- Directories: TARGETDIR, ProgramFiles64Folder, INSTALLFOLDER (`Perfy`), its subfolder PAWNIOFOLDER (`pawnio`, Broker
  feature) and ProgramMenuFolder only. One component per exe with the exe as KeyPath.
- One non-advertised Start-menu shortcut in the all-users ProgramMenuFolder, with no arguments; its component KeyPath
  is an HKMU registry value (HKLM for a per-machine install; passes ICE38 and ICE43).
- No per-user state: no HKCU or HKU rows, no per-user shortcut, no Startup-folder entry. Under Administrator protection
  the elevated installer runs as a separate system-managed admin account and sees that account's profile and HKCU.
- Absent tables: Class, ProgId, Extension, Verb, MIME, TypeLib, AppId, SelfReg, PublishComponent, Environment, IniFile,
  RemoveIniFile, MoveFile, DuplicateFile, ODBC*, MsiPatchCertificate, LockPermissions, MsiEmbeddedUI,
  MsiEmbeddedChainer and every build-tool extension table. No bootstrapper bundle, no merge modules, no extension or
  managed (DTF) custom actions. No MsiLogging and no REINSTALLMODE in the Property table.
- No formatted column contains `[%`, a per-user folder property (AppDataFolder, LocalAppDataFolder, TempFolder,
  StartupFolder, PersonalFolder, DesktopFolder, ProfilesFolder), `[SourceDir]`, `[OriginalDatabase]`, a
  `<domain\account>` lookup or a `C:\Users` path. During a repair started by a user these resolve from that user while
  the action runs as SYSTEM.
- LaunchConditions: Privileged, `NOT RollbackDisabled OR (Installed AND REMOVE~="ALL")`, `Installed OR` the minimum OS build (item
  211, D-06: a policy or an OS change never makes an installed Perfy impossible to remove); no VC runtime
  prerequisite (DEC-186). 486 (R475-F2 a, decided 2026-12-06): Windows Installer runs no commit custom action while
  rollback is disabled (Microsoft Learn, Commit Custom Actions), so `PerfyPurge` would be skipped; the error action
  `PerfyRefusePurgeWithoutRollback` (after InstallValidate, which may disable rollback itself when the disk has too
  little space for the rollback files, and before InstallInitialize, R475b-6; condition `REMOVE~="ALL" AND NOT
  UPGRADINGPRODUCTCODE AND PERFY_PURGE="1" AND RollbackDisabled`) refuses such a removal and says to remove Perfy
  without deleting its data and delete `C:\ProgramData\Perfy` by hand, or to clear the policy. A removal without the
  purge stays allowed; residual: `PerfyCommit` does not run either, so it leaves `HKLM\SOFTWARE\Perfy` with
  `RmsdkDir`, `PawnioDir` and the `Setup` journal (whose `unconfigure:reader-removed:` entry names the reader SID,
  readable by Users), as R475-F2 (a) found.
- No ARPNOMODIFY or ARPNOREPAIR since item 211 (D-05, DEC-194): Settings > Apps offers Modify (the maintenance
  dialog) and Control Panel Repair. They were never a security control: `msiexec /f` repairs either way.
- User interface (DEC-79, DEC-114, DEC-194): a small dialog set authored in the core schema (no WixUI, no
  extension), shown only when the package runs with the full UI (a double-clicked package, Modify in Settings >
  Apps). The staged steps pass all properties and run `/qn`: Windows Installer then skips the InstallUISequence,
  runs none of its setters, shows no dialog and fires no control event, so the dialogs change nothing for them
  (engine check: at UI level none every dialog action returns NoAction, `scripts/dev/msi-sdk-dialog.ps1`).
  - `PerfySetupDlg` (InstallUISequence, `NOT Installed`: a first install or the new product of a major upgrade), item
    211: "Install Perfy" or "Upgrade Perfy"; what Perfy adds; the check boxes Frame timing (checked when being
    installed or migrated) and Hardware sensors service ("runs as SYSTEM and only reads sensors"; shown when a
    prerequisite is found or the broker is kept, checked by default on a first install when found, DQ-1); what was
    found (the SDK, on an AMD CPU only; PawnIO); on an AMD CPU without the SDK what it adds and the download link (the
    plain address in its place when the window runs elevated, item 216); one reader text. 485 (R475-F6, decided
    2026-12-06, option A): on a first install the page says that recorded data an earlier installation left in
    `C:\ProgramData\Perfy`, if any, is kept for the reader above, and offers the box Start empty
    (`PERFY_START_EMPTY`, secure, unchecked; with no earlier data it changes nothing). R475b-3 (2026-12-06): shown on
    every first install, worded for the case; the directory search that showed them only when the folder existed
    (`PERFY_EARLIER_DATA`) is gone, because AppSearch also runs in InstallExecuteSequence as LocalSystem and a
    directory search follows links, so a symbolic link planted there could make LocalSystem authenticate to a remote
    host (TM-100); the lint refuses a search under a folder a user can create in. `SetPerfyConfigure` passes the box
    as `fresh=`, and `PerfyConfigure` then sets
    the earlier tree aside as a quarantine does (renamed `Perfy.quarantine-<UTC>-<hex>`, untouched, journaled so the
    rollback renames it back) before creating a fresh tree; unchecked, the data is reused as before. The dialog is 44
    units taller than the others for these two lines. Every text fits its control at every display scale (lint rule
    `text_fit`, item 216). Install publishes the boxes as feature states
    (AddLocal or Remove of FrameTiming and of Broker; Broker is added only while its box is shown), then EndDialog.
    Install is
    enabled for the signed-in user (`PERFY_UI_READER`), for a `READER_SID` given by an elevated command line, or for
    an upgrade of an installed Perfy (`WIX_UPGRADE_DETECTED`), opened from any folder (§7.5); no vendor or
    optional-component condition decides it (lint `scenarios`). Cancel ends the run.
  - `PerfyMaintenanceDlg` (`Installed AND NOT REMOVE AND NOT REINSTALL AND NOT ADDLOCAL`: Modify, or the installed
    package opened again), item 211 (D-05): Change components (the two boxes against the installed states, then
    `PERFY_RECONFIGURE=1`, so the feature custom actions run), Repair (`ReinstallMode amus`, `Reinstall ALL`: files,
    registry values, shortcut and services; no Perfy custom action runs, DQ-3), Remove Perfy (the property `REMOVE` set
    to `ALL`, with the check box `PERFY_PURGE` for the data; 733: the event `Remove` with `ALL`, used up to 0.3.485,
    sends the names of the features instead, and `PerfyRefuseCoreRemoval` ended every removal from this page; the lint
    refuses it). The exit page says what was done. 211c (MSI-T25): where User Account Control is off, the
    package refuses every change of a user who is not an administrator (`AdminUser` unset;
    `PerfyRefuseStandardUserChange`, §7.3). For that user Change components, its two boxes, Repair (735), the data box
    and Remove (R475-F9) are disabled, and the intro says to sign in with an administrator account and to choose
    Modify there: Windows asks nobody for an approval on such a PC, so Change components in Perfy's window opens
    the same page without administrator rights (measured, 735). Where User Account Control is on, Windows Installer sets
    `AdminUser` in this client for every user (measured, 716): every choice is offered, and Windows asks for an
    administrator's approval.
  - User-interface setters (type 51, client-side, after MigrateFeatureStates, before the dialogs; no code):
    `PERFY_SENSORS_FOUND` (the SDK on an AMD CPU, or PawnIO), `PERFY_UI_READER` (`[UserSID]`, see §7.3),
    `PERFY_UI_FRAMETIMING` and `PERFY_UI_SENSORS` (the setup dialog's boxes), `PERFY_UI_CHANGE_FRAMETIMING` and
    `PERFY_UI_CHANGE_SENSORS` (the maintenance dialog's boxes, the installed states) and `PERFY_UI_BUTTON` ("Upgrade"
    instead of "Install" over an installed Perfy).
  - Detection: AppSearch, read-only: `Platform.dll` and `Device.dll` in the literal SDK folder, depth 0
    (`PERFY_RMSDK_PLATFORM`, `PERFY_RMSDK_DEVICE`); item 211: `VendorIdentifier` of processor 0
    (`PERFY_CPU_VENDOR`), `PawnIOLib.dll` in `C:\Program Files\PawnIO` (`PERFY_PAWNIO`), `TypeOfAdminApprovalMode`
    (`PERFY_ADMIN_APPROVAL`, `#2` = Administrator protection). They choose the dialogs' texts and the boxes'
    defaults; in the execute sequence only `SetPerfyRmsdkDefault` (the vendor) and `SetPerfyPawnioDefault` (PawnIO)
    read them (lint). The signature, ACL, version and driver checks stay with the broker's verified loader and
    `doctor`.
  - Download page: the Windows Installer 5.0 Hyperlink control with the fixed address
    `https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html` as literal text (no property). Windows Installer
    opens it in the user-interface process, which runs as the interactive user; no custom action, no `perfy_setup.dll`
    change and no execute-sequence code is involved. The link is hidden when that process runs elevated
    (`MsiRunningElevated`, for example msiexec started from an elevated window); the plain-text address stays.
    DEC-79 says "button": a push button would need an immediate custom action (an EXE action, type 34 or 50, or a
    `ShellExecuteW` export added to the SYSTEM-loaded DLL, whose import allow-list excludes `shell32`); the Hyperlink
    control keeps the custom-action table unchanged.
  - Standard dialogs: progress (ActionText, SetProgress), exit (one text per outcome, D-14), user exit, fatal error
    ("Perfy setup stopped", no rollback claim, D-07), the engine's error dialog (`ErrorDialog`), FilesInUse and
    MsiRMFilesInUse. The control events are exactly the lint's list: EndDialog; on Install and Change the feature
    states of FrameTiming and Broker (never Core); on Change `PERFY_RECONFIGURE`; on Repair ReinstallMode and
    Reinstall ALL; on Remove the property `REMOVE` (733); on those three buttons `PERFY_UI_ACTION`;
    `RMShutdownAndRestart` (argument 0) published before the EndDialog of MsiRMFilesInUse's "Close and continue"
    button; every button with several events orders them, EndDialog last. No edit field, radio group or feature tree; the check boxes bind only
    `PERFY_UI_FRAMETIMING`, `PERFY_UI_SENSORS`, `PERFY_UI_CHANGE_FRAMETIMING`, `PERFY_UI_CHANGE_SENSORS`,
    `PERFY_START_EMPTY` and `PERFY_PURGE` (the lint checks all of this). MsiRMFilesInUse (AGENT-UPGRADE, item 207,
    R13-F01): in a full-UI run, when Restart Manager is not disabled, Windows Installer shows it instead of FilesInUse
    with the applications that hold files to be replaced, the agent among them; Close and continue closes them through
    Restart Manager before the files are replaced (`MSIRMSHUTDOWN` 1: those that do not respond are ended, 211b),
    Exit cancels. Close and continue also sets `PERFY_RM_TRIED`: when the engine shows the dialog again (a close
    that failed), it says so and offers Exit only, so it never loops. Without it (0.1.958 and earlier) a double-clicked
    upgrade fell back to FilesInUse, which closes nothing, and the old agent kept running (seen 2026-11-10). `/qn`
    runs always close applications through Restart Manager (§7.6). Microsoft documents that Restart Manager does not
    close applications in another user's session: such an agent gives way to the next `--replace` start of its own
    user's Perfy window (§6), or ends at that user's sign-out. Message 1611 (item 237): under Administrator
    protection the elevated installer runs as a separate account, whose Restart Manager refuses the user's window and
    agent ("Application SID does not match Conductor SID", event 10010) while the client's Restart Manager, running as
    the user, closes and later restarts them; the engine then shows 1611 although nothing is left open (0.2.1 and
    0.2.2 upgrades, verbose log: no file replaced at restart, status 0). The package's Error table words only this
    message (lint rule `error_messages`, exact text, measured in ErrorText), in plain words: some programs could not
    be closed; OK continues and Windows may replace some of Perfy's files only at the next restart; Cancel keeps the
    installed version (a first wording that explained Administrator protection was found unclear).

### 7.2 Features

| Feature | Contents | Default |
|---|---|---|
| Core | collector service `Perfy`, agent and Run value, UI, Start-menu shortcut, event source, 558 membership | always; cannot be absent or advertised |
| FrameTiming | PresentMon console exe 2.6.0 (2.5.1 until item 357, 2026-11-19) and its MIT licence text (M8.7), 559 membership | on; removing the feature is the PresentMon opt-out; DD2 decided (DEC-96): the user's own 559 membership is removed by a staged step once PresentMon works in the service |
| Broker ("Hardware sensors service") | `PerfyBroker` service and helpers, the pinned PawnIO modules | off unless selected: the setup's check box (shown and checked by default when the SDK on an AMD CPU or PawnIO is found, DEC-194), Modify's Change, or an administrator's `ADDLOCAL=...,Broker` (the staged `msi-upgrade` steps, [docs/install.md](../install.md) §4). Since item 211 (D-03) it installs without the SDK: `RMSDK_DIR` is optional like `PAWNIO_DIR`, and without a command-line value the package passes the pinned SDK folder on an AMD CPU and the pinned PawnIO folder when PawnIO is installed (`SetPerfyRmsdkDefault`, `SetPerfyPawnioDefault`); `PerfyBrokerOn` accepts only the pinned folders. A component that is missing is reported in the broker's source statuses (the window's Components page) |

- Feature changes are Modify's Change (DEC-194) or admin runs with `ADDLOCAL=` / `REMOVE=` and
  `PERFY_RECONFIGURE=1` (§7.3).
  `MigrateFeatures=yes` keeps feature states across major upgrades that give no `ADDLOCAL`: a double-clicked upgrade
  (DEC-114) gets exactly the installed Core, FrameTiming and Broker from MigrateFeatureStates, the rule the staged
  steps apply by naming every installed feature (FrameTiming kept, DEC-106 D3; Broker kept, SG3B-F15), with the
  stored `RmsdkDir` and `PawnioDir` (empty properties, §7.3). An explicit `ADDLOCAL` sets `Preselected`, and the
  engine then migrates nothing. Engine-evaluated for the four FrameTiming and Broker combinations (M3b.19,
  [../dev/msi-tests.md](../dev/msi-tests.md) §5). Custom-action conditions use feature states (valid
  after CostFinalize): `&Broker=3` (being installed), `&FrameTiming=2` (being removed), `!Broker=3` (installed).
- `FILEADDLOCAL`, `FILEADDSOURCE` and `INSTALLLEVEL` are restricted public properties that a standard user may pass,
  and maintenance of a per-machine product runs elevated. Microsoft does not document whether the engine lets a
  standard user add an optional feature (and so the LocalSystem broker or the 559 membership); it does where User
  Account Control is off (MSI-T25, Sandbox run of 0.1.981), and it did where it is on through a removal that added
  the feature (MSI-T25 of 0.3.485), so the package refuses the change itself (`PerfyRefuseStandardUserChange`,
  `PerfyRefuseMixedRemoval` and `PerfyRefuseUnreconfiguredChange`, §7.3, §7.10). The MSI security research recommended one non-optional feature plus
  a separate `perfy-broker.msi`; the approved design keeps three features. MSI-T9 (standard-user FILEADDLOCAL,
  ADDLOCAL=ALL, TRANSFORMS and PATCH attempts change nothing) is scripted; its state is in
  [../dev/msi-tests.md](../dev/msi-tests.md).

### 7.3 Properties

| Property | Meaning | Rules |
|---|---|---|
| `READER_SID` | the reader account | required on first install unless the client gave `PERFY_UI_READER`; a staged step passes the SID printed from the user's non-elevated session, because under Administrator protection an elevated client's `UserSID` and `LogonUser` name the system-managed admin account; never defaulted from them on the server or in an elevated client under Administrator protection |
| `PERFY_UI_READER` | the signed-in user who starts a double-clicked first install (item 211, D-02, DEC-194) | Secure (the only secure property that carries an account); set only by the user-interface setter `SetPerfyUiReader` from the non-elevated client's `UserSID` (a local, domain, Microsoft or Entra account), or from an elevated client without Administrator protection and without `READER_SID`; copied into `READER_SID` on the server by `SetPerfyReaderFromUi` only on a first install whose command line gave none and only when it equals the server's `UserSID` (211b L1: a command-line value naming another account is ignored, and the install then fails for want of a reader); the page names the account (`[LogonUser]`) only in a non-elevated client; then validated by `PerfyConfigure` as any reader. A command-line value has effect only on a first install, which needs an administrator's approval. Read in no maintenance run (lint `ui_reader`) |
| `RMSDK_DIR` | `bin` folder of the user-installed public Ryzen Master Monitoring SDK | Broker feature; optional (item 211, D-03): empty keeps the stored value, and empty with nothing stored leaves the SDK not configured; without a command-line value the package passes the pinned folder on an AMD CPU (`SetPerfyRmsdkDefault`); `PerfyBrokerOn` accepts only the folder pinned for the allow-listed SDK build (`C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin`, `setup/plan.rs` `RMSDK_DIR`, equal to the `SdkDir` pin of `rm-probe.ps1`) and fails the install otherwise; verified again by the vendor loader at every use |
| `PAWNIO_DIR` | PawnIO installation folder | Broker feature, optional (M9.12, DEC-105); `PerfyBrokerOn` accepts only the pinned folder `C:\Program Files\PawnIO` (`setup/plan.rs` `PAWNIO_DIR`) and writes `PawnioDir`; empty keeps a stored pinned value; empty with nothing stored leaves PawnIO off; verified again by the vendor loader at every helper start. The Broker feature also installs the three pinned PawnIO modules and their LGPL text into `C:\Program Files\Perfy\pawnio\` |
| `PERFY_RECONFIGURE` | `1` = admin feature change | required by every maintenance-time custom action; set by Modify's Change; Secure since item 211 (DQ-2, DEC-194); refused in maintenance unless `AdminUser` (`PerfyRefuseStandardUserChange`, 211c) |
| `PERFY_PURGE` | `1` = uninstall also deletes `C:\ProgramData\Perfy` | real uninstall only (the tooling research named it `PURGE_DATA`); the check box of Modify's Remove; Secure since item 211, refused in maintenance unless `AdminUser` (211c) |
| `PERFY_START_EMPTY` | `1` = a first install sets an earlier data tree aside instead of reusing it (485, §4) | the check box Start empty of the setup dialog, or a staged install's command line; Secure; passed to `PerfyConfigure` as `fresh=`, which runs only when `NOT Installed` |

- READER_SID validation (custom action): matches `^S-1-5-21-\d+-\d+-\d+-\d+$` or, for a Microsoft Entra ID account
  (item 211, D-08), `^S-1-12-1-\d+-\d+-\d+-\d+$`, each part a canonical 32-bit number; resolves with `LookupAccountSidW` to
  SidTypeUser, has a ProfileList entry, and is not S-1-5-18, S-1-5-19, S-1-5-20 or any S-1-5-80-*, S-1-5-90-* or
  S-1-5-96-* SID. The resolved account name is logged. A non-empty READER_SID sets exactly that reader (`ReaderSid` as one
  `REG_SZ`, whatever was stored, a list included; DEC-113); lists survive only upgrades without READER_SID, which
  keep the stored value as it is (its non-blank entries, trimmed, are the readers checked). R475-F5 (2026-12-06):
  a stored reader is checked as the collector reads it (`jobs::check_stored_reader`): the shape, and a SID that
  resolves must be a user account; a SID that does not resolve (a deleted account, a domain or Entra account while
  offline), a failed lookup and a missing profile are logged as warnings and the reader is kept. Before, the full
  validation failed such an upgrade with 1603, and the setup window offers no other reader on an upgrade.
  R475b-1 (2026-12-06): every entry of a kept list is checked so (`jobs::check_stored_readers`: at least one, at most
  4, none twice, each through `check_stored_reader`), as the collector reads the whole list; and a stored value is
  kept only from a key whose owner and DACL pass the collector's writer check (owner SYSTEM or Administrators, no
  other trustee with a write right), read through the same handle as the value before `configure` sets the key's
  DACL again. A key another trustee could write fails the upgrade before any change and asks for READER_SID, which
  sets the reader and the key's DACL.
- `READER_SID`, `RMSDK_DIR` and `PAWNIO_DIR` are never Secure. An elevated first install passes all public properties to
  the server anyway; during later maintenance a standard user cannot pass them (the log must show "Ignoring disallowed
  property", MSI-T7). The MSI tooling research proposed `Secure='yes'` for READER_SID; the security research's rule is
  applied instead. Items 211 (DEC-194) and 485 make `PERFY_UI_READER`, `PERFY_RECONFIGURE`, `PERFY_PURGE` and
  `PERFY_START_EMPTY` Secure, so that the non-elevated client of a double-click or of Modify passes them:
  SecureCustomProperties is `PERFY_PURGE;PERFY_RECONFIGURE;PERFY_START_EMPTY;PERFY_UI_READER` and the two upgrade
  ActionProperty names.
- **A standard user's maintenance** (211c, 214, 716; measured in Windows Sandbox, MSI-T25). Windows Installer runs the
  maintenance of this per-machine product elevated for a standard user too. What stops a change depends on User
  Account Control:
  - **Off** (`EnableLUA` 0, the state a Windows Sandbox starts with): `AdminUser` is unset for a standard user. MSI-T25
    of 0.1.981 added the broker and removed Frame timing as the standard account. The error action
    `PerfyRefuseStandardUserChange` (type 19, between CostFinalize and `PerfyRefuseUnreconfiguredChange`, condition
    `Installed AND NOT AdminUser AND (PERFY_RECONFIGURE OR PERFY_PURGE OR` any feature whose action state differs from
    its installed state`)`) ends such a run and says to sign in with an administrator account (735; up to 0.3.485 it
    named Change components in Perfy's window, whose request for an approval asks nobody there). It ends a repair too:
    the action state of a reinstalled feature is 5 (§7.10).
  - **On** (Windows' default): the engine sets `AdminUser` in the server for every maintenance of a per-machine
    product, whoever starts it, so that guard never acts. The engine asks for an administrator itself when a run
    removes the product or schedules one of Perfy's elevated actions, and ends a silent run with error 1730 (exit code
    1603). A run that does neither goes on without a question: a repair, and, up to 0.3.485, `REMOVE=ALL` with
    `UPGRADINGPRODUCTCODE` (no Perfy action runs) and a property the engine evaluates after REMOVE (`REINSTALL`,
    `ADDSOURCE`, `ADDDEFAULT`, `FILEADDLOCAL`). MSI-T25 of 0.3.485 removed Core and Frame timing and installed the
    LocalSystem broker that way as the standard account. The error action `PerfyRefuseMixedRemoval` (716) ends it: a
    run with `REMOVE=ALL` must set every installed feature absent, for every user, since `AdminUser` tells nobody apart
    there.
  - No run is left out as the old product's removal in an upgrade (716). A client passes `UPGRADINGPRODUCTCODE` and
    `REMOVE=ALL` too (BC-2935), and the nested removal has `AdminUser` in every upgrade measured: by an administrator,
    with elevation, without it and under Administrator protection, by SYSTEM, and by a standard user who gives an
    administrator's password (MSI-T19, MSI-T29,
    [the review of 716](../security/audits/R716-review-2027-01-01.md)). Up to 0.3.485 the guard left that command line
    out; the engine refused a standard user's plain removal in that form with error 1730, with User Account Control on
    or off, so it removed nothing.
  - `AdminUser`, not `Privileged` or `MsiTrueAdminUser`: `Privileged` is set for a standard user's maintenance in both
    states. `MsiTrueAdminUser` is unset in the runs that a standard user starts with an administrator's password and in
    those that an administrator starts without elevation, upgrades included, so a condition on it would end them.
    `MSIUSEREALADMINDETECTION` is not set (it would read a non-elevated administrator as no administrator). ICE86
    (AdminUser used) is accepted with this reason.
  - Residual: where User Account Control is on, a standard user's `PERFY_RECONFIGURE=1` with a feature change is ended
    by the engine alone. Where an administrator's policy switches that protection off (`DisableLUAInRepair`, or
    Perfy's product code in `SecureRepairWhitelist`), the run added the broker and removed Frame timing without a
    question (measured, 716); a Windows without the updates that brought the protection does the same *(inferred)*.
    No condition tells that run from one an administrator approved: both have the same properties.
  - The two properties stay Secure: an administrator's run needs them, and a repair runs no Perfy custom action
    whatever they hold (every condition excludes REINSTALL).
- None of these properties appears in a table that a repair re-applies (Registry, MsiLockPermissionsEx, ServiceInstall
  Arguments). The custom action writes them to `HKLM\SOFTWARE\Perfy`; the remember-property pattern through a Registry
  row is not used.

### 7.4 Native tables and custom actions

| Need | Mechanism |
|---|---|
| Service `Perfy` | ServiceInstall: StartName `NT SERVICE\Perfy`, no password (CreateService requires NULL for virtual accounts), SERVICE_WIN32_OWN_PROCESS (0x10), auto start, ErrorControl normal + Vital, Arguments `--service` (DEC-82); component KeyPath = `perfy-collector.exe` |
| Service `PerfyBroker` | ServiceInstall, LocalSystem, in the Broker feature |
| Stop, start, delete | ServiceControl: stop on install and uninstall, start on install, delete on uninstall, Wait = yes (the row is required for deletion at uninstall) |
| SID type, required privileges, preshutdown | MsiServiceConfig (applied by MsiConfigureServices between InstallServices and StartServices): type 5 = 1 (unrestricted), type 6 = SeChangeNotifyPrivilege, type 7 = 10000 ms, type 4 = 1 (failure-actions flag), Event = install and reinstall |
| Failure actions (restart 5/30/60 s, reset 86 400 s) | custom action with `ChangeServiceConfig2W` (see below) |
| Service DACL | MsiLockPermissionsEx on each ServiceInstall row, SDDL of §3.1 with literal SIDs only; no LockPermissions table |
| Event source | Registry rows under HKLM (key removed on uninstall), `EventMessageFile`, `TypesSupported` = 7 |
| Agent autostart | Registry row: the HKLM Run value of §6 |
| Shortcut, icon, upgrade, features | Shortcut, Icon (`perfy.ico`, also `ARPPRODUCTICON`; M5.9), MajorUpgrade (§7.6), Feature tables |
| Group memberships, ProgramData, purge, READER_SID | custom actions |

Custom actions (one first-party Rust DLL):

- Approved jobs: group memberships by SID (558 always; 559 with FrameTiming; service restart when a membership changes
  on a running service), ProgramData creation, verification and quarantine (§4), purge. Added from the research:
  failure actions through `ChangeServiceConfig2W` (restart 5 s / 30 s / 60 s, reset 86 400 s, non-crash flag),
  because Microsoft documents MsiServiceConfigFailureActions as not working as expected; READER_SID validation; writing
  READER_SID, RMSDK_DIR and PAWNIO_DIR to `HKLM\SOFTWARE\Perfy`; read-back of every service setting with
  `QueryServiceConfig2W`, where any mismatch fails the install.
- Execution: deferred without impersonation, sequenced only in InstallExecuteSequence after MsiConfigureServices and
  before StartServices; uninstall jobs run before DeleteServices and RemoveFiles (memberships are removed by SID before
  the service is deleted). Each deferred action has a rollback twin sequenced before
  it that undoes only what this transaction journaled in `HKLM\SOFTWARE\Perfy\Setup`; a commit action clears the
  journal. One rollback action has no deferred action: `PerfyServicesRollback` (732), right after StopServices, gives a
  deleted service its settings back (§7.6). Purge runs only as a commit action. READER_SID validation is the first step of the deferred
  `PerfyConfigure` (§7.10, choice 1). Data reaches deferred actions only through CustomActionData (type-51 setters).
- Conditions (never on repair):

  | Action group | Condition |
  |---|---|
  | configure (first install, including the new product of a major upgrade) | `NOT Installed` |
  | reconfigure (admin feature change) | `Installed AND PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL"`, combined with the feature states (`&FrameTiming=3` / `&FrameTiming=2`, `&Broker=3` / `&Broker=2`) |
  | unconfigure (real uninstall) | `REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE` |
  | purge (commit) | unconfigure condition `AND PERFY_PURGE="1"` |

  No Perfy custom action runs on `REINSTALL=ALL`, on maintenance carrying only secure properties, or on the uninstall
  of the old product during a major upgrade that succeeds. That uninstall schedules one rollback action,
  `PerfyServicesRollback` (732), which runs only when the upgrade fails.
- Code rules: reads only CustomActionData and `MsiGetMode`; no environment variables, current directory, relative paths
  or temporary folders; starts no process; shows no window or message box; never touches user profiles, `%TEMP%`,
  `C:\Windows\Temp` or `C:\Users\Public`; compares CustomActionData with the fixed canonical paths and fails if it
  differs (§7.10, choice 4);
  never loads a DLL by bare name; no COM (the Run value removed the scheduled task); logs only through
  `MsiProcessMessage`; idempotent; `catch_unwind` at every export, returning 1603 (ERROR_INSTALL_FAILURE) on any error;
  CustomActionData and SID parsers fuzzed with ≥ 10^6 cases.
- Binary rules: static CRT; `cargo xtask msi` requires CFG, CETCOMPAT, ASLR and NX, exports exactly the entry points,
  and allows imports only from kernel32, ntdll, bcryptprimitives, advapi32, msi, netapi32 and the API sets
  `api-ms-win-core-*` and `api-ms-win-crt-*` (never user32, gdi32, shell32, ole32 or a network DLL); it also refuses
  imported functions that start a process, open a window or a temporary folder, or change the library search
  (`SETUP_DENIED_FUNCTIONS`). A source-scan test of the setup sources (`sources_use_no_forbidden_api`) refuses
  `std::process`, `env::var`, `temp_dir`, `current_dir`, CreateProcess, ShellExecute, WinExec, LoadLibrary and
  MessageBox.
- The DLL is a Binary-table DLL (type 1; deferred 3073, rollback 3329, commit 3585) that Windows Installer extracts
  under the admin-only `C:\Windows\Installer\` (§9 item 1).

### 7.5 Repair attack surface

- Any standard user can start a repair of a per-machine product (`msiexec /fa <cached package or ProductCode>`; where
  User Account Control is off, `PerfyRefuseStandardUserChange` ends it, §7.3); the
  cached packages under `C:\Windows\Installer` are readable by Everyone. During a repair the execute script runs as
  SYSTEM: standard actions plus every deferred no-impersonate custom action. Published abuse classes: windows of
  SYSTEM child processes (CVE-2023-26078, CVE-2024-38014), SYSTEM custom actions loading code from user-writable
  folders (CVE-2023-26077, CVE-2023-6080), and paths built from the repairing user's environment.
- Perfy's controls: no table carries user-influenced data; custom actions are conditioned out of repair and non-admin
  maintenance (§7.4); `READER_SID`, `RMSDK_DIR` and `PAWNIO_DIR` are never Secure, and the four secure properties
  (`PERFY_PURGE`, `PERFY_RECONFIGURE`, `PERFY_START_EMPTY`, `PERFY_UI_READER`, §7.3) do nothing in a repair (no Perfy
  custom action runs with `REINSTALL`); in a non-admin maintenance run the first two are refused
  (`PerfyRefuseStandardUserChange`, or the engine where User Account Control is on, §7.3) and the last two are not read; custom actions open no window and use no temporary
  folder.
- Operating-system layers, not relied upon: MS14-049 secure repair (hash of the install source checked before a
  repair); since the servicing of 2025-10-28, an elevated custom action that executes during a repair needs admin
  authorization (CVE-2025-50173). By default, no Windows Installer policy key exists (AlwaysInstallElevated
  absent).
- Test oracle (MSI-T6): a standard user's `msiexec /fa {ProductCode} /qn` exits 0 without a UAC prompt, the verbose log
  shows no Perfy custom action, MsiInstaller event 11728 is logged, and configuration, ACLs and service settings are
  unchanged. Variants: `REINSTALLMODE=vamus` with the source present (files identical); source deleted (error 1612);
  a modified package at the re-created source path (repair refused, no file changed).
- Repair source: staged packages run from the admin-only staging folder; a double-clicked upgrade (DEC-114, DEC-115)
  runs from whatever folder the user opened it from. After the 7-day staging cleanup, or once the user deletes the
  double-clicked package, repairs that would need the source fail with 1612, the intended fail-closed state. A
  permanent admin-only package cache was the alternative (§9 item 8).
- Repair source of a double-clicked upgrade (DEC-114, DEC-115, BC-270; M3b.17 added a guard, M3b.20 removed it).
  Analysis, from Microsoft's documentation and measurements on this machine:
  - Windows Installer adds the last successfully used source to the product's source list; by default that is the
    location the package was first installed from (`SourceDir`), and when it needs the source it searches the most
    recently used location first ([Source Resiliency](https://learn.microsoft.com/en-us/windows/win32/msi/source-resiliency)).
    Measured: `LastUsedSource` of 0.1.123 is `n;1;C:\ProgramData\PerfyAdmin-<UTC>-<hex>\bundle\payload\`.
    A double-clicked package in `target\msi\` or Downloads would register that user-writable folder.
  - Windows Installer 5.0 keeps the embedded cabinets when it caches the package
    ([Cabinet Files](https://learn.microsoft.com/en-us/windows/win32/msi/cabinet-files)). Measured: the cached package
    of 0.1.123 in `C:\Windows\Installer\` holds the stream `cab1.cab` (6 798 258 bytes) and every File row; on
    2026-10-06 (M3b.20) the cached package of 0.1.134 holds `cab1.cab` (7 212 678 bytes), its one Media
    row names the embedded `#cab1.cab`, and it has all 10 File rows. Perfy
    embeds its only cabinet (`EmbedCab`, lint `embedded_cabinets`), so the source folder contributes nothing but the
    `.msi` itself. Microsoft does not document which repairs take the files from the cached cabinet and which resolve
    the registered source, so Perfy treats the registered folder as read, as SYSTEM, by any repair or missing-file
    resolution. Perfy has no advertised shortcut, COM, PublishComponent or extension registration, so no application
    start triggers a resiliency check by itself; an explicit `msiexec /f` (any user, §7.5) does.
  - The source list cannot be narrowed from the package: `SOURCELIST` is appended after the default source and read
    only on a first install ([SOURCELIST](https://learn.microsoft.com/en-us/windows/win32/msi/sourcelist)); the
    `DISABLEMEDIA` property and the DisableMedia and SearchOrder policies concern media sources and the search order,
    not a local folder ([DisableMedia](https://learn.microsoft.com/en-us/windows/win32/msi/disablemedia)). Clearing
    the list after the install needs the `MsiSourceList*` functions in a custom action: new SYSTEM-side DLL code,
    not taken.
  - MS14-049 (CVE-2014-1814) changed "the way that the Windows Installer service handles installation and repair
    scenarios" ([bulletin](https://learn.microsoft.com/en-us/security-updates/securitybulletins/2014/ms14-049)); since
    then a reinstall can show a UAC prompt, and the SecureRepairPolicy and SecureRepairWhitelist policies opt products
    out ([KB2918614](https://support.microsoft.com/en-us/help/2918614/ms14-049-description-of-the-security-update-for-windows-installer-serv)). Microsoft does not document what the check
    compares, so it stays a second layer.
  - Conclusion (DEC-115, decided 2026-10-06; it reverses the guard of DEC-114 item 2): a
    double-clicked upgrade runs from any folder. Perfy embeds its only cabinet, so the cached package in
    `%WINDIR%\Installer` is complete (`cab1.cab` measured above); no Perfy custom action runs on repair (§7.4: lint
    `every_custom_action_condition_excludes_repair`, the repair rows of `scripts/dev/msi-truth-table.ps1`), so no
    Perfy code reads the registered source folder; what remains is Windows Installer's own handling of the source.
    The type 19 action `PerfyRefuseUserWritableSource` of M3b.17, which ended such an upgrade unless
    `OriginalDatabase` started with `C:\Program Files\Perfy Setup\`, and the dialog's matching text and Install
    condition were removed in M3b.20. The lint refuses the guard's return, an Install condition other than
    `PERFY_UI_READER OR (READER_SID AND MsiRunningElevated) OR WIX_UPGRADE_DETECTED` (item 211; `READER_SID OR
    WIX_UPGRADE_DETECTED` from M3b.20 to item 211) and any custom action that would run on repair
    (`a_double_clicked_upgrade_runs_from_any_folder`); the reviewed golden tables name `OriginalDatabase` nowhere.
  - Residual risk (accepted, AR12; threat TM-84): an undocumented repair path of Windows Installer that reads the
    registered source folder, which may be user-writable (`target\msi\`, Downloads), as SYSTEM; code running as the
    user could then replace or race the package there. MS14-049 secure repair is a second layer. The check
    MSI-T16 ([../dev/msi-tests.md](../dev/msi-tests.md) §6, pending) deletes the package after a double-clicked
    upgrade and repairs: a repair that completes without asking for the source shows that the folder is not needed.
    Between the download or build and the double-click nothing checks the package's SHA-256 (the staged steps do):
    [docs/install.md](../install.md) §5 tells to compare it with the hash `cargo xtask msi` printed.
- A repair can stop and start the Perfy service: an availability effect only; the squat-before-start defences of
  [ipc.md](ipc.md) §3-§4 apply.

### 7.6 Updating: one major upgrade

- Every binary shares one product version, so the exact-match `Hello` check on the pipes never sees mixed versions
  ([ipc.md](ipc.md) §2.3).
- `cargo xtask msi` stamps the version `0.<months since 2026-09>.<commits of that month up to the packaged commit>`
  (items 226 and 287), so a package of a later commit upgrades one of an earlier commit; two builds of one commit
  share the version and may replace each other (AllowSameVersionUpgrades). Windows Installer compares only the first
  three fields.
- MajorUpgrade `Schedule=afterInstallExecute`: the removal of the old product runs inside the new transaction and is
  rolled back if the upgrade fails (the default `afterInstallValidate` runs it outside). Four actions follow
  InstallInitialize without a gap: StopServices (1501), `PerfyServicesRollback` (1502), InstallExecute (1503, in every
  install and upgrade, never in maintenance) and RemoveExistingProducts (1504). InstallExecute is there because Windows
  Installer accepts RemoveExistingProducts after actions that wrote to its script only once that script has run;
  otherwise it ends the run with error 2613, a first install included. Until item 732 the removal came first
  (`afterInstallInitialize`). A `DowngradeErrorMessage` refuses downgrades (MSI-T5).
- Services: the new product's StopServices stops the old product's services, which have the same names, the old
  product's removal deletes them, and the new product recreates and reconfigures them. `sc qc`, `qprivs`, `qsidtype`, `qfailure`, `qfailureflag` and `sdshow` must be identical before
  and after. Data, READER_SID and memberships survive; the old product's unconfigure actions do not run
  (`NOT UPGRADINGPRODUCTCODE`).
- Restart Manager: a silent (`/qn`) install always uses it to shut down applications that hold files being replaced.
  The agent supervisor and its worker exit cleanly on `WM_QUERYENDSESSION` / `ENDSESSION_CLOSEAPP` and `WM_CLOSE`, the
  UI on `WM_CLOSE` (§6). Only the agent supervisor registers for a restart (DEC-111); the package sets no
  `MSIDISABLERMRESTART`. `RmRestart` never restarts elevated applications or applications not running as the logged-on
  user, and under Administrator protection it did not restart the agent (DEC-180): the agent then returns when the
  user opens the window, which starts it, or at the next sign-in. MSI-T14 (upgrade with agent and UI running: both
  close, exit code 0 or a documented 3010, nothing restarted elevated or as another account) checks this; its state is
  in [../dev/msi-tests.md](../dev/msi-tests.md). The agent's reader and elevation check refuses a restart under the
  wrong account in any case.
- Rollback: if any step fails, including a custom action returning 1603, Windows Installer restores the previous
  version (MSI-T3 uses a test-only package variant with an injected failure; the release lint rejects that variant).
  The engine creates a deleted service again from its basic record, without its required privileges, SID type,
  preshutdown time and failure actions, and Perfy's service refuses to start that way (TM-33; measured with 0.3.485,
  MSI-T3, [../dev/msi-tests.md](../dev/msi-tests.md) §8.1). `PerfyServicesRollback` (732) gives these settings back:
  - It is scheduled in every run that deletes a service: a removal, the removal nested in an upgrade, the removal of the
    Broker feature, and the upgrade itself. A rollback runs the actions in reverse, so its place right after
    StopServices means: after the services exist again, before the engine starts the ones it had stopped.
  - In an upgrade the new product has stopped the old services before the nested removal begins. That removal finds them
    stopped, so its own rollback starts neither; the new product's part of the rollback comes last, gives the settings
    back and then starts them. This also protects an upgrade from 0.3.485 or older, whose package has no such action,
    and avoids the wait of about 4 minutes for a service that refuses to start.
  - Known limit: when the command line of an upgrade from 0.3.485 or older leaves the Broker out and that upgrade fails,
    the new product did not stop `PerfyBroker`. The old removal's rollback then tries to start it before it has its
    settings, waits, and goes on; the settings come back after it, and the service starts with the next Windows start.
- No auto-updater: Perfy has no network access by design. An update is one staged `msiexec` run, or (DEC-114,
  M3b.18; DEC-115) a double-clicked newer package opened from any folder (§7.5, [docs/install.md](../install.md)
  §5.2): a full-UI run without command-line properties, elevated by the Windows
  prompt at Install. Its custom actions get empty `READER_SID`, `RMSDK_DIR` and `PAWNIO_DIR` and keep the stored
  `ReaderSid`, `RmsdkDir` and `PawnioDir` (§7.3); without `ADDLOCAL`, MigrateFeatureStates gives the new product the
  installed features (engine-evaluated, [../dev/msi-tests.md](../dev/msi-tests.md) §5); Windows Installer shows the
  applications that hold files in MsiRMFilesInUse and closes them through Restart Manager on "Close and continue"
  (§7.1, item 207; MSI-T17).

### 7.7 Staged msiexec

The MSI is the payload of the staged admin flow (approved plan §4.8; threat ADV-01 in
[../security/threat-model.md](../security/threat-model.md)). Claude audits the payload, builds the bundle with
`cargo xtask stage` and prints its SHA-256 in a bootstrap of at most 12 lines; the user pastes it into an elevated
`pwsh -NoProfile` window. The bootstrap creates `C:\ProgramData\PerfyAdmin-<UTC>-<8 hex>` atomically with its
protected descriptor (aborting if it exists), copies the bundle, verifies its SHA-256 (deleting the folder on
mismatch), extracts it and runs the staged entry script from there
([security-architecture.md](security-architecture.md#8-staged-admin-flow)). Nothing elevated runs from the repository, `target\`, `%TEMP%` or a profile.

Staged installer steps (`scripts/admin/steps/`: `msi-install.ps1`, `msi-upgrade.ps1`, `msi-upgrade-pawnio.ps1`,
`msi-uninstall.ps1`, `msi-uninstall-purge.ps1`; details in §7.10):

1. Validate `-ReaderSid` against `^S-1-(5-21|12-1)-\d+-\d+-\d+-\d+$` (a Microsoft Entra ID account since item 211).
2. Re-read HKLM and HKCU `Software\Policies\Microsoft\Windows\Installer`. Abort if AlwaysInstallElevated,
   EnableUserControl, DisableLUAInRepair, SecureRepairPolicy, SecureRepairAllowlist / SecureRepairWhitelist,
   AllowLockdownBrowse / AllowLockdownMedia / AllowLockdownPatch, DisableRollback or Logging is present (MSI-C1).
   Record the msi.dll version and the OS UBR in the result JSON.
3. Run one of:
   - install or upgrade:
     `%SystemRoot%\System32\msiexec.exe /i <staging>\bundle\payload\perfy-<version>-x64.msi /qn /norestart /l*vx <staging>\results\msi-<op>.log READER_SID=<sid> ADDLOCAL=Core[,FrameTiming][,Broker] [RMSDK_DIR=<dir>] [PAWNIO_DIR=<dir>]`
     (no staged step changes the features of an installed product with `PERFY_RECONFIGURE=1`: Modify in Settings > Apps
     does);
   - uninstall: `%SystemRoot%\System32\msiexec.exe /x {ProductCode} /qn /norestart /l*vx <staging>\results\msi-uninstall.log [PERFY_PURGE=1]`.
4. Accept exit codes 0 and 3010 only.

Staged steps never run an MSI from the repository, `target\` or Downloads: Windows Installer would register a
user-writable folder as the repair source. The user's double-clicked upgrade may (DEC-115; the residual risk of §7.5,
TM-84). Installs always run from a local copy (network drives are not reachable from elevated applications under Administrator protection).

### 7.8 Table lint and installer tests

- `cargo xtask msi` pipeline: environment pin check, the built-in facts that end (names one that ends within 60
  days, refuses one that has ended, `xtask/src/factdates.rs`), re-hash of the build tool, build, the hardening check of every
  Perfy PE file, ICE validation (zero errors; warnings only from a reasoned allow-list), table lint with the audit
  (diff of all tables with the reviewed golden file `installer/expected/tables.txt`; extraction of the cabinet; the
  SHA-256 of every payload file and of the custom-action DLL against the release outputs; summary-information check),
  leakcheck of the package, then the lint record with the MSI SHA-256 for the staged bootstrap.
- Table lint: `perfy-msi-lint` (`crates/perfy-broker/src/msi_lint/`) reads the built MSI through `msi.dll` (read-only)
  and asserts exactly the expected custom actions, conditions, permissions and services. A condition truth table is
  evaluated by the real engine in a safe `OpenPackage(path, 1)` session with `Session.EvaluateCondition`
  (`scripts/dev/msi-truth-table.ps1`). No administrative image (`msiexec /a`) is extracted.
- Lint rules MSI-C1 to MSI-C21 (MSI security research; transcribed into
  [../security/gate-checklists.md](../security/gate-checklists.md)), adapted to the approved design:
  - Features: exactly Core (Level 1, DisallowAdvertise and UIDisallowAbsent; its removal alone refused by a type 19
    action, C1-F03), FrameTiming and Broker; no Condition rows
    (the research rule "one feature" assumed a separate broker package).
  - ServiceInstall: `Perfy` as in §7.4; `PerfyBroker` (LocalSystem) only inside the Broker feature.
  - Registry: HKLM rows only; exactly one Run value (the agent supervisor, fixed text); no READER_SID or PERFY_*
    reference (the research rule "no Run value" assumed a scheduled task).
  - Custom-action types: 51 (property setters), 19 (error) and the deferred, rollback and commit DLL types of the
    Binary-table DLL; no EXE custom actions (2/18/34/50), no script custom actions (5/6/21/22/37/38/53/54), no
    immediate DLL action; every DLL and error action only in InstallExecuteSequence; in InstallUISequence only the
    seven user-interface setters of §7.1 (type 51); none in AdminExecuteSequence, AdminUISequence or
    AdvtExecuteSequence.
  - Every rollback action precedes its deferred action; purge exists only as a commit action gated by `PERFY_PURGE="1"`.
  - Dialogs (DEC-79, DEC-114, DEC-194; lint rule `ui`): exactly the nine dialogs of §7.1; control types Text,
    PushButton, CheckBox, Line, ProgressBar, ListBox (only the engine-filled `FileInUseProcess` of the two files-in-use
    dialogs) and one Hyperlink; only the reviewed check boxes bind another property; the Hyperlink's text is exactly
    the fixed AMD address (another address, a second link, a property in the link, or a web address in a control other
    than the plain-address text is refused); every ControlEvent is one of the reviewed rows (§7.1; no DoAction or
    NewDialog event); the ControlCondition and EventMapping rows are exact; the ListBox table is empty; dialogs are
    sequenced only as reviewed (`PerfySetupDlg` in InstallUISequence under `NOT Installed`) and never in an execute
    sequence; the detection properties appear only in AppSearch, in ControlCondition and in the conditions of the
    setters `SetPerfySensorsFound`, `SetPerfyUiReader`, `SetPerfyRmsdkDefault` and `SetPerfyPawnioDefault`.
  - Service SDDL uses literal SIDs and contains no `[`, `%` or `<`.
- Test suite: [../dev/msi-tests.md](../dev/msi-tests.md) holds every case (MSI-T1 to MSI-T29) with its state. The
  first 16: T1 install (all `sc` queries and memberships checked by SID, ProgramData SDDL
  and owner, event-source key, custom-action DLL location in the log); T2 installs that must fail closed (no
  READER_SID, non-elevated launch, standard user with `ALLUSERS=""` or `MSIINSTALLPERUSER=1`); T3 injected-failure
  rollback on a clean machine and over an existing install; T4 major upgrade; T5 downgrade refused; T6 standard-user
  repairs (§7.5); T7 property injection by a standard user; T8 standard-user uninstall refused; T9 feature, patch and
  transform attempts (§7.2); T10-T11 ProgramData planting (owner with a held WRITE_DAC handle, junction, hard link,
  planted `config.toml`, re-creation race); T12-T13 uninstall keeping data and with purge (junction planted in
  `data\`, tampered root); T14 upgrade with agent and UI running; T15 process and window audit (ETW
  Microsoft-Windows-Kernel-Process: no child of msiexec other than its custom-action servers, no window owned by
  SYSTEM or the admin account in the user session); T16 (DEC-115) a repair after the double-clicked package was
  deleted from its folder succeeds without asking for the source (§7.5).
- Verification hooks: the per-commit gate (V1) builds no package; `cargo xtask msi` runs for every package built (ICE
  validation needs the Windows Installer service). V6 adds the lifecycle checks
  (repair, feature add and remove with service restart, upgrade n → n+1, injected rollback, uninstall with and without
  purge, cleanliness: no service, Run value, event-source key, membership of the service SID or ARP entry remains).
  V8: `cargo xtask msi` leakchecks the package's streams and payload. SG2 audits the installer source, golden tables,
  custom-action crate, ICE report and staged path; SG3b covers the Broker feature; SG4 the FrameTiming membership
  toggle; SG6 reruns the suite.
- Proposed by the MSI security research, not implemented: `perfy-collector doctor` reads the Installer policies
  read-only: AlwaysInstallElevated in
  HKLM (alone or with HKCU) is Critical; EnableUserControl, DisableLUAInRepair, SecureRepairPolicy = 2 or allow-list
  keys, AllowLockdownBrowse / Media / Patch and DisableRollback are Warnings; repairs of Perfy by non-admin users
  (MsiInstaller event 11728) are informational.

### 7.9 Signing

- Personal staged installs stay unsigned: integrity comes from the audited SHA-256 manifest and the admin-only staging
  folder, and no self-signed root is added to this machine.
- Published packages are not signed either (DEC-264): README.md and docs/install.md say what Windows then shows, and
  that Smart App Control in enforce mode blocks the package.
- If packages are signed later (SG6-11): sign every PE file and the custom-action DLL, build the MSI, sign it with
  `signtool sign /fd SHA256 /tr <RFC 3161 URL> /td SHA256 /d "Perfy <ver>"`, verify with
  `signtool verify /pa /all /tw /v`, then recompute the manifest hashes. The key never sits on a disk readable from
  the developer session (Artifact Signing, or an OV key on hardware).

### 7.10 Implementation status (M3b.10-M3b.14, track M3b-MSI)

DD3 = option A (DEC-83). The package is built and checked non-elevated. MSI-T1 first ran on 2026-10-04 (M3b.7), MSI-T4
on 2026-10-05 (M4b.9); the state of every case is in
[../dev/msi-tests.md](../dev/msi-tests.md).

Release rule (item 27): with `--version x.y.z` the build first refuses a version that has no entry in `CHANGELOG.md`
([ui.md](ui.md) section 3.9.1); the lint record has a `changelog` field.

Build: `cargo xtask msi [--version x.y.z] [--bless | --test-variant]` writes `target\msi\perfy-<version>-x64.msi`
(the test variant: under `target\msi\test\`) in seven steps:
the WiX per-use check ([../security/tools.md](../security/tools.md)); a `--locked --offline` release build in the
emptied `target\msi\cargo`, stamped with the package version and the short commit through `PERFY_PRODUCT_VERSION`
and `PERFY_BUILD_COMMIT`, set on that build's command only (`perfy_model::build`: `--version`, About and the report
show `0.1.134 (6477df3)`, the IPC build id is `0.1.134+6477df3`; a development build shows `0.1.0 (dev)`, BC-285),
where `perfy-broker.exe` comes from a build with feature `rmsdk` in the emptied
`target\msi\cargo-rmsdk` (M4b.7: `PERFY_RMSDK_DIR` must name the SDK folder holding `include\IPlatform.h`, a build
input only, or the command stops before building; item 211, D-09: unset, the broker is built with the default
features in the same build, the package has no AMD CPU sensors through the SDK and its record says
`broker_features: none`; the separate folder keeps `perfy_setup.dll`, a target of the same
package, without the feature); hardening of the four executables (as `cargo xtask hardening`, on the exact files
the package carries, so the rmsdk broker gets the full check: M0b5B-F03) plus the check that the broker contains
the text `perfy-rmsdk-shim/1`, which only a build with the shim carries (`SHIM_MARKER`, DEC-186; a broker built
without the feature is refused), and of `perfy_setup.dll`
(image flags, imports within kernel32, ntdll, bcryptprimitives, advapi32, msi, netapi32 and the API sets, no C
runtime DLL, no denied imported function and every environment, command-line, current-directory or code-loading
import listed with its reason in `SETUP_REASONED_IMPORTS`, exactly the 15 exports); `wix build` of `installer/perfy.wxs` (core schema, no `-ext`)
with the version `0.<months since 2026-09>.<commits of that month>` (items 226 and 287; before item 226
`0.1.<hours since 2026-10-01T00:00Z>`); ICE validation through `wix msi validate` (it works in
the interactive non-elevated session; zero errors, ICE57 suppressed, ICE61, ICE69 and ICE86 warnings and the WIX1149 build
warning accepted, each with its reason in `xtask/src/msi.rs`); the table lint; the SHA-256 of the package.

Package as built (the reviewed golden is `installer/expected/tables.txt`):

| Item | As built |
|---|---|
| Features | Core (Level 1, attributes 24: no advertising, cannot be absent): components Collector, Agent, Ui, StartMenu and `ThirdPartyNotices` (`THIRD-PARTY-NOTICES.txt`, item 713: the copyright notices and licence texts of the works Perfy contains; `cargo xtask msi` refuses a file that does not name what the package ships, and the lint checks its SHA-256 on the packed bytes). FrameTiming (Level 1; components `PresentMon` (`PresentMon-2.6.0-x64.exe` since item 357, `PresentMon-2.5.1-x64.exe` before; unversioned, the pinned SHA-256 checked by `cargo xtask msi` before packaging, by the lint on the packed bytes and by `cargo xtask stage` in the lint record, M8.7) and `PresentMonLicence` (`PresentMon-LICENSE.txt`), one file each (WIX0367); before M8 its one component `FrameTimingMarker` was the fixed value `HKLM\SOFTWARE\Perfy` `FrameTiming` = 1, kept, so that `!FrameTiming` reflects the feature: the installed state of a feature without components is not documented and `PerfyFrameTimingOff` depends on it, C1-F04). Broker (Level 1000, off unless `ADDLOCAL=Broker`, the setup page's box or Modify adds it): components Broker (`perfy-broker.exe`, the `PerfyBroker` service and its event source), `PawnioLpcIo` (`LpcIO.bin`), `PawnioAmdFamily17` (`AMDFamily17.bin`), `PawnioSmbusPiix4` (`SmbusPIIX4.bin`) and `PawnioCopying` (`COPYING`), the four PawnIO files in `pawnio\` (M9.13) |
| Services | `Perfy`: own process, auto start, error control normal + Vital, `NT SERVICE\Perfy`, no password, Arguments `--service`, KeyPath `perfy-collector.exe`. `PerfyBroker`: LocalSystem, automatic start (since M4b.6; demand start before), `--service`, Broker feature only |
| ServiceControl | `Perfy` and `PerfyBroker` 0xA3 (start on install, stop on install and uninstall, delete on uninstall), Wait; the broker was 0xA2 (no start) until M4b.6 |
| MsiServiceConfig | both services, events install + reinstall: SID type unrestricted, `SeChangeNotifyPrivilege` only, preshutdown 10 000 ms, failure-actions flag |
| MsiLockPermissionsEx | both services: the §3.1 service DACL with literal SIDs (`S-1-5-18`, `S-1-5-32-544`, `S-1-5-4`, `S-1-5-6`) |
| Registry | HKLM only: event source key (`EventMessageFile` = `%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll`, REG_EXPAND_SZ, `TypesSupported` = 7, key removed on uninstall); the Broker component's `PerfyBroker` event source (the same `EventMessageFile`, `TypesSupported` = 7, removed with the component); the Run value `Perfy` = `"C:\Program Files\Perfy\perfy-agent.exe" --supervise`; `HKLM\SOFTWARE\Perfy` `FrameTiming` = 1 (component `FrameTimingMarker`); the shortcut component's KeyPath `HKMU\Software\Perfy\StartMenuShortcut` = 1 (HKLM in this per-machine package) |
| Shortcut | one, all-users ProgramMenuFolder, target `[#PerfyExe]`, not advertised, no arguments, icon `perfy.ico` from the Icon table (M5.9) |
| Icon | one row `perfy.ico`, the committed `assets/icon/perfy.ico` (the lint compares its SHA-256); `ARPPRODUCTICON` = `perfy.ico` for Apps and features (M5.9) |
| Directories | TARGETDIR, ProgramFiles64Folder, INSTALLFOLDER (`Perfy`), PAWNIOFOLDER (`pawnio` under INSTALLFOLDER), ProgramMenuFolder; no CreateFolder table |
| Upgrade | MajorUpgrade `afterInstallExecute` (RemoveExistingProducts at InstallInitialize + 4, §7.6; + 1 until item 732), MigrateFeatures, AllowSameVersionUpgrades, downgrade refused through the `NOT WIX_DOWNGRADE_DETECTED` launch condition |
| Launch conditions | `Privileged`, `NOT RollbackDisabled OR (Installed AND REMOVE~="ALL")`, `NOT WIX_DOWNGRADE_DETECTED`, `Installed OR (VersionNT64 AND PERFY_OS_BUILD >= 22000)` (Windows 11, below; item 211, D-06: a removal is never refused, lint `launch_conditions`); no VC runtime prerequisite (DEC-186) |
| Windows 11 check (M5.242) | AppSearch with one RegLocator: `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`, value `CurrentBuildNumber`, raw (REG_SZ, read as is), 64-bit view (Type 18); it sets only `PERFY_OS_BUILD`. Windows Installer reports VersionNT 603 and WindowsBuild 9600 on Windows 10 and 11 alike (`msiexec.exe` declares Windows 8.1 compatibility only), so neither property can tell them apart. A value of digits compares as an integer; a missing or other value fails the condition, which refuses the install with "Perfy needs 64-bit Windows 11 (build 22000 or later)" |
| VC runtime | None needed (DEC-186): every executable links the VC runtime statically and imports the Universal CRT through its API sets (the hybrid CRT); `cargo xtask hardening` refuses any `vcruntime140*` or `msvcp140*` import. DEC-86's launch condition and file search are removed, and the lint's exact sets refuse them |
| Detection (DEC-79, DEC-114, DEC-194) | Item 211: `PERFY_CPU_VENDOR` (RegLocator `HARDWARE\DESCRIPTION\System\CentralProcessor\0` `VendorIdentifier`, raw, 64-bit view), `PERFY_PAWNIO` (`PawnIOLib.dll` in `C:\Program Files\PawnIO`, depth 0), `PERFY_ADMIN_APPROVAL` (`SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System` `TypeOfAdminApprovalMode`, raw: `#2` is Administrator protection); read by the control conditions, the user-interface setters and the two folder defaults only (lint `ui`). The SDK: AppSearch with two DrLocator rows on the literal folder `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` (`setup/plan.rs` `RMSDK_DIR`), depth 0, and two Signatures without version or size (`Platform.dll`, `Device.dll`); they set only `PERFY_RMSDK_PLATFORM` and `PERFY_RMSDK_DEVICE`, which only the control conditions of `PerfySetupDlg` and the setter `SetPerfySensorsFound` read (item 211). Engine check on the development PC (`scripts/dev/msi-sdk-dialog.ps1`, 2026-10-06): both found, the dialog shows "found" |
| Dialogs (DEC-79, DEC-114, DEC-194) | `PerfySetupDlg` (InstallUISequence 1297, `NOT Installed`; it replaced `PerfySdkDlg` at item 211), `PerfyMaintenanceDlg` (1298, `Installed AND NOT REMOVE AND NOT REINSTALL AND NOT ADDLOCAL`), the seven user-interface setters (1201 to 1207, after MigrateFeatureStates), `PerfyProgressDlg` (1299, both UI sequences), `PerfyExitDlg` (-1), `PerfyUserExitDlg` (-2), `PerfyFatalErrorDlg` (-3), `PerfyErrorDlg` (`ErrorDialog`), `FilesInUse`, `MsiRMFilesInUse`; text styles `PerfyFont` (Segoe UI 9, `DefaultUIFont`) and `PerfyTitleFont` (Segoe UI 12 bold); 39 ControlEvent rows (the setup page's Install sets the features by its boxes, the maintenance page's Change, Repair and Remove set `PERFY_RECONFIGURE`, `REINSTALL` or `REMOVE`); 72 ControlCondition rows (among them: the AMD texts on an AMD CPU only, the link hidden when the SDK is found or when `MsiRunningElevated`; Install enabled by `PERFY_UI_READER`, by `READER_SID` with `MsiRunningElevated`, or by an upgrade, `WIX_UPGRADE_DETECTED`, opened from any folder, M3b.18, DEC-115); six CheckBox rows; one Hyperlink control with the fixed AMD address; ListBox table empty; one Error row, the text of message 1611; the only custom actions in a UI sequence are the seven setters (type 51, no DLL) |

Custom actions: `perfy_setup.dll` (the `perfy_setup` cdylib target of the `perfy-broker` package: no new crate, the
broker's windows-sys-only graph policy, `unsafe` limited to the 15 `#[unsafe(no_mangle)]` exports, 11 until M4b.6), streamed from the
Binary table (`PerfySetup`; §9 item 1: a commit-time purge runs after RemoveFiles, so the DLL cannot be the installed
copy). Every export checks its run mode, reads only `CustomActionData` (strict parser, at most 1024 characters) and
returns 0 or 1603 behind `catch_unwind`. Setters (type 51) pass `root=[CommonAppDataFolder]Perfy`,
`install=[INSTALLFOLDER]`, `reader=[READER_SID]` and `fresh=[PERFY_START_EMPTY]`; the actions compare root and
install with the fixed layout and fail on a difference.

| Action (type) | Sequence | Condition | Job |
|---|---|---|---|
| `PerfyConfigureRollback` (3329), `PerfyConfigure` (3073) | after MsiConfigureServices, before StartServices | `NOT Installed` | reader (S-1-5-21 or S-1-12-1 shape, SidTypeUser, ProfileList entry, account logged; on upgrade without READER_SID the stored value is kept as it is, every entry validated; a non-empty READER_SID sets exactly that reader as `REG_SZ`, a list included, DEC-113, and the replaced value is journaled whole, type and data, so the rollback restores a list of readers as it was, BC-193), `HKLM\SOFTWARE\Perfy` with `D:P(A;CI;KA;;;S-1-5-18)(A;CI;KA;;;S-1-5-32-544)(A;CI;KR;;;S-1-5-32-545)(A;CI;KR;;;<Perfy SID>)` and `ReaderSid`, the data tree (§4), 558, the collector's failure actions and the read-back of every service setting |
| `PerfyFrameTimingOnRollback`, `PerfyFrameTimingOn` | same | `(&FrameTiming=3) AND NOT (!FrameTiming=3) AND (NOT Installed OR (PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL"))` | 559, restart of a running collector |
| `PerfyFrameTimingOffRollback`, `PerfyFrameTimingOff` | same | `(NOT Installed AND NOT (&FrameTiming=3)) OR ((&FrameTiming=2) AND (!FrameTiming=3) AND PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL")` | 559 removed (journaled), restart of a running collector; also for a new product without FrameTiming (first install, or a major upgrade whose ADDLOCAL omits it, since the old product's removal runs no Perfy action; SG4-F08), a no-op when the service SID is not a member |
| `SetPerfyRmsdkDefault`, `SetPerfyPawnioDefault` (51), item 211 | before `SetPerfyBrokerOn` | `NOT REINSTALL AND NOT RMSDK_DIR AND PERFY_CPU_VENDOR="AuthenticAMD"`; `NOT REINSTALL AND NOT PAWNIO_DIR AND PERFY_PAWNIO` | set `RMSDK_DIR` and `PAWNIO_DIR` to the literal pinned folders when no command line gave them (the only other cells that name them, lint `rmsdk_property`) |
| `SetPerfyReaderFromUi` (51), item 211 | before `SetPerfyConfigure` | `NOT Installed AND NOT WIX_UPGRADE_DETECTED AND NOT READER_SID AND PERFY_UI_READER AND PERFY_UI_READER=UserSID` | `READER_SID` from the client's secure `PERFY_UI_READER` (§7.3; lint `ui_reader`) |
| `SetPerfyBrokerOn` (51), `PerfyBrokerOnRollback` (3329), `PerfyBrokerOn` (3073) | same | `(&Broker=3) AND NOT (!Broker=3) AND (NOT Installed OR (...reconfigure...))` | CustomActionData `v=1;rmsdk=[RMSDK_DIR];pawnio=[PAWNIO_DIR]`; `PAWNIO_DIR`, optional, must equal the pinned PawnIO folder and is written as `PawnioDir` (journaled) after `RmsdkDir` (M9.12); the folder must equal the pinned SDK `bin` folder (empty: the stored `RmsdkDir`, itself checked; nothing stored: not configured, item 211, D-03), checked before any change; then the broker's failure actions and read-back of every setting (start type automatic); then `RmsdkDir` (`REG_SZ`) in `HKLM\SOFTWARE\Perfy`, journaled; then a running collector is restarted (it starts its broker client only when the broker service exists at its start, so an admin feature change would otherwise leave it unconnected; at a first install or upgrade it is not running yet); the rollback restores the previous value or deletes it; the engine's rollback deletes the service |
| `PerfyBrokerOffRollback` (3329), `PerfyBrokerOff` (3073) | same | `(NOT Installed AND NOT (&Broker=3)) OR ((&Broker=2) AND (!Broker=3) AND PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL")` | admin removal of the feature, or a new product without Broker (first install, or a major upgrade that drops it, SG5-F14; nothing to remove on a first install): `RmsdkDir` and `PawnioDir` deleted (journaled, restored by the rollback); `RmsdkDisabled` and `PawnioDisabled` kept; the engine stops and deletes the service and its event source |
| `PerfyUnconfigureRollback`, `PerfyUnconfigure` | after StopServices, before DeleteServices | `REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE` | 558 and 559 removed by SID, none may remain in 544, 558 or 559; `ReaderSid` removed; the leftovers of the broker's helper image in `C:\Program Files\Perfy\helpers` removed (R475-F8) |
| `PerfyServicesRollback` (3329), 732 | right after StopServices, before InstallExecute and everything that deletes a service | `REMOVE~="ALL" OR (NOT Installed AND WIX_UPGRADE_DETECTED) OR` the condition of an administrator's removal of the Broker. `NOT Installed`: a client can pass `WIX_UPGRADE_DETECTED`, a secure property | rollback only: for `Perfy` and `PerfyBroker`, when the service exists with Perfy's own command line, account and type and with no required privileges (the engine's basic record), sets the SID type, the preshutdown time, the failure actions and last the required privileges, from the constants that `PerfyConfigure` checks. It creates, starts and deletes no service, changes no other service, reads nothing from CustomActionData, logs what it did or could not do, and never fails (§7.6) |
| `PerfyPurge` (3585) | before InstallFinalize | uninstall condition `AND PERFY_PURGE="1"` | deletes a trusted tree only, then the trusted quarantine folders next to it; a tree that is not trusted or cannot be renamed aside is kept and fails the action, with the reason in the log, so Perfy stays installed (R475-F2) |
| `PerfyCommit` (3585) | before InstallFinalize | first install, real uninstall or reconfiguration (never REINSTALL) | clears the journal; after a real uninstall deletes `HKLM\SOFTWARE\Perfy`, except the broker's safety marks `RmsdkDisabled` and `PawnioDisabled`: a key that holds one stays with the marks only (484) |
| `PerfyRefusePurgeWithoutRollback` (19) | 1401, after InstallValidate | `REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE AND PERFY_PURGE="1" AND RollbackDisabled` | no code: ends a removal that would delete the recorded data while the `DisableRollback` policy is set, before anything changes (MSI-T23) |
| `PerfyRefuseCoreRemoval` (19) | after CostFinalize, before InstallValidate | `Installed AND NOT REMOVE~="ALL" AND (&Core=2)` | no code: ends a maintenance run that would remove Core alone (`REMOVE=Core`, or every feature named instead of `ALL`) with "Perfy's core feature cannot be removed on its own; uninstall Perfy instead." (C1-F03: UIDisallowAbsent binds only the selection UI, and the uninstall actions are keyed on `REMOVE~="ALL"`, so such a run would delete the services and keep the memberships, `ReaderSid` and the key) |
| `PerfyRefuseUnreconfiguredChange` (19, M4b.10, SG4-F09) | after `PerfyRefuseCoreRemoval`, before InstallValidate | `Installed AND NOT REMOVE~="ALL" AND (NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND (FrameTiming or Broker added or removed)`, the feature terms `((&F=3) AND NOT (!F=3))` and `((&F=2) AND (!F=3))` | no code: ends a maintenance run that would add or remove FrameTiming or Broker while their custom actions, keyed on `PERFY_RECONFIGURE="1"`, do not run. The engine truth table showed `ADDLOCAL=Broker` alone installing the LocalSystem service without `RmsdkDir`, failure actions or read-back, and `REMOVE=FrameTiming` alone keeping the 559 membership; a standard user's `ADDLOCAL=Broker` (MSI-T9) is ended the same way |
| `PerfyRefuseStandardUserChange` (19, 211c, MSI-T25) | after `PerfyRefuseCoreRemoval`, before `PerfyRefuseUnreconfiguredChange` | `Installed AND NOT AdminUser AND (PERFY_RECONFIGURE OR PERFY_PURGE OR (&Core>0 AND &Core<>!Core) OR (&FrameTiming>0 AND &FrameTiming<>!FrameTiming) OR (&Broker>0 AND &Broker<>!Broker))` (the column holds 255 characters, ICE03) | no code: where User Account Control is off, ends a maintenance run of a user who is not an administrator that passes `PERFY_RECONFIGURE` or `PERFY_PURGE` or gives any feature, Core included, an action state other than its installed one (214: a change, a removal, a repair); its message names an administrator's account (§7.3). 716: no run is left out as an upgrade's removal |
| `PerfyRefuseMixedRemoval` (19, 716) | after `PerfyRefuseStandardUserChange`, before `PerfyRefuseUnreconfiguredChange` | `Installed AND REMOVE~="ALL" AND ((&Core>0 AND &Core<>2) OR (&FrameTiming>0 AND &FrameTiming<>2) OR (&Broker>0 AND &Broker<>2))` | no code: ends, for every user, a run with `REMOVE=ALL` that does not set every installed feature absent. A property the engine evaluates after REMOVE (REINSTALL, ADDSOURCE, ADDDEFAULT, FILEADDLOCAL) overrides `REMOVE=ALL` for one feature while REMOVE still reads ALL; with `UPGRADINGPRODUCTCODE` and User Account Control on, neither the engine nor the guard above then stopped a standard user (§7.3). Before 716 the same feature terms stood in `PerfyRefuseStandardUserUpgradeChange` (214c) under `NOT AdminUser AND UPGRADINGPRODUCTCODE` |

The journal (`HKLM\SOFTWARE\Perfy\Setup`, value `Journal`) holds `<action>:<step>` entries; a rollback twin undoes
only its own action's steps, newest first, and never fails. A replaced or removed `ReaderSid` is journaled whole
(`<type>:<hex data>`, at most 2048 bytes, checked before any change; BC-193). A rollback creates nothing: it deletes
the `Setup` subkey once no other action's steps remain, and leaves `HKLM\SOFTWARE\Perfy` itself to the engine's
rollback of WriteRegistryValues, which created it before `PerfyConfigure` (C2-F01, BC-71).

Choices made while building, which differ from or settle the text above (SG2 reviews each):

1. READER_SID is validated as the first step of the deferred `PerfyConfigure`, before any change, not by an immediate
   action: SG2-21 forbids immediate DLL actions; a bad reader still fails the install (1603, rolled back).
2. The quarantine renames the untrusted root without taking ownership: the rename handle needs only `DELETE`, which
   the parent's delete-child right grants SYSTEM whatever the folder's DACL says, and the content stays exactly as
   found. The rollback puts back only the first root the transaction set aside (the one it found;
   R475b-5, 2026-12-06), after moving aside, untouched, whatever is at the root then; a later quarantine (a folder
   planted at the root in between) stays aside. A trusted root is one with owner
   SY or BA, the exact protected DACL, `data` and `logs` likewise, and a `config.toml` (if present) with one link,
   owner SY or BA and no other writer; a missing entry of a trusted root is created.
3. `config.toml` is created with the compiled defaults (`Config::default().to_toml()`) and
   `(A;;0x120089;;;<Perfy SID>)`; an existing trusted one is kept.
4. Canonical paths are the fixed layout shared with the collector (`C:\ProgramData\Perfy`,
   `C:\Program Files\Perfy\`), compared with CustomActionData, rather than read from HKLM; an INSTALLFOLDER elsewhere
   fails the install (the service's image check would refuse it anyway).
5. Clippy `disallowed-methods` is replaced by a source-scan test of the custom-action crate (a package `clippy.toml`
   would also apply to the broker binaries), and `cargo xtask msi` checks the built DLL's imported functions (C2-F02):
   the source scan cannot see linked std and C runtime code. Std's default panic hook (which reads `RUST_BACKTRACE`
   and loads `dbghelp.dll` by bare name for a backtrace) is replaced at every export by a hook that only records the
   message for the MSI log; the `dbghelp.dll` string and the `LoadLibraryA` import stay in the image as std code that
   nothing reaches (test `the_guard_runs_no_default_hook_even_with_rust_backtrace_set`).
6. The shortcut has its own component with an HKMU KeyPath under `Software\Perfy` (§7.1); WriteRegistryValues
   creates that key before `PerfyConfigure` re-applies its protected descriptor. ICE57 cannot model ALLUSERS and is
   suppressed with that reason; an HKLM KeyPath fails ICE38 and ICE43, an HKCU one would be per-user state.
7. §9 item 2: MsiServiceConfig for the SID type, privileges, preshutdown and flag (re-applied on reinstall), the
   failure actions through `ChangeServiceConfig2W`, and a read-back of every setting in `PerfyConfigure` /
   `PerfyBrokerOn` where any difference fails the install.
8. §9 item 4: no `MSIDISABLERMRESTART`; `MSIRMSHUTDOWN` is 1 since 211b (DEC-194): Restart Manager asks the programs
   that hold Perfy's files to close, then ends those that do not respond (an agent of another account is
   RmUnknownApp, which only a forced shutdown ends; Sandbox run of 0.1.980).
9. The minimum OS launch condition checks the build through AppSearch (M5.242, Windows 11 check above): Windows
   Installer reports VersionNT 603 on Windows 10 and 11.
10. The uninstall membership check covers Administrators, 558 and 559, not every local group.

Lint (`perfy-msi-lint`, `msi.dll` opened read-only): exact table set and the forbidden tables (SG2-29); summary
information (SG2-17); Property table (SG2-18); features and their components (SG2-19); one Binary row whose SHA-256
equals the built DLL (SG2-20); the CustomAction table, types 19, 51, 3073, 3329 and 3585 only (SG2-21); no custom
action outside InstallExecuteSequence except the seven user-interface setters (SG2-22); the exact conditions, rollback
twins right before their actions and the placement around the service actions (SG2-23 textually, SG2-24);
ServiceInstall, the collector component's KeyPath, ServiceControl, MsiServiceConfig, MsiLockPermissionsEx with literal
SIDs (SG2-25 to SG2-27); Registry rows (SG2-28); directories, files and the shortcut (SG2-14, SG2-30); a scan of every
string for `[%`, per-user folder properties, `[SourceDir]`, `[OriginalDatabase]`, `[CURRENTDIRECTORY]`, `[SetupExeDir]`,
`C:\Users`, `[LogonUser]` and `[UserSID]` (SG2-31; the favorites, recent, send-to, templates, pictures, net-hood and
print-hood folders added by C1-F07; `[LogonUser]` is allowed only in the setup page's text that names the account,
`[UserSID]` only in the setter `SetPerfyUiReader`, item 211); the exact `_Streams` set (the embedded cabinets,
`Binary.PerfySetup`, `Icon.perfy.ico`, the summary information) and no `_Storages` entry (C1-F07); launch conditions and
the upgrade rows; the embedded cabinet expanded with System32 `expand.exe` and compared file by file with the build
(SG2-32 without `msiexec /a`); FindRelatedProducts, LaunchConditions and MigrateFeatureStates unconditional in
InstallExecuteSequence before InstallValidate (C1-F02: a `/qn` install runs no UI sequence); and the golden
comparison of every table, which fails on any text difference and reports it row by row with the table's name,
counting repeated rows (C1-F02).

SG2-33 evidence (C2-F07): the slow-tier parser campaigns ran on 2026-10-04 12:12 UTC at `89a0c1b` plus the
campaigns of this change (`cargo nextest run --profile slow -p perfy-broker --lib -E 'test(/^(data|jobs)::tests::slow_/)'`):
`slow_customactiondata_campaign_of_a_million_cases` (10^6 random texts), `slow_customactiondata_mutation_campaign_of_a_million_cases`
(10^6 mutations of the setter text) and `slow_reader_sid_campaign_of_a_million_cases` (10^6 generated SIDs against
a reference): 3 passed, 8.0 s.

Lint record (D-F01, C1-F05): step 7 reads the package before and after the lint and requires the same SHA-256, then
writes `target\msi\<package>.lint.json` (package, SHA-256, commit, `clean` or `dirty` for the build inputs, the
`changelog` result, lint `ok` or `blessed`, the golden's SHA-256, `broker_features` (`rmsdk`, M4b.7, or `none`), the
releases of the bundled PresentMon and PawnIO modules with their pinned SHA-256, the SHA-256 of every payload file).
`cargo xtask stage`
refuses an `.msi` payload (by name or compound-file signature) without such a record for that exact file, from the
current commit, with a clean tree and `lint: ok`; the `--payload` hash must match as before. R475-F1 (2026-12-06):
the commit and the tree state are read before the build and again at step 7, and no record is written when either
changed (a commit by another session during the build) or the binaries carry another commit (a blessed build only
reports it); the build inputs (`msirecord::BUILD_INPUTS`) include `assets\`, `CHANGELOG.md` and `LICENSE`, which the
window compiles in and the package binds, and a test scans the sources for any other such input.

VC runtime: DEC-86's prerequisite (a pinned `vcruntime140.dll` version, its System32 file search and launch
condition) was removed by DEC-186; the executables carry the VC runtime. The Windows 11 check
was verified in a non-installing `OpenPackage` session (M5.242, 2026-10-06, package 0.1.135): after AppSearch, `PERFY_OS_BUILD` was 26200 on
the development PC and the condition true; the same session's evaluator reads "22000" as true, and "21999", "19045", an
empty value and "abc" as false. Windows 10 itself is a plan line of the MSI-T suite.

The condition truth table is evaluated by the engine (SG2-23, M4b.11: `scripts/dev/msi-truth-table.ps1`, record in
[../dev/msi-tests.md](../dev/msi-tests.md) §5). Step 7 of the build runs leakcheck on the package's tables, summary
and payload (V8, SG6-10).

Not built:

- the administrative image (`msiexec /a`, SG2-32);
- the V1 hook (`cargo xtask msi` in the per-commit gate when `installer/` or the setup code changes);
- a staged step that runs the test-only injected-failure package for MSI-T3, which runs in Windows Sandbox instead
  (item 727, [../dev/msi-tests.md](../dev/msi-tests.md) §8; the package exists: `cargo xtask msi
  --test-variant` builds it into `target\msi\test\`, a deferred action with an entry point the DLL does not export
  fails the transaction after `PublishProduct`; the lint refuses it by its markers `PERFY_TEST_VARIANT` and
  `PerfyTestInjectedFailure`, and no lint record is written, so `cargo xtask stage` refuses it; SG2-42, C1-F01);
- reproducible PE builds (`/Brepro`): payload hashes change with every build, so the audit compares the package with
  the build it came from.

SG2 review list (M3b-MSI, 2026-10-04): the 11 exports of that date and `crates/perfy-broker/src/setup/` (data, plan,
tree, jobs, system, lib); `build.rs` (static C runtime link arguments); the privileged tables in
`installer/expected/tables.txt` line by line; the new unsafe code of `perfy-win`: `msi.rs` (19 blocks, plus 14 in its
test fixture), `svcsetup.rs` (24), `regsetup.rs` (10), `groups.rs` (7), `fsobj.rs` (3, the no-follow rename),
`account.rs` (1), and `scm.rs`'s `wide_ptr` now crate-visible; `xtask` `tools.rs` and `msi.rs` (WiX started with a
cleared environment); the ICE57 suppression and the accepted warnings; the unsigned `wix.dll` (tools.md).

Staged install steps (M3b.7; SG2-39, SG2-40; the install first ran as MSI-T1; the state of the
uninstall cases is in msi-tests.md):

- `scripts/admin/steps/msi-install.ps1`, `msi-uninstall.ps1` and `msi-uninstall-purge.ps1`: thin entry scripts over
  `PerfyAdmin.psm1` (region "MSI install and uninstall"); the usual preconditions (exit code 2: `-NoProfile`
  host, genuine staging folder, bundle against STAGE.txt), then a canonical `-ReaderSid` (the custom action's
  stricter shape) and, for the install, exactly one `payload/perfy-<version>-x64.msi` with its lint record
  `payload/<package>.lint.json` (added to the bundle by `cargo xtask stage`; same SHA-256, `lint: ok`, clean tree).
  An install or upgrade whose `ADDLOCAL` does not name Broker over a product with the Broker feature installed
  locally (`MsiQueryFeatureState` = 3) is refused before msiexec (exit 2 in the entry script, again in the step):
  an explicit `ADDLOCAL` does not carry installed features over, so the broker would be removed with no Perfy
  action and `RmsdkDir` left behind (SG3B-F15, Q2). The module functions take `-DropBroker` for a deliberate
  removal; no staged entry script passes it (the bootstrap passes `-Staging` and `-ReaderSid` only).
- Before msiexec: the SG2-39 policy values are re-read in HKLM, in the elevated session's HKCU and in the reader's
  hive `HKU\<ReaderSid>`; any of them, with any data, stops the step; the `msi.dll` version, the OS build and UBR,
  the package SHA-256, commit, ProductCode, ProductVersion and UpgradeCode (which must be Perfy's) and a pre-state
  snapshot (`Get-PerfyMachineState`: Perfy* services, the service SID in 544/558/559 by SID, `HKLM\SOFTWARE\Perfy`,
  Run value, event source, install folder, `C:\ProgramData\Perfy*`, products of the UpgradeCode) go into the
  result JSON.
- msiexec: `<System32>\msiexec.exe /i <staging>\bundle\payload\<package> /qn /norestart /l*vx
  <staging>\results\msi-install.log READER_SID=<sid> ADDLOCAL=Core[,FrameTiming]` (Core named explicitly; Broker not
  selected; FrameTiming kept as installed, given to a machine without Perfy, and changed only by the step's
  `-AddFrameTiming` or `-RemoveFrameTiming`, SG4-F10, DEC-106 D3; dropping an installed FrameTiming is refused
  before msiexec unless the staged package carries the SG4-F08 fix (its FrameTimingOff conditions, read by
  `Test-PerfyPackageRemovesFrameTiming`), R4-F03; over an installed product whose features cannot be read the
  step stops whatever the switches, as its ADDLOCAL would drop an installed Broker it cannot see, R4-F04, R6-F01), or `/x {ProductCode} ... [PERFY_PURGE=1]` with the one ProductCode registered for Perfy's UpgradeCode
  (read from the two per-machine UpgradeCodes keys). The package must lie under `<staging>\bundle\payload\`.
  Working folder: the staging folder; environment: the elevated session's own with PATH limited to System32 and
  TEMP/TMP in `<staging>\tmp` (admin-only). Exit codes 0 and 3010 are success (3010 is the step's exit code then);
  every other code fails the step. `-WhatIf` records the exact command line and runs nothing.
- After an install (results in the JSON, each as a named step): the service state 20 s later (B2-F06: RUNNING is
  reported before the start checks); the install folder holds exactly perfy-collector.exe, perfy-agent.exe,
  perfy.exe and, since item 713, THIRD-PARTY-NOTICES.txt (plus PresentMon-2.6.0-x64.exe, 2.5.1 before item 357, and
  PresentMon-LICENSE.txt with FrameTiming since M8.7, and perfy-broker.exe and the four files of
  `pawnio\` with Broker) with the SHA-256 of the lint record; the service's
  registry configuration (type, start, error control, quoted image path with `--service`, `NT SERVICE\Perfy`, SID type
  1, SeChangeNotifyPrivilege only, preshutdown 10 s, RESTART 5/30/60 s with a one-day reset, non-crash flag, no command,
  no reboot message, no delayed start); the service DACL from `sc.exe sdshow`; the data tree's owners and exact DACLs;
  memberships (558 yes, 559 with FrameTiming, 544 never); `ReaderSid`, no `Setup` subkey and the key's protected DACL;
  without Broker no `RmsdkDir` and no `PawnioDir` (SG5-F14); the Run value; the event source; one product. The raw
  output of `sc.exe qc`, `qsidtype`, `qprivs`, `qfailure`, `qfailureflag`, `sdshow` and `showsid` is recorded for the
  review (the checks read the registry, not this localized text).
- After an uninstall: no Perfy service, membership, `HKLM\SOFTWARE\Perfy`, Run value, event source, install folder
  or product; the data root kept, or gone after a purge.
- `scripts/admin/reader-sid.ps1` prints the reader SID in the user's own non-elevated window and refuses an elevated
  token; `cargo xtask stage` reads the same value and refuses an elevated session too.
- Tests (`scripts/admin/tests/MsiStep.Tests.ps1`, both shells, non-elevated): every SG2-39 value detected on an
  HKCU seam (a zero DWORD and a string included; an empty key, an absent key and other values pass; an unloaded
  reader hive is noted), the reader-SID cases, the exact command lines, the exit-code mapping, `-WhatIf` running
  nothing, the packed-GUID product lookup, the UpgradeCode equal to `perfy.wxs`, the package and record refusals,
  the file, data-tree (TEMP fixture), service-configuration and machine-state checks with each deviation, and both
  whole steps under `-WhatIf` (including a policy stop before msiexec and zero or two products refused).

Staged upgrade with the Broker feature (M4b.9; MSI-T4, SG3b-03 to SG3b-05, SG3b-07, SG3b-09, SG3b-10; first run
2026-10-05): `scripts/admin/steps/msi-upgrade.ps1` over `Invoke-PerfyMsiUpgradeStep`. Preconditions
(exit code 2) as for the install, plus exactly one installed Perfy product, `Device.dll` and `Platform.dll` in the
pinned SDK folder, and no `\\.\pipe\Perfy.Broker.v1` while `PerfyBroker` is not running (SG3B-F11: a process holding
the name would make the new broker refuse its start and the upgrade roll back; the name is found in the pipe listing
and never opened from the elevated session, so the holder's process and owner are left to a non-elevated check; the
same check runs again just before msiexec); the lint record must say `broker_features: rmsdk`, and the package's ProductCode must differ
from the installed one. msiexec: `/i <package> /qn /norestart /l*vx <staging>\results\msi-upgrade.log
READER_SID=<sid> ADDLOCAL=Core[,FrameTiming],Broker RMSDK_DIR="C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin"`
(FrameTiming as installed unless the step names a change, SG4-F10; an unreadable feature state without a named change
stops the step);
then the reader's agent, read once and never waited for (DEC-121, BC-185, DEC-111, MSI-T14,
`Read-PerfyAgentAfterUpgrade`): the record (`agent`) holds `byRestartManager` (a supervisor `--supervise` and its
worker of the reader run from the install folder, which after msiexec only Restart Manager's restart gives; a
supervisor `--supervise --replace` was started by a window, item 360; a detail, not judged), the supervisors' parent
images (`parents`, R9-F04), the installed `ReaderSid` list and the problems;
step `agent-account` fails only when an installed agent runs as an account outside that list or with an unreadable
owner (another configured reader's agent is not foreign, R9-F03). Nothing is started from the elevated session: the
step prints one line, "Perfy agent: restarted by Restart Manager.", "Perfy agent: running, started by the Perfy
window." or "Perfy agent: not restarted. Open Perfy from the Start menu, which starts it; if Perfy is already open,
click Start Perfy agent on its Now page (or sign in again)." (DEC-180). The routine upgrade records no
frame-timing evidence: SG4 C4 is the separate optional step below;
the module renders property values with a space in msiexec's documented `NAME="value"` form
(`ConvertTo-PerfyMsiexecArgumentLine`, no double quote allowed in any value; the staged upgrades are its test against
msiexec itself, SG3B-F13: a different parse gives a value that `PerfyBrokerOn` refuses, and the upgrade
rolls back with 1603) and runs that line unchanged
(`Invoke-PerfyProcess -ArgumentLine`). After it: both services' runtime (the collector as `NT SERVICE\Perfy`, the
broker running as LocalSystem; DEC-121: no fixed 20 s settle, `Wait-PerfyServiceStarted` waits up to 20 s for the
collector's `INFO  host: service started version="<staged ProductVersion> (` record written at or after its process
start, matched only right after the record's time (R25-F02) and only for the staged build (R25-F03), which the collector writes
after its start checks and after it created its UI pipe, its last refusal point, and step `service-running` then
also requires the same process ID as before the wait, `Get-PerfyServiceStartedProblem`), the broker's accepted controls read from the SCM (`ServiceController`'s private
`_commandsAccepted`, cross-checked with `CanStop` and `CanShutdown`: exactly stop, shutdown, preshutdown and power
events), files with the audited hashes including `perfy-broker.exe`, the registry configuration and the raw `sc.exe`
queries and DACL of both services, `Get-ProcessMitigation` of the broker (its own set) and of each rmsdk helper
running (the creation set and the settings it must never have; the System32 ProcessMitigations module, which loads
in both shells and is not under PowerShell 7's `$PSHOME`; R25-F01: the helpers are listed and judged after the
broker events below, `Invoke-PerfyHelperMitigationCheck` waits up to 10 s for a process of each helper role the
events show Running, and the PawnIO role whenever PawnioDir is configured and the PawnIO driver runs (R25b-F01, also
without `-WithPawnio`), and fails `helper-mitigations-<role>` when none is listed, so a helper is never left unjudged;
R25-F06: after the last check the broker is read again and must still run as the same process,
`broker-still-running`; BC-500),
the AMD driver's state, the collector's connection (the
broker keeps one listening instance of `Perfy.Broker.v1`, so 2 or more instances in the pipe listing mean a
connected client, which its DACL limits to `NT SERVICE\Perfy`; up to 90 s for the collector's backoff), the
`PerfyBroker` events since the new broker process's start (R4-F05; step `broker-start` fails when that start
time cannot be read, R6-F03) (SG3B-F05, Q4 option B: Information event 1 is the Ryzen Master source's state,
written as `rmsdk: Running after a passed side-effect check (modules=<n>; privileges=<list>)` at each verified start,
when the state or reason changes, and at the end of a helper run when its text differs from the last state event
(a crash after the helper's own `Transient` statuses, item 292 follow-up review L-1), at most 30 per hour, and 30 more
for the statuses the helper sends during a run (follow-up review I-4); event 2 is an admitted collector connection;
event 3 an error; event 4, since item 429 (HRS-5), is the PawnIO helper's Super I/O chip IDs, `pawnio: Super I/O chip
IDs 0x2E=<v> 0x4E=<v>`, when a Super I/O detection reads other words than the last line written (30 an hour, silent past it), in an id of its own so that the newest event 1 of a source stays
its state; event 5, since item 473, names a bus the PawnIO helper holds after its failed cycles and the error of the
last one, `pawnio: the <bus> is held after 5 failed cycles in a row, until the next start or resume: <error>`, when
that line differs from the last one written since the helper last started or was told to `Resume` (30 an
hour, silent past it), in an id of its own for the same reason and
so that the newest event 4 stays the chip IDs line). Step `helper-running` fails when the pinned driver runs and no verified start was written within
60 s, when the helper holds any privilege but SeChangeNotifyPrivilege (SG3b-03), or when the newest rmsdk state after
the verified start is not Running (SG5-F10; each source's evidence reads only its own `<source>: ` events, which
interleave, SG5-F11), except two states recorded with a note: a read failure caused outside the installation
(HELPER-OUTSIDE, BC-2911), and the records the Ryzen Master helper skips (records of zeros, item 292; values outside
their range, item 301), which the step waits for at most 5 s more,
as for a contended bus, and records as no reading proven, their cause not established (item 292 follow-up review
L-2); step `collector-admitted` fails
without event 2; the newest state and the helper's privileges are recorded. Then the data tree, the installed state with `RmsdkDir` and the broker event
source and without `RmsdkDisabled` (no SDK side effect), the MSI-T4 comparison of the pre- and post-state, and the
log check. Tests: `scripts/admin/tests/MsiUpgrade.Tests.ps1` (both shells, non-elevated, valid with Perfy
installed).

Frame-timing evidence (DEC-121, SG4 C4): `scripts/admin/steps/frame-timing-evidence.ps1` over
`Invoke-PerfyFrameTimingStep`, an optional staged step with no payload and no msiexec, run only when the capture or
PresentMon code changes (the evidence was taken on 2026-10-10). Preconditions (exit code 2):
those of every step, a canonical reader SID, exactly one installed Perfy product with the FrameTiming feature. It
records whether `Perfy_PM` and `RSXTraceSession` run before the capture, the collector's state (`service-running`),
then the reader's agent (`Invoke-PerfyAgentConnectedStep`, step `agent-connected`: when the agent runs, up to 60 s
for the collector's `agent connected` record of its worker from the installed image, R9-F02; when it does not, one
printed request, "The Perfy agent is not running. In your normal session (not this administrator window), open Perfy
from the Start menu, which starts the agent; if Perfy is already open, click Start Perfy agent on its Now page. Nothing
to do here: this step continues by itself once the agent runs (waiting up to 5 minutes).", and up to 300 s; a
supervisor counts with the Run value's `--supervise` or the window's `--supervise --replace`, item 360; an installed
agent of another account fails, R9-F03), and with a
connected agent the evidence (`Invoke-PerfyFrameTimingEvidence`, step `frame-timing`: the printed request asks the
user to bring a 3D app of the reader session to the front and keep it there, without switching to another window,
until the step says the capture is done (up to 180 s for the capture to start, 75 s of capture, up to 60 s for the
frame-rate summary; `Get-PerfyFrameTimingRequest`); whether `Perfy_PM` and `RSXTraceSession` run during the capture
and after a service stop, and the session names added or removed between before and after, read from CIM
`MSFT_EtwTraceSession` (never the session lists, R4-F06); the first child's mitigations; item 361: the collector
stops its PresentMon child when the app leaves the foreground for 5 s and starts a new one when it comes back, so the
step lists the collector's children every second for 75 s, each with its creation and CPU time from one CIM row
(`Measure-PerfyPresentMonChild`, record `children`: each child's command line, parent, creation, CPU and the time it
was counted; a child is its process ID and creation time, and when a listing fails the children read before are
read on by ID and creation time and the failure is reported), checks the command line and parent of every listed
child and the job limits of every child whose start or stop the collector logged in the window, waits for the
frame-rate summary of any of their targets (`Wait-PerfyFpsSummary`), and judges the CPU of all children over the
time PresentMon ran, which must reach 60 s of the window, against the 1.5 % budget (`Get-PerfyPresentMonCoverage`);
when the summary, enough running time or a stopped child's CPU reading is missing and children stopped in the
window, the result names the foreground changes (or the app's end, or the collector's other reason, read after a
"the target changed" prefix) as why the evidence is incomplete, while a failed listing or log read, a child that
was not read without stopping, and a log that may have left PresentMon records out (its limit of 20 records per key
and minute) are problems of their own; the collector's PresentMon records are kept as their judged values only
(`presentmonRecords`: time, kind, child and target PIDs, job-limit check, run time, stop cause with a fixed detail,
suppressed count; never their text, whose stop reasons name the foreground program, BC-147); no PresentMon process
after the stop (`presentmonAfterStop`: IDs only); the service SID's membership of
S-1-5-32-559 (not the member list); the service started again; a capture that never starts names a missing or
unconnected agent instead of the user's 3D app; a service that cannot be read fails the step before the request,
and nothing is stopped).
Without a connected agent `frame-timing` fails with "the agent is not running" instead of waiting for a 3D app the
collector cannot see. `-WhatIf` records the reads before the capture and waits for, stops and starts nothing. Tests:
`scripts/admin/tests/FrameTiming.Tests.ps1` (both shells, non-elevated).

PawnIO in the upgrade (M9.14, DEC-105 Q1): from M9.13 the Broker feature installs the pinned PawnIO modules and
`COPYING` into `C:\Program Files\Perfy\pawnio\`; the `files` check covers that folder (one subfolder level), with
the record's hashes refused unless they equal the pins (`$PerfyPawnioModules`, pinned to `xtask/src/pawnio.rs` by
the tests). `msi-upgrade.ps1` passes no `PAWNIO_DIR`, so `PawnioDir` must be after the upgrade what it was before
(an empty property keeps a stored value). `scripts/admin/steps/msi-upgrade-pawnio.ps1` is the same step with
`-WithPawnio`, to run only after SG5: precondition `PawnIOLib.dll` in `C:\Program Files\PawnIO` (read-only), and
msiexec gets `PAWNIO_DIR="C:\Program Files\PawnIO"` after `RMSDK_DIR`; the installed state then needs `PawnioDir`
equal to that folder and no `PawnioDisabled`, the PawnIO driver's state is recorded, every running helper's
mitigations are checked against its own launch set, chosen by its command line (`--helper rmsdk`: the helper set;
`--helper pawnio`: that set plus the dynamic-code prohibition and the Win32k disable; SG5-F11), and step
`pawnio-helper-running` fails when the PawnIO driver runs and no `pawnio: Running after a passed side-effect check`
event with SeChangeNotifyPrivilege only was written within 60 s, or a later PawnIO state is not Running, or
an event 5 newer than that start names a bus the helper holds (item 473, review R-2: since item 472 a bus
that fails at every start no longer keeps the helper from Running); the wait keeps a newest PawnIO Running
state for 25 s before it ends (`$script:PawnioHoldMilliseconds`: a DIMM bus that fails at the start is held
about 20 s later), so the step takes up to 25 s more when the PawnIO helper runs.

The MSI-T cases of §7.8 that are still to be scripted or run are listed in
[../dev/msi-tests.md](../dev/msi-tests.md); the expected duration of a staged step is stated with its bootstrap.

## 8. DD3 inputs: MSI build tool (decided at M3b)

DD3 chose between (a) WiX Toolset 7.0.0, used at build time only, pinned and signature- and hash-verified, and (b)
Perfy's own MSI authoring through Windows' `msi.dll`. Decided on 2026-10-04: (a) (DEC-83). The build uses WiX 7.0.1
since 2026-11-19 (item 356); its version, size, hashes, signatures and checks are in
[../security/tools.md](../security/tools.md), "WiX Toolset 7.0.1", and pinned in `xtask/src/tools.rs`. This chapter
keeps the inputs of the decision: the facts below come from the MSI research of 2026-10-03, and the statements about
what Perfy does are today's. Items not marked "verified locally" were taken from published sources.

### 8.1 WiX Toolset 7.0.0

- **Release and support**: v7.0.0 published 2026-04-06 (tag `v7.0.0` → commit
  `b8977d6f88e7b68e000bac226a2814f236770570`; the tag is unsigned). v6.0.2 (2025-08-28)
  receives security fixes only until 2027-02-05 (the previous major is supported for 10 months after the next one
  ships); v3, v4 and v5 left community support on 2026-02-06. `wixtoolset/wix` has no published security advisory;
  `wixtoolset/issues` has three from 2024 (GHSA-jx4p-m4wm-vvjg, GHSA-rf39-3f98-xr7r, GHSA-7wh2-wxc7-9ph5), covering
  Burn bundles (CVE-2024-24810, fixed in 4.0.4 and 3.14.0) and RemoveFolderEx following junctions (CVE-2024-29188,
  fixed in 4.0.5 and 3.14.1). A fork advisory, GHSA-g4v6-69p6-q3p4, concerns Burn using `C:\Windows\Temp` as SYSTEM.
  Perfy uses none of these components.
- **Form used**: the NuGet .NET tool package `wix`; of 7.0.0: 4,584,451 bytes, net8.0 only, RollForward=Major; contains
  wix.dll with a wix.exe apphost, WixToolset.Core*.dll, wixnative.exe, mergemod.dll, `cubes\darice.cub`,
  `cubes\mergemod.cub` and NuGet client libraries; licence file `OSMFEULA.txt`; SHA-512 (base64)
  `4GbdoDWjm0QmBLyJ8PPiknXomjI5vHat4H27AB6NNGzFpbEhN9Xw0kiPQokZ3zH8F1RcjvDSn8yGDXwKxlW8Tg==`; published
  2026-04-06T23:15:03Z. Not used: the MSBuild SDK `WixToolset.Sdk` 7.0.0 (21,064,703 bytes, cannot be lock-file
  pinned, in-process build tasks, .NET CLI telemetry) and the GitHub `wix-cli-x64.msi` (per-machine install that edits
  the system PATH and installs 14 extensions).
- **Licence**: source under MS-RL (Copyright (c) .NET Foundation and contributors); binaries (NuGet and GitHub) under
  the Open Source Maintenance Fee (OSMF) EULA v1.1. The fee applies only to users who use the software as part of
  revenue-generating activities and have an annual gross revenue of at least US$10,000; it is "not a license fee".
  Acceptance happens by accessing or using the binary release. A personal tool, or a later free open-source release
  with no revenue, owes no fee; reassess if Perfy ever earns money. MS-RL obligations attach only to files containing
  WiX code; a core-schema MSI without WixUI, extension or DTF custom actions embeds none.
- **EULA enforcement**: every `wix` command except `help`, `version` and `eula` fails with WIX7015 unless the EULA is
  accepted. The xtask passes `-acceptEula wix7` per invocation (no state left). Not used: the MSBuild property
  `AcceptEula=wix7`, and `wix eula accept wix7`, which writes `%USERPROFILE%\.wix\wix7-osmf-eula.txt`. Accepting is a
  decision, recorded in [../decisions.md](../decisions.md) (DEC-83).
- **Pinning and verification**: NuGet cannot hash-pin WiX (a local tool manifest stores only the version;
  `packages.lock.json` covers PackageReference packages only; MSBuild SDK packages never enter the lock file). Pinning
  therefore uses four checks:
  1. the exact version;
  2. the nupkg SHA-512 equal to the NuGet catalog `packageHash`;
  3. signatures: `dotnet nuget verify --all -v normal` must show the author signature (subject and SHA-256 recorded)
     and the nuget.org repository signature `CN=NuGet.org Repository by Microsoft`, SHA-256
     `1F4B311D9ACC115C8DC8018B5A49E00FCE6DA8E2855F9F014CA6F34570BC482D` (valid until 2027-05-18); without an author
     signature, record that and rely on the hash and the repository signature; `Get-AuthenticodeSignature` on every
     extracted `.dll` and `.exe` must show one valid signer;
  4. a SHA-256 list of every extracted file.
  Acquisition, once per version, in user context through `cargo xtask tools wix-fetch`: it downloads
  `https://api.nuget.org/v3-flatcontainer/wix/7.0.1/wix.7.0.1.nupkg` with System32 `curl.exe` and a generic
  User-Agent, checks its SHA-256 and signatures, and extracts it with System32 `tar.exe` to a dedicated folder
  (`%LOCALAPPDATA%\Perfy-tools\wix-7.0.1`; NuGet does not re-verify packages already in its global folder). The
  hashes, signer fingerprints and source commit are recorded in [../security/tools.md](../security/tools.md) and the
  list of point 4 in `installer/wix-7.0.1.sha256`; `cargo xtask msi` compares every file with it before each build
  (`cargo xtask tools wix-verify` runs that check alone). Weaker alternative: a local tool manifest with a
  repository `nuget.config` (cleared sources, nuget.org only, `signatureValidationMode=require`, trustedSigners with
  owner `wixtoolset`, dedicated globalPackagesFolder) plus the same hash checks.
- **Invocation**: `C:\Program Files\dotnet\dotnet.exe exec --runtimeconfig <repository>\installer\wix.runtimeconfig.json
  <tool>\pkg\tools\net8.0\any\wix.dll build -arch x64
  -d Version=<x.y.z> -bindpath bin=<folder> -bindpath icon=<folder> -intermediatefolder target\msi\obj
  -pdbtype none -o target\msi\perfy-<version>-x64.msi installer\perfy.wxs -acceptEula wix7`
  with no `-ext`, then `wix.dll msi validate` with the same EULA option. Absolute paths only, no PATH lookup, no
  `dotnet tool run`. The xtask refuses to run WiX if one of the variables that change what the .NET host loads is set
  (`DOTNET_HOOK_VARIABLES` in `xtask/src/tools.rs`: among others DOTNET_STARTUP_HOOKS, DOTNET_ADDITIONAL_DEPS,
  DOTNET_SHARED_STORE, DOTNET_ROOT, DOTNET_ROLL_FORWARD and the CORECLR and COR profiler variables), starts it with a
  cleared environment, and sets DOTNET_CLI_TELEMETRY_OPTOUT=1 and DOTNET_NOLOGO=1 for every `dotnet` call (CLI
  telemetry includes a hashed MAC address).
- **Validation**: WiX ships `darice.cub`, so neither Orca nor MsiVal2 is needed (their Microsoft-signed installers are
  in the Windows SDK x86 bin folder but not installed; no `.cub` file on disk; verified locally). `wix msi validate`
  runs the ICEs through the Windows Installer service and fails (WIX0216 / WIX0217) in non-interactive, non-elevated
  sessions. It works in the interactive non-elevated session under Administrator protection (§7.10).
- **.NET runtime**: .NET 10 since 2027-01-01 (DEC-88 item 8, item 712), LTS until 2028-11-14. The tool targets net8.0
  with RollForward=Major, which chooses .NET 8 while it is installed (its support ended on 2026-11-10), so the xtask
  passes `installer/wix.runtimeconfig.json` (Microsoft.NETCore.App 10.0.0, rollForward LatestMinor). It prints the
  runtime WiX runs on and refuses to start WiX without .NET 10. The package built on .NET 10 equals the one built on
  .NET 8 but for its two new GUIDs and its times ([../security/tools.md](../security/tools.md)).
- **Settings that need a custom action with any tool**:
  - Failure actions 5 s / 30 s / 60 s: Microsoft documents MsiServiceConfigFailureActions as "not working as expected"
    and recommends a custom action; WiX v7 still emits warning WIX1149 for this table family; WiX's
    `util:ServiceConfig` has a single `RestartServiceDelayInSeconds` and a reset period in days.
  - Group membership of `NT SERVICE\Perfy`: `util:User` / `GroupRef` fails with 0x8007056B (ERROR_NO_SUCH_MEMBER) for
    virtual accounts and references groups by localized name.
  - ProgramData creation, quarantine and purge: tables cannot detect a pre-created, attacker-owned folder or a
    junction; re-ACLing or deleting through a junction as SYSTEM is the bug class of GHSA-jx4p-m4wm-vvjg
    (CVE-2024-29188).
  - The tooling research also proposes applying every `ChangeServiceConfig2W` setting (privileges, SID type,
    preshutdown, failure actions, non-crash flag) from the custom action with read-back; the security research keeps
    MsiServiceConfig for the settings it supports, with the reinstall event so that a repair re-applies them. §7.4
    follows the approved "native tables wherever possible", with a read-back of every setting (§9 item 2).
- **What the WiX core schema covers natively**: ServiceInstall with `Account='NT SERVICE\Perfy'` and no Password,
  ServiceControl, PermissionEx (writes MsiLockPermissionsEx; MSI 5.0, checked by ICE104; full descriptor including
  owner; SDDL cannot reference properties), RegistryKey with `ForceDeleteOnUninstall`, Shortcut, MajorUpgrade,
  features, Property `Secure`, MediaTemplate `EmbedCab`. A DLL custom action is authored as `<Binary>` plus
  `<CustomAction BinaryRef=… DllEntry=… Execute='deferred' Impersonate='no' Return='check'/>` (type 3073), a rollback
  twin and `<SetProperty>` for CustomActionData. `util:EventSource` is avoided (it pulls in the Util extension).
- **Custom-action DLL in Rust (either option)**: a cdylib exporting
  `#[unsafe(no_mangle)] pub extern "system" fn PerfyX(h: MSIHANDLE) -> u32`, returning ERROR_SUCCESS, 1603 or
  ERROR_NO_MORE_ITEMS. `windows-sys` 0.61.2 feature `Win32_System_ApplicationInstallationAndServicing` exposes
  `MsiGetPropertyW`, `MsiSetPropertyW`, `MsiProcessMessage` and `MsiGetMode` through raw-dylib (no `msi.lib`). No EXE
  custom actions: they report only an exit code, write nothing to the MSI log and cannot run after RemoveFiles. A
  deferred action can read only CustomActionData, ProductCode and UserSID.
- **Rejected tools**: building WiX from source (needs Visual Studio C++, produces unsigned binaries, keeps the WIX7015
  check, enlarges the build-time trust surface); cargo-wix 0.3.9 (defaults to WiX v3); cargo-packager 0.11.8
  (downloads WiX 3.11 at build time); MSIX (`desktop6:Service` accepts only localSystem, localService or
  networkService, needs restricted capabilities and has no custom actions).

### 8.2 Own authoring through msi.dll

- **Feasible with documented APIs**: `MsiOpenDatabaseW` with `MSIDBOPEN_CREATE`; `CREATE TABLE` and `INSERT` through
  `MsiDatabaseOpenViewW` and `MsiViewExecute`; `MsiRecordSetStreamW` into Binary and `_Streams` (Media cabinet
  `#perfy.cab`, file sequence equal to the cabinet order); `MsiGetSummaryInformationW` and `MsiSummaryInfoPersist`;
  the cabinet built with System32 `makecab.exe` or the `cabinet.dll` FCI API. An IDT-file route also works with the
  Microsoft-signed `MsiDb.exe` (`-c`, `-i`, `-e`, `-a`, `-x`), `MsiFiler.exe` and `MsiInfo.exe` (present locally; verified locally).
- **Effort**: about 1.5-3 kLOC plus about 25 table schemas, a complete `_Validation` table, the standard action
  sequences, component and KeyPath rules and stable GUIDs: about 1-2 weeks to reach a clean ICE run, re-implementing
  what WiX already validates. Validation still needs `darice.cub` (WiX's copy, or the SDK's MsiVal2 / Orca, whose
  installation is an admin step). The std-only xtask would need FFI. The SDK's VBScript helpers (WiStream, WiSumInf,
  WiMakCab.vbs) are avoided because VBScript is deprecated.
- **Trade-off**: no third-party build tool and no EULA, against owning the validation burden.
- **Research recommendation**: WiX 7.0.0 (CLI, core schema, vendored and hash-pinned) with one audited Rust
  custom-action DLL; `msi.dll` authoring stays plan B if WiX's licence or supply chain becomes unacceptable. In both
  options the independent audit (table export and golden diff with `MsiDb.exe`, payload hashes) uses Microsoft tools.

## 9. Open points for M3b

Every point is decided; the list keeps the question, the paragraphs after it what is built.

1. Custom-action DLL location: installed with the product and run from the install folder (approved plan), or
   streamed from the Binary table and extracted under `C:\Windows\Installer\` (both research results). The lint types
   and the uninstall sequencing (before RemoveFiles) follow the choice.
2. Service settings: MsiServiceConfig for SID type, privileges and preshutdown (approved plan, security research), or
   every `ChangeServiceConfig2W` setting in the custom action (tooling research). Failure actions go through the custom
   action in both cases.
3. Broker as a feature (approved) or as a separate `perfy-broker.msi` (security research); decided by MSI-T9.
4. Restart Manager: restart registration (approved) or `MSIDISABLERMRESTART=1` without registration (security
   research); decided by MSI-T14.
5. Location of the reader and vendor-folder settings: HKLM key written by the MSI (approved) or `config.toml`
   (pre-MSI design); one location only.
6. Static CRT (`+crt-static`) for the collector and the broker in addition to the custom-action DLL, so that no
   VCRUNTIME140 import can resolve through the user-writable machine PATH entry until the M0b.4 fix; the Ryzen Master
   shim would then move to `/MT`.
7. `perfy-collector --install` / `--uninstall`: kept as a development and test path over the shared setup library, or
   removed so that the MSI is the only installation path.
8. Repairs after the 7-day staging cleanup: fail closed with 1612 (research recommendation), or a permanent admin-only
   package cache.
9. Install UI: basic progress only (research recommendation), or a small hand-authored dialog to confirm READER_SID and
   features.

As built (§7.10): item 1 the Binary table (a commit-time purge runs after RemoveFiles); item 2 MsiServiceConfig plus
the custom action's failure actions and full read-back; item 3 a feature; item 4 no `MSIDISABLERMRESTART`, only the
agent's supervisor registers for a restart (DEC-111, §6); item 5 the HKLM key (`ReaderSid`, `RmsdkDir`,
`PawnioDir`); item 6 below; item 7 removed: the collector has no such options and the MSI is the only installation
path; item 8 fail closed with 1612 (§7.5); item 9 own dialogs, which confirm the reader account and the features
(DEC-194).

Item 6 (DEC-186, 2026-11-08; it replaced DEC-86 of 2026-10-04, which kept the dynamic VC runtime as a prerequisite):
every executable links the VC runtime statically (`+crt-static`, `.cargo/config.toml`) and takes the UCRT from
Windows, `perfy_setup.dll` is fully static, and the package has no VC runtime prerequisite. The images resolve their
imports from System32 only (`/DEPENDENTLOADFLAG:0x800`), and System32 is admin-only; the UCRT keeps receiving
Microsoft's servicing.
