# Security architecture

Perfy splits its work by privilege: a no-admin collector service, an optional LocalSystem broker whose isolated helpers
host the only vendor code that needs SYSTEM, and an agent and UI that run as the user. This document states the
security rules that hold the split together: least privilege, vendor-code loading, the Ryzen Master helper sequence,
process mitigations, PawnIO and hardware safety, the staged admin flow, MSI rules, privacy and the security gates.

Status: v1 design, 2026-10-03, refreshed with each implemented milestone; checked against the code 2026-12-31 (0.3.485)

Sources: approved plan §3, §4.1, §4.2, §4.5, §4.8, §9; detailed plan §3.0, §3.4, §3.10 and its installer edits;
security review ADV-01 to ADV-12, LP-1 to LP-8, DEP-1 to DEP-10 (`wf_e7219b8e-765`); MSI tooling and MSI security
research (`wf_fb9cc75b-d0d`, finished after the plan was approved; it feeds DD3 at M3b). Where sources differ, the
approved plan wins (§13).

Related documents, which hold the full specifications this document summarises:
[architecture.md](architecture.md) (accounts, services, folders, installer, DD3 inputs), [ipc.md](ipc.md) (pipes and
their authentication), [sensors.md](sensors.md) (vendor sources, PawnIO modules, PresentMon),
[../security/threat-model.md](../security/threat-model.md) (assets, adversaries, threats, control values, residual
risks), [../security/gate-checklists.md](../security/gate-checklists.md),
[../security/dependencies.md](../security/dependencies.md), [../security/tools.md](../security/tools.md),
[../decisions.md](../decisions.md).

## 1. Threat model in brief

- **Assets**: SYSTEM execution; hardware access (PawnIO, the AMD driver); collected data (process names, workloads,
  inventory serial numbers); the MSI package (tables and a custom-action DLL executed as SYSTEM).
- **Adversaries**: (a) other local processes and users; (b) supply chain (crates, vendor DLLs, PresentMon, PawnIO
  modules, build tools); (c) tampering with user-writable files; (d) services holding SeImpersonatePrivilege; (e)
  AppContainer and low-IL code (denied by the DACLs, but able to write the Application log); (f) medium-IL code in the
  developer session, which Administrator protection separates from admin. Perfy's workflow must not bridge (f).
- **Website surface: none.** No listener, URI scheme, file association or COM activation; remote pipe clients are
  rejected; the UI renders no web content.
- **Collector blast radius**: stored data, ETW tracing as Performance Log Users (only with FrameTiming), responses to
  every reader, junctions inside its own data and log folders. Hence no impersonation privilege.
- **Accepted residual risks** (threat model §10): build-time compromise before hashing (no separate build account;
  backlog B10); uninstrumented prebuilt `std`; the staged hash is a corruption check, not an authenticity boundary;
  Windows Installer engine escalations; local denial of service (pipe squatting while services are down, held bus
  mutexes, stopping `Perfy_PM`).
- **Facts about the PC** (threat model §11): the model assumes VBS + HVCI, the driver blocklist and Defender.
  Administrator protection may be on (elevation then runs as a separate system-managed admin account), the user's token
  may be in Performance Log Users (DD2), the machine PATH may hold a folder that Authenticated Users can modify
  (`fix-path-acl.ps1`, advice D8), and a board vendor utility's drivers with a CVE history may be loaded.

## 2. Least privilege

### 2.1 Processes

| Process | Runs as | Privileges | Vendor code | Third-party crates |
|---|---|---|---|---|
| `perfy-collector.exe` | service `Perfy`, virtual account `NT SERVICE\Perfy` (S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743); member of Performance Monitor Users (S-1-5-32-558, needed for PDH from a non-interactive logon); member of Performance Log Users (S-1-5-32-559) only while FrameTiming is installed; never Administrators | SeChangeNotifyPrivilege only | PresentMon console exe as a child (M8) | `windows-sys` + `windows-link`, `rusqlite` (bundled SQLite): 13 crates, no proc-macro |
| `perfy-broker.exe` | optional service `PerfyBroker`, LocalSystem; only with the Broker feature | SeChangeNotifyPrivilege only | none in the broker itself | `windows-sys` + `windows-link` only, plus the C++ shim compiled against the user's SDK headers |
| helpers `--helper rmsdk`, `--helper pawnio` | children of the broker (LocalSystem) in a job, started from a verified copy of `perfy-broker.exe` in `C:\Program Files\Perfy\helpers` (DEC-197, §4) | every privilege removed except SeChangeNotifyPrivilege before vendor code | Ryzen Master SDK DLLs; PawnIOLib and modules | as the broker |
| `perfy-agent.exe` | the reader account, medium IL; exits at start unless its token user is a configured reader and it is not elevated | standard user token | ADLX and ADL DLLs from System32; NVIDIA `nvml.dll` from System32 or the NVSMI folder (§3) | `windows-sys`, `amd-adlx` (types and vtables only; `AdlxHelper` never referenced); NVML through the first-party `perfy-gpu-nvidia` |
| `perfy.exe` (UI and CLI) | the reader account | standard user token | none | `eframe` (glow), `egui`, `egui_plot`, `windows-sys` (107 crates on normal edges, UI only) |
| custom-action DLL | inside msiexec's elevated custom-action server (SYSTEM), only at first install, admin feature change, major upgrade and real uninstall | as msiexec | none | `windows-sys` + `windows-link` only, static CRT |

- Required privileges of both services: exactly SeChangeNotifyPrivilege, as an explicit list. Never kept:
  SeImpersonate, SeCreateGlobal, SeAssignPrimaryToken, SeLoadDriver, SeDebug, SeTcb, SeBackup, SeRestore,
  SeTakeOwnership, SeSystemProfile. Without the explicit list, the SCM's SERVICE group would bring
  SeImpersonatePrivilege, which is SYSTEM-equivalent for a pipe server. Any addition needs a probe result and a gate
  note; SeImpersonatePrivilege in any live Perfy token is a gate failure (the start checks of the collector and of the
  broker service refuse any other privilege; each helper removes every other one, or ends, and reports the ones left
  in its start event, §4).
- M0b probed every source as the user and as the real virtual account (temporary demand-start service; no extra group,
  +558, +559; 2026-10-04, [capabilities.md](../hardware/capabilities.md)). LOCAL SERVICE is not a valid stand-in:
  Perflib and ETW grant it, but not service SIDs. A source that fails under the service account moves to the agent,
  never to the broker unless admin is truly required.

### 2.2 Services, folders and pipes (summary)

- Services ([architecture.md](architecture.md) §3): images only `C:\Program Files\Perfy\perfy-collector.exe` and
  `perfy-broker.exe`, passing steps 1 to 3 of §3 (final path, one link, file and ancestors admin-only), otherwise
  service mode refuses to start (no override; development uses the console host); quoted path;
  RESTART-only failure actions (5 s / 30 s / 60 s, reset 1 day, also non-crash; no command, no reboot); preshutdown
  10 s; SID type unrestricted; service DACL
  `D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCLORC;;;IU)(A;;CCLCLORC;;;SU)` (interactive
  and service users get no start, stop, user-defined-control, enumerate-dependents or write right; handlers ignore
  codes ≥ 128);
  group membership by SID, service restart after a change; services registered only by the MSI (§9). The temporary
  M0b probe service was created and removed in one staged batch.
- Agent autostart: one HKLM Run value `perfy-agent.exe --supervise`; non-readers exit at once; the supervisor restarts
  a crashed worker with backoff; `Local\Perfy.Agent` keeps one agent per session ([architecture.md](architecture.md)
  §6).
- Data folder ([architecture.md](architecture.md) §4): `C:\ProgramData\Perfy` is created by Perfy's setup code with
  protected descriptors at creation (root `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;<Perfy SID>)`; `data` and
  `logs` `(A;OICI;0x1301bf;;;<Perfy SID>)` instead of the last entry; `config.toml` `D:P(A;;FA;;;SY)(A;;FA;;;BA)`
  `(A;;0x120089;;;<Perfy SID>)`; the owner is the creating token's default, SYSTEM or Administrators), through handles
  with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`. Any user can pre-create the folder
  (`C:\ProgramData` lets BUILTIN\Users create folders, and the owner keeps WRITE_DAC), so a suspicious existing root is
  renamed `Perfy.quarantine-<UTC>-<16 random hex>` with its owner and content untouched, and a new one is created; if
  the root exists again before the creation, it is quarantined again, at most 3 times in all, then the install fails.
  The setup's "Start empty" choice sets a trusted tree aside too. The collector only verifies at start (folder
  mismatch → refuse to start, `UnsafeDirectoryAcl`; config mismatch → defaults + `ConfigError`) and never changes ACLs.
  Purge deletes a trusted tree and the trusted quarantine folders next to it, never through a reparse point or a hard
  link; an untrusted one is kept and reported. Collector and broker enforce `ProcessRedirectionTrustPolicy`. The
  collector writes one settings file, `data\settings.toml` (the history size and the recording switch), atomically and
  through no link, and reads it strictly at start; a rejected file means recording on and Keep summaries (RS-4;
  [architecture.md](architecture.md) §4, "Service settings"; threat model TM-95).
- Pipes ([ipc.md](ipc.md) §3-§8): named pipes only, remote clients rejected; clients get exactly `0x0012008B`
  (FILE_GENERIC_READ | FILE_WRITE_DATA), never FILE_APPEND_DATA (= FILE_CREATE_PIPE_INSTANCE); UI and agent pipes allow
  SYSTEM, Administrators and the reader SIDs only (no INTERACTIVE ACE; Administrators is deny-only in the user's
  filtered token) and carry a medium label that stops low-integrity programs of the reader (no read up, no write up);
  the broker pipe allows SYSTEM and `NT SERVICE\Perfy` only; servers keep a
  listening instance at all times and take client identity only from a checked identification-level impersonation;
  every client uses SQOS identification and checks the pipe owner and, in production, the service PID before sending
  a byte; requests are read-only except `Annotate` / `Mark` and, since protocol 7, `SetRetention` and `SetRecording`
  (history size and stop recording, #87, #88: configured reader SIDs only, never SYSTEM, LocalService,
  NetworkService or Administrators; 10 changes per minute and 100 per UTC day per SID; stored with the caller's SID;
  no time or path from the pipe; [ipc.md](ipc.md) §6.2, threat model TM-94); agent data is untrusted input; exports
  are written by the client, never by the service.
- Readers: only the configured reader accounts may run an agent or, administrators aside, read data. They come from
  the admin-only value `HKLM\SOFTWARE\Perfy` `ReaderSid`, which setup writes with one account: `READER_SID`, or the
  signed-in user of a double-clicked first install (`PERFY_UI_READER`, DEC-194; [architecture.md](architecture.md) §4
  and §7.3).
- Logs escape control and bidi characters and redact user-profile paths. Perfy never takes status from Application-log
  events, which any interactive user can write.

## 3. Vendor code loading

Applies to every vendor file Perfy loads or executes: Ryzen Master SDK DLLs and PawnIOLib with its modules (broker
helpers), ADLX, ADL and NVML (agent), the PresentMon exe (collector). Per file, dependencies first (`Device.dll` before
`Platform.dll`, which imports it statically). [sensors.md](sensors.md) §9 and the threat model §9.4 state the same
sequence.

1. `CreateFileW(GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT)` on the absolute
   allow-listed path; the handle, which allows no writer or deleter, is held until step 6.
2. `GetFinalPathNameByHandleW` equals the expected normalized path; no reparse point (FileAttributeTagInfo); link count
   1. For ADLX and ADL (`vendor::Links::DriverStore`, DEC-93): the System32 name plus names under
   `System32\DriverStore\FileRepository` only, whose folders step 3 checks as well.
3. The file and every ancestor up to the volume root, checked through handles: owner SYSTEM, Administrators or
   TrustedInstaller (S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464); no other SID with write, append,
   write attributes, write extended attributes, delete, delete-child, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE or
   GENERIC_ALL. Inherit-only ACEs are ignored; on the
   volume root only delete-child, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE and GENERIC_ALL count, from any trustee (rights
   that only create entries in the root cannot replace an existing one, and a root cannot be deleted; DEC-188, which
   replaced DEC-187's exact Windows 11 and Windows Server entries); and on `%ProgramData%` itself (the default
   `<Windows drive>:\ProgramData`, never a subfolder) Windows' default `(A;CI;DCLCRPCR;;;BU)` entry with exactly that
   mask (0x116) and flags (SG5-F01, DEC-107: Users may create entries there but cannot rename or delete a protected
   folder, such as the staging folder of the PawnIO batch); unknown ACE types fail closed.
4. SHA-256 computed through the same handle is on the per-file allow-list pinned at the gate, AND the version is on the
   allow-list (a file pinned as having no version resource, such as PresentMon, must have none). The FileVersion string
   is display only. Exception (SG3a decision D1, option B), only for ADLX and ADL
   in the reader's agent: a signer window replaces the hash pin (`vendor::verify_window`): the numeric FileVersion is
   of the audited branch (32.0) and at least the first audited build (32.0.31041.3013), the window has not ended (end
   date at most 12 months after the first audit), and step 5 finds the expected catalog signer. The SHA-256 values of
   the audited builds (32.0.31041.3013 and, since 209 ADLX-PIN, 32.0.32015.7029) stay as markers: another build is
   loaded, logged by the agent and shown by `perfy-collector doctor` as not an audited build. The entry is recorded
   once, in `perfy_model::amd_runtime`. A SYSTEM, service or elevated process cannot use the signer path
   (`vendor::signer_path_allowed`, test
   `the_signer_path_is_refused_to_system_service_and_elevated_processes`): the broker's helpers and the collector
   load vendor code by hash pin only. Second exception (C-D4, DEC-122, CP.1), NVIDIA's `nvml.dll` in the reader's
   agent: a signer range (`vendor::verify_range`, entry `perfy_gpu_nvidia::pins::RANGE`): numeric FileVersion in
   `[8.17.15.5000, 8.17.17.0)` (drivers 5xx and 6xx), before the range's end (2027-10-10), and the embedded signer `NVIDIA Corporation` in
   step 5; no hash at all, since NVIDIA driver builds cannot be audited one by one. Refused to SYSTEM, service and
   elevated processes like the window.
5. `WinVerifyTrust(WINTRUST_ACTION_GENERIC_VERIFY_V2)` on the handle (`WINTRUST_FILE_INFO.hFile`; catalog signatures
   through `CryptCATAdminAcquireContext2` → `CryptCATAdminCalcHashFromFileHandle2` →
   `CryptCATAdminEnumCatalogFromHash` → `WINTRUST_CATALOG_INFO`) with `WTD_UI_NONE`, `WTD_REVOKE_NONE` and
   `WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE | WTD_DISABLE_MD2_MD4` (no network), state action VERIFY
   then CLOSE; the leaf signer subject (`WTHelperProvDataFromStateData`) must match the table below.
6. While the handle is held: `LoadLibraryExW(path, LOAD_LIBRARY_SEARCH_SYSTEM32)` (imports never resolve from the vendor folder; SG1-F04),
   or `CreateProcessW(lpApplicationName = path)` with `PATH=%SystemRoot%\System32;%SystemRoot%`, the install folder as
   working folder and a handle list. Then close the handle.
7. After loading, `GetModuleFileNameW` equals the verified path, and a `K32EnumProcessModules` audit finds nothing
   outside System32 itself (no subfolder), WinSxS, the folder of the process's own executable (no subfolder) and the
   verified vendor files (exact paths; `vendor::audit_modules`); otherwise fail closed and write an event.
   Verified files are the caller's plus every file the process verified and still holds loaded (a process-wide list
   kept by `VendorModule`, R26-F01), and modules directly in the driver-store folder of such a file, whose folders
   were checked admin-only at verification (`Links::DriverStore` names only; R26-F02 option a). Each module's own
   signer is not checked there (an option of R26-F02 left open until the first NVML probe report names the
   modules).

| Vendor file | Location | Signature | Expected signer |
|---|---|---|---|
| ADLX `amdadlx64.dll` (1.5.0.124 in the newest audited build), ADL `atiadlxx.dll` (7.26.20.1616 in it) | System32 | catalog | Microsoft Windows Hardware Compatibility Publisher |
| NVML `nvml.dll` (CP.1; untested on NVIDIA hardware) | System32 (DCH driver), else `NVIDIA Corporation\NVSMI` under the Program Files folder named by HKLM | embedded | NVIDIA Corporation |
| Ryzen Master SDK `Device.dll`, `Platform.dll` (3.1.1.5478) | SDK folder from admin-only configuration, the pinned `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` only | embedded | Advanced Micro Devices |
| `PawnIOLib.dll` (2.2.0) | PawnIO folder from admin-only configuration, the pinned `C:\Program Files\PawnIO` only | embedded | namazso.eu |
| PresentMon console exe (2.6.0; hash-pinned, no version resource) | install folder | embedded | Intel Corporation |

Rules:

- Never `AddDllDirectory` on vendor folders. `MSVCP140`, `VCRUNTIME140` and `VCRUNTIME140_1` must resolve from
  System32, otherwise `VendorRuntimeMissing` (`vcruntime140.dll` is not a KnownDLL, so a user-writable PATH directory
  is a planting path for SYSTEM processes).
- Vendor folders come only from admin-only configuration, never from environment variables: `AMDRMSDKPATH` points to
  the full SDK a board vendor's utility installed and is never read.
- An unsigned vendor file would be accepted only by hash, with a written acceptance at the gate; none is planned.
- The agent verifies System32 `amdadlx64.dll`, loads it by full path and resolves the ADLX initialise and terminate
  exports itself; `AdlxHelper` (bare-name `LoadLibraryW`) is never referenced and `xtask check` fails if it is.
- ADLX and ADL are replaced by every AMD graphics driver update. SG3a decided (D1, option B): signer and version
  window, so a routine driver update of the same branch keeps the AMD sensors; a new branch, an older build or the end
  of the window turns them off (`VersionNotAllowListed`; D3DKMT and PDH data remain) until a diff-reviewed update of
  `perfy_model::amd_runtime` (§13, item 4). Hash pins stay mandatory for vendor code run as SYSTEM (Ryzen Master SDK,
  PawnIO) and for the PresentMon exe.
- NVML (CP.1): the agent loads `nvml.dll` only through `perfy-gpu-nvidia` (declarations written from NVIDIA's public
  documentation, C-D1; read-only calls only), from System32 or the NVSMI folder, never by bare name. A driver of a new
  generation or the end of the range turns the NVIDIA sensors off (`VersionNotAllowListed`; D3DKMT and PDH data
  remain) until a diff-reviewed update of the range. Tests use a first-party fake DLL loaded by
  `vendor::load_test_dll`, which exists only with the test-only feature `test-dll` (`cargo xtask graph` fails when a
  shipped tree enables it).
- Every `main()` first turns the loader's error dialogs off (item 414, [architecture.md](architecture.md) §2: a vendor
  DLL or a dependency that cannot load returns its error to the loading thread instead of a modal dialog that waits
  for a click, which nobody answers in session 0 or in a helper), then calls
  `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`. A helper inherits the dialogs off from the broker, so
  they are off before its own `main` runs too.
- Tests: M0b.3 unit tests (reparse point, hard link, ancestor ACL, share mode); V9 planted DLL and hash, version and
  signer mismatch; M4 catalog-signed DLL accepted, unsigned copy, wrong version and user-writable folder refused; V6 no
  network endpoint and no DNS lookup by any Perfy process during helper start.

### 3.1 Perflib provider DLLs loaded by PDH (SG1-F15)

Reading a v1 Perflib object through PDH loads the object's provider DLL into the reading process, from the path
registered under `HKLM\SYSTEM\CurrentControlSet\Services\<service>\Performance` (admin-only keys *(not verified per
service)*); Perfy's vendor loader (§3) does not check it. v2 countersets (registered under
`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Perflib\_V2Providers`) answer through the kernel or the provider's
own process. Measured on this machine on 2026-10-04 (non-elevated, module list filtered to the Perflib provider names):
`\Memory` and `\Paging File` load `perfos.dll`, `\PhysicalDisk` loads `perfdisk.dll`; `\Processor Information`,
`\Energy Meter`, `\GPU Engine` and the GPU memory countersets load none. Every v1 provider registered on this machine
is in System32. The PDH os tests repeat the measurement (`pdh::tests::os_a_v1_object_loads_its_provider_dll`,
`os_provider_free_query_loads_no_provider_dll`, each in a process of its own). `\Thermal Zone Information`, which the
collector also reads, is a kernel-mode v2 counterset ([sensors.md](sensors.md) §19).

| Process | Account | PDH objects | Provider DLLs loaded |
|---|---|---|---|
| `perfy-collector.exe` | `NT SERVICE\Perfy`, not admin | Processor Information, Memory, Paging File, PhysicalDisk, GPU Engine, GPU Adapter Memory, GPU Process Memory, Thermal Zone Information | `perfos.dll`, `perfdisk.dll` (accepted, see below) |
| `perfy-probe` user runs (M0b.2) and the three service-account runs (M0b.5) | the user's standard token; `NT SERVICE\Perfy` | every PDH set | as the collector (accepted) |
| `perfy-probe` SYSTEM task run (M0b.5, `--drop-privileges`) | SYSTEM | v2 objects only; the Memory, Paging File and PhysicalDisk sets are recorded as unsupported | none |
| `rm_probe` coordinator (M0b.5 SYSTEM task) | SYSTEM | `\Energy Meter(*)\Power` | none |
| `perfy-broker.exe` and its helpers, `perfy-agent.exe`, `perfy.exe`, the custom-action DLL | LocalSystem, the reader | no PDH | none |

Rule: an elevated or SYSTEM Perfy process reads PDH only through `pdh::Query::open_without_provider_dlls`, which
refuses every object outside `pdh::PROVIDER_FREE_OBJECTS` (the measured v2 countersets) before PDH sees the path, and
refuses machine-qualified paths. The probe selects it with `--drop-privileges`, a SYSTEM token or an enabled
Administrators group, and when its token cannot be read (fail closed); the document records `pdh_provider_free`.
Tests: `pdh::tests::provider_free_paths_are_the_listed_v2_objects_only`, the two os tests above,
`perfy-probe` `privileged_run_reads_v2_pdh_objects_only` and `privileged_tokens_are_system_or_enabled_administrators`.

Accepted risk for the non-admin processes (collector, probe as the user or the service account): only an
administrator can register a provider, so a provider DLL gains no right that its registration did not already need;
it runs with the account's rights (for the collector: its database, pipe and service SID), and every
provider seen in the probes is Microsoft code in System32. Residual: a third-party provider registered later by other software would run
inside the collector, unless the collector's Microsoft-signed-only policy (§5) refuses it, which is not measured
([capabilities.md](../hardware/capabilities.md) §4 and §10): no third-party provider DLL was loaded in the measured
runs. No v1 source had to move out of the collector.

## 4. Ryzen Master helper sequence (`--helper rmsdk`, M4b)

Build side (feature `rmsdk` of `perfy-broker`): `build.rs` reads `PERFY_RMSDK_DIR`, the folder of the user-installed
public Monitoring SDK 3.1.1.5478 (a development build input only, never read at runtime), never `AMDRMSDKPATH`; a
missing folder or header with the feature on is a build error. `rm_shim.cpp` defines `RMRONLYSDK` before the SDK
headers (the public 3.1.1.5478 headers do not test it) and asserts the layout read from them at M0b.3:
`sizeof(EffectiveFreqData) == 40`, `sizeof(CPUParameters) == 192` and every `CPUParameters` offset, so that a header of
another flavour fails the build instead of shifting fields. `cl.exe /EHsc /std:c++17 /guard:cf /permissive-`, VC
runtime linked statically (`/MT`) and the UCRT from Windows (DEC-186), `/CETCOMPAT` at link; every export is wrapped in
try/catch and SEH. No SDK import library is linked: the helper passes
the address of the verified `GetPlatform` export to the shim. The fake SDK of the tests (`shim/rm_fake.cpp`) is
its own static library without a link directive, linked only by the `cfg(test)` module (SG1-F06); `cargo xtask
hardening` and the stage-time check refuse an executable that contains its names. Feature off → `BuiltWithoutFeature`;
`--all-features` is never used.

Runtime rules (the broker performs steps 3, 4 and 6 before it creates the helper of step 1, and step 8 once the helper
reports `Running`; the helper performs steps 2, 5, 7, 9 and 10):

1. The broker creates the helper with the mitigations and job of §5, a sanitised `PATH` and the install folder as
   working folder, from a verified copy of its own image (item 217, DEC-197, below); the helper inherits the broker's
   error mode, loader dialogs off (item 414, §3), so a vendor DLL or a dependency that cannot load ends in the load
   error the helper reports, never in a dialog that holds it.
2. **Privilege stripping**: `AdjustTokenPrivileges` with `SE_PRIVILEGE_REMOVED` for every privilege except
   SeChangeNotifyPrivilege, before any vendor code. M0b ran `rm_probe` from a SYSTEM task with the same stripping, so
   it measured the production privilege set.
3. The SDK folder comes from the admin-only value `RmsdkDir` of `HKLM\SOFTWARE\Perfy`, which setup writes from its
   property `RMSDK_DIR`, never from environment variables.
   The switch `[vendors] rmsdk` (`pawnio` for the PawnIO helper) of `C:\ProgramData\Perfy\config.toml` turns the
   source off (item 499, DEC-260): the broker reads it with the collector's check (TM-42: no reparse point, one link,
   owner and writers SYSTEM or Administrators only, read through the checked handle), on a thread of its own waited
   for at most 1 s (review R499-1: the collector's service may read the file, so it could hold it open or take an
   oplock), in the gates after a recorded safety stop, which stays in view, again once the services settled right
   before the spawn (R499-2), and every 60 s while the helper runs. `off` publishes `Disabled{DisabledByConfig}`,
   starts no helper and stops a running one as an idle stop does (`Stop`, then the job closed; a helper still in its
   start window takes the side-effect comparison). No helper starts before a read succeeded in the broker process (a
   missing file reads as `auto`): until then the source is `Unavailable{Transient}` with the error. After one, a
   refused or rejected read keeps the switch read last, with the error in the status detail when the switch is
   `off` (R499-4). Each new error is an error event. A standard user can neither turn a source on nor off; the
   collector's service can keep a source from starting while it holds the file, never start one. A wait between runs
   (a backoff, a crash loop's wait, a hold) is not shortened: no helper runs during it.
4. **Driver pre-flight** (read-only SCM query): the SDK driver service recorded at M0b for the allow-listed SDK build
   must exist, be RUNNING, and have an ImagePath in an admin-only folder whose file SHA-256 is allow-listed. Otherwise
   the broker publishes `Unavailable{DriverNotRunning}` and starts no helper, so the SDK is never initialised. Perfy
   never installs or starts a driver (DD1: report only).
5. **COM security preset**: `CoInitializeEx` (`COINIT_MULTITHREADED`), then
   `CoInitializeSecurity(O:SYG:SYD:(A;;0x1;;;SY), -1, NULL, NULL, RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
   RPC_C_IMP_LEVEL_IMPERSONATE, NULL, EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL, NULL)` before any vendor DLL, so a
   later call by the SDK gets `RPC_E_TOO_LATE`. Reason: `Device.dll` imports `CoInitializeSecurity`, which is
   process-wide, and a NULL descriptor admits all callers including anonymous ones.
6. **Service snapshot, before**: `EnumServicesStatusExW(SERVICE_DRIVER | SERVICE_WIN32)` with each service's type,
   state, image path and start type, the pinned driver's configuration, and every key under
   `HKLM\SYSTEM\CurrentControlSet\Services` (last-write time, `ImagePath`, `Start`, `Type`, `ObjectName`).
7. Load `Device.dll`, then `Platform.dll`, through §3; initialise the SDK once.
8. **Service snapshot, after, and diff**: a new service or a change that the rules of "Broker side" below attribute to
   the helper → kill the helper, write the value `RmsdkDisabled`, publish `Disabled{UnexpectedSideEffect}` and write an
   event-log error; the source stays disabled until an administrator deletes the value. Reason: `Device.dll` imports
   `CreateServiceW`, `StartServiceW`, `OpenSCManagerW` and `RegSetValueExW`; a SYSTEM process can register and start a
   driver through the SCM without SeLoadDriverPrivilege, and job objects do not contain SCM side effects.
9. **Sampling**: `GetCPUParameters` only, at most once per second (the SMU is shared with board vendor utilities, AMD
   Software and HWiNFO); fields that return -1 are unavailable; each record is judged by the record judgement the
   store's repair applies too (`perfy_model::rmsdk::judge`, sensors.md §3.4, DEC-217): a record with a reading that is
   not 0, or with none present, whose PPT limit, or two of its limits, are below 1 W, A or °C is a failed read, a
   single other limit from 0 to below 1 is dropped (#152); a record whose every reading present (the fields that are
   neither limits nor the two clock settings) is 0, whatever its limits (the #152 record of 2026-11-06 included,
   follow-up review I-2), and a record with a limit above 10 000 W, 10 000 A or 200 °C or a stored reading outside the
   store's range of its quantity (item 301), and a
   record with a single limit below 0 other than the PPT limit (item 305, DEC-221), and a
   record with a stored reading of exactly 0 in a field the CPU reports (item 304, DEC-220: a field to which 600
   records of readings of the broker process over at least 10 minutes, each with at least 3 stored readings other than
   0, gave a value other than 0; a field whose zeros come and go among readings, 10 runs of them within an hour, is
   un-learned for a day, at most two fields a day; the broker passes these fields to each helper start
   as `--reported <bits> --unlearned <bits>`, decimal bits of the six stored readings that the helper's argument
   check refuses otherwise, and forgets the held field when it holds the source), are
   skipped: no sample, an `Unavailable{Transient}` status per record that names its kind ("every reading 0", or the
   field and its value), and neither a failed read nor one that ends a run of them, so the helper keeps its
   initialisation while the SDK fills its record again (item 292, review L1: a run lasted 1 239 s on 2026-11-10;
   TM-57), for at most 30 minutes of awake time in a row (a sleep of the PC does not count), whatever the kinds of the
   run's records: a run that lasts that long ends the helper with the status "every reading 0 for 1800 s" or "values out
   of range for 1800 s", and the restart initialises the SDK again (follow-up review L-3), so a false refusal on other
   hardware costs readings and one restart and `Init` per 30 minutes while it lasts (integration security review L1);
   two runs in a row that end on records refused for the same field hold the source `Unavailable{NotSupported}` with the
   field and its value, and no helper starts until a resume, the next broker start (integration security review M1)
   or the hold's daily start (item 306, DEC-222: 24 h after the hold began, settled first as after a resume, one `Init`;
   the status says "retried in 24 h"; a run that published readings ends what the runs before it refused, so a later
   refusal needs two runs in a row again, follow-up review I2);
   in any other record a reading or clock setting of exactly 0 is dropped (item 292: a field the CPU has not
   reported), and so is a value outside its range in one of the six fields the store does not hold (average core
   voltage, peak core clock, VDD power, SoC power, the two clock settings); 5 failed reads in a row end the
   helper, and the supervisor's restarts (backoff, then `CrashLoop`) each initialise the SDK again; results go to the
   broker as fixed-layout records. Exception for
   the staged probe only (#148): `rm_probe` also calls the CPU device's read-only identity getters (`GetCoreCount`,
   `GetFamily`, `GetModel`, `GetStepping`) once and reads `GetCPUParameters` with the shim's diagnostics; a source
   scan keeps the broker from calling either export (`rmsdk::tests`), and the release builds compile the shim only
   against the pinned 3.1.1.5478 headers (`xtask` `RMSDK_HEADERS`: the shim calls the SDK through its virtual
   tables).
10. **Resume**: on the broker's `Resume` command, sent once the services settled after a system resume (below), the
    helper un-initialises the SDK and initialises it again.

M0b.5 (2026-10-04) recorded the -1 fields, the real limits, idle vs 32-thread load, RAPL vs PPT, the driver pre-flight,
the service diff, the COM preset result and mitigation compatibility
([capabilities.md](../hardware/capabilities.md) §4 and §5).

Implementation (M4b.1, `crates/perfy-broker/src/broker/rmsdk_helper.rs`): the helper is `perfy-broker --helper
rmsdk --sdk-dir <bin folder> [--reported <bits> [--unlearned <bits>]]` (item 304), dispatched in `main` after the error mode (item 414) and `SetDefaultDllDirectories` and before the broker's own
mitigation set (which it cannot run under: MicrosoftSignedOnly would refuse the AMD DLLs; its set comes from the
creation attributes). Order inside the helper: channel from the two inherited pipe ends; arguments (the folder must be
a plain local `...\bin` path); privileges removed but SeChangeNotifyPrivilege; COM preset; preload of
`SDK_ON_DEMAND_MODULES` (BC-64, the batch-3 `preload` variant; the full path and the admin-only install folder are
the prevention, the post-load path check is detection, M0b5C-F08); `Device.dll` then `Platform.dll` through
`vendor::load_all` with the compiled allow-list `broker::pins::RMSDK` (the values of the audited `rm-probe.ps1` pin
block, kept equal by a test; the folder comes from the admin-only setting only); `GetPlatform`; the shim's `Init`;
the module audit; status `Running`; then `GetCPUParameters` at most once per second, each sample a fixed-layout
record, and the module audit every 10 minutes while sampling (a foreign module ends the helper, SG3A-F06); `Resume` un-initialises and initialises again, audits and reports `Running` again; `Stop` or a closed
broker end: audit, `UnInit`, exit. The driver pre-flight and the service snapshots belong to the broker (M4b.2),
which holds no vendor code. The helper's image (item 217, DEC-197, `broker/helper_image.rs`; threat model TM-97): the
broker service starts both helpers from `C:\Program Files\Perfy\helpers\perfy-broker-<16 hex>.exe`, a copy of its own
image that it creates in the admin-only install folder, checks as a vendor file (final path, no reparse point, one
link, file and folders admin-only), compares byte for byte with its image and holds open for its life, and removes when
it stops. Restart Manager then never reports a helper as a process that blocks an upgrade. When the copy fails a check
or does not start, the helper runs from `perfy-broker.exe`, with an event; the console host uses no copy. The module
audit's "folder of the process's own executable" (§3 step 7) is the copy's folder. Without feature `rmsdk` the helper
reports `BuiltWithoutFeature` and loads nothing. The COM preset resolves `CoInitializeEx` and `CoInitializeSecurity`
from System32 `ole32.dll` at run time: a static `ole32.dll` import would load `user32.dll` into the broker executable,
which then could not disable Win32k (BC-76; the broker no longer does since SG3B-F02, §5, but keeps the import rule).

Broker side (M4b.2, `broker/supervisor.rs`, `broker/effects.rs`): before each helper start the broker checks, in
order, the disabled state (`RmsdkDisabled`), the switch of `config.toml` (step 3), the SDK folder (`RmsdkDir`,
admin-only key, the pinned folder only, SG5-F15), the driver pre-flight and the presence of a subscriber (RS-3, below);
it snapshots the services (at the first start of the broker process, once they settled: see below), starts the
helper, and when the helper reports `Running` snapshots again and compares
(the rules of `rm_probe`: new or vanished services and keys, changed type (with a driver bit), image path, start type or values,
driver state changes, last-write times, failed snapshots); any difference but the foreign ones below kills the helper
(job closed), writes
`RmsdkDisabled`, an event-log error and `Disabled{UnexpectedSideEffect}`; samples are forwarded only after the
check passed. A mark that cannot be written holds the stop in the broker's memory, with the status code
`CODE_MARK_NOT_WRITTEN` (1; 0 once written; while it is 1 the window shows no `reg` command, DEC-173,
[ipc.md](ipc.md) §8), a
status detail that holds the changes, as for a written stop (item 497: the changes only, "..." at the end when the
wire cuts them; the event-log error names the value), and the
broker writes the mark again at every recheck until it holds (OFF-EDGE, BC-2862). The in-memory hold lasts until the broker restarts: at its stop
the broker writes the mark once more, and an error event says so when that write fails too, so a new broker
process would find no mark and start the helper again (ADM-SR-01). The staged `msi-upgrade` and
`msi-upgrade-pawnio` steps refuse to run, and `pawnio-reenable` and `rmsdk-reenable` clear nothing, while the running broker's error
events since its start show such an unwritten hold and its mark is not in the admin-only key (only the key says that
a stop is recorded: the Application log is writable by interactive users, so an event can block a step but never clear
a hold; a read that reaches its cap of 200 events counts as a hold; ADM-SR-07). A hold whose mark was deleted later
keeps them blocked until the broker restarts. A verified start is an Information event with the helper's evidence (module count of its audit,
privileges left in its token), and each other change of the source's state is one too (SG3B-F05; review evidence for
the staged runs, never read back). Every other end of the window compares too, once the helper is dead: a failed `Init` reported as
`Unavailable`, a crash, a hang until the 30 s limit, a malformed or out-of-order record, a failed resume and a stop
(SG3B-F01, BC-31); a disabling difference takes the same path whatever the exit reason, so a failed
initialisation that registered a service is not started again. The window between the two snapshots is the
initialisation only, so a driver that Plug and Play starts later is not taken for a side effect; a device arrival
inside the window still would be (SG1S-F04). Three kinds of difference are not attributed to the helper. Every change
of an unrelated service (DEC-176): a service that is Win32-only for the SCM and in the registry, before and after, with
its image outside the SDK's and PawnIO's folders and the same image and account in both snapshots, or a new service of
that kind; its start type, type bits, key write time and appearance are recorded only. A foreign service or service key
that disappears in the window (DEC-154, BC-2512): other vendors' transient services come and go on
their own cycle, and registering or starting a driver deletes no foreign service. And the type the SCM reports for a
service that is Win32-only before and after: a Win32 bit, and no bit outside the documented Win32 ones (0x3F0), so
none of the driver bits `SERVICE_KERNEL_DRIVER`, `SERVICE_FILE_SYSTEM_DRIVER`, `SERVICE_ADAPTER`,
`SERVICE_RECOGNIZER_DRIVER` and no undocumented bit, on either side (DEC-165, BC-2731). Windows sets the bits of its
per-user service instances itself (`P9RdrService_<luid>` reported 0xF0 where it had reported 0xE0, while its
registry `Type` stayed 0xE0, and disabled PawnIO on 0.1.760), and such a change loads no kernel code. This exemption
is the SCM's only: a changed registry `Type` value of a service that is not unrelated stays a side effect, since the
live case wrote no registry value and an exempted registry change would pass only when its last-write time was set back
(SVC-F01). These differences are named in the verified start's event ("foreign changes ignored") and never disable; the
comparisons at the other ends of the window do not log them. The pinned driver's disappearance, state and configuration,
a new or changed kernel driver, a type change with a driver bit, a changed image path of any service, and the start type
and registry values of every service that is not unrelated stay side effects.

Resume (DEC-91, SG3B-F03): devices re-enumerate after a wake, so the broker first lets the services settle. It takes
a snapshot every second until two consecutive snapshots show no difference at all, foreign ones included (at most 30 s,
`Timings::settle_interval` and `settle_cap`); the last one is the reference of the resume window. Only then is the
helper told to re-initialise (`Resume`), and its next `Running` is compared with that reference as at a start; a
change after the reference is a side effect (the foreign differences above excepted). The changes seen while settling
are not side effects (the SDK has not been re-initialised yet): one Information event records the settle time, the
number of snapshots, whether the cap was reached and the changes (at most 20). The helper keeps running on its previous
initialisation meanwhile; its samples are not forwarded and the status is `Starting`. The data gap of the Ryzen Master
series after a wake is the settle time plus the re-initialisation: about 2-3 s when nothing changes (two snapshots one
second apart, then `UnInit`, `Init` and the audit, 453 ms in M0b.5 batch 3), up to 30 s plus the re-initialisation while
drivers keep changing, and longer when late snapshots start the phase again (up to about 120 s, see the restart bound
below).

First start (DEC-103, SG3B-F03): at boot the broker starts while devices still enumerate and drivers start, so before
the first helper start of the broker process the services settle under the same rule (the same timings and cap; the
same Information event, worded "after the broker started"), and the phase ends only once the services have also been
unchanged for `Timings::first_quiet`, 10 s (DEC-259, item 446): programs that start with Windows install their own
drivers for some seconds after the broker starts, and one such transient kernel driver, installed 90 ms after a
reference taken from two equal snapshots 1 s apart, stopped PawnIO twice. Measured on the development PC over 60 days of
boots, the two-snapshot rule ended the phase after 1.0 to 11.3 s, so the phase now lasts about 10 to 20 s and stays
under the 30 s cap; board sensors start reading that much later after a boot. The last settle snapshot is the reference of the start
window, then the helper starts, and its `Running` is compared with that reference; a change after the reference is a
side effect (the foreign differences above excepted). No helper runs while the services settle, so no sample exists; the
status is `Starting`, and a stop ends the phase without starting the helper. A resume while settling starts the phase
again. The rule applies once per broker process, to its first helper start (after the gates passed, whether the broker
started at boot or later). Restarts after a failure (a crash, a hang, a configuration retry, a cleared disabled state)
keep the snapshot right before the spawn: the broker has then been up for at least the first settle phase, the start
window stays the initialisation only, and a settle phase there would lengthen every restart without a device cause. The
exception is a start after a resume that no running helper took (one during a backoff or a gate's wait) or whose settle
phase the run did not finish (the helper ended meanwhile): it settles first, worded "after a resume" (item 292 security
review F1). So does a start after a wait between runs that ended later than due by more than the heartbeat (a sleep of
the PC, which `Instant` counts), whose `Resume` event may come only after it (integration follow-up review SR-02). A
later snapshot of a settle phase completed later than due by more than the heartbeat (a sleep before or during it,
review SR-02-R1 and its review SR-R2-02) starts the phase again, as a `Resume` event does, with that snapshot as the
phase's first; the next snapshot is due one interval after the previous one completed, so a slow snapshot alone does not
make the next one late. A phase's first snapshot has no due time: the phase's start and its next due time are read after
it, so a sleep during it leaves the phase as such a restart would. A phase starts again at most 3 times between two
`Resume` events (`SETTLE_RESTARTS`, review SR-R2-01: snapshots all slower than the heartbeat restarted it for ever, the
source stayed `Starting` and a run's phase took no event, its stop included); the third restart writes one
Information event, later late snapshots are compared as any other, and the settle event gives the number of restarts.
Each restart starts the 30 s cap again, so without a `Resume` a phase lasts at most about 4 x 30 s plus its snapshot
times. The bound holds per phase: a run that ends during its settle phase leaves the resume to the next start, whose
own phase has 3 restarts again, so one `Resume` can lead to up to 6 restarts and 2 such events. This bound is the safe
end for the side-effect check: the reference is still the last snapshot before the SDK initialises, so a change the
SDK makes stays outside it, and a reference taken while devices still change can cost a false stop, never a missed
side effect. Not detected: a sleep during the helper's `Init`, whose `Resume` comes before the first `Running` and is
dropped, and a sleep of any length in a phase whose restarts were used up without a `Resume` event (its snapshots are
then compared as any other); a driver that another program installs while the helper starts, more than the quiet
period (10 s) after the last change the first start's phase saw (DEC-259); and, on a PC with Fast Startup, a power-on
that resumes the broker instead of starting it, whose phase keeps the two-snapshot rule of a resume (not seen: a vendor
utility's boot-time driver was installed 24 to 35 s after a cold start each time, most often within seconds of a broker start). Each can cost a false stop only (residuals, TM-20). The Ryzen
Master and board series start about one interval (1 s) later after a resume when nothing changes, at least the quiet
period (10 s) later at the first start, up to 30 s later while drivers keep changing, and up to about 120 s later
when late snapshots also start the phase again. A sleep of the PC is not silence: a step of the supervisor's loop longer than twice its look interval (1 s;
a sleep, which `Instant` counts, or a supervisor held that long) moves the helper's deadline forward by the whole
step, so the helper keeps at least its 3 s heartbeat of awake time after the wake and is not killed as `Hung` there
(item 292 security review F2; integration follow-up review SR-03: only a step longer than the heartbeat moved it
before, and a freeze of 2 to 3 s that began up to a second after the helper's last record still ended as `Hung`;
review SR-03-R1: moving it by the step's excess over a normal one left 2 s after a freeze that began just after a
record). A supervisor held, not frozen, gives the helper up to one look interval more before a hang is judged. A
deadline armed after work that can hold the supervisor (the side-effect comparison at `Running`, the end of a settle
phase) counts the next step from where it was armed, so that work is not added to the deadline a second time (review
SR-R2-03).

Idle without a collector (RS-3, DEC-185, `supervisor.rs` step 8): no vendor code runs while nobody reads its data.
Each supervisor looks at the hub's subscribers every second (`Hub::audience`: the subscriptions held, and how many
were ever made, so that a connection that came and left between two looks counts). Only connections that passed the
`Hello` checks subscribe ([ipc.md](ipc.md) §8), and the broker reads no new byte from them for this; the console
host's own output is a subscriber, so a console broker never idles. When none was attached, and none came, for
60 s (`Timings::idle_after`), a running helper is stopped as at the broker's stop (`Stop`, up to 5 s for its exit,
then the job is closed), and a helper still in its start window is compared after its end as at every other end of
the window (a side effect disables the source). No helper starts then: the status is `Unavailable{Transient}` with
the detail "idle: no collector for 60 s" and one Information state event. The broker's start counts as a subscriber
seen then, so the first start is unchanged (the boot timeline of DEC-103) and a broker without a collector idles
60 s after it started: its helpers stop then, or do not start when their gates held them until then. A subscriber
that arrives while idle, or while the helper is being stopped, makes the supervisor check the gates again and start the
helper as after a failure: a snapshot right before the spawn and the comparison at `Running`; when a resume arrived
while idle, the services settle first (DEC-91; the Information event says "after a resume while idle"). Each subscriber
seen resets the 60 s, so a helper started for one runs for at least 60 s: a client that connects and leaves
repeatedly causes at most one helper start a minute. The gates' statuses (disabled, not configured, driver not
running) and a backoff or crash-loop wait are kept as they are, since none runs vendor code, and the failure count
survives an idle period (an idle period does not end a crash loop). Nothing is written to hardware for this, and the
call allow-list (§7) is unchanged. The collector holds no broker connection while recording is stopped from
Settings (#88, DEC-184; it makes none before it has read its settings file at start) and connects again at once when
recording restarts, so a stop idles the helpers 60 s later ([ipc.md](ipc.md) §6.3).

## 5. Process mitigation matrix

| Process | How | Enabled | Not enabled, to be measured | Never |
|---|---|---|---|---|
| Helpers `rmsdk`, `pawnio` | at creation, `STARTUPINFOEX` attributes | handle list (the two pipe ends only); job list; child process policy restricted; extension points disabled; image load no-remote, no-low-label, prefer-System32; strict handle checks; font disable; heap terminate; bottom-up and high-entropy ASLR; CET user shadow stacks in compatibility mode; `pawnio` only: dynamic code prohibited and Win32k system calls disabled (`Launch::pawnio`) | - | strict CFG, CET strict mode, block non-CET binaries, block non-Microsoft binaries; `rmsdk`: dynamic code prohibited and Win32k system calls disabled (with both, the helper ended with 0xC0000142 at M0b.5, capabilities.md §4) |
| Helper job | job object | `KILL_ON_JOB_CLOSE`, active processes = 1, 256 MiB process memory, `DIE_ON_UNHANDLED_EXCEPTION`, CPU hard cap 25 % of the machine | - | - |
| Collector, broker | `SetProcessMitigationPolicy` in `main`, right after the loader dialogs and the DLL search path (row "All exes"); the broker's helpers get theirs at creation | binary signature Microsoft-signed only; dynamic code prohibited; extension points disabled; image load no-remote, no-low-label, prefer-System32; strict handle checks; font disable; redirection trust enforced | - | broker: Win32k system calls disabled (its helpers would inherit it; SG3B-F02 below) |
| Agent (supervisor and worker) | `SetProcessMitigationPolicy` in `main`, right after the loader dialogs and the DLL search path (`perfy_win::process::AGENT_MITIGATIONS`, read back; failure: exit 1) | the collector's whole set: measured at M4a.1 with ADLX loaded, initialised and sampled under all seven, and at SG3a on a running worker with ADLX and ADL (M4a.7) loaded and sampled: Microsoft-signed only, dynamic code prohibited, extension points disabled, image load no-remote, no-low-label, prefer-System32, strict handle checks, font disable, plus CFG and CET user shadow stacks from the image; the supervisor has the same set. Both runtimes are catalog-signed by Microsoft Windows Hardware Compatibility Publisher, which the Microsoft-signed-only policy accepts; the worker's modules are the exe, System32 and WinSxS only. Module audits at open and every 10 minutes (SG3A-F06) | child process creation disabled in the worker (SG3A-F20: needs the creation-time attribute when the supervisor starts it; to measure with ADLX, ADL and the shell property read) | Win32k system calls disabled (the agent has windows) |
| PresentMon child | at creation, `STARTUPINFOEX` attributes, job | fixed arguments (`--process_id`, `--output_stdout`, `--session_name Perfy_PM` with `--stop_existing_session`, `--qpc_time`; never `--process_name` or `--restart_as_admin`); environment `SystemRoot` and `PATH=%SystemRoot%\System32;%SystemRoot%` only; handle list (the write ends of its output and error pipes); child process policy restricted; the helper set (extension points disabled, image load no-remote, no-low-label, prefer-System32, strict handle checks, font disable, heap terminate, bottom-up and high-entropy ASLR, CET shadow stacks in compatibility mode) plus dynamic code prohibited and Microsoft-signed DLLs only (the Intel-signed executable is the process image; it loads only Windows DLLs; measured M8.4/M8.9, `hw_presentmon_mitigation_measurement`); job: kill on close, one process, 256 MiB, die on unhandled exception, CPU hard cap 1 % of the machine; the collector's error mode, inherited (loader dialogs off, item 414) | - | Win32k system calls disabled (PresentMon delay-loads user32: exit 0xC06D007E, measured), CET strict (the image is not CET compatible) |
| All exes | build and `main` | CFG, CET-compatible, ASLR, NX, overflow checks; loader dialogs off first (`SEM_FAILCRITICALERRORS \| SEM_NOOPENFILEERRORBOX` added to the inherited error mode, item 414, [architecture.md](architecture.md) §2); `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` | - | `SEM_NOGPFAULTERRORBOX` (Windows Error Reporting keeps reporting crashes) |

- Why some mitigations must never be enabled on the helpers: the AMD DLLs carry neither GUARD_CF nor CETCOMPAT, so
  strict CFG, CET strict mode and blocking non-CET binaries would refuse them; they are signed by AMD or namazso, so a
  Microsoft-only signature policy would refuse them too.
- Limits: job limits and the child-process policy do not contain SYSTEM code (Microsoft documents the child-process
  restriction as effective only in sandboxed processes). The real boundary is loading only allow-listed vendor code
  (§3).
- Measured at M8.9 (`hw_presentmon_starts_from_a_process_under_the_collector_mitigations`): a binary-signature policy
  set with `SetProcessMitigationPolicy` (the collector's Microsoft-signed-only) is passed on to a process the
  collector creates without explicit mitigation words (a WPF test window started that way failed to load its
  locally generated .NET native images); every child Perfy creates therefore gets its words at creation, and
  PresentMon started from a process under the collector's set captures normally.
- Verification: `Get-ProcessMitigation -Id` matches this matrix for every process (V9): the staged install and upgrade
  check the collector (step `collector-mitigations`, SG6D-F05), the broker, its helpers and PresentMon;
  `scripts/dev/process-mitigations.ps1` checks the agent (supervisor and worker) and the window as the user, measured
  on 0.1.361 on 2026-10-16 (the agent also reads ON what its image asks: CFG, DEP, high-entropy ASLR, CET shadow
  stacks); `cargo xtask hardening` records GUARD_CF, CETCOMPAT and signature presence of each allow-listed vendor DLL.
- SG3B-F02 (2026-10-04; fixed by option A below, a decision for the user): a mitigation policy that a process applies
  to itself at run time can reach the processes it creates afterwards, whatever their creation attributes ask
  (BC-79). Measured on this machine (`perfy-win` `helper::tests::os_measure_what_a_helper_inherits`: a parent under the
  set creates a helper in a helper job with the production helper policy; the helper loads System32 `ole32.dll`,
  `user32.dll` and `combase.dll` and maps an image that is not Microsoft-signed, as the AMD DLLs are; its policies
  are read through its handle; a control helper that applies MicrosoftSignedOnly to itself cannot map that image):

  | Parent | Helper exit | Policies the helper inherits |
  |---|---|---|
  | none (control) | 0, all four load | - |
  | none; the helper applies MicrosoftSignedOnly to itself (control) | 0x8: the unsigned image is refused | - |
  | broker set + Win32k disable (the broker set until SG3B-F02) | 0xC0000142 (STATUS_DLL_INIT_FAILED) before `main` | Win32k disable, redirection trust |
  | as above, helper created with `WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_OFF` | 0xC0000142 | Win32k disable, redirection trust |
  | broker set (option A, as shipped now) | 0, all four load | redirection trust |
  | broker set, a launcher created before the parent's Win32k disable creates the helper (option B) | 0, all four load | redirection trust |

  MicrosoftSignedOnly (which would refuse the AMD DLLs) and the dynamic-code prohibition are not inherited by a
  helper created with explicit mitigation words: it maps the unsigned image (without words the signature policy
  is inherited, M8.9 above); redirection
  trust is, and is harmless in the helper (it refuses redirections planted by non-administrators). With
  the Win32k disable the release rmsdk broker in `--console` mode ended its helper at the COM preset with
  `LoadLibraryExW failed: win32 0x0000045A` (ERROR_DLL_INIT_FAILED), and the SDK's own modules include `user32.dll`,
  `gdi32.dll` and `win32u.dll` (capabilities.md §4), so moving the COM preset to `combase.dll` (option C) would only
  move the failure to the `Device.dll` load. Options:
  - A (implemented): the broker applies the collector set, without the Win32k disable; the helper keeps its explicit
    creation set. Weakens the documented broker control "Win32k system calls disabled".
  - B: the broker applies its set without the Win32k disable, creates a long-lived launcher (`--launcher`, its own
    set, no client-facing pipe), then disables Win32k; the launcher creates every helper on the broker's request,
    with the broker's job and pipe handles duplicated into it. Keeps the broker's Win32k disable at the cost of a
    second permanent SYSTEM process without it, a command channel, cross-process handle duplication and job
    nesting.
  - C: rejected (above).

  A was chosen because the Win32k disable does not contain a compromised broker: the broker runs as LocalSystem
  with the Administrators group, so code running in it can create and start a service through the SCM (which needs
  no privilege), and that process inherits nothing of the broker. The disable only removes direct Win32k system
  calls as one exploitation step, while B adds more privileged code than it protects. The broker still imports no
  `user32`, `gdi32` or `win32u` (BC-76), so B stays possible. Tests: `perfy-win`
  `helper::tests::os_a_helper_of_the_broker_set_loads_ole32_and_user32` (default gate; failed before the fix) and
  `perfy-broker` `console` `the_rmsdk_broker_starts_a_helper_that_refuses_an_unverified_folder` (feature `rmsdk`,
  run by hand with `PERFY_RMSDK_DIR`). Run of 2026-10-04 with the release rmsdk build, non-elevated, against a
  scratch `...\bin` of two non-DLL files: the broker started under its set, the driver pre-flight passed, the
  helper removed its privileges, set the COM preset, preloaded the on-demand modules and refused the folder in
  `vendor::load_all` with `Unavailable (UnsafeDirectoryAcl)`; no AMD file was loaded. The staged run checks the
  installed broker and helper with `Get-ProcessMitigation` (`$BrokerMitigationsOn`, and the Win32k disable in
  `$HelperMitigationsNever`).

## 6. PawnIO rules (M9)

Module details are in [sensors.md](sensors.md) §10.

- The user installs PawnIO 2.2.0 without the "expose to non-administrators" option; Perfy never installs it. The
  2.2.0 driver runs with HVCI on (2026-10-05, capabilities.md §8.1).
- `PawnIOLib.dll` is loaded only in the `--helper pawnio` child, through §3 (signer `namazso.eu`). Modules are the
  official signed releases, unmodified. Three are hash-pinned and shipped with the LGPL-2.1 text (`xtask licence`
  enforces it): LpcIO (Super I/O NCT6687D-R), AMDFamily17 (SMN: Tctl and per-CCD temperatures; `AuthenticAMD`
  families 17h-1Ah only, N4-BRK-02) and SmbusPIIX4 (SPD5118 hubs on the AMD FCH's SMBus; `AuthenticAMD` only,
  N3B-F03). IntelMSR (read-only reads of seven MSRs on `GenuineIntel`, cpu-support.md §4.2) is allow-listed but
  neither pinned nor shipped, so it is never read or loaded before the CP.2 gate. The official driver runs only
  signed modules, so Perfy cannot ship its own. RyzenSMU is not used.
- **Bus locks**: never touch a bus without its `Global\Access_*` mutex (LpcIO: `Global\Access_ISABUS.HTP.Method`;
  SmbusPIIX4: `Global\Access_SMBUS.HTP.Method`; AMDFamily17 SMN reads: `Global\Access_PCI`). Open/create failure or a
  timeout → `Contended`, the cycle is skipped (the PawnIO helper retries a timed-out cycle once first, §6.1).
  `WAIT_ABANDONED` means the mutex was acquired: re-initialise the device. The one exception is an IntelMSR read: it
  takes no mutex, because `RDMSR` has no index or data register shared with other tools and DEC-107 ties the
  mutexes to writes and to index-and-data protocols (cpu-support.md §4.2); its session has no bus and refuses every
  bus call, and a bus session refuses an MSR read.
- The rmsdk helper holds `Global\Access_PCI` around each `GetCPUParameters` (DEC-107 D3 B, SG5-F06): it opens the
  existing mutex after the SDK files are loaded (a missing one stops it with `NotPresent`); a wait longer than
  100 ms skips the sample, and the next attempt follows after 250 ms. While samples are skipped the helper sends an
  `Unavailable` status with reason `Contended` and the skipped count at the second skip in a row (a skip that the
  next attempt recovers is a late sample and sends nothing, item 495) and then once per second, so the broker's 3 s
  heartbeat holds and the state event carries the count; the next sample is preceded by `Running`
  (CR-R11-F01/F02: the helper is detached and has no standard handles). The SDK's initialisation is not under the
  mutex.
- At start the broker creates any missing `Global\Access_{ISABUS.HTP.Method,SMBUS.HTP.Method,PCI}` when PawnIO is
  configured, and `Global\Access_PCI` alone when only the Ryzen Master SDK is, with
  `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)` and keeps the handles open. Reason: any user can create `Global\` mutexes
  (SeCreateGlobalPrivilege covers only file mappings and symbolic links), so on a PC where no other tool has created
  one of them, another user could create it with a DACL that denies SYSTEM. Waits are bounded, so a held mutex only
  causes `Contended`.
- No SPD5118 page register write and no SPD/EXPO data read in v1 (DEC-105 Q3): the temperature registers need no
  page. The only port writes are the register selections that reading needs (§7).
- Injected mutex names are allowed only with a fake bus in tests, never on real hardware.
- **Exposure check**: at start and in `doctor`, the non-admin collector tries to open the PawnIO device. Success →
  warning `PawnIoExposedToNonAdmins`: the user should reinstall PawnIO without that option (§6.1).

### 6.1 As implemented (M9.1-M9.10)

Pins (M9.1, `perfy-broker` `broker::pins::PAWNIO`, [../security/dependencies.md](../security/dependencies.md)
§11.2): the driver service `PawnIO` and the SHA-256 of `PawnIO.sys` 2.2.0 (driver pre-flight: the service must be
RUNNING, its image admin-only, held while hashed; Perfy never starts it); `PawnIOLib.dll` 2.2.0.0 by SHA-256, version
and the embedded signer `namazso.eu`; the modules `LpcIO.bin`, `AMDFamily17.bin` and `SmbusPIIX4.bin` of release
0.2.11 by size and SHA-256. The modules are never committed: `cargo xtask tools pawnio-modules-fetch` downloads and
checks them outside the repository.

Helper (M9.5, `perfy-broker --helper pawnio --modules-dir <install folder>\pawnio --pawnio-dir <PawnioDir>`,
`broker/pawnio_helper.rs`), in this order: channel and arguments (plain local folders); the CPU identity; every
privilege removed but
SeChangeNotifyPrivilege; `PawnIOLib.dll` through the vendor loader (§3, steps 1 to 7; it imports `ntdll` and
`kernel32` only, so no VC runtime is preloaded) and a module audit; the pinned module files that this CPU needs
(`modules_to_load`, below) read through held
handles (admin-only file and folders, one link, size and SHA-256); the three production bus mutexes opened for
`SYNCHRONIZE | MUTEX_MODIFY_STATE` (a missing one stops the helper: the broker creates them); one PawnIO executor per
module, each module loaded while its bus mutex is held (the SMBus module's initialisation reads the controller; a
wait that timed out is tried once more 250 ms later, DEC-118);
device detection under each mutex (a detection whose mutex wait timed out is tried once more 250 ms later,
DEC-118; still contended, its device shows `?`; the Super I/O layout is chosen before it from the SMBIOS board
product, read once the privileges are removed (`GetSystemFirmwareTable('RSMB')`: no privilege and no hardware access,
the type 2 product string only, neither sent nor logged; item 309, ING-04 and security review: the MSI 800-series
table on those boards, the chip's own inputs elsewhere, the inputs both share when the product cannot be read,
sensors.md §10.1; the same register page and the same calls, so the allow-list is unchanged; a Tctl register of
zeros leaves the CPU unknown and detected again, at most 30 times in a row, L3; a module call that fails at a bus's
detection, not fatal, is that bus's first failed cycle and the start goes on with its device unknown, sending no
status for it, unless no other bus nor the IntelMSR lane is left to read, when the start fails with that error as
before, item 472, R452-F6); on `GenuineIntel` one IntelMSR cycle without a mutex, whose values
are not sent (N3B-F06); a start that leaves nothing to read without a failed detection (every device absent, as on
an Intel PC whose board has another Super I/O chip) ends there with `Unavailable` (`NotSupported`) and `nothing to
read: <devices line>`, after the chip IDs line as a `Starting` status, which the supervisor writes as event 4 (HRS-5)
and publishes to no client: a configuration reason, retried after the 10-minute configuration wait and not counted
as a crash (review R476a, R476-A1: such a start reported `Running`, then sent nothing and was killed as hung into
`CrashLoop`); a second module audit; `Starting` with the devices
(`devices io=D592@<base> ccd=<n> dimm=<addresses>`, `ccd=unchecked` for a CPU whose CCD layout is not checked and
which is read for Tctl only (item 342), then ` msr=<cores>` on `GenuineIntel`, with `!<mask>` when an
MSR read failed, sensors.md §10; the supervisor publishes a helper's non-empty `Starting` detail, so the console
host prints this line, M9.17), then `Running` with the evidence of the rmsdk helper
(`modules=<n>; privileges=SeChangeNotifyPrivilege`). With load's status the first start sends four statuses, the
supervisor's whole status burst, and a `Resume` three; a status added to the start needs a burst check first
(N3F-F01, BC-2650). Then cycles: Super I/O every 2 s, CPU every 1 s, DIMMs every
5 s; a bus whose cycles fail 5 times in a row (its failed detection at a start or `Resume` included) is held until the
next start or `Resume`, with no call and no mutex wait, while the others read, and the helper ends when nothing is
left to read (items 452 and 472; without a hold, with `NotSupported` as a start with nothing to read, R476-A1);
after 2 s without a record (`LIVENESS`) the loop sends the state in force again, `Running` without a detail or the
`Unavailable` status of a failed cycle in force, which the supervisor neither publishes again nor writes as an event,
so that the DIMMs alone (every 5 s) or a CPU still detected (a Tctl of zeros) stay within the supervisor's 3 s
heartbeat (R476-A1); each hold is named with the error of the bus's last failed cycle in one more
`Running` status (`ISA bus held: <error>`, sent once the status bucket is full again and no failed cycle is in
force), which the supervisor writes as event 5 and publishes to no client (item 473); a module audit every 10 minutes; `Resume` detects every device again; `Stop` or a
closed broker end: audit, executors closed, exit.

Compile-time call allow-list (`broker/pawnio_calls.rs`): a `Call` value is the only thing that reaches
`pawnio_execute`; 14 variants over 11 module functions, inputs from checked types, each naming the bus whose mutex
it needs (none for an IntelMSR read). The function list is per module (`FUNCTIONS`, `allowed`): IntelMSR gets
`ioctl_read_msr` only, with one of seven constant addresses (`IntelMsr`: 0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610,
0x64F; cpu-support.md §4.2 and §4.4), and AMDFamily17 never gets an MSR function. IntelMSR has no pin yet: until the
CP.2 gate takes it from the official release file, the helper never reads or loads the module. AMDFamily17 and
SmbusPIIX4 are loaded only on `AuthenticAMD` CPUs (SmbusPIIX4's initialisation reads PCI 00:14.0, the xHCI
controller on Intel PCHs), and a bus whose module does not serve the CPU (SMN and the FCH SMBus on another vendor,
SMN outside families 17h-1Ah) is never waited for: its device is absent with the reason and its cycles make no call
(`Devices::served`, N3B-F03). The same predicate chooses the modules to load (`modules_to_load`), so AMDFamily17 is not
loaded on an AMD family outside 17h-1Ah either (N4-BRK-02). A module load failure still ends the helper. On a
`GenuineIntel` CPU the helper has an
IntelMSR lane
(`broker/intel_msr.rs`): its `Session` has no bus and refuses every bus call, as a bus session refuses an MSR read;
per-core reads run with the helper's thread pinned to one logical processor (`perfy_win::affinity`), checked before
and after the read (group and number from one `GetCurrentProcessorNumberEx` call, N3B-F07). The affinity the thread
had before the lane's first pin is kept for the helper's life and set back after every cycle, on every path (a fatal
error included); a restore that fails keeps the cycle's samples, each verified on its processor, sends no status, is
counted (bit 7 of the devices line's mask at the start and at a `Resume`) and is tried again after the next cycle
(N3B-F02, N3F-F04). On Windows 11 with more than 64 logical processors a pin confines the thread to one processor
group, and the restore returns it to that group's earlier mask, not to a multi-group default *(inferred, unverified;
gate-checklists.md §13, CP2G-12)*. A failed MSR read leaves that value absent; three in a row hold the MSR back, on
that core for a per-core MSR, for 60 s (N3B-F06), and each failed retry doubles the hold-back up to 1 h: 8 reads of a
refused MSR in the first hour, then one an hour; a read that succeeds clears it, and a start or `Resume` arms it again
(N3F-F02). Every module error is treated alike until the CP.2 gate records the module's code for a general-protection
fault (N3B-F10; [../security/gate-checklists.md](../security/gate-checklists.md) §13, CP2G-05). A bus `Session`
exists only while that mutex is held and refuses a
call of another bus (fatal); its constructor is private to `pawnio_helper.rs`, and the only sessions are made inside
`locks.with_bus` and, without a bus, by the IntelMSR cycle (N3B-F05). Each call's module is named by its own arm
(`Call::module`). A fuse of 2000 calls per second ends a looping helper. The fuse is checked for a whole sequence (one slot's detection, one EC
register read, a CPU or DIMM cycle) before its first call, so it never trips between a selection and its release
(SG5-F04, BC-120). A Super I/O cycle reads each two-byte input's high byte again after its low byte and leaves out an
input whose two reads differ (item 309, ING-10: a read, the same calls as any register read), and stops its reads at
1 800 budgeted calls (`SUPERIO_CYCLE_CALLS`), so that a busy controller cannot take the cycle's 104 reads to the fuse
(2 080 calls at 16 polls each); the values read are sent. Never called: AMDFamily17 `ioctl_read_msr` and `ioctl_write_msr`, IntelMSR `ioctl_write_msr`
and its other functions,
`ioctl_superio_outb` other than the device select, `ioctl_pio_outb` to a data register or another port,
`ioctl_piix4_port_sel` with a port, `ioctl_clock_freq`, `ioctl_set_sleep_mode`, any SMBus write, RyzenSMU and every
other module. No SPD5118 page register write and no SPD/EXPO data read: the temperature registers need no page,
and DEC-105 Q3 keeps both out of v1.

Bus locks: the broker (`broker::host::bus_mutexes`) creates any missing `Global\Access_{ISABUS.HTP.Method,
SMBUS.HTP.Method,PCI}` with `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)` when PawnIO is configured and keeps the handles
for its lifetime (an Information event names a mutex it created). The helper waits at most 100 ms. After a timeout
(nothing was called) it tries the cycle once more 250 ms later, when that try's wait ends before the bus's next
cycle, which keeps its time (one period after the timed-out attempt; a retry the loop reaches when its wait would
no longer end before then, or more than 0.5 s after its time, is dropped and its period sent as contended): the
retry makes the same calls under the same mutex and takes its budget like any cycle (BC-350). A timeout that is not
retried sends a `contended` board sample per group of that bus (the collector writes SOURCE_ERROR) and skips the
period;
`WAIT_ABANDONED` detects that bus's device again before reading. A bus whose device was found absent, or the DIMM
bus without a hub, is not waited for and sends nothing until the next start or `Resume` detects it again (review
R476a, R476-A2: it waited every period and sent contended samples for a device that is not there while another tool
held the mutex). Names cannot be injected outside test builds
(`BusLocks::injected` is `cfg(test)`; a source scan checks it); tests use `Local\perfy-test-...` names with a
simulated board (`pawnio_helper_tests.rs`) and never touch a real bus.

Hardware-state checks (side-effect detection besides the broker's service snapshots, which the PawnIO supervisor
takes like the rmsdk one): the EC page register must read free (0xFF) before each register read, at most 16 polls,
and is written back to free after it, on every path once it read free, after a failed call too; the configuration
mode is left with the exit key after each slot's detection on every path (both restoring calls are made outside the
budget, SG5-F04); a busy controller ends the cycle's reads, and a cycle that read nothing (the page register stayed
selected from the first register: another tool, or one that died holding it) is sent as contended (SG5-F17); a register image whose bytes all read 0xFF (the
monitor's I/O range does not answer) is refused, not decoded, and the chip is detected again (SG5-F05), and so is
an image whose ATX rails (+12 V, +5 V, +3.3 V) all read 0 V (item 309, ING-05: an EC that answers the page handshake
while its monitor registers read 0x00); a refusal sends the Super I/O groups without values, no status, and does not
count as a failed cycle or fail the start (security review of item 309, M1), and 15 refusals in a row (30 s) hold the
Super I/O until the next `Resume`, with no call and no mutex wait while its groups are still sent without values,
which bounds the detections (configuration mode and BAR scan) a monitor that gives no readings causes (L1, N1); the
SMBus port must still read 0
before each DIMM cycle (another tool moved it: the cycle is skipped as contended); the Super I/O chip ID and a stable
base address (read twice) are required before the module's BAR scan.

Supervision (M9.6): the broker's second supervisor runs the same loop as the rmsdk one (`Machine::source`): the
`PawnioDir` setting (admin-only key; the pinned folder `C:\Program Files\PawnIO` only, as the installer writes it,
SG5-F15), the PawnIO driver pre-flight, the service snapshots and
side-effect disable (`PawnioDisabled`), backoff, CrashLoop, the settle phase after a resume; only `pawnio` records
are accepted from that helper and only its board samples are forwarded. Launch (`Launch::pawnio`): the helper set of
§5 plus the dynamic-code prohibition and the Win32k disable, a 25 % CPU cap, the job of §5.

Mitigations measured non-elevated (2026-10-05, `hw_the_pawnio_helper_loads_pawniolib_under_its_mitigations_and_refuses_an_unsafe_modules_folder`):
the real `perfy-broker --helper pawnio`, created with that policy in a helper job, removed its privileges, loaded
the installed `PawnIOLib.dll` through the verified loader (24 modules in the audit) and refused a user-owned modules
folder (`UnsafeDirectoryAcl`, exit 6) before opening any mutex or the device. Strict CFG, CET strict mode and
block-non-Microsoft stay off (`PawnIOLib.dll` has no CFG, is not CET compatible and is signed by namazso).

Exposure check (TM-59, M9.4/M9.7): `perfy_win::exposure::check` opens the device the way PawnIOLib does (read and
write) and closes it with no I/O control; the service runs it at start as `NT SERVICE\Perfy` and logs
`PawnIoExposedToNonAdmins` when the device opens. `doctor` (M9.16, DEC-105 Q2) runs the same check as the user who
runs it and prints a `PawnIO device` line (exposed, not exposed, absent, or the Win32 error); an exposed device or a
failed check is a problem (exit code 1). An account that the device's DACL admits (user SYSTEM, or the
Administrators group enabled; an elevated token without that group is refused and still checked) is not checked and
the line says so (SG5-F08, `doctor::own_account`): its open would read "exposed" whatever the device's rights. A
token that cannot be read is checked as before, and the line adds "account not classified" with the error. The
rule is `perfy_win::token::is_privileged`, shared with the window's PawnIO line on Components (BIOS and board, What Perfy reads), which reads
"not checked" in a window run as administrator, and with `perfy-probe` (BC-2401, N3-SG5R-06). The check is injected
into `doctor::run` and `ui::local::pawnio_check`, so the unit tests use fakes; the CLI test of the `doctor` command
and the window's `hw_the_local_facts_of_this_machine` (hw tier) open the real device as the user, which DEC-105
accepts as harmless (a refused open). No other test opens the PawnIO device.

### 6.2 Staged PawnIO batch (after SG5)

Runs from a gated commit, through the staged admin flow (§8); it ran on 2026-10-06, 2026-10-09 and 2026-10-10, after
SG5 (outcomes: capabilities.md §8.3). Expected duration: about 4
minutes (2 minutes of sampling, the rest checks). Written at M9.18 (DEC-105 Q4) and audited within SG5:
`scripts/admin/steps/m9-pawnio-batch.ps1` over `Invoke-PerfyPawnioBatchStep` (`PerfyAdmin.psm1`, region "M9
staged PawnIO batch"), behaviour tests `scripts/admin/tests/PawnioBatch.Tests.ps1` (both shells, non-elevated,
`-WhatIf` with a test seam: fake modules and `PawnIOLib.dll`, `Local\perfy-test-<uuid>` mutexes, so no test needs
PawnIO installed or names a production bus mutex).

1. Non-elevated, by the user before the batch: `scripts/dev/pawnio-batch-precheck.ps1` (refuses an elevated
   session): the PawnIO driver RUNNING with the pinned image, `PawnIOLib.dll` with the pinned SHA-256, the module
   files fetched by `cargo xtask tools pawnio-modules-fetch` against the pins; it prints the
   `cargo xtask stage m9-pawnio-batch --payload <file>=<sha256> ...` command, whose `perfy-broker.exe` hash must
   equal the one `cargo xtask hardening` prints for the audited release build. The exposure check of the user's own
   account is `perfy-collector doctor` (its PawnIO device line, M9.16; a refused open is the expected result).
2. Bundle: the step script, `PerfyAdmin.psm1`, `payload/perfy-broker.exe`, `payload/LpcIO.bin`,
   `payload/AMDFamily17.bin`, `payload/SmbusPIIX4.bin`, `payload/COPYING`, each with its audited SHA-256 in
   STAGE.txt; the step also binds the four module files to the pins.
3. Preconditions (exit code 2, read-only, nothing written): the staging folder and bundle checks, the payload pins,
   `PawnIOLib.dll` in `C:\Program Files\PawnIO`, the PawnIO driver RUNNING with the pinned image SHA-256 (its
   `ImagePath` resolved without expansion). Then `PawnIOLib.dll` against its pin; the three `Global\Access_*`
   mutexes (opened for READ_CONTROL only, closed at once: exists, DACL); a digest of every service and driver
   (name, state, start mode; only differences are recorded).
4. `<staging>\bundle\payload\pawnio\` created (owner Administrators, SYSTEM and Administrators only) with copies of
   the module files checked against the pins: the helper's `--modules-dir` is `<broker folder>\pawnio`.
5. One-shot scheduled task as SYSTEM, the staging folder as working folder, through System32
   `cmd.exe /d /s /c` only to redirect the output (the command line may hold no cmd.exe metacharacter):
   `perfy-broker.exe --console --pipe perfy-dev-<pid>-<hex> --pawnio-dir "C:\Program Files\PawnIO" --duration-s
   120`, standard output and error into `results\pawnio-console-<UTC>.txt`; no `--rmsdk-dir`. With `--duration-s`
   the console host ignores the end of its standard input, which the task may leave closed (SG5-F13). The console host
   prints every status the supervisors publish, in order, from the hub's subscription (with the helper's devices line,
   M9.17; BC-293: not the current status at a poll, which lost the devices line), the broker's notices (the verified
   start) and one line per board group every 10 s. The step waits 270 s (the scheduler's own limit is 360 s, SG5-F02);
   a task that does not end is stopped, and after every wait the task's `cmd.exe` and every process of the staged image
   are ended with their trees.
6. While it runs (45 s after the start): the staged broker and its `--helper pawnio` child (CIM, filtered by the
   staged image path), the helper's owner SID and `Get-ProcessMitigation`, the bus mutexes. The helper's privileges
   come from its own evidence in the verified-start notice.
7. After: the digest and the mutexes again, the console output parsed, the result JSON and
   `results\pawnio-values-<UTC>.csv` (group, index, label, unit, last, min, max, samples, and an empty `hwinfo`
   column; invariant culture). The labels are the names of `board.rs` `nct6687::MSI` (an unnamed input is
   `temp<i>`, `vin<i>` or `fan<i>`), checked against HWiNFO at the batch of 2026-10-06 (sensors.md §10.1).

Pass criteria (one result step each): the task finished with exit code 0 and was deleted (`pawnio-task`);
`pawnio: Running after a passed side-effect check` with `privileges=SeChangeNotifyPrivilege` (the whole line), no
`Unavailable` or `Disabled` PawnIO state after it, and `Running` as the last state (`pawnio-running`, SG5-F10);
the devices line `devices io=D592@<base> ccd=<1-8> dimm=...` (`pawnio-devices`; on the development PC `ccd=2` is
expected and `dimm=51,53` was measured), or `ccd=?` (the PCI bus contended at the helper's start) with a temperature
of at least one
CCD in the Running data, or `ccd=unchecked` with a Tctl value in the Running data (item 342; `ccd=0`, a checked
layout whose CCD registers gave nothing, still fails), the detail saying which way it passed (DEC-118); a value in each of the six groups (`pawnio-values`); at most 10 % of the board lines
contended (`pawnio-contended`; with a contended line its detail adds, without naming a tool, that another
hardware monitoring tool may have held the same bus, and asks to close every other one, board vendor utilities and
their background services included, then to run the batch again: the bus mutexes are observed by name only, so the holder is not known); Tctl and the CCDs
20 to 100 °C, DIMMs 15 to 90 °C, +12 V, +5 V and +3.3 V within 10 % and Vcore 0.2 to 1.7 V, every value of the run
(its minimum and maximum), with the Tctl, at least one DIMM and the Super I/O rails of the helper's board layout
rows required: +12 V, +5 V, Vcore and +3.3 V on the MSI 800-series layout (also when the helper stated none),
+12 V and +5 V on the generic and common layouts, which read no others (`pawnio-plausible`, SG5-F12; the layout is
the one named in the helper's first status, item 309 ING-04, item 335); the helper seen, running as SYSTEM, with the helper mitigations
plus the dynamic-code prohibition and the Win32k disable and without strict CFG, CET strict mode or
Microsoft-signed-only (`helper-observed`, `helper-account`, `helper-mitigations`); every bus mutex present during
the run, and one created by the broker carrying `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)` (`bus-mutexes`); no driver
changed and no Perfy or PawnIO service changed (`drivers-unchanged`, `perfy-services-unchanged`; other service
changes are recorded). The contention check is valid only with HWiNFO and any board vendor's utility closed: they poll the same chip
under the same `Global\Access_*` mutexes (another monitoring tool open: 11 of 66 lines contended).
Then, by the user (DEC-105 Q5), in a separate run with HWiNFO open, whose `pawnio-contended` is not judged: the CSV
against HWiNFO or the BIOS hardware monitor (Tctl and CCD temperatures within 2 °C, voltages within 2 %, fan speeds
within 5 %). The batch does not touch the installed broker: the staged `msi-upgrade-pawnio` step (M9.14) switched
PawnIO on there (`PawnioDir`) after the batch of 2026-10-09, in 0.1.143 (DEC-116).

## 7. Hardware safety

- No hardware writes beyond the register selections that reading needs (DEC-105 Q3: no SPD5118 page register write
  and no SPD/EXPO data read in v1). No SMU commands. No fan control. Perfy never installs drivers. The port writes
  that select Super I/O index and page registers for reading are listed in
  the table of `perfy-broker/src/broker/pawnio_calls.rs` (configuration keys 0x87/0xAA to 0x2E or 0x4E; the
  register number to the configuration index port for the chip ID and base reads; 0x0B to the device-select
  register; the module's BAR scan, which selects each logical device and reads its base registers; 0xFF or 0x01 to
  the EC page register and an index to the EC index register; module-internal: the SMN index write of
  AMDFamily17, the SMBus controller's host registers and status clears of SmbusPIIX4, and its temporary I/O-decode
  enable of 00:14.0 when the BIOS left it off). The M9 code makes no SMBus write at all.
- Ryzen Master: the public Monitoring SDK only, `GetCPUParameters` only (`RMRONLYSDK`), at most 1 Hz; the staged
  probe's identity getters are the one exception (section 4 step 9, #148). The full SDK a
  board vendor's utility installs (not licensed to the user, different binary layout) is never used.
- The supported AIO cooler: passive read only in v1 (DEC-105 Q6): the agent sends nothing to the cooler; this unit sends a status
  report by itself about every 300 ms, which the agent reads (M9.9, measured 2026-10-05). The HID interface is opened
  with `GENERIC_READ` only and `perfy_win::hid` has no write, output-report, feature-report or device-control call;
  the cooler module of `perfy_model::board` has no command encoder (SG5-F07, SG5-F21). Source scans check every production file
  of `perfy-agent` and `perfy_win::hid` (`the_agent_and_the_hid_layer_never_write_to_a_device`) and the cooler
  decoder (`the_cooler_module_has_no_output_encoder`).
- Device I/O (SG1-F16): `perfy_win::device` opens device handles for query or read access only (`Access`) and sends
  only the read-only control codes of `device::ControlCode` (storage property, device number and failure
  prediction; volume disk extents; Energy Meter version, metadata and measurement; battery tag and battery
  information, LAP-01). `ioctl` takes that enum, not a number, so a new code
  needs a reviewed change in that one list; the unit tests refuse write-capable codes (`FSCTL_SET_REPARSE_POINT`,
  disk layout, pass-through, protocol command, set property, battery set information and charging-source change).
  The battery queries wait 0 ms for a tag and name three information levels only (`perfy_win::battery`: static
  information, device name, maker; never the unique ID, serial number or manufacture date). The raw form exists only
  in `cfg(test)` code that prepares file-system fixtures.
- Shared buses: SMU reads at most 1 Hz; bus mutexes with timeouts; contended samples are marked `Contended`.
- Tests that touch exclusive hardware or ETW sessions run in nextest groups with `max-threads = 1`: `etw` holds the
  ETW tests; `amd-smu`, `superio-smbus` and `aio-hid` are declared and hold no test yet (`.config/nextest.toml`).

## 8. Staged admin flow

Administrator protection separates the user's medium-IL session from admin. Running elevated code from, or writing
into, user-writable places would bridge that boundary (ADV-01, critical). Every elevated step therefore uses this
flow; nothing elevated ever runs from the repository or `target\`.

Request: Claude audits the scripts and payload and builds the bundle with
`cargo xtask stage <step> [--payload <file>=<sha256>]...`, where each SHA-256 is the audited value printed by
`cargo xtask hardening`. The bundle is a ustar archive built in memory (std-only writer, regular files only, explicit
member names, no intermediate folder) of `step.ps1` (the entry script), `PerfyAdmin.psm1`, `payload/<name>` for each
payload file and `STAGE.txt` (step, commit, and the SHA-256 of every other member). The scripts come from the
committed tree (`git show HEAD:`) and the build refuses uncommitted changes under `scripts/admin`; a payload file whose
SHA-256 differs from the audited value, or a PE payload that fails the hardening check, is refused. An MSI payload
needs the lint record of that exact file at that commit, which the bundle carries as `payload/<package>.lint.json`; a
`perfy_elevated_tests` payload needs the record that `cargo xtask hardening` wrote for its SHA-256 at that commit
(DEC-169). The archive is written to a new file that must not exist yet. Claude prints the archive's SHA-256, the
STAGE.txt listing and a bootstrap of at most 12 lines with the expected duration; the user pastes the bootstrap into an
elevated `pwsh -NoProfile` window. At most one staged batch per sub-milestone.

Bootstrap steps (generated by `xtask/src/stage.rs`; its inputs are validated in Rust and again by the bootstrap):

The bootstrap is one script block (`& { ... }` across its lines), so it parses as a single statement and a `throw`
on any line stops every later line, whether the console runs the paste as one buffer or line by line.

1. Turn module autoloading off, then refuse to run unless the window is PowerShell 7 started with `-NoProfile`
   (SG1-F08; every entry script checks `-NoProfile` again with `Assert-PerfyHost`), then unless it is elevated (the
   token is in the Administrators role;
   `not elevated: start pwsh -NoProfile with Run as administrator: nothing was run`, BC-294: a window without Run as
   administrator failed only at step 3, with "This security ID may not be assigned as the owner"; the entry scripts
   keep `#Requires -RunAsAdministrator`), then import the Management, Security, Utility and Host modules from
   `$PSHOME`.
2. Check the hash (`\A[0-9A-F]{64}\z`) and the reader SID (`\AS-1-(5-21|12-1)-[0-9]+-[0-9]+-[0-9]+-[0-9]+\z`; `S-1-12-1` is a Microsoft Entra ID account, item 211).
3. Create `C:\ProgramData\PerfyAdmin-<UTC>-<8 hex>` atomically with
   `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;RC;;;<reader SID>)`: the folder is created with its descriptor
   (`[IO.FileSystemAclExtensions]::CreateDirectory`, which does not fail on an existing folder) under a random
   `PerfyAdmin-new-<32 hex>` name and renamed to the staging name with `[IO.Directory]::Move`, which fails if the
   name exists (folder, file or junction): abort then (SG1-F07). The owner and DACL read back must also match; keep
   this read-back, it is the second line of defence against a pre-created folder (a standard user cannot make
   Administrators the owner). The reader's `RC` right lets the user's session read the folder's descriptor; it is
   not inherited. `New-PerfyProtectedFolder` in `PerfyAdmin.psm1` creates `results\` and the other protected
   folders of the steps the same way (temporary name `perfy-new-<32 hex>`).
4. Copy the bundle into it as `bundle.tar` and verify the copy's SHA-256 against the printed value; on mismatch
   delete the folder and stop.
5. Extract it with `%SystemRoot%\System32\tar.exe` into `bundle\` and run `bundle\step.ps1` with `-Staging` and
   `-ReaderSid`. No repository path is passed.

Every entry script first checks its preconditions and exits with code 2 before writing anything if one fails:
`Assert-PerfyStaging` (exact staging name directly under ProgramData, not a reparse point, owner Administrators,
exact DACL), the script runs from `<staging>\bundle`, and `Assert-PerfyBundle` (the extracted files are exactly those
listed in STAGE.txt, with the listed SHA-256, and no reparse point). `Initialize-PerfyResultFolder` then creates
`results\` with its protected descriptor in one call, refuses an existing folder or junction, and reads the owner and
DACL back.

Rules for elevated scripts:

- Never execute, import, write, delete or re-ACL anything under user-writable paths (repository, `target\`, `%TEMP%`,
  profiles).
- Never run git, cargo, cargo-nextest or any binary outside System32 or the staging folder.
- Module autoloading stays off (`$global:PSModuleAutoLoadingPreference = 'None'`, set by the bootstrap and again
  at module scope); the Microsoft modules are imported from `$PSHOME` by full path.
- One-shot scheduled tasks run the staged exe with the staging folder as working folder and are deleted afterwards.
- Staging folders older than 7 days that Administrators or SYSTEM own are removed by the next staged run.
- Scripts are ASCII-only, parse under `powershell.exe` and `pwsh`, and are clean under PSScriptAnalyzer. Thin entry
  scripts (`#Requires -RunAsAdministrator`, parameter block, transcript) call `PerfyAdmin.psm1` functions declared with
  `[CmdletBinding(SupportsShouldProcess)]`; `-WhatIf` tests run non-elevated; install and uninstall steps are
  idempotent.
- `-ReaderSid` is printed by Claude from the user's non-elevated session: under Administrator protection the elevated
  window runs as another account and cannot infer the reader.
- Elevated tests live in `perfy-elevated-tests` (no dev-dependencies). Claude builds and hashes the test binaries; the
  staged runner executes them directly with libtest `--exact`, never through cargo or nextest.

Results:

- Transcripts, MSI verbose logs and the result JSON go to `results\` in the staging folder, created after verification
  and readable by the reader SID.
- Result JSON (UTF-8): script name, start and end UTC, elevated flag, PowerShell version, steps
  `[{name, ok, detail}]`, exit code and the step's own fields; the commit is in STAGE.txt. Exit codes: 0 ok, 1 step
  failed, 2 precondition failed, 3010 reboot required. Claude reads the JSON, not the
  transcript.
- The bundle hash detects accidents and swaps after the audit; it is not an authenticity boundary, because the
  payload is built in the user's session and the bootstrap, hash included, is displayed there and pasted through
  its clipboard (residual risks R13 and AR1, accepted for SG0-F03 on 2026-10-03).

Tests (SG1, V9): a `VCRUNTIME140.dll` planted in `target\`, a payload swapped after the audit, and a junction at the
results path leave the staged run unaffected; any hash mismatch aborts.

### 8.1 M0b.5 batch components (written for the SG1 addendum, SG1-F01; updated for its findings SG1A-F01 to F18 and the sign-off findings SG1S-F01 to F03)

The steps and functions below implement what the M0b.5 row and SG1-04 to SG1-12 require. Where the specification
left a choice, the most restrictive option was taken; each choice is listed for the SG1 addendum review. The fixes of
the SG1 addendum (`docs/security/audits/SG1-addendum-2026-10-04.md`) are named by finding ID. Every step checks that
its process was started with `-NoProfile` as the first argument (`Assert-PerfyHost`; after `-File` or `-Command` pwsh
would hand the switch to the script, SG1A-F14).

Staged steps (`scripts/admin/steps`, exit codes of section 8; the bootstrap passes only `-Staging` and `-ReaderSid`,
so every other switch of a step keeps its default). The folder also holds `msi-install`, `msi-uninstall` and
`msi-uninstall-purge` (§9), `m9-pawnio-batch` (§6.2), `fix-path-acl` and `restore-path-acl` (below),
`dd2-user-log-users` and its revert (DEC-96), `dns-log-enable` and `dns-log-disable` (SG6-09),
`sandbox-feature-enable`, `std-account-create` and `std-account-remove` (SG6D-F07) and `selftest`:

| Step | Payload | What it does |
|---|---|---|
| `probe-service.ps1` | `payload/perfy-probe.exe` | `Invoke-PerfyProbeServiceStep`: probe folder, image under Program Files, three service runs, one SYSTEM-task run, cleanup and assertions |
| `rm-probe.ps1` | `payload/rm_probe.exe` (release build with feature `rmsdk`) | `Invoke-PerfyRmProbeStep`: probe folder, `rm_probe` once from a SYSTEM task, result files copied, folder removed; `-Variants` (default `enabled-set,strict`, the batch-1 set; M0b.5b) |
| `run-elevated-tests.ps1` | `payload/perfy_elevated_tests-<16 hex>.exe` | `Invoke-PerfyElevatedTestStep`: the `v9_*` tests (`Select-PerfyElevatedTestName`, N3F-F03) of every staged test binary with libtest `--exact`, one at a time; refused before any test when the payload holds the broker, `rm_probe.exe`, a PawnIO module, an MSI package or a file the step does not name (`Assert-PerfyElevatedTestPayload`, N4-DSR-B-01) |
| `m0b5-batch.ps1` | the three payloads above | the one M0b.5 batch: the `rm_probe` pins are checked among the preconditions (exit 2 before anything runs, SG1A-F09); the PATH fix first (the batch stops if it fails, so that no probe runs with the writable PATH entry), then the probe service, `rm_probe` and the elevated tests through `Invoke-PerfyBatchPart` (each part recorded in one result JSON; an `rm_probe` side effect, exit 5, a SYSTEM task of either probe part that did not end cleanly, or an exception in either probe part stops the batch, step `batch-stopped`, SG1A-F03, SG1S-F02); carries the same `rm_probe` pins as `rm-probe.ps1` (checked by `StepScripts.Tests.ps1`). Run on 2026-10-04; run again as composed, its elevated-tests part fails, because that step now refuses a payload with `rm_probe.exe` |
| `m0b5b-batch.ps1` | `payload/rm_probe.exe`, `payload/perfy_elevated_tests-<16 hex>.exe` | batch 2 of M0b.5 (M0b.5b, below): the same structure and checks as `m0b5-batch.ps1`, a byte-identical pin block, and two more preconditions: a valid variant list and the PATH fix of batch 1 still holding (`Assert-PerfyPathAclHeld`, read-only); parts: the elevated tests, then `rm_probe` with `enabled-set,no-com-preset,base-priority,relaxed,dyncode`; no PATH fix and no probe service. Run on 2026-10-04; run again as composed, it stops at its first part for the same reason |
| `m0b5c-batch.ps1` | `payload/rm_probe.exe` (release build with feature `rmsdk`) | batch 3 of M0b.5 (M0b.5c, below): the structure and preconditions of `m0b5b-batch.ps1` (byte-identical pin block, variant list, PATH fix still held) plus the configuration lists checked per part; parts: the SYSTEM part of `rm_probe --wksta-diag` from a one-shot task, the administrator part run directly, then `rm_probe` with `enabled-set,preload` (20 s idle, 20 s load); no PATH fix, no probe service, no elevated tests |
| `msi-upgrade.ps1`, `msi-upgrade-pawnio.ps1` | `payload/perfy-<version>-x64.msi` and its lint record | `Invoke-PerfyMsiUpgradeStep`: the routine major upgrade (DEC-121, about 15 s): msiexec, then every installed-state check (installer policy, both services and their accounts, service DACLs, broker and helper mitigations, the PawnIO helper with `-pawnio`, the collector connected and admitted, files, data tree, machine state, msi log); the agent is read once and never waited for; no frame-timing evidence |
| `frame-timing-evidence.ps1` | none | `Invoke-PerfyFrameTimingStep`: the SG4 C4 frame-timing evidence (DEC-121), optional, run only when the capture or PresentMon code changes; no msiexec; checks the agent, captures a 3D app of the reader session for 75 s (every PresentMon child the collector starts in that time, item 361) and waits up to 60 s for the frame-rate summary, stops and restarts the Perfy service |
| `pawnio-reenable.ps1` | none | `Invoke-PerfyPawnioReenableStep`: deletes `PawnioDisabled` (the broker's side-effect record, DEC-154) and proves the PawnIO helper reaches a verified Running again without a broker restart (the supervisor re-reads the value on its recheck cycle), kept for 25 s with no bus held after it (no event 5, item 473, review R-2); the events are forgeable (ADM-SR-07), so a `PawnioHelper` process of the running broker must then be listed and its mitigations judged (`Invoke-PerfyHelperMitigationCheck`, as in `msi-upgrade`; expected when the events show it Running, or when the PawnIO driver runs and the mark stays absent), else the running step fails and `readings.proven` is false (R474-F1); a helper is a `perfy-broker*.exe` child of the broker owned by LocalSystem and created after the broker (`Select-PerfyBrokerHelper`, R474b-1, also for `msi-upgrade`), `readings.proven` also needs its mitigations step passed (R474b-3), and `settings-after` is read after the listing (R474b-2); no msiexec |
| `rmsdk-reenable.ps1` | none | `Invoke-PerfyRmsdkReenableStep` (DEC-176 (3)): the same step for the Ryzen Master SDK through `Invoke-PerfyHelperReenableStep -Source rmsdk`: deletes `RmsdkDisabled` and proves the SDK helper reaches a verified Running again (judged against the Ryzen Master driver's state), with a `Helper` process of the running broker listed and judged after the events (R474-F1); precondition: the pinned SDK folder holds `Device.dll` and `Platform.dll`; no msiexec |
| `rmsdk-diag.ps1` | `payload/rm_probe.exe` (release build with feature `rmsdk`, built and checked by `cargo xtask hardening --rmsdk-probe`, which prints the SHA-256 to stage; M0b5C-F02) | `Invoke-PerfyRmsdkDiagStep` (#148): why the SDK fails; `rm_probe` once from a SYSTEM task with the variant `preload`, the broker helper's configuration (BC-64; 60 s idle, 60 s load): the CPU identity getters (`GetCoreCount`, `GetFamily`, `GetModel`, `GetStepping`) once, `GetCPUParameters` at 1 Hz with the shim's read diagnostics for the first three reads, each SDK call while `Global\Access_PCI` is held (DEC-107 D3 B); output in `<staging>\probe` (never `ProgramData\Perfy`, the installed collector's folder), result files copied as `rmsdk-diag-*`; the processes that load a Ryzen Master SDK DLL listed before and after (`Get-PerfySdkClient`, filtered to those DLLs, a path under any account's profile redacted: the ProfileList profiles folder and every profile path, since under Administrator protection the elevated session's own profile is never the reader's, R474-F4); `PerfyBroker` stopped for the run and started again whatever happens (`Stop-PerfyServiceBounded`, `Start-PerfyServiceBounded`), so that no second SDK client runs and neither side-effect guard can blame the other's `Init`; `rm_probe` creates `Global\Access_PCI` with the broker's descriptor meanwhile; the collector keeps running; carries the `rm-probe.ps1` pins (checked by `StepScripts.Tests.ps1`) |

PATH fix (`Invoke-PerfyPathAclFixStep`, M0b.4, TM-16; restore `Invoke-PerfyPathAclRestoreStep`):

1. A file below the target is held open (read sharing only) from before the plan until after the read-back, so no
   folder of the chain (the target and its ancestors) can be renamed; the volume serial and the file IDs of the
   chain are compared before and after every write (SG1-F02).
2. The tree below the target is not held: a folder that is not an ancestor of the held file can be renamed and
   replaced by a junction at any time. Before the backup and the first write, `Get-PerfyPathAclRefusal` stops the
   fix (step `plan-trusted`, also with `-WhatIf`) when any item of the chain or tree is owned by a SID other than
   SYSTEM, Administrators or TrustedInstaller (this also refuses a DLL a standard user planted), or when a tree item
   would need its own DACL written (an explicit non-admin write ACE). Only chain DACLs are written; below the target
   DACLs change through inheritance only (SG1A-F01, option A).
3. The restore applies the same refusal, accepts backups of chain folders only, and runs only while the chain grants
   no non-admin write.
4. Tested non-elevated (`PathAcl.Tests.ps1`): a planted subfolder with an explicit Authenticated Users write ACE and a
   second ACE, and an untrusted owner, are refused with no backup and no DACL changed; a test hook that swaps a tree
   folder for a junction before the write leaves the junction target unchanged (the protect write of the top folder
   does not propagate through the junction).

Probe service (`Invoke-PerfyProbeServiceStep`, SG1-07 to SG1-09):

1. Preconditions: the service SID computed from the name (`Get-PerfyServiceSid`: S-1-5-80 + SHA-1 of the upper-case
   name) equals the threat-model value; no service named `Perfy` exists; the service SID is a member of neither
   S-1-5-32-558 nor S-1-5-32-559.
2. `Initialize-PerfyProbeFolder`: an existing `C:\ProgramData\Perfy` (folder, file or junction) is always moved aside
   by rename to `Perfy.quarantine-<UTC>-<16 hex>` (contents untouched; at most 3 attempts), then `Perfy` and
   `Perfy\probe` are created by `New-PerfyProtectedFolder` (random name, protected descriptor at creation, rename;
   owner and DACL read back): root `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;<Perfy SID>)`, probe
   `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;<Perfy SID>)`. Choice: no take-over before the rename
   (the rename needs only FILE_DELETE_CHILD on ProgramData; a take-over would need SeTakeOwnershipPrivilege enabled).
   Each item moved aside is recorded as soon as it moves; the cleanup of the probe-service, rm-probe and wksta-system
   parts renames the first one, the item found before the step, back to `Perfy` once the step's own folders are
   removed and the name is free (`Get-PerfyQuarantineRestoreAction`, BC-2620), as the setup's rollback does: it may
   be the data root of an installed or uninstalled Perfy. An item that appeared while the step ran stays moved aside.
   While Perfy is installed (a service `Perfy` or `PerfyBroker` exists), `Initialize-PerfyProbeFolder` refuses before
   anything is moved or created: `ProgramData\Perfy` is then the collector's live data folder (#149, BC-2908); the
   probe-service part already refused an existing service `Perfy`, the rm-probe and wksta-system parts did not.
   Later diagnostic steps write under the staging folder instead (`rmsdk-diag`, #148).
   The leftover check runs after that restore and does not count what is back at the root's path as a folder of the
   step (`Invoke-PerfyProbeFolderCleanup`, N4-PS-05).
3. `Install-PerfyProbeImage`: an existing `C:\Program Files\Perfy` stops the step (choice: refuse rather than
   quarantine, because Program Files is admin-only, so an existing folder is an install); `Perfy` and `Perfy\probe`
   are created with `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;<Perfy SID>)`; the image is copied with
   `CreateNew` and its SHA-256 must equal the STAGE.txt value. Both steps record every folder they create
   (`-Created`) as soon as it exists, so a failure after the first folder (a hash mismatch, a failed copy, a failure
   between the ProgramData root and the probe folder) still leaves it known to the cleanup (SG1A-F07).
4. Three runs, one service each (choice: create, start once, delete, so that every run has a fresh token and no
   binary path is changed in place): `New-PerfyProbeService` creates `Perfy` with `New-Service` (the command line
   reaches `CreateServiceW` as one string, so PowerShell's native-argument quoting never applies to it), then
   `sc.exe config obj= "NT SERVICE\Perfy" type= own`, `sc.exe sidtype Perfy unrestricted`, `sc.exe privs Perfy
   SeChangeNotifyPrivilege` (arguments without quotes); the configuration is read back from
   `HKLM\SYSTEM\CurrentControlSet\Services\Perfy` (image path, account, type own process, start demand, SID type 1,
   required privileges exactly SeChangeNotifyPrivilege, no failure actions) and any difference stops the run.
   Group states: none, + S-1-5-32-558, + S-1-5-32-559 (`Set-PerfyGroupMember`, SG1S-F01: the localized group name
   is resolved from the group SID and the account name, `NT SERVICE\Perfy`, from the service SID, checked to map
   back to it; `net.exe localgroup <group> <account> /add` or `/delete` runs on an explicit command line
   (`Invoke-PerfyNet`; its localized output is never parsed). Removal falls back to ADSI by SID
   (`[ADSI]'WinNT://./<group>,group'` `Remove('WinNT://<SID>')`) only when the member is still listed after
   `net.exe`, or when the account name no longer resolves (the service is gone); whether the WinNT provider accepts
   a SID path is an elevated assumption, and the sign-off measured that binding `WinNT://<SID>` and `IsMember` do
   not work, so neither is used for reading. Membership is read by SID twice, through CIM (`Win32_Group` by SID,
   `Win32_GroupUser`, the members' `SID`) and through the ADSI member list (`objectSid` of each member, which also
   lists a member whose account no longer resolves); listed by either read, or a read that failed, counts as a
   member. A member still listed after both paths is reported as left over, the service is then kept, and the
   record names the path that made each change, `net.exe` or `adsi`). A `%` in any argument is refused (`ConvertTo-PerfyCommandLine -Expanding`): the ImagePath is
   stored as `REG_EXPAND_SZ` and task arguments are expanded, so a `--redact` name could change (SG1A-F13). Arguments:
   `--service --out C:\ProgramData\Perfy\probe\<label>.json --label vaccount-<state> --redact <name>...`, the names
   being the reader's account, domain and profile-folder names (`Get-PerfyReaderName`, from `-ReaderSid`; they appear
   in the temporary service's command line and in no result file). `Wait-PerfyServiceStopped` starts it with
   `sc.exe start` and polls `Win32_Service` (at most 180 s; a service still running is stopped and reported).
5. One run from a SYSTEM task with `--drop-privileges` (SG1-08), through `Invoke-PerfyStagedTask`.
6. Every result file is copied into `results\` with `CreateNew` (regular file, at most 16 MiB).
7. Cleanup (`Invoke-PerfyCleanup`), per run and at the end, each action attempted whatever failed before, except
   that the service is deleted only once the membership removal worked (SG1A-F06): memberships (`net.exe` while the
   account name resolves, ADSI by SID otherwise, read back by SID, whether or not the service still exists), service (`sc.exe delete`, then the registry key must disappear within 30 s), every
   recorded folder, deepest first (`Remove-PerfyCreatedFolder`: only when owner and DACL are still the created ones;
   direct files deleted one by one, no recursion, refused if a subfolder or reparse point appears). Final steps,
   recorded on the failure paths too (SG1A-F07): `cleanup`, `no-service-sid-member` (558 and 559 read back by SID),
   `service-removed`, `folders-removed` (every created folder, under ProgramData and Program Files, judged after the
   item found at the root is back).

`rm_probe` (`crates/perfy-broker/src/rm_probe.rs`, SG1-08, SG1-12): every pin is a command-line argument written in
the committed step script (`$Pins` in `rm-probe.ps1`, the identical block in `m0b5-batch.ps1`, `m0b5b-batch.ps1`,
`m0b5c-batch.ps1` and `rmsdk-diag.ps1`: the SDK's `bin` folder,
which holds `Device.dll` and `Platform.dll`, the driver service name and image SHA-256, SHA-256 and version of both
DLLs, signer); a step whose committed values are empty or malformed stops with exit code 2. An audited commit set
them from the files read during the M0b.5 preparation (choice: no default, no environment variable).
`--sdk-dir` must end with `\bin` in both parsers (SG1A-F02). Before staging, the pins are checked non-elevated against
the files: `scripts/dev/check-rm-probe-pins.ps1` reads the `$Pins` blocks of `rm-probe.ps1`, `m0b5-batch.ps1` and
`m0b5b-batch.ps1` through the PowerShell parser
(`Get-PerfyRmProbePinBlock`: single-quoted literals only), requires them identical and valid, and runs
`rm_probe --check-pins` with them: the driver pre-flight and, for both DLLs, `vendor::verify` (every loader check on
held handles, nothing loaded), one line per item, exit 0 or 6. The coordinator removes every privilege but
SeChangeNotifyPrivilege (and the one that a listed variant keeps, V3 below) and dumps its token; the driver pre-flight
(service exists, RUNNING, image held through the vendor loader's checks: admin-only file and folders, one link, pinned
SHA-256) fails closed with `DriverNotRunning` (exit 4) before any helper starts; it then snapshots every driver and
Win32 service with its state, image path and start type, and the driver configuration (`perfy_win::scm`), runs
`rm_probe --helper` once per variant of `--variants` in a job (`perfy_win::helper`: kill on close, one process, 256 MiB,
die on unhandled exception, 25 % CPU hard cap; the variant's mitigation set at creation; batch 1: the enabled set, then
the same plus PROHIBIT_DYNAMIC_CODE and Win32k disable for the compatibility record; a `PATH` of System32 and the
Windows folder only; detached, no console; the executable's folder as
working folder; variants below), generates the 32-thread load itself during the second half of a diagnostic run, and
logs `\Energy Meter(*)\Power` at 1 Hz to an invariant CSV. After
each helper it snapshots again and compares with the previous snapshot (SG1A-F03, option A): a new service, a
changed image path or start type of any service or driver, a type change with a driver bit before or after, a state
change of any driver, or a change of the pinned driver's configuration is a side effect; a foreign service that
vanished (DEC-154, BC-2512) and an SCM type change between two Win32-only types (DEC-165, BC-2731) are not side
effects, and the probe does not record them in its result. The SCM snapshot does not show a direct registry write,
which takes effect at the next boot, so the coordinator also snapshots the service keys read-only
(`perfy_win::svcreg`, SG1S-F03, option A): every subkey of `HKLM\SYSTEM\CurrentControlSet\Services` with its
last-write time (from `RegEnumKeyExW`) and the raw `ImagePath`, `Start`, `Type` and `ObjectName` (no expansion); a new
key (or the pinned driver's vanished key), a changed value, a key that became readable or unreadable, a changed last-write time (another value
of the key, such as `FailureCommand`, or a subkey was written) and a failed snapshot are side effects too; a changed
`Type` value is one also between two Win32-only types (DEC-165 exempts the SCM's reported type only, SVC-F01).
Measured
non-elevated on 2026-10-04: 849 keys, all readable, no last-write time changed in 180 s of idle; the key count is
recorded as `service_keys`. Residual: a value written in a subkey (for example `Parameters\ServiceDll`) changes only
that subkey's last-write time and is not compared. On any side effect the remaining variants are skipped, and the result is `Disabled{UnexpectedSideEffect}` (exit 5) with every difference listed by name. State changes of Win32
services are recorded in `service_state_changes` and are not side effects (choice: trigger-start services change
state without the SDK, SG1A-F19, and starting an existing Win32 service runs no new code). The helper removes its
privileges, sets the COM security preset (`perfy_win::comsec`, absolute descriptor `O:SYG:SYD:(A;;0x1;;;SY)`), loads
`Device.dll` then `Platform.dll` with `vendor::load_all` (VC runtime from System32, imports from System32 only, module
audit), initialises the shim with `GetPlatform`, reads the CPU's identity getters once and samples `GetCPUParameters`
at most once per second, each call while `Global\Access_PCI` is held (DEC-107 D3 B), recording the
fields at -1. The module audit accepts modules directly in System32 (no subfolder: standard users can create files in
some), under WinSxS, directly in the executable's folder, and the two verified files; it runs after loading, again
after `GetPlatform` and after the last call, and the module lists go into `helper-*.json` (`modules_after_init`,
`modules_after_last_call`); a foreign module fails the helper (SG1A-F04, option A). Results are created new in the
probe folder and copied into `results\` by the step. Exit codes: 0 ok, 1 failed (its privileges, the bus mutex or a
result file), 2 usage, 3 BuiltWithoutFeature, 4 DriverNotRunning, 5 side effect, 6 helper failed (or, with
`--check-pins`, a pin that does not hold).

Elevated test runner (`Invoke-PerfyElevatedTestStep`, SG1-06): the test binaries are listed with
`--list --format terse` and each test runs alone with `--exact <name> --test-threads 1 --nocapture`, directly (never
cargo or nextest), from `<staging>\bundle\payload` with the staging folder as working folder and an environment built
from scratch (`Get-PerfyElevatedTestEnvironment`: `SystemRoot`, `SystemDrive`, a `PATH` of System32 and the Windows
folder only, `TEMP`/`TMP` in a protected `<staging>\tmp`, `PERFY_STAGING`, `PERFY_READER_SID`; nothing of the elevated
session is inherited; `SystemDrive` since M0b.5b: without it the ProgramData known folder resolves to an empty string,
BC-62), at most 600 s per test; a test still running at the limit is ended with every process it started
(`Stop-PerfyProcessTree`: `Process.Kill($true)` in pwsh, a level-by-level `Win32_Process` walk otherwise; SG1A-F08), and
the output reads are bounded, so a child left holding the pipes is reported instead of hanging the step. Choice: no job
object, which would need P/Invoke compiled at run time in the elevated session; residual: a grandchild whose parent
already exited is not found by the walk. Each test's output goes to `results\` with `CreateNew`. The V9 attack tests
(SG1-05) are in `perfy-elevated-tests` (no dependency at all): a
copy of the test binary next to non-PE `VCRUNTIME140.dll` and `userenv.dll` still starts; a payload swapped after
hashing is refused by the staged module's `Assert-PerfyBundle`; a junction at the results path is refused by
`Initialize-PerfyResultFolder` and its target stays empty; `New-PerfyProtectedFolder` creates a folder owned by
Administrators with the exact DACL and refuses a pre-created one; the staging folder passes `Assert-PerfyStaging`.
They call the hash-verified `<staging>\bundle\PerfyAdmin.psm1` in System32 `powershell.exe` (process-scoped
`-ExecutionPolicy Bypass`, values passed through environment variables only). The same logic is covered non-elevated
by `PerfyAdmin.Tests.ps1`, `ElevatedRunner.Tests.ps1` and the probe's `planted_dll.rs`.

M0b.5b, batch 2 (after batch 1 of 2026-10-04: the helper's `IPlatform::Init` returned false in under 1 s, no
side effect; the strict helper died with 0xC0000142; one elevated test failed on BC-62):

1. Diagnosis without running the SDK (static analysis of `Platform.dll`, `Device.dll` and `AMDRyzenMasterDriver.sys`
   3.1.1.5478, read-only; full report kept with the track records): `CPlatform::Init` checks the workstation product
   type and `NetWkstaGetInfo(NULL, 100)` (major 10 or later), then calls the device manager, which opens or creates
   `Global\AMDRyzenMasterSemaphore` and `Global\AMDRyzenMasterMutex`, opens `\\.\AMDRyzenMasterDriverV32` (DACL
   `D:P(A;;GW;;;BA)(A;;GR;;;BA)`, not exclusive), installs or starts the driver service only if that open fails,
   reads ACPI MCFG, lists PCI devices through IOCTL 0x81112F18, calls `CoInitializeEx` and `CoInitializeSecurity`
   without testing either HRESULT, skips WMI and the BIOS device when `bUseCPUOnly` is true (Perfy passes true), and
   initialises one CPU device per logical processor (SMN reads and SMU mailbox calls through the driver). No
   privilege name, no token, privilege or job API, no environment or known-folder read, no run-time DLL load other
   than `kernel32`, no process creation. `ReportErrorMessage` is a no-op, so the SDK reports nothing.
2. Diagnostics added for batch 2 (all variants): the shim's `perfy_rm_init_diag` (stage reached, `Init`'s value,
   `GetLastError` right after it, its duration, CPU device type, first-chance exception codes and
   `OutputDebugString` texts of every thread through a vectored handler registered only during the call, each origin
   recorded as module file name and offset, never a folder); the two OS checks of `CPlatform::Init` re-run just
   before it (`perfy_win::oscheck`; `NetWkstaGetInfo` only through the `netapi32.dll` that `Platform.dll` loaded,
   version fields only); the process handle and thread counts before and after `Init` (`AccessInit` closes the
   driver, semaphore and mutex handles when it fails, a per-core failure leaves them open); the module list after a
   failed `Init`. Debug-string texts are SDK output: printable ASCII, at most 120 bytes each, 16 events; the result
   files are reviewed before anything from them is quoted.
3. Variants (`rm_probe --variants`, [`VARIANTS`](../../crates/perfy-broker/src/rm_probe.rs)). Every variant runs as
   SYSTEM in a job (one active process, kill on close, 256 MiB, die on unhandled exception) with the restricted
   child-process policy, `SetDefaultDllDirectories(System32)`, the verified loader (pinned SHA-256, version, signer;
   held files), the module audit after `Init` and after the last call, and the side-effect snapshots (SCM and service
   registry keys) before and after each helper. Diagnostic variants run in order and the first that initialises the
   SDK ends the list and runs the idle (60 s) and load (60 s, 32 threads) phases with readings; compatibility
   variants run 5 s and never decide the outcome. No variant keeps SeDebugPrivilege (the analysis shows no privilege
   use at all).

| Variant | Relaxes, compared with V1 | Why acceptable for one diagnostic run as SYSTEM | What still fails closed |
|---|---|---|---|
| V1 `enabled-set` | nothing (the M4b design) | baseline with the diagnostics | everything listed above |
| V2 `no-com-preset` | no `CoInitializeSecurity` before the SDK: the SDK's own call applies (null descriptor, default authentication level, impersonation level IMPERSONATE, no capabilities), so local authenticated callers pass COM's access check for objects the helper exports | on the `bUseCPUOnly` path the SDK exports no object (no WMI, no class registration, no callback); the helper lives seconds to about 2 minutes, in a job | after `Init` the helper attempts the SYSTEM-only preset and records `RPC_E_TOO_LATE` (the SDK set COM security) or applies it (nothing did); module audit; snapshots |
| V3 `base-priority` | keeps and enables SeIncreaseBasePriorityPrivilege (the coordinator keeps it until the helpers have run; other helpers remove it) | the only privilege that changes an SDK call on this path: `SetPriorityClass(REALTIME_PRIORITY_CLASS)` in the PCI scan, which the SDK restores afterwards and which is otherwise silently lowered to HIGH; it grants no access to objects; the job's 25 % CPU hard cap bounds a spinning thread | every other privilege removed for good; no SeDebugPrivilege, SeLoadDriverPrivilege or SeTcbPrivilege |
| V4 `relaxed` (control) | V2 and V3 together, the image's default mitigations (no strict handle checks, extension-point, font or image-load restrictions forced), no CPU cap (100 %), and the standard machine variables of a SYSTEM process (`SystemDrive`, `windir`, `ProgramData`, `TEMP`...) | it isolates "the sandbox" as a whole: if V4 fails too, the cause is outside the helper (driver, hardware, other software) and no relaxation is carried into M4b; the vendor DLLs are still the pinned, signed files and the only run-time load they make is `kernel32` | job, no child process, System32-only DLL search, verified loader, module audit (a module outside System32, WinSxS, the executable's folder and the two verified files fails the helper), snapshots |
| `dyncode` (compat) | adds PROHIBIT_DYNAMIC_CODE to V1 | stricter than V1; measures whether the SDK tolerates it (never tested alone in batch 1) | as V1 |
| V5 `preload` (M0b.5c) | nothing: adds the preload of the SDK's on-demand System32 modules (`wkscli.dll`) after the DLL-search restriction and before `Device.dll` | the BC-64 fix candidate; one more System32 module, loaded by full path and checked | as V1 |
| `strict` (compat, batch 1 only) | adds PROHIBIT_DYNAMIC_CODE and Win32k disable | not repeated: `rm_probe.exe` imports `ole32.dll`, which imports `user32.dll` and `gdi32.dll`, so the process dies at DLL initialisation (0xC0000142) before `main`; `Device.dll` imports `ole32.dll` too, so Win32k disable is incompatible with the SDK as shipped | as V1 |

4. Batch 2 (`m0b5b-batch.ps1`) runs the elevated tests (about 10 s), then `rm_probe` with `enabled-set,
   no-com-preset,base-priority,relaxed,dyncode`. Expected duration: with every diagnostic variant failing as in batch
   1, each helper ends in about a second and the run takes about 1 to 2 minutes (snapshots included); with a
   variant that initialises, about 2 more minutes (60 s idle, 60 s load, then the 5 s `dyncode` run). The task time
   limit is 5 x (120 + 60) + 300 = 1200 s.

M0b.5c, batch 3 (after batch 2 of 2026-10-04: in every helper `CPlatform::Init` stopped at its second OS check,
`NetWkstaGetInfo(NULL, 100)` returning 87, ERROR_INVALID_PARAMETER, with `Init`'s `GetLastError` 87 too; no side
effect):

1. Cause found non-elevated before staging (BC-64): `NetWkstaGetInfo` is implemented in `wkscli.dll`, a delay-load
   import of `netapi32.dll`. In a process that called `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`, as
   every Perfy binary does first in `main()`, that delay load fails: the call returns 87 within about 20 us, without
   reaching the workstation service, and `wkscli.dll` is not loaded. Measured as the normal user, non-elevated, with
   `rm_probe --wksta-diag` (below): the coordinator and every configuration with the restricted search return 87 for
   levels 100 and 102, with or without privileges, job, natural start; with `wkscli.dll` loaded from System32 first
   (`perfy_win::oscheck::preload_wkscli`) or with the default search, both levels return 0 with version 10.0 (level
   102 too, for a standard user). A bare-name `LoadLibraryExW("wkscli.dll", LOAD_WITH_ALTERED_SEARCH_PATH)` fails with
   87 after the restriction and loads without the flag. A check from a process that never restricted its search (a
   PowerShell session, the `perfy_win::oscheck` unit tests before BC-64) returns 0, which is why the non-elevated
   checks after batch 2 did not reproduce it. Batch 2 varied privileges, COM security, mitigations, environment and
   CPU cap, never the DLL search.
2. Purpose of batch 3: confirm the cause as SYSTEM and as the elevated administrator, check that the fix candidate
   (preload) holds with the helper's token and job, and find out whether privileges, the job or the account matter
   once the call can work. `rm_probe --wksta-diag` (`crates/perfy-broker/src/wksta_diag.rs`) runs one helper process
   per configuration, in order, each to its end or a 15 s limit (nothing stops early); per configuration it records
   the status and `GetLastError` of levels 100 and 102 (version fields only), the duration of each call, the
   helper's exit code and wall time, the token (account class only, never a SID of a person; integrity level;
   privileges and their state; well-known groups), the job membership (in a job, limit flags, active-process limit),
   whether `netapi32.dll` and a preloaded `wkscli.dll` came from System32, whether `wkscli.dll` ended up loaded, and,
   after the calls, where the loaded `wkscli.dll` and `netutils.dll` came from (`wkscli_source`, `netutils_source`:
   `system32`, `executable-folder`, `other` or `not loaded`; a folder class, never the path; M0b5C-F01). `--sweep`
   then runs one helper per privilege of the coordinator's token keeping SeChangeNotifyPrivilege and that privilege
   only, with the preload, so that a privilege that matters is named without guessing (no sweep helper starts after
   120 s). No vendor code in this diagnostic: `--wksta-diag` never reaches the SDK paths (the payload is the `rmsdk`
   build that the SDK part below needs), `netapi32.dll` is loaded explicitly from System32 and called through
   `GetProcAddress`; the DLL import list of `rm_probe` is unchanged (no `netapi32.dll` import, no new allow-list
   entry).

| ID | Token | Job | Start | Account | DLL search | Answers |
|---|---|---|---|---|---|---|
| C0 | full | none of ours | natural: the coordinator's environment, image-default mitigations | SYSTEM | restricted | is the way the helper is started involved (with C1) |
| C1 | full | none of ours | batch-2 helper: SystemRoot and System32 PATH, enabled mitigation set | SYSTEM | restricted | does a full SYSTEM token avoid the 87 |
| C2 | privileges removed (SeChangeNotifyPrivilege kept) | none of ours | batch-2 helper | SYSTEM | restricted | privileges alone (with C1) |
| C3 | full | helper job | batch-2 helper | SYSTEM | restricted | the job alone (with C1) |
| C4 | privileges removed | helper job | batch-2 helper | SYSTEM | restricted | control: the batch-2 helper |
| C5 | C4 plus SeImpersonatePrivilege | helper job | batch-2 helper | SYSTEM | restricted | the impersonation privilege (with C4) |
| C7 | full | none of ours | batch-2 helper | elevated administrator (run directly by the step) | restricted | the account (with C1) |
| C8 | privileges removed | helper job | batch-2 helper | elevated administrator | restricted | the M4b helper shape under the administrator |
| P0-P5, P7, P8 | as C0-C5, C7, C8 | as C | as C | as C | restricted, then `wkscli.dll` loaded from System32 | the fix candidate; once the call can work, whether token, job or account matter |
| U4 | as C4 | helper job | batch-2 helper | SYSTEM | default (never restricted) | the cause, without the preload |
| `K-<privilege>` | SeChangeNotifyPrivilege and that privilege | none of ours | batch-2 helper | the part's account | preloaded | which single privilege, if any, the call needs |

   "None of ours": the helper is not put in a job by the coordinator; it still belongs to any job the coordinator is
   in (the Task Scheduler's, nextest's in the tests), which the record shows. The helper job is the batch-2 one: kill
   on close, one active process, 256 MiB, die on unhandled exception, 25 % CPU hard cap. C6 is not defined: the
   workstation service's `NetrWkstaGetInfo` (MS-WKST) checks the caller's group membership for the requested level,
   not a privilege, and the client side names none (read-only reasoning; the access rule per level is
   *(unverified)*); SeImpersonatePrivilege (C5) is the one privilege that changes what a SYSTEM process can do with a
   token handed to it, and the sweep covers SeTcbPrivilege, SeAuditPrivilege and every other privilege of the token
   one at a time.
3. Why each relaxation is acceptable for this one diagnostic run: the configurations with the full token (C0, C1, C3,
   C7, P0, P1, P3, P7) and the sweep keep privileges only for one read-only `NetWkstaGetInfo` call per level in a
   process that loads no vendor code, only System32 modules (`netapi32.dll`, `wkscli.dll` and their imports), and
   exits; the coordinator keeps its token for the same reason (a helper inherits it) and loads only `netapi32.dll`.
   The natural start (C0, P0) passes the SYSTEM task's own environment to a System32-only process. U4 keeps the
   default DLL search: `wkscli.dll` then resolves from the executable's folder before System32, and that folder is
   `<staging>\bundle\payload`, admin-only and checked against STAGE.txt; the record states where `wkscli.dll` came
   from (`wkscli_source`; measured non-elevated with a copy of `rm_probe` next to a planted `wkscli.dll`: U4 takes it,
   `executable-folder`, or fails with 193 for a non-PE file; P4 keeps `system32`). Since item 414 `rm_probe` turns the
   loader's error dialogs off first in every mode and each helper record gives its `error_mode`: U4 started with
   Windows' default error mode returns that 193 at once, where it waited on a Bad Image dialog before. Every helper
   keeps the restricted child-process policy and no handle is inherited. The administrator part runs `rm_probe.exe`
   from the staging folder with an environment built from scratch (`SystemRoot`, `SystemDrive`, a `PATH` of System32
   and the Windows folder only; BC-62), its result in `<staging>\wksta` (`O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)`),
   removed afterwards. What still fails
   closed: the bundle and payload hashes (STAGE.txt), the staged-task rules below, result files created new, the
   per-helper and sweep time limits, the task time limit (600 s), the batch stop on a task that did not end cleanly
   and on an exception in either diagnostic part (M0b5C-F07; `Invoke-PerfyProcess` also ends the administrator
   part's process when it throws), and a helper whose DLL search or token treatment could not be applied, which
   skips the calls and exits 1 (M0b5C-F04).
4. The SDK part, with the fix candidate (BC-64): helper variant V5 `preload` is V1 plus
   `perfy_win::oscheck::preload_sdk_on_demand_modules` after `main()` restricted the DLL search and before the
   verified load of `Device.dll`: every module of `SDK_ON_DEMAND_MODULES` is loaded by full path
   (`<Windows>\System32\<file>`, the Windows folder from `GetSystemWindowsDirectoryW`) with
   `LOAD_LIBRARY_SEARCH_SYSTEM32` and refused unless the loaded module is that file; the helper records the file
   names (`preloaded`). The list holds `wkscli.dll` only: `Device.dll` and `Platform.dll` have no delay-load imports,
   and under the restriction the delay loads of the system DLLs they import that were tried (`advapi32.dll` to
   `cryptsp.dll`, `setupapi.dll` to `devobj.dll`, `netapi32.dll` to `netutils.dll`) work; only `netapi32.dll`'s load
   of `wkscli.dll` fails (measured non-elevated). The relaxation is none: one more System32 module, loaded the way the
   verified loader loads the VC runtime; pins, loader verification, module audit, job, mitigations and privileges are
   those of V1. The path check after `LoadLibraryExW` is detection only: the module's `DllMain` has run by then. The
   prevention is the full path (only loader redirection in the executable's folder, such as `rm_probe.exe.local`,
   could substitute another file) and the admin-only payload folder checked against STAGE.txt; the M4b helper must
   keep both and not rely on the check alone (M0b5C-F08).
5. Batch 3 (`m0b5c-batch.ps1`): the preconditions of batch 2 (host, staging folder, bundle against STAGE.txt, payload,
   configuration lists per part, the byte-identical `rm_probe` pins, the variant list, the PATH fix of batch 1 still
   held; exit 2), then the SYSTEM part (`Invoke-PerfyWkstaSystemStep`: C0-C5, P0-P5, U4 and the sweep from a one-shot
   SYSTEM task), the administrator part (`Invoke-PerfyWkstaAdminStep`: C7, C8, P7, P8 and the sweep, run directly)
   and last the SDK part (`Invoke-PerfyRmProbeStep` with `enabled-set,preload`, 20 s idle and 20 s load: the batch-2
   control first, then the preload variant; the first that initialises the SDK runs the phases and ends the list).
   The SDK part is last so that a side effect (exit 5) cannot precede the diagnostic records. Payload: one
   `rm_probe.exe`, release build with feature `rmsdk`. Results: `results\wksta-system.json`,
   `results\wksta-admin.json` (each helper's record embedded), `results\rm-probe-*` as in batch 2, the transcript
   and the result JSON. Expected duration: about 1 to 1.5 minutes: the two diagnostic parts under 15 s (measured
   non-elevated: 17 configurations and the sweep in 0.3 s, plus task registration and deletion), the SDK part about
   45 to 60 s if the preload variant initialises (control under 1 s, 40 s of phases, service snapshots before and
   after each helper), a few seconds if both fail. Worst case, every limit reached: about 30 minutes (630 s for the
   SYSTEM diagnostic task, its 600 s limit and 30 s of wait; 600 s for the administrator part; 530 s for the SDK task,
   2 x (20 + 20 + 60) + 300 = 500 s and 30 s of wait). The request to the user states both.
6. What each outcome implies for the M4b broker helper (decision after batch 3, with the review of the helper
   change):
   - Expected from the non-elevated measurement: every C configuration 87, every P configuration, U4 and the sweep 0
     as SYSTEM and as the administrator; in the SDK part the `enabled-set` control fails in `Init` with 87 as in batch
     2 and the `preload` variant gets past the OS checks. The cause is the DLL search alone: the M4b helper keeps
     `SetDefaultDllDirectories(System32)`, every privilege removed and its job, and preloads `SDK_ON_DEMAND_MODULES`
     after the restriction and before `Device.dll`, as V5 does; the module audit already accepts System32 modules. No
     privilege is kept and the helper keeps its account. If `preload` initialises, its readings are batch 3's SDK
     result; if it fails later in `Init`, the shim's diagnostics record the stage and `GetLastError` (the next
     on-demand load the restricted search refuses, BC-64, would show as a load error there).
   - P1 and P3 return 0 but P2, P4 or P8 fail with another status (for example 5): the stripped token matters once
     the call can work; the sweep names the privilege that restores it. Keep that one privilege in the helper only if
     it grants no access to objects or code (as SeIncreaseBasePriorityPrivilege in batch 2; never SeDebugPrivilege,
     SeTcbPrivilege, SeLoadDriverPrivilege or SeImpersonatePrivilege without a gate review); otherwise run the check
     outside the stripped token, which `Init` does not allow as shipped (it calls `NetWkstaGetInfo` itself), or run
     the helper under another account.
   - P configurations fail as SYSTEM but P7 and P8 return 0 as the administrator: the account matters; the helper
     would run as a dedicated service account (virtual account) or the elevated user instead of LocalSystem, a
     change of the broker design that goes through the SG gate of the broker.
   - U4 returns 0 but the P configurations fail: another on-demand module is involved; the record names what was
     loaded, and that module is preloaded from System32 too.
   - Every configuration fails, U4 included: the DLL search is not the cause under SYSTEM; the C/P pairs, the
     account and the sweep then narrow it, and no relaxation is carried into M4b.

Staged tasks (`Invoke-PerfyStagedTask`, SG1-04): the executable must lie directly in `<staging>\bundle\payload`
(already checked against STAGE.txt) and not be a reparse point; the task is built through the Task Scheduler COM API
(no module import): principal `S-1-5-18` (or `S-1-5-19`) by SID, service-account logon, highest run level, no
trigger, the staging folder as working folder, a scheduler time limit, `MultipleInstances` IgnoreNew; it is
registered under a random name `PerfyStaged-<8 hex>` with TASK_CREATE (an existing name fails) and run once.
`Wait-PerfyTaskRun` waits first for the start (state running or a `LastRunTime` set, at most 60 s), then for the end
(the step's time limit, default 600 s, plus 30 s); a task that does not start or does not end in time is stopped and
waited for 30 s. The scheduler's own limit is that wait plus the 30 s stop window plus 60 s, so the step's timeout
path runs first: the scheduler's stop ends only the task's direct process (System32 `cmd.exe` for a run with an
output file) and reports the instance as ended (SG5-F02). After every wait, whatever the task's state, what is left
of the task is ended (`Stop-PerfyStagedProcess`): each System32 `cmd.exe` whose command line runs the staged
executable and every process of the staged image, each with every process it started. The task is deleted in all
cases and the deletion is read back (`GetTask` must fail with 0x80070002). The record holds the task name, account,
state (`finished`, `finished with processes left`, `not started` or `timeout`), `LastTaskResult`, `deleted`, the
processes ended and the wait and limit; only `finished` with exit code 0 and `deleted` true passes the step
(`Test-PerfyStagedTaskRecord`, SG1A-F05). A state or result that cannot be read throws
instead of reading as 0 (PowerShell turns a failed property read into `$null`, measured in both shells). When the run
or the wait throws after the registration, the `finally` stops the task (`Stop(0)`) and ends every process of the
staged image, each attempt on its own, before the deletion and its read-back; an exception carrying the original
message and the record is then thrown (SG1S-F02). The `probe-service` and `rm-probe` steps stop the batch
(`stopBatch`) on any exception and when a task record shows a task not finished or not deleted
(`Get-PerfyTaskStopReason`); a finished task with another exit code fails its step only.

## 9. MSI security rules

One per-machine MSI serves every install, upgrade and uninstall (since the first service install, M3b); it is built
with WiX Toolset 7.0.1 (DD3, DEC-83). The package design, tables, conditions, tests and DD3 inputs are in
[architecture.md](architecture.md) §7-§8; the lint rules MSI-C1 to MSI-C21 and tests MSI-T1 to MSI-T16 are in
[../security/gate-checklists.md](../security/gate-checklists.md); the runs, MSI-T1 to MSI-T29, are in
[../dev/msi-tests.md](../dev/msi-tests.md). The security rules are:

1. **Agents only through the staged flow.** A staged step runs `msiexec` from the admin-only staging folder with a
   verbose log in `results\`; never from the repository, `target\` or Downloads, so the registered repair source stays
   admin-only. The user may also install, upgrade, change or remove Perfy by double-clicking a package or in Settings >
   Apps (DEC-114, DEC-115, DEC-194); a double-clicked package registers the folder it was opened from as its repair
   source (residual TM-84, AR12).
   Before every run the staged step aborts if HKLM, HKCU or the reader's hive
   (`Software\Policies\Microsoft\Windows\Installer`) holds any of
   `AlwaysInstallElevated`, `EnableUserControl`, `DisableLUAInRepair`, `SecureRepairPolicy`,
   `SecureRepairAllowlist` / `SecureRepairWhitelist`, `AllowLockdownBrowse` / `Media` / `Patch`, `DisableRollback`,
   `Logging` (research, M3b).
2. **No per-user or user-influenced data.** No HKCU/HKU rows, per-user shortcuts or Startup entries (under Administrator
   protection the elevated installer sees another account's profile). No formatted column refers to `[%…]`, per-user
   folder properties, `[SourceDir]`, `[OriginalDatabase]` or `<domain\account>` lookups. A first install needs a
   reader: `READER_SID`, which a staged step passes as printed by Claude, or, for a double-clicked install, the
   signed-in user (`PERFY_UI_READER`, set from `UserSID` in the client, never in an elevated client under Administrator
   protection and never on the server; DEC-194). `READER_SID`, `RMSDK_DIR` and `PAWNIO_DIR` are never secure;
   `PERFY_UI_READER`, `PERFY_RECONFIGURE`, `PERFY_PURGE` and `PERFY_START_EMPTY` are, so that the non-elevated client
   of a double-click can pass them. None of these properties appears in a table that a repair re-applies.
3. **Nothing of Perfy's runs on repair.** The custom actions of the DLL are deferred, no-impersonate, rolled back on
   failure, run only at first install, admin feature change, major upgrade and real uninstall, never on `REINSTALL` or
   maintenance with only secure properties; a condition truth table evaluated by the real engine proves it
   (`scripts/dev/msi-truth-table.ps1`). They open no windows, start
   no processes, read only `CustomActionData`, use no environment variables, current directory or temp folders, do all
   file work through handles that never follow reparse points or hard links, and run from the Binary table, extracted
   by Windows Installer under the admin-only `C:\Windows\Installer\` (§13, item 9). The package's other custom actions
   run no code of Perfy's: property setters (type 51) and refusals (type 19).
4. **Minimal package.** Native tables wherever possible; one first-party Rust custom-action DLL (group membership by
   SID, ProgramData creation and quarantine, purge as a commit action, and the research additions listed in
   [architecture.md](architecture.md) §7.4); no bootstrapper, extension, managed or EXE custom actions, no advertising,
   no RemoveFolderEx; exactly one fixed HKLM Run value; `C:\ProgramData\Perfy` never authored in MSI tables (Windows
   Installer would reuse a pre-created folder, and a later DACL change does not revoke handles opened earlier).
5. **Standard users cannot change the installation.** Repair (`msiexec /fa`) is open to every user because cached
   packages are readable by Everyone; the oracle test is a silent standard-user repair that exits 0 without UAC, shows
   no Perfy custom action in its verbose log and changes nothing. Property injection, feature additions
   (`FILEADDLOCAL`, `ADDLOCAL=ALL`), transforms and patches by a standard user change nothing (MSI-T7, MSI-T9); this
   matters because the Broker feature installs a LocalSystem service. The engine runs a standard user's maintenance
   elevated, so the package refuses a change itself: `PerfyRefuseStandardUserChange` ends a run without `AdminUser`
   that changes a feature, a removal included, or passes `PERFY_RECONFIGURE` or `PERFY_PURGE`, and
   `PerfyRefuseMixedRemoval` ends, for every user, a removal that keeps, adds or repairs a feature. Where User Account
   Control is on the engine sets `AdminUser` for every user and asks for an administrator itself when a run removes the
   product or schedules one of Perfy's elevated actions ([architecture.md](architecture.md) §7.3, item 716). Windows' own repair hardening: MS14-049 secure
   repair is a second layer that Perfy does not rely on; the admin authorization for elevated custom actions (since the
   2025-10-28 servicing) is what stops a standard user's `PERFY_RECONFIGURE=1` where User Account Control is on
   (residual of TM-46).
6. **One version, one transaction.** All binaries share one product version (the exact-match `Hello` never sees mixed
   versions); a failed upgrade rolls back to the previous version; downgrades are refused; no auto-updater (no network
   access).
7. **Lint before every staged install.** A table-lint test reads the built MSI through `msi.dll` and asserts exactly
   the expected custom actions, conditions, permissions and services; payload and custom-action hashes match the
   audited release outputs; `cargo xtask hardening` covers every PE file including the custom-action DLL (CFG, CETCOMPAT,
   ASLR, NX; no `user32`, `shell32`, network or VC runtime imports).
8. **Repairs fail closed after cleanup.** After the 7-day staging cleanup, a repair that needs source files fails with
   1612 (DEC-88 item 7; there is no permanent package cache).
9. **Signing only for publication.** Unsigned for personal staged installs; before publication every PE file, the
   custom-action DLL and the MSI are signed with RFC 3161 timestamps, with a key never readable from the developer
   session, and no self-signed root is added to this machine.

## 10. Privacy rules

- Data stays local. No telemetry and no network access: collector, broker and agent import no `ws2_32`, `winhttp`,
  `wininet` or `urlmon`; cargo-deny bans networking crates; `WinVerifyTrust` runs offline. V6: no network endpoint and
  no DNS lookup by any Perfy PID for 24 h, including helper start.
- Only the configured reader accounts (one by default, at most 4), Administrators and SYSTEM may read the data, and
  only a reader may run an agent; the other local accounts get nothing.
- Collection limits: foreground app = image name only, never window titles; raw input-idle times are not stored, only
  the Interactive flag; WLAN queries only the `rssi`, `channel_number` and `interface_state` opcodes (never
  `current_connection`, scans, BSS lists or MSM notifications); per-process data is limited to the top 8 per resource.
- Process names are kept (decision), with retention raw 30 days, 1-min rollups 1 year, 1-h rollups forever by
  default ("Keep summaries"); the reader can choose another history size in Settings, from 1 day for every tier to
  "Keep everything" (#87, DEC-183, DEC-193, [storage.md](storage.md) §10), and stop recording (#88, DEC-184: nothing is
  sampled, stored or read from the machine until it is turned on again; [ipc.md](ipc.md) §6.3).
- Exports and reports are written client-side, redacted by default and sanitised ([advisor.md](advisor.md) §8). Logs
  redact user-profile paths.
- Repository: `xtask leakcheck` reads this machine's identifiers at runtime (user, profile folder and computer names,
  SIDs, machine GUID, SMBIOS UUID and serial numbers, disk and volume serial numbers, MAC addresses, network interface
  GUIDs, device instance IDs, monitor EDID codes, git name and e-mail) and the private terms file kept outside the
  repository, never stores them, and fails if any appears in a tracked or staged file, or in a changed or new file not
  staged yet; `--message <file>` checks a commit message. Captured fixtures go through `xtask scrub`; capture and
  scenario databases stay in the gitignored `target\captures\` or in ProgramData. `leakcheck --artefacts`, run on every
  package that `cargo xtask msi` builds, covers the MSI's tables, summary information and payload.
- Requests made by Claude or its agents carry no personal identifier (generic User-Agent); build-tool calls opt out of
  .NET CLI telemetry.

## 11. Build and supply-chain controls

Summary only; the policy and inventory are in [../security/dependencies.md](../security/dependencies.md), tool
provenance in [../security/tools.md](../security/tools.md).

- Per-binary crate allow-lists (§2.1) enforced by a graph test: the collector, broker and agent link no proc-macro, no
  UI-only or exempted crate, and no build script other than `libsqlite3-sys` and first-party ones.
- cargo-vet (Windows target only) with imported audits, own trusted entries (each with a rationale and an end date
  ≤ 12 months) and own audits, those of `rusqlite`, `libsqlite3-sys` and `amd-adlx` among them; every build script,
  proc-macro and build-dependency needs safe-to-deploy. cargo-deny as a strict allow-list; 14-day cooldown on new crate
  versions.
- `unsafe` only in `perfy-win`, `perfy-gpu-amd`, `perfy-gpu-nvidia` (DEC-123) and `perfy-broker`, whose library is the
  custom-action DLL `perfy_setup.dll` (its `#[unsafe(no_mangle)]` exports need it); every block carries a
  `// SAFETY:` justification.
- Build hardening: Control Flow Guard, `/CETCOMPAT`, `x86-64-v2` (DEC-195), `/guard:cf` for C/C++, release overflow checks;
  `cargo xtask hardening` and a per-exe import allow-list on every release exe; SQLite amalgamation compared byte for
  byte with sqlite.org's.
- No build account in the artefacts (SG6D-F11, SG6-10): the release builds of `cargo xtask msi` and
  `cargo xtask hardening` add, through `--config`, one `--remap-path-prefix` per root that source paths come from (the
  user profile, `CARGO_HOME` and `RUSTUP_HOME` when set, the repository, in that order, each kept), computed at build
  time and never stored, and `/PDBALTPATH:%_PDB%` (the image names its PDB by file name only); `xtask/src/remap.rs`.
  Step 7 of `cargo xtask msi` runs the artefact leak check on the package (its streams, the custom-action DLL among
  them, and its expanded cabinet) and on the files it binds from the release folder, not on the folder's build-only
  files (dep-info, PDBs, build-script output), and gives a package that carries an identifier no lint record, so
  `cargo xtask stage` refuses it. `.cargo/config.toml` is unchanged; this is the one rustflags exception recorded in
  AGENTS.md section 2.

## 12. Security gates and the major-change trigger

Each gate runs the `security-audit` (full) or `security-review` (diff) skill on its scope plus the matching checklist
in [../security/gate-checklists.md](../security/gate-checklists.md), writes `docs/security/audits/SG#-<date>.md`
(factual findings with severity, each fixed or accepted in writing by the user), updates the threat model if needed,
and only then lets the gated step run.

| Gate | When | Scope |
|---|---|---|
| SG0 | M0.8 | threat model, dependency inventory, cargo-vet and cargo-deny baseline, trust entries, build hardening, tools |
| SG1 | M0b, before the first elevated run | staged admin flow, probe exes, temporary probe service, Ryzen Master shim and vendor loader, PATH fix script; planted-DLL, swapped-payload and results-junction tests |
| SG2 | M3b, before the first install | collector, wire and IPC, pipe authentication and squatting, DACLs, ProgramData creation, service configuration, MSI package and custom actions, staged `msiexec` wrapper, agent stub and autostart |
| SG3a | M4a, before the first agent run with vendor DLLs | agent features, ADLX and ADL loading |
| SG3b | M4b, before the first broker install | broker service and pipe, helpers, Ryzen Master helper, mitigation matrix, broker packaging |
| SG4 | M8, before the first PresentMon run in the service | PresentMon child, ETW session, FrameTiming membership |
| SG5 | M9, before the first PawnIO run | PawnIO helper, bus mutexes, SPD5118 access, AIO cooler HID |
| SG6 | M10, before production use of v1 and before any publication | full audit and every campaign, hardening check, dependency re-vet, SQLite provenance, MSI tests rerun, uninstall cleanliness, threat-model refresh, signing if publishing |

**Major-change trigger** ([../security/gate-checklists.md](../security/gate-checklists.md) §11): any change to
privileged code (collector, broker, helpers, shim, the crates they link, the custom-action DLL, PresentMon
handling), the wire format or pipe security, permissions (SDDL, DACLs, privilege lists, group memberships,
mitigations, job limits), the installer or admin scripts (MSI authoring, custom-action code, golden tables, MSI tool
and version, staged wrappers), or dependencies (`Cargo.lock`, `.cargo/config.toml`, `deny.toml`, `supply-chain/`,
tool versions, vendor allow-lists) gets a `security-review` of its diff before it runs elevated or as a service.
Nothing new runs elevated or as a service before its gate or diff review.

## 13. Open items and resolved inconsistencies

The MSI questions of M3b and their answers are in [architecture.md](architecture.md) §9 and the threat model §12. This
document resolves or records:

1. Service DACL: ADV-08 proposed `(A;;CCLCSWLORC;;;IU)(A;;CCLCSWLORC;;;SU)`; the plan and LP-2 use `CCLCLORC` (no SW).
   The plan's string is used.
2. Quarantine name: ADV-04 proposed `Perfy.untrusted-<UTC>`; the plan uses `Perfy.quarantine-<UTC>`; the MSI research
   adds a `-<16 random hex>` suffix (an unpredictable target name) and at most 3 retries. This document, the threat
   model and the code (M3b.2) use the plan's name with the research suffix and retry limit.
3. Agent autostart: the reviews (LP-5, ADV-08) and the MSI security research assumed a logon scheduled task; the
   approved plan uses an HKLM Run value with a supervisor, so the lint rule "no Run/RunOnce rows" becomes "exactly one
   fixed HKLM Run value".
4. ADLX/ADL pinning: the plan pins SHA-256 and version for every vendor file; ADV-06 and the DEP-6 checklist accept the
   System32 ADLX/ADL DLLs by catalog signer and version, because driver updates replace them. Resolved at SG3a
   (decision D1, option B, 2026-10-04): catalog signer plus a version window with an end date, for the agent's ADLX
   and ADL only (§3 step 4); hash pins stay for every vendor file of a SYSTEM or service process. The threat model
   §9.4 states the same.
5. Service settings: native `MsiServiceConfig` / `MsiServiceConfigFailureActions` (plan, MSI security research) or a
   custom action with `ChangeServiceConfig2W` and read-back (MSI tooling research, because Microsoft documents the
   failure-actions table as not working). As built: `MsiServiceConfig` for the SID type, privileges, preshutdown and
   failure-actions flag; the custom action sets the failure actions and reads every setting back.
6. `READER_SID` is never secure (MSI security research), although the tooling research declared it `Secure='yes'`;
   MSI-T7 confirms. The purge property has been secure since DEC-194 (§9 rule 2). `READER_SID` is validated as the
   first step of the deferred `PerfyConfigure`; there is no immediate custom action.
7. Restart Manager: the plan's installer edit has the agent and UI register for restart; the MSI security research
   recommends `MSIDISABLERMRESTART=1` and no `RegisterApplicationRestart`, because Restart Manager never restarts
   elevated applications or applications of another account. Both require a clean exit on `WM_QUERYENDSESSION`. As
   built: no `MSIDISABLERMRESTART`, `MSIRMSHUTDOWN=1` (item 211b), and only the agent's supervisor registers, not the
   window (DEC-111). SG3a decision D2: the supervisor's registration is behind
   `supervisor::REGISTER_RESTART`, on since BC-185 (an upgrade left no agent running); a restart as another account
   or elevated exits 5 (`REFUSED`, 3 until item 292 follow-up review I-8) at the start check, before its log files
   are opened (BC-191), and the staged upgrade records
   who Restart Manager restarted (MSI-T14, architecture.md §6).
8. Broker packaging: the plan keeps one MSI with Core, FrameTiming and Broker features, as built; the MSI security
   research recommends a separate `perfy-broker.msi`. MSI-T9 must pass, otherwise the broker moves to its own package.
9. Custom-action location: the plan says custom actions run only from the install folder (a DLL installed with the
   product, type 17); both research tracks assumed a Binary-table DLL (deferred type 3073) extracted under the
   admin-only `C:\Windows\Installer\`. As built (M3b.14): the Binary table, because a commit-time purge runs after the
   install folder's files are removed.
10. Feature changes: the MSI security research toggled frame timing with `PERFY_FRAMETIMING=0|1`; the plan uses the
    FrameTiming feature. Feature changes are staged runs with `ADDLOCAL` / `REMOVE` plus `PERFY_RECONFIGURE=1`
    ([architecture.md](architecture.md) §7.2), or Change in the maintenance dialog, which sets the same property
    (DEC-194); every condition of a custom action of the DLL excludes `REINSTALL`.
11. Static CRT: required for the custom-action DLL; recommended by the research for the collector and broker so that
    no VC runtime import can resolve through a user-writable PATH directory. Decided by DEC-186 (2026-11-08): every
    executable links the VC runtime statically and imports the UCRT API sets only; the Ryzen Master shim uses `/MT`.
12. PresentMon session: the critic said never pass `--stop_existing_session`; VR-08 and the plan pass it with Perfy's
    own session name `Perfy_PM`, which reclaims only Perfy's session after a crash. The plan wins.
13. The ADLX entry-point name differs between sources (`ADLXInitialize` in the plan, `ADLXInitialize2` in DEP-6);
    `perfy-gpu-amd` resolves `ADLXInitialize`. `EnablePowerMonitorFromResume` is not used: after a resume the helper
    closes the SDK and initialises it again (§4 step 10).
