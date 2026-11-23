# Perfy threat model

Perfy is a local Windows 11 monitor split into a no-admin collector service, an optional SYSTEM broker whose helpers
host vendor code, a per-user agent and a UI, installed by a per-machine MSI. This document lists the assets, the
adversaries, the trust boundaries, each threat with its mitigations and verification, and the accepted residual risks.
It is refreshed at every security gate; the per-gate checks are in [gate-checklists.md](gate-checklists.md).

Status: v1 design, 2026-10-03 (from the planning phase); refreshed for SG1 and its addendum, 2026-10-04; refreshed for
SG2 on 2026-10-04 against the code audited at `2bbe1f1` ([audits/SG2-2026-10-04.md](audits/SG2-2026-10-04.md); SG2
findings by threat in §12.3); refreshed for SG3a on 2026-10-05 for the M4a agent and the wire v2 requests (SG3a
report of 2026-10-04 and its fixes; SG3a findings by threat in §12.5); wire v3 rows (TM-27, TM-82) added on
2026-10-06 for the security review of the UI pipe's protocol 3 (track W), not yet reviewed; TM-83 added on
2026-10-06 for the setup dialog of DEC-79 / DEC-114 (track msiui), not yet reviewed; TM-84 added on 2026-10-06 for
the double-clicked upgrade of DEC-114 (track msiupg) and restated the same day as the accepted residual AR12 when
DEC-115 removed its source-folder guard (track msiany), not yet reviewed; TM-85 added on 2026-10-09 for the
UI's single instance (ui.md §1.1, track single), not yet reviewed; TM-86 added on 2026-10-10 for NVML in the
agent (CP.1, track nvml), not yet reviewed; refreshed on 2026-10-14 as SG6 groundwork against `main` f7e92ba4 for
the N1 and N2 runs and the work of 2026-10-14 (TM-87 to TM-92 added, TM-27 and TM-41 sources completed, AR6 to AR9
and AR13 acceptances recorded, §12.7 added; [audits/SG6-2026-10-14-draft.md](audits/SG6-2026-10-14-draft.md)); this
refresh is not the SG6 audit; TM-76 refreshed for the IntelMSR allow-list (N3B-F11), 2026-10-15; TM-93 added on
2026-10-16 for the background relabel (RELABEL, DEC-153) and the fixes of its review
([audits/N3-review-2026-10-15-relabel.md](audits/N3-review-2026-10-15-relabel.md)); the fixes are not yet reviewed;
TM-83 restated and TM-96 added on 2026-11-10 for the installer user experience (211 INSTALLER-UX, DEC-194: the
vendor-neutral setup page, the double-clicked first install, the component check boxes, Modify in Settings > Apps),
not yet reviewed; TM-94 and TM-95 added and TM-28, TM-42, §7, §9.2 and §9.3 updated on 2026-11-09 for the history size and stop recording (#87,
#88, DEC-183 to DEC-185; diff reviews in §3 of
[history-and-recording-plan-2026-11-08.md](../design/review-notes/history-and-recording-plan-2026-11-08.md)); TM-98
added on 2026-11-22 for the collector's System-log reader (G-01, item 409), not yet reviewed

## 1. Scope and maintenance

- Covers the v1 design: `perfy-collector`, `perfy-broker` and its helpers (`--helper rmsdk`, `--helper pawnio`),
  `perfy-agent`, `perfy` (UI and CLI), the development console host, the MSI package and its custom actions, the
  staged admin flow and the build pipeline, on a PC as described in §11.
- Created at M0.8 (SG0) and refreshed at every gate (SG0-SG6). Each gate writes `audits/SG#-<date>.md` with factual
  findings and a severity; every finding is fixed or accepted in writing. A change to a control or to an accepted
  risk updates this file in the same commit.
- IDs: threats `TM-##`, trust boundaries `TB#`, assets `A#`, accepted residual risks `AR#`. Plan IDs (Mx.y, SG#, DD#,
  D#, V#, R#, B#) are used as in the plan. The "Source" columns name the planning evidence: `ADV-##` (threat-model
  review), `LP-#` (least-privilege review), `DEP-#` (dependency review), `MSI-C#` / `MSI-T#` (MSI security research
  checklist and test suite), "MSI tooling" (MSI build-tool research).
- *(unverified)* marks a fact or behaviour still to be confirmed; the milestone or test that confirms it is named.
- Terminology: "MSI" alone means a Windows Installer package. The board vendor's utility is called "MSI Center".
  "Reader" means the user's own account, the only account allowed to read Perfy data and run an agent.

Related documents: [gate-checklists.md](gate-checklists.md) (gate items),
[../design/security-architecture.md](../design/security-architecture.md) (design of the controls),
[../design/ipc.md](../design/ipc.md) (pipes and wire protocol), [dependencies.md](dependencies.md) (crate inventory
and certification), [tools.md](tools.md) (pinned tools and hashes), [../decisions.md](../decisions.md) (decisions and
deferred decisions DD1-DD3), [../dev/testing.md](../dev/testing.md) (test tiers), `../hardware/capabilities.md` (M0b
probe results, written at M0b.7).

## 2. System summary

| Component | Runs as | Privileges | Third-party code in the process | Reached through |
|---|---|---|---|---|
| `perfy-collector.exe`, service `Perfy` | virtual account `NT SERVICE\Perfy` | SeChangeNotifyPrivilege only; member of Performance Monitor Users (S-1-5-32-558); member of Performance Log Users (S-1-5-32-559) only with FrameTiming | `windows-sys`, `windows-link`, `rusqlite` with bundled SQLite (13 crates, no proc-macro); PresentMon as a child process (M8) | started by the SCM as `perfy-collector.exe --service` (DEC-82); UI pipe and agent pipe `Perfy.Agent.v1` (server, same descriptor, M4a.1); broker pipe (client) |
| `perfy-broker.exe`, optional service `PerfyBroker` | LocalSystem | SeChangeNotifyPrivilege only | `windows-sys`, `windows-link` only | broker pipe (collector only) |
| Helpers `--helper rmsdk`, `--helper pawnio` | LocalSystem, children of the broker | every privilege except SeChangeNotifyPrivilege removed before vendor code loads | Ryzen Master Monitoring SDK through our C++ shim; PawnIOLib and signed PawnIO modules | anonymous pipes from the broker |
| `perfy-agent.exe` (supervisor and worker, M4a) | the reader, medium integrity, never elevated (exit 5, `REFUSED`; 3 until item 292 follow-up review I-8) | the reader's | `amd-adlx` (types only); ADLX and ADL DLLs from System32 through the verified loader (catalog signer and version window, SG3a D1); NVML through `perfy-gpu-nvidia` (TM-86); `ole32`, `propsys` and `shell32` from System32 at run time for the BitLocker shell property; reads the reader's own `HKCU\System\GameConfigStore\Children` (TM-88) | started by the HKLM Run value `perfy-agent.exe --supervise`, and by the UI with `--supervise --replace` (item 207); agent pipe (client, server authenticated before the first byte); its own session windows (`WM_CLOSE`, end of session); with `--replace` it posts `WM_CLOSE` to another process's supervisor window of the same class, owned by the same user in the same session, not elevated, whose process has run 30 s or more (`perfy_win::window::user_windows`: the owner held open and the window's owner checked again before the post) |
| `perfy.exe` (UI and CLI) | the reader | the reader's | egui/eframe tree (110 crates on normal edges, M5.0) | UI pipe (client) |
| MSI `perfy-<version>-x64.msi` and its Rust custom actions (`perfy_setup.dll`, streamed from the Binary table) | Windows Installer service; deferred no-impersonate custom actions run as SYSTEM in the engine's custom-action server | SYSTEM | Windows Installer engine; `perfy_setup.dll` links `windows-sys` and `windows-link` only; WiX 7.0.0 (DEC-83) runs at build time only | staged elevated `msiexec`; any local user can start a repair |
| Staged admin flow | elevated `pwsh` (system-managed admin account under Administrator protection); one-shot SYSTEM tasks | admin, SYSTEM | Microsoft modules from `$PSHOME` | bootstrap pasted by the user |
| Console host `perfy-collector --console` | the developer, not elevated | the developer's | as the collector | private pipe names |
| Build | the developer account | filtered token | cargo, build scripts, proc-macros, MSI build tool | developer session |

## 3. Assets

| ID | Asset | Why it matters |
|---|---|---|
| A1 | SYSTEM execution: broker, helpers, MSI custom actions, staged admin scripts and one-shot tasks | full control of the machine |
| A2 | The Administrator protection boundary between the developer session (medium integrity) and admin | Perfy's workflow must not offer a path across it |
| A3 | Hardware access: AMD Ryzen Master driver (SMU), PawnIO device (Super I/O, SMN, SMBus/SPD5118), cross-tool bus mutexes | wrong writes can damage hardware or data; drivers are kernel attack surface |
| A4 | Collected data in `C:\ProgramData\Perfy`: process names and history, workloads, foreground-app timeline, Interactive flag, inventory (hardware models and versions, interface GUIDs; no serial number, UUID or MAC address is read into it), device identifiers in the entity keys (disk serial numbers, GPU PnP instance ids, interface GUIDs), annotations with the author's SID; exports and reports | reveals the reader's activity and presence |
| A5 | The `NT SERVICE\Perfy` token (Performance Monitor Users; Performance Log Users with FrameTiming) | PDH access, ETW session control |
| A6 | Integrity of measurements and advice | fake sensor data could steer BIOS, EXPO or purchase advice |
| A7 | Installed binaries and admin-only settings: `C:\Program Files\Perfy\`, `config.toml`, HKLM keys (reader SID, vendor folders), event source, Run value | tampering gives code execution as the service, SYSTEM or the reader |
| A8 | Build outputs before hashing, the bundle manifest, the MSI | they become privileged code |
| A9 | Availability of the service | low priority; recorded where an attacker can affect it |

## 4. Adversaries

| ID | Adversary | Capabilities assumed | Boundaries concerned |
|---|---|---|---|
| (a) | Other local processes and users (a PC may have several enabled local accounts) | create folders and files where ACLs allow it (`C:\ProgramData`, new folders in `C:\`), create named pipes and `Global\` mutexes, start a repair of any per-machine MSI, create junctions and hard links (NTFS symbolic links only with Developer Mode on) | TB1-TB3, TB6, TB7, TB9 |
| (b) | Supply chain: crates, vendor DLLs (AMD SDK, ADLX/ADL), PresentMon, PawnIO and its modules, the MSI build tool, developer tools | malicious or vulnerable code in a dependency or a vendor file | TB5, TB10 |
| (c) | Tampering with user-writable files: repository, `target\`, `%TEMP%`, user-writable PATH entries, pre-created folders | swap or plant files between audit and use | TB5, TB7, TB8 |
| (d) | Services and service accounts holding SeImpersonatePrivilege | impersonate any client that connects to a pipe they own; known coercion techniques turn this into SYSTEM | TB1-TB3 |
| (e) | AppContainer and low-integrity code | denied by the pipe DACLs and the default mandatory label; can write the Application event log | TB1, TB2, TB11 |
| (f) | Medium-integrity code in the developer session: malware, a build script, a package or an editor extension running as the user | everything the user can do without elevation; Administrator protection separates it from admin | TB8, TB10, and every user-level component |

**Developer-account assumption.** Builds run in the user's own account (filtered admin token: Administrators is
deny-only; elevation goes through Administrator protection to a separate system-managed admin account). There is no
separate build account (backlog B10). The design assumes this session is not compromised while it builds and
until the user has pasted the bootstrap into the elevated window (the bootstrap, with the expected hash, is shown
in this session and copied through its clipboard); the residual risk is AR1, accepted on 2026-10-03
(SG0-F03, DEC-78). Adversary (f) stays in scope for everything else: it cannot change what runs in the elevated
window once the bootstrap is pasted, nor the admin-only staging folder.

**Out of scope.** Administrators and SYSTEM (already in full control); kernel or firmware compromise (the CPU
microcode predates AMD's EntrySign fix: this is day-0 advice D1, not a Perfy control); physical access; remote network
attackers (no network surface, §6); defects of Windows itself, except the Windows Installer engine history recorded
as AR6.

## 5. Trust boundaries

| ID | Boundary | Less-trusted side | More-trusted side | Main controls |
|---|---|---|---|---|
| TB1 | UI pipe `\\.\pipe\Perfy.Ui.v1` | reader processes (UI, CLI) | collector | reader-only DACL, mutual authentication, bounded decoders, quotas (§9.2) |
| TB2 | Agent pipe `\\.\pipe\Perfy.Agent.v1` | agent in a reader session | collector | as TB1; agent data treated as untrusted input. Not implemented at SG2: no server creates the name (SG2-F27); reviewed at M4a/SG3a |
| TB3 | Broker pipe `\\.\pipe\Perfy.Broker.v1` | collector (`NT SERVICE\Perfy`) | broker (SYSTEM) | owner SYSTEM, DACL SYSTEM + service SID, fixed-size Hello, fixed-layout records |
| TB4 | Helper pipes and job objects | helper processes hosting vendor code | broker | anonymous pipes with explicit security descriptors, handle list, job, mitigation policies, privilege removal (§9.6) |
| TB5 | Vendor code loading | files in vendor folders | helpers, agent, collector (PresentMon) | verified load: path, ACLs, SHA-256, version, signer, held handle (§9.4) |
| TB6 | Kernel drivers and buses | other tools sharing the buses; local users creating mutexes | AMD Ryzen Master driver, PawnIO device | driver pre-flight, no driver installation, bus mutexes, exposure check (§9.9) |
| TB7 | Filesystem and registry ACLs | standard users; the collector account | `C:\Program Files\Perfy\`, `C:\ProgramData\Perfy`, `config.toml`, HKLM keys | protected descriptors at creation, quarantine, verify-only at start (§9.3) |
| TB8 | Staged admin flow | developer session (medium integrity) | elevated session, SYSTEM tasks | admin-only staging folder, bundle hash, no execution from user-writable paths (§9.7) |
| TB9 | MSI install, upgrade, repair, uninstall | any user starting a repair; property values | Windows Installer service (SYSTEM) | custom actions never on repair, no user-influenced table data, table lint, MSI-T tests (§9.8) |
| TB10 | Build pipeline | crates, build scripts, proc-macros, tools | binaries that run as the service or SYSTEM | allow-lists, cargo-vet, cargo-deny, cooldown, audits ([dependencies.md](dependencies.md)); residual AR1 |
| TB11 | Outputs | strings from processes, devices, annotations | programs that open exports, reports, logs, terminals | sanitize module, redaction (§9.10) |
| TB12 | PresentMon and ETW | user-level code (the user's Performance Log Users membership) | collector's ETW session `Perfy_PM` | hash-pinned child, fixed arguments, row validation |

## 6. Website surface

There is none:

- No listener: no TCP or UDP socket, HTTP server or RPC endpoint. The collector, broker and agent may not import
  `ws2_32`, `winhttp`, `wininet` or `urlmon` (per-exe import allow-list in `cargo xtask hardening`); networking crates
  are denied in `deny.toml`.
- No activation surface: no URI scheme, file association, COM registration, browser extension or native-messaging
  host. The MSI lint requires the `Class`, `ProgId`, `Extension`, `Verb`, `MIME`, `TypeLib` and `AppId` tables to be
  absent.
- Pipes reject remote clients (`PIPE_REJECT_REMOTE_CLIENTS`) and have no NETWORK ACE. AppContainer and low-integrity
  callers have no ACE and are also blocked by the default mandatory label.
- The UI renders no web content (egui, no web view). URLs are opened only from a compiled-in https allow-list, never
  from data.
- V6 checks that no Perfy process opens a network endpoint or performs a DNS lookup for 24 h, including helper start
  (signature checks run without revocation retrieval).

The only web-influenced paths are files that Perfy exports (CSV, Markdown) and that other programs open later, and
the Application event log, which AppContainer apps can write: TM-66 and TM-67.

## 7. Blast radius per component

| Component | A compromise gives the attacker | It does not give (by design) | Design consequence |
|---|---|---|---|
| `perfy-collector` | all stored data of the reader; ETW provider control as Performance Log Users (only with FrameTiming); control of what every reader's UI shows (false data, false advice); modify rights in `data\` and `logs\`, so it can plant junctions or hard links there; WRITE_DAC on the files it creates there, as their owner (SG2-F30); creation of instances of its own pipes | admin or SYSTEM: it holds no SeImpersonate, SeAssignPrimaryToken, SeDebug, SeTcb or SeLoadDriver; it cannot open user processes (default process DACL); `config.toml` and the install folder are read-only to it | required privileges exactly SeChangeNotifyPrivilege; S-1-5-32-559 only with FrameTiming; SYSTEM code never follows links inside `data\` or `logs\` (TM-41) |
| `perfy-broker` | SYSTEM | nothing is withheld | no third-party crate besides `windows-sys`/`windows-link`; loads no vendor DLL itself; parses only a fixed-size Hello; process mitigations; installed only when Ryzen Master or PawnIO is configured |
| Helpers (`rmsdk`, `pawnio`) | SYSTEM identity without privileges: file and registry access granted to SYSTEM, SCM access, driver IOCTLs (SMU, Super I/O, SMBus) | SeLoadDriverPrivilege, SeDebugPrivilege and every other privilege except SeChangeNotifyPrivilege | job limits do not contain SYSTEM code: the boundary is loading only allow-listed vendor files; an SCM snapshot around SDK initialisation detects service creation (TM-20) |
| `perfy-agent` | the reader's own rights | other users' data (pipe DACL); collector configuration (Configure carries enumerated settings only) | agent data is untrusted input, bounded and cross-checked (TM-29) |
| `perfy.exe` (UI, CLI) | the reader's own rights, which since protocol 7 include stopping recording and shortening the history (TM-94) | anything beyond the reader | UI-only crates never reach privileged binaries (graph test) |
| MSI custom actions | SYSTEM during install, major upgrade, admin reconfiguration and uninstall | nothing during repair: they are conditioned out | minimal first-party code, handle-based file operations, no processes, windows or environment reads (TM-44) |
| Staged admin scripts and one-shot tasks | admin, SYSTEM | nothing is withheld | at most 12-line bootstrap, admin-only staging, audit per run (§9.7) |
| `perfy-probe` and `rm_probe` (M0b.5 only) | as NT SERVICE\Perfy: the service SID's rights, write in `C:\ProgramData\Perfy\probe`; from a SYSTEM task: SYSTEM identity without privileges (SeChangeNotifyPrivilege only), and for `rm_probe` the Ryzen Master SDK and its driver | privileges other than SeChangeNotifyPrivilege; write to `C:\Program Files\Perfy` (read and execute only) | temporary: service, tasks, memberships and folders removed by the step, which asserts it (§9.7); results copied with CreateNew, at most 16 MiB, no reparse point |
| PresentMon child | the collector's account including Performance Log Users | admin (`--restart_as_admin` is never passed) | job, mitigations, fixed arguments (TM-62) |
| Console host | the developer's rights | services, tasks and event sources (never registered) | private pipe names (TM-32) |
| Build tools and crates in the developer session | can alter binaries before they are hashed | nothing after hashing | AR1; safe-to-deploy audits of all build-time code (TM-09) |

## 8. Threats and mitigations

Each row names the adversary in parentheses. Exact values (SDDL strings, flags, limits) are in §9.

### 8.1 Staged admin flow and elevation (TB8)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-01 | (f)(c) An elevated step executes, imports or writes in a user-writable place: repository scripts, exes in `target\` next to a plantable `VCRUNTIME140.dll` (the exe folder is searched before System32 and the VC runtime is not a KnownDLL), cargo-nextest from the user profile, manifest or logs in `target\`. This bridges medium integrity to admin or SYSTEM | staged flow (§9.7): payload copied into an admin-only folder, hash re-checked, executed only from there; elevated scripts never execute, import, write, delete or re-ACL under user-writable paths and never run git, cargo, nextest or any binary outside System32 or the staging folder; elevated tests are plain libtest binaries run with `--exact` | V9 staged-flow tests: DLL planted in `target\`, payload swapped after the audit, `results` junction; the staged run is unaffected and a mismatch aborts; SG1 | ADV-01 |
| TM-02 | (c)(f) Payload or script swapped between Claude's audit and the user's paste | bundle SHA-256 computed after the audit, printed in the bootstrap, verified on the copy inside the admin-only folder; the folder is deleted on mismatch. This detects corruption and swaps of the files; it cannot detect malware in the developer session that replaces the displayed or copied bootstrap, hash included (accepted as part of AR1, SG0-F03) | same tests | ADV-01; SG0 review R-02 |
| TM-03 | (a)(f) The staging folder name is pre-created by a standard user | `C:\ProgramData\PerfyAdmin-<UTC>-<random>` created atomically with its protected descriptor; abort if it exists | `PerfyAdmin.psm1` review and -WhatIf tests at SG1 | ADV-01 |
| TM-04 | (f) A PowerShell profile or auto-loaded module runs code in the elevated session | `pwsh -NoProfile`; `$PSModuleAutoLoadingPreference = 'None'`; Microsoft modules imported from `$PSHOME` only | script review at SG1; V1 PowerShell checks | ADV-01 |
| TM-05 | (f) Elevated transcripts or results are redirected by a junction to overwrite files as admin | `results\` lives inside the staging folder, created after verification, readable by the reader SID | results-junction test (V9) | ADV-01 |
| TM-06 | (f) Identity confusion under Administrator protection: elevated processes see the system-managed admin account's HKCU, profile, `UserSID` and `LogonUser`, so a defaulted reader or a per-user write lands on the wrong account | the reader SID is always explicit (`-ReaderSid`, MSI property `READER_SID`), printed by Claude from the non-elevated session and validated; never defaulted from the elevated identity; no per-user writes from elevated code (TM-49) | MSI-T2 (install without `READER_SID` fails closed); MSI-C13 | ADV-08, MSI research |
| TM-07 | (f) One-shot SYSTEM or LOCAL SERVICE tasks run a binary from a user-writable folder, or stale staging folders remain | tasks run the staged exe with the staging folder as working folder and are deleted afterwards; staging folders older than 7 days are removed by the next staged run; the step waits for the task to start and to end, stops it at the time limit and waits for its end, deletes it and reads the deletion back (SG1A-F05) | SG1 review; clean-uninstall check (V6) | ADV-01 |

### 8.2 Build and supply chain (TB10)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-08 | (b) A malicious or vulnerable crate is linked into a privileged binary | per-binary allow-lists (§2); cargo-vet certification (imported audits, own publisher trust with at most 12-month expiry, own audits of `rusqlite` 0.40.2, `libsqlite3-sys` 0.38.2 and `amd-adlx` at its commit); cargo-deny as a strict allow-list with networking crates denied; 14-day cooldown on new versions; RustSec advisories; details in [dependencies.md](dependencies.md) | V1: `cargo vet --locked --frozen`, `cargo deny --frozen check`, graph test, vetted-crate count equal to dependencies.md; every gate | DEP-1, DEP-2, DEP-9 |
| TM-09 | (b)(f) Build-time code (build scripts, proc-macros, build-dependencies, including the UI tree and dev-dependencies) runs as the user in the same target folder and patches privileged binaries before they are hashed | every crate that runs code at build time needs a safe-to-deploy audit; exemptions only for crates without build-time code that link only into `perfy.exe` or are dev-only; release builds with `--locked --offline` in a fresh target folder; the graph test keeps proc-macros and foreign build scripts (other than `libsqlite3-sys`) out of the collector, broker and agent | V1 graph test; SG0 review of exemptions | ADV-07, DEP-5; residual AR1 |
| TM-10 | (f) Environment variables change the compiled C code or wrap rustc (`LIBSQLITE3_FLAGS`, `CFLAGS`, `CC`, `RUSTC_WRAPPER` and others) | `xtask check` fails if any pinned variable (§9.11) is set outside `.cargo/config.toml` `[env]` | V1 env-pin check | DEP-3 |
| TM-11 | (b) The bundled SQLite differs from upstream or enables unwanted options such as extension loading | `sqlite3.c`/`sqlite3.h` compared byte for byte with sqlite.org's amalgamation (SHA3-256) at every dependency update and gate; `sqlite_build_is_pinned` golden test of `sqlite_version()` and `PRAGMA compile_options`; `-DSQLITE_OMIT_LOAD_EXTENSION` if the golden test confirms it; `trusted_schema=OFF`, `cell_size_check=ON`, `DBCONFIG_DEFENSIVE`; Perfy opens no foreign database and runs no foreign SQL | provenance check at each gate | DEP-3 |
| TM-12 | (b) The `amd-adlx` git dependency changes, or its `AdlxHelper` loads `amdadlx64.dll` by bare name | pinned to a full commit SHA (at least `6c16577f11af`); own audit redone on every SHA change; `[sources]` allows only the ADLX repository; `xtask check` fails if `AdlxHelper` is referenced; Perfy's own verified loader resolves `ADLXInitialize`/`ADLXTerminate` | V1; SG3a | DEP-6 |
| TM-13 | (b) The MSI build tool (DD3) is compromised or misbehaves | WiX option: version pinned (7.0.1 since item 356) by nupkg SHA-512, signatures and per-file SHA-256 in [tools.md](tools.md); core schema only (no extensions, WixUI, Burn or DTF); launched by absolute path; refuses to run when `DOTNET_STARTUP_HOOKS`, `DOTNET_ADDITIONAL_DEPS`, `DOTNET_SHARED_STORE` or `DOTNET_ROOT*` is set; CLI telemetry opted out. Either option: golden table lint through `msi.dll` and payload hashes equal to the audited release outputs | SG2 tool and lint checks | MSI tooling |
| TM-14 | (b) A developer tool (cargo-vet, cargo-deny, cargo-nextest, PSScriptAnalyzer; versions in tools.md) is tampered with | versions and exe SHA-256 recorded in [tools.md](tools.md), re-checked at each gate | gate common items | DEP-2 |
| TM-15 | (b) In-house replacements (wire codec, config parser, logger, CLI parser, FOR64, CRC32C, sanitize, custom actions) carry their own bugs | strict decoder lints, fuzz campaigns of at least 10^6 cases per parser, differential tests against the `toml` crate, CRC32C test vectors (RFC 3720 B.4, check value 0xE3069283); `unsafe` only in `perfy-win`, `perfy-gpu-amd`, `perfy-broker` (the custom-action DLL is the `perfy_setup` target of `perfy-broker`; its only `unsafe` is the 11 `#[unsafe(no_mangle)]` exports), every block with `// SAFETY:` | `slow` tier campaigns; unsafe changes listed at every gate | DEP-8, R14; residual AR10 |

### 8.3 Vendor code and DLL search (TB5)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-16 | (c) DLL planting through the user-writable machine PATH entry: a DLL that a SYSTEM or service process does not find next to its exe or in System32 (for example a VC runtime DLL, which is not a KnownDLL) resolves to `C:\Tools\bin`; static imports resolve before `SetDefaultDllDirectories` runs | `fix-path-acl.ps1` (written at M0b.4, run in the M0b.5 staged batch with approval; backs up the SDDL, removes non-admin write, reversible; holds a file below the chain during its writes so that no chain folder can be renamed, and compares the volume serial and file IDs of the chain around every write (SG1-F02); refuses to write when any item is owned by a SID other than SYSTEM, Administrators or TrustedInstaller or when a subtree item needs a rewrite, because subtree folders are not held (SG1A-F01)); exes only in the admin-only `C:\Program Files\Perfy\`; per-exe import allow-list; `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` first in `main()`; children start with `PATH=%SystemRoot%\System32;%SystemRoot%`; PreferSystem32 image-load policy; static CRT for the custom-action DLL (as built; for collector and broker a decision, §12.1 item 7); `/DEPENDENTLOADFLAG:0x800` on every image (SG1-F10); doctor PATH hygiene check and advice D8. The PATH fix ran in the M0b.5 batch 1 on 2026-10-04 (§11) | `cargo xtask hardening`; PATH hygiene re-check (V9); SG1; SG2 (SG0-F17 closed) | ADV-06, MSI research |
| TM-17 | (b)(c) A vendor file is swapped between check and load, redirected by a junction or hard link, or sits under a folder that a non-admin can modify | seven-step verified load (§9.4): held share-read handle, final-path check, file and every ancestor checked through handles, SHA-256 and signer on the same handle, load while the handle is held, post-load module audit; ADLX and ADL: the driver-store link rule (DEC-93), every other name in the driver store with its folders checked; the held handle blocks writes through every name but not new names (measured, SG3A-F05), so a name added after the enumeration is not checked but cannot change the bytes loaded | vendor-loader tests: planted DLL, reparse point, hard link, ancestor ACL, share mode, hash/version/signer mismatch (V9) | ADV-06, LP-7 |
| TM-18 | (b) A signed but unexpected vendor build is accepted because only its version is allow-listed | SHA-256 allow-list pinned at the gate AND version check; FileVersion is display only. Exception (SG3a D1, option B): the agent's ADLX and ADL by catalog signer `Microsoft Windows Hardware Compatibility Publisher` and a version window (branch 32.0, build at least the audited one, end 2027-10-04), the audited hashes kept as markers (`perfy-collector doctor` flags another build); refused to SYSTEM, service and elevated processes (`vendor::signer_path_allowed`) | loader tests; `the_signer_path_is_refused_to_system_service_and_elevated_processes` | ADV-06, DEP-6 |
| TM-19 | (b) Signature verification makes network requests from SYSTEM, or accepts any valid signer | `WinVerifyTrust` on the held handle without revocation retrieval; expected signer subject per vendor; catalog signatures for ADLX/ADL (§9.4) | loader tests; no DNS lookup during helper start (V6) | ADV-06, DEP-6 |
| TM-20 | (b) The Ryzen Master SDK's `Device.dll` (imports `CreateServiceW`, `StartServiceW`, `OpenSCManagerW`, `RegSetValueExW`, `CoInitializeSecurity`, `CoCreateInstance`, `CoSetProxyBlanket`) registers or starts a driver from inside a SYSTEM helper, or opens process-wide COM security to all callers | helper sequence (§9.5): driver pre-flight (else `DriverNotRunning`, DD1), restrictive `CoInitializeSecurity` before any vendor DLL, SCM snapshot before and after each helper run: new services, type changes with a driver bit (kernel, file system, adapter or recognizer) before or after, driver state changes, and ImagePath or Start changes of any driver service (SG1A-F03) (disabling difference: kill the helper, persist `Disabled{UnexpectedSideEffect}`); a foreign service or key that vanishes in the window is recorded, not disabling (DEC-154, BC-2512: registering or starting a driver deletes no foreign service), and so is the SCM-reported type change of a service that is Win32-only (a Win32 bit, no driver or undocumented bit) before and after (DEC-165, BC-2731: Windows sets the bits of its per-user service instances itself; such a change loads no kernel code, and the service's ImagePath and Start stay guarded); a changed registry `Type` value still disables (SVC-F01) for a related service; since DEC-176 (2026-11-05, chosen after three false stops: a vendor utility's driver service, a Windows feature's `P9RdrService`, Windows' `IsolationSession` at boot) the changes of an unrelated Win32 service are recorded, not disabling: a service in both snapshots, Win32-only before and after, not the pinned driver, its image outside the SDK's and PawnIO's folders and its ImagePath and ObjectName unchanged (its start type, type bits and key write time may change), and a new Win32-only service with its image outside those folders whose key names the same image; in both cases the registry key must be readable with a Win32-only REG_DWORD `Type` in every snapshot and the SCM type must be Win32-only (`scm::is_win32_only`), since a key written behind the SCM turns a service into a driver at the next boot (review H1, M1); a new or changed driver (any driver bit) still disables whoever made it, and so does a moved image or account (`broker::effects::unrelated`); after a wake the reference is taken once the services settled (DEC-91: after a resume, and after a wait between runs that ended later than due by more than the heartbeat, integration follow-up review SR-02; the daily start of a source held `NotSupported` settles first too, item 306), and a sleep before or during a later settle snapshot starts the phase again (a snapshot completed later than due by more than the heartbeat, reviews SR-02-R1 and SR-R2-02; a sleep during a phase's first snapshot leaves the phase as a restart would, since its start is read after that snapshot), at most 3 times per phase between two `Resume` events, after which one state event says so and the phase ends on two equal snapshots or at its cap (review SR-R2-01: snapshots all slower than the heartbeat restarted it for ever; the reference is still the last snapshot before the SDK initialises, so the bound can cost a false stop, never a missed side effect). Residuals (SR-02, BC-2906): a sleep during the helper's `Init` (the reference is from before the sleep, and the `Resume` that comes before the first `Running` is dropped), and a sleep of any length in a phase whose restarts were used up without a `Resume` event (its snapshots are then compared as any other), compare snapshots across the devices' re-enumeration, so a driver change of the wake could disable the source: a false stop, which an administrator clears by deleting the mark | side-effect records at M0b.5; SDK side-effect detection test (V3 M4); SG1, SG3b | ADV-05, LP-3 |
| TM-21 | (b) A defect in vendor code is exploited through its inputs while it runs as SYSTEM | vendor code only in helpers (SYSTEM) or the agent (reader); privileges removed; mitigation matrix and job (§9.6); at most 1 SDK call per second; the agent's worker runs ADLX and ADL under the seven agent mitigations (measured on a running worker at SG3a) with a module audit every 10 minutes while they are open (SG3A-F06) | `Get-ProcessMitigation -Id` matches the matrix (V9) | LP-3; residual AR5 |
| TM-22 | (b) The vendor folder is taken from the environment (`AMDRMSDKPATH` may point to a board vendor utility's copy of the full SDK, an older flavour) or from user input | vendor folders only from the admin-only `HKLM\SOFTWARE\Perfy` key (`RmsdkDir`, written by the `PerfyBrokerOn` custom action from the MSI property `RMSDK_DIR`, which accepts only the pinned SDK folder; the PawnIO folder likewise at M9); `PERFY_RMSDK_DIR` is a build input only and never read at runtime | code review at SG1 and SG3b | ADV-05 |
| TM-86 | (b)(c) NVIDIA's `nvml.dll` (CP.1, a new vendor DLL in the reader's agent, accepted without a hash because every driver update replaces it) is a planted or downgraded copy, an unexpected build, or a library that loads modules from outside System32; a defect in it is reached through Perfy's calls | §9.4 seven-step load from System32 or the NVSMI folder named by HKLM (never the environment), embedded signer `NVIDIA Corporation` and a reviewed FileVersion range with an end date (C-D4); refused to SYSTEM, service and elevated processes; module audits after load, after `nvmlInit_v2` and every 10 minutes; read-only calls only, declared by hand from the public documentation (no `Set*`, reset or event function; C-D1); one process-wide list of loaded verified files for every module audit and the driver-store folder rule (R26-F01, F02); no reopen while a foreign module that came with NVML stays loaded (R26b-F02); a refusal while the other vendor runs is reported as `Degraded` (R26-F03); device handles tied to their session by lifetime (R26-F04); the agent's mitigations and reader account bound the blast radius; the test-only unverified loader (`vendor::load_test_dll`) exists only with the feature `test-dll`, which `cargo xtask graph` keeps out of every shipped tree | `perfy-win` range tests (`a_signer_range_*`); `the_production_loader_refuses_an_unsigned_dll`; `only_the_agent_may_link_the_vendor_gpu_crates`; `test_only_features_are_found_in_tree_output`; the first probe report on NVIDIA hardware (CP.1 M4) for the signer spelling, the version scheme and the module list *(open)* | DEC-122, DEC-123 |
| TM-23 | (c) A UI dependency loads a DLL by bare name (glow's EGL fallback loads `libEGL.dll`) | `perfy.exe` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` before creating its window | code review; `cargo xtask hardening` | DEP-4 |

### 8.4 Pipes and IPC (TB1-TB4)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-24 | (a)(d) Pipe-name squatting while a server is down (boot, restart, upgrade, broker not installed): the agent sends foreground-app data to the squatter, the collector ingests fake temperatures and limits, and a squatter holding SeImpersonatePrivilege obtains an impersonation token for the reader or for `NT SERVICE\Perfy` | every client opens with identification-level SQOS and checks the server owner SID (and, in production, the service PID) before writing a byte; servers keep a listening instance at all times; a server that cannot create an instance of its own name logs the squatter's PID and owner SID and exits (§9.2); an agent whose open is denied runs its start check again and, while it passes, retries after 60 s doubling to 10 min instead of ending for the session (SG3A-F01) | squat-before-start tests as a standard user and as a SeImpersonate service account; 1000-connect churn with a looping squatter; squatted broker pipe refused (V3 M3, M4) | ADV-02, LP-6 |
| TM-25 | (a) Other local users read every user's process history, presence timeline and serial numbers (an INTERACTIVE ACE would include all 3 local accounts and RDP/runas tokens) | readers = the user's SID only, from admin-only settings; no INTERACTIVE ACE; the agent exits in non-reader sessions | restricted-token DACL tests: non-reader denied, reader with explicit mask allowed (V3 M3) | ADV-03 |
| TM-26 | (a) A client obtains write access or creates extra pipe instances (`FILE_APPEND_DATA` equals `FILE_CREATE_PIPE_INSTANCE`) | client ACEs grant exactly `0x0012008B`; clients open with `GENERIC_READ` and `FILE_WRITE_DATA` only | DACL tests: `GENERIC_WRITE` denied, `CreateNamedPipe` on the name denied | ADV-02, ADV-03 |
| TM-27 | (a) Malformed or hostile requests exploit the decoder or exhaust memory, threads or CPU | own wire codec with bounds-checked decoders, size caps before allocation, no recursion, canonical encoding only; exact `Hello` match; quotas per SID; query pool of 4 threads at above-normal priority (STRESS-Q, BC-641) with the SQLite interrupt on timeout (T3-F01, SG2 B1-F05 fixed 2026-10-12: every store view of a pool job registers its connection, and the caller that timed out interrupts it, repeated for at most 250 ms until the job ends; a job not started yet is dropped unrun; R2-F03, 2026-10-13: the long readers also check the interrupt in Rust at the head of each series, sealed block and day (`reader::read_samples`, `proc_query::for_each_sealed` and `read_procs`, `label_rollup::load`), since SQLite drops an interrupt that arrives between statements), so above-normal work per request is bounded by the 5 s timeout plus that time plus the iteration running when the interrupt came; residual: one iteration is not interrupted (one block decode, at most `MAX_BLOCK_ROWS` = 2^22 process rows, T4-F06; one day's label computation), nor the Rust computation a request does after its reads (`Explain`, `Advice`, `Compare` analytics); the accept thread and the connection threads also run above normal (LOAD-TIMEOUT), and each UI caller SID has a request budget shared by its connections (T3-F02, 2026-10-12; per SID since R2-F01, 2026-10-13: kept in the per-SID connection table and kept after its last connection closes until it would be full again, so a reconnect refills nothing; a token bucket of 20 requests a second, 60 at once; `Hello` is outside it; a request beyond it is answered at normal priority, not refused, until the bucket refills), so client-driven inline work (`Status`, `Processes`, `Subscribe`, errors) above normal is bounded by 20 requests a second per caller SID after a burst of 60; the connection setup itself (instance, token checks, `Hello`) runs above normal outside the budget, limited by 16 instances and 4 connections per SID; agent connections keep their 64 KiB/s byte budget; wire v2 (M7b): `Compare` windows of at most 31 days (SG3A-F11), `Annotate` and `Mark` at most 10 per minute and 1000 per UTC day per SID (SG3a D3); agent messages: closed enum, ranges, 64 KiB/s, D3DKMT enumerated at most once a second for `Gpus` (SG3A-F03) | decoder campaigns of at least 10^6 cases (the v2 tags seeded and campaigned on their own, SG3A-F08); golden byte snapshots; quota and oversize tests; `slow_queries_and_connections_answer_under_full_cpu_and_memory_load` (fails on the code before STRESS-Q, passes since, N1 run log) | DEP-8, ADV-03; N1 review T3-F01, T3-F02, R2-F01, R2-F03 ([audits/N1-review-2026-10-12.md](audits/N1-review-2026-10-12.md), fixed d813019d, 5f183362, 05ef34e5, a06b3eb0) |
| TM-82 | (a) Wire v3 (UIR-23 to UIR-40) gives readers more data and more costly requests: the live process rows of every session (image names, CPU, memory, I/O, GPU use), the Explain recompute (300 s of warm-up per request), Timeline ranges of up to 31 days, and the refusal counters | readers only (TM-25, descriptor unchanged); the rows are the top-N union the store already keeps for the reader, without the Windows session of a row; image names cut to 260 B and escaped by the client; `Processes` reads memory only; `Timeline` capped at 6 h per second and 31 days per minute, every list capped with a count of the rest; at most one `Explain` per caller SID until its pool job ends, and at most 2 running costly store reads per caller SID (`QuerySeries`, `QuerySeriesMeans`, `Timeline`, `Compare`, `Advice`, `Explain`; counted until each pool job ends, also after a timeout, CR-R10-F02), on the 4-thread above-normal pool with the 5 s timeout, after which the job's SQLite reads are interrupted (T3-F01); `Health` carries counters and page counts only, no path or text; all v3 decoders bounded and canonical, with campaigns of 10^5 cases per decoder in the default tier and 10^6 in `slow` | perfy-wire `v3_replies_filled_to_every_cap_fit_in_a_response_frame`, `client_v3_decoders_survive_arbitrary_bytes`, `server_v3_decoders_survive_arbitrary_bytes`, `every_v3_tag_is_accepted_in_its_campaign`, `a_snapshot_round_trips_without_the_session`; perfy-collector `process_rows_are_made_to_fit_the_wire`, `ranges_beyond_their_limit_are_refused`, `a_second_explain_of_one_caller_is_refused`, `a_caller_runs_at_most_two_costly_store_jobs`, `os_a_caller_with_two_running_store_jobs_is_answered_unavailable`, `a_running_job_whose_caller_timed_out_is_interrupted`, `os_a_connection_beyond_its_budget_is_served_at_normal_priority`, `a_reconnect_does_not_refill_the_callers_request_budget`; perfy-store `an_interrupt_stops_the_running_statement_of_a_scoped_view`, `an_interrupted_series_read_ends_with_the_interrupt_error`, `an_interrupted_label_rollup_read_ends_with_the_interrupt_error`, `an_interrupted_process_read_ends_with_the_interrupt_error`; security review of the wire v3 diff before it runs as a service | UI review 2026-10-06 §3.5 |
| TM-89 | (a) Wire protocols 4 and 5 (SESSIONS-PAGE 0c38d6b0, ADVICE-BG dafce9ab) give readers the workload sessions and events of a range (`Sessions`) and the timing of the last Advice evaluation (`AdviceStatus`): a reader sends costly or hostile `Sessions` requests, or a reply carries more than the reader's own data | readers only (TM-25, descriptor unchanged); the server still requires this build's `proto_version` exactly in `Hello` (a protocol-5 UI falls back to protocol 2-4 only towards a server with the same build id, client side); `Sessions`: range within 2000-2200 UTC and at most 31 days, refused before any read; read on the query pool under the costly-read limits of TM-82 (two running per caller SID, 5 s time-out, SQLite interrupt); at most 1024 sessions, ranked by length in the store's own statement, and 512 events ranked by tier, each list with the count left out (BC-911); the event read keeps the newest 50 000 rows and counts the rest (`event::load_range_capped`); resources named without serial numbers; image names, labels and annotation texts escaped by the client; `AdviceStatus` answered from memory: counters, part names and durations, an error text cut to the line limit, no path | perfy-wire v3 campaigns, whose tag sets include the v4 and v5 tags 0x13, 0x14, 0x90, 0x91 (`every_v3_tag_is_accepted_in_its_campaign`; 10^5 cases per decoder by default, 10^6 in `slow`); perfy-collector `sessions_wire_tests` `ranges_beyond_their_limits_are_refused`, `the_ranking_covers_every_session_of_the_range_not_the_first_rows`, `an_event_read_over_its_row_cap_keeps_the_newest_and_says_so`; Sessions review 2026-10-13 (no finding above Info; Info items fixed e387ba42) | SESSIONS-PAGE, ADVICE-BG; reviews in §12.7 |
| TM-90 | (a) The background Advice worker (ADVICE-BG) turns the cost of an Advice evaluation (seconds of whole-store reads and analytics, about 8.7 s on a synthetic 14-day store) into CPU charged to the service that readers or inventory churn can trigger, or a hung or panicking evaluation stops Advice or the service. (b) LC-06: every evaluation of the advice as of now (the worker's every 10 minutes, a Refresh: an `Advice` time within 5 minutes of now) reads the power plan, the V-Cache service and driver (SCM, driver image up to 16 MiB), the pagefile values and the DACL of each machine PATH folder inside the service, merges the agent's facts and stores what changed, so a hung source, a fact a standard user can flap (the power plan) or a reader repeating `Advice { at }` could pile up threads, inventory rows and change events kept forever, or evaluations | (a) the evaluation runs on a below-normal thread of its own, not on the query pool, inside `catch_unwind`; interrupted at a 60 s deadline and at the stop; scheduled 15 s after start, every 10 minutes and after an inventory or settings change, at most one per 60 s (`min_gap`); an `Advice` request without a time is answered from the last result with its age, and before the first result it is refused as busy (`ADVICE_PREPARING`) and only brings the first evaluation forward within the same gap; an `Advice` with a time is evaluated by the same worker, one at a time (ADVICE-PARTS). (b) the same sources and token as the hourly snapshot (no new privilege, process or executed user-writable path); one reading at a time, waited for 4 s: while one past its wait still runs, evaluations use the stored snapshot, the Inputs paragraph says so and the stop counts the thread (N3L-F01); at most one stored reading per 10 minutes on the monotonic clock, the inventory thread's `FACTS_INTERVAL` (N3L-F02); queued without waiting, dropped on a full writer queue (N3L-F04); merged onto the latest stored snapshot inside the writer's transaction, nothing stored when that one is newer than the reading (N3L-F05); the advice as of now has one slot shared by every reader, joined while it waits or runs and answered from its result for 10 s after it ended, never replaced by a request for another time (N3L-F03); `.wslconfig` is not read (N3L-F07); a result as of now becomes the kept result only when not older than it, and its content is a function of the store. requests for other times have a slot each, at most 4, evaluated one at a time in the order asked with a due evaluation of the kept result between two of them, answered (a failure too) for 10 s after they ended, and a fifth time waits for an answered slot instead of replacing one (TIMED-SLOT, N2-review-2026-10-14-late L1 and I1). Residual: readers asking ever new past times keep the worker evaluating one after another, at below-normal priority, without a machine reading or a store write; the ADVICE-BG review's two Low items (gap measured from the previous run, status record overwritten) were fixed by ADVICE-PARTS (BC-1112) | perfy-collector `advice_bg` `an_evaluation_past_its_deadline_is_interrupted_and_reported`, `a_stop_interrupts_the_running_evaluation`, `the_first_request_brings_the_first_evaluation_forward`, `an_inventory_change_is_evaluated_again`, `a_change_during_a_run_waits_the_minimum_gap_after_it`, `one_evaluation_serves_every_reader_asking_for_now_within_the_gap`, `a_request_for_another_time_does_not_starve_a_refresh`, `two_readers_alternating_two_times_are_both_answered_and_the_kept_result_is_refreshed`, `a_time_beyond_the_slots_waits_until_an_answer_is_read`, `a_request_for_a_given_time_past_the_deadline_is_refused_with_the_reason`, `evaluations_as_of_now_start_at_least_the_gap_apart`; `advice_refresh` `a_hung_reading_called_50_times_leaves_one_thread_and_the_next_reads_once_it_ends`, `two_hundred_alternating_power_plans_within_the_interval_store_one_snapshot`, `alternating_power_plans_store_at_most_one_snapshot_per_interval`, `a_full_writer_queue_does_not_hold_the_evaluation`, `a_reading_on_an_older_snapshot_stores_only_the_facts_read_again`, `a_reading_that_hangs_or_panics_leaves_the_stored_snapshot`; perfy-store `inventory` `a_reading_of_some_families_is_stored_onto_the_latest_snapshot_without_its_older_facts`; `slow_the_advice_of_14_days_of_games_and_ai_ends_within_the_worker_deadline`; on 0.1.327 `perfy report` answers in 147 ms (PROGRESS next step 48) | ADVICE-BG, ADVICE-PARTS, LC-06; reviews in §12.7 |
| TM-94 | (a)(f) Wire protocol 7 (#87, #88, DEC-183 to DEC-185) adds the first pipe requests that change the service, `SetRetention` and `SetRecording`: code running as the reader (any process in the user's session) stops recording to hide later activity (process names, foreground, presence) or shortens the history to delete what is older than one day, which needed an administrator before; another account the DACL admits (SYSTEM, Administrators) or a service account makes the change; a flood of changes churns the settings file, the store's events, the agents and the broker's helpers; a value from the pipe sets the deletion time, or a restart within the grace applies a shortening early | accepted only from a caller whose token user SID (checked identification-level impersonation, §9.2) is a configured reader, never SYSTEM, LocalService, NetworkService or Administrators even when listed (`NotAllowed`, logged, not counted); at most 10 changes per minute and 100 per UTC day per caller SID, counted in memory apart from `Annotate` and `Mark` (`QuotaExceeded`); a request carries only a choice code 1-6 or a strict bool (bounded v7 decoders); no time comes from the pipe: the grace ends at the collector's own clock plus 12 h, nothing is deleted before the first daily run after it, the window shows what will be deleted with Undo (RS-1), and the grace is in the settings file before the writer takes the policy, so a restart keeps it (plan review §3.1 Medium); each change is written to the settings file before it applies (a failed write changes nothing and is answered), stored as a store event with the caller's SID and logged with it, and the SID is never sent back; a stop shows in `Status` (`Disabled{RecordingStopped}`) and on every page of the window, holds the runtime, ends the agents (`Shutdown{RecordingStopped}`), the broker subscription (its helpers idle, RS-3) and PresentMon, and reads nothing from the machine (inventory, Advice facts); no step of a change waits for room in the writer's queue (BC-2203). Residuals: code running as the reader can stop recording or shorten the history, and the window's confirmation is no control against it (plan §3); a deletion after its grace is final; a wall clock that jumps forward ends a grace early (plan review §3.1 Low); a collector restart starts the day's count again; the change events belong to the history tier, so a bounded history deletes them in time like any event | perfy-collector `settings_control_tests` `only_a_configured_reader_may_change_the_settings`, `system_and_administrators_never_change_the_settings_even_as_readers`, `a_stop_ends_the_broker_subscription_the_agents_and_frame_timing`, `a_stop_and_a_start_are_stored_as_events_with_the_callers_sid`, `a_restart_within_the_grace_keeps_it`, `changes_never_wait_for_a_full_writer_queue`; `ipc::tests` `os_a_caller_that_is_not_a_reader_may_not_change_the_settings`, `os_settings_changes_are_limited_per_caller_and_reads_are_not`; `tests/settings.rs` `os_a_stop_survives_a_restart_and_a_start_resumes_recording`; `host_fault_tests` `os_a_restart_within_a_grace_gives_the_store_the_grace_from_the_settings_file`, `os_the_host_opens_the_broker_switch_only_after_reading_the_settings`; perfy-wire v7 golden frames and decoder campaigns (plan step S4); diff reviews of S1-S6 before they ran as a service (plan §3.1-§3.3) | DEC-183, DEC-184, DEC-185; history-and-recording-plan §3 |
| TM-28 | (a) Confused deputy: the collector writes an export to a path chosen by a client | exports and reports are streamed over the pipe and written by the client in its own context; the collector never opens a client-supplied path; requests are read-only except Annotate/Mark and the two settings changes of TM-94, which carry no path | code review; client-side export tests | ADV-03 |
| TM-29 | (a)(f) Fake agent data steers advice or grows the append-only catalogue (any reader process can start the real agent suspended and inject code, so the image path proves nothing) | agent identity = pipe session id + token user SID from a checked impersonation; image path logged as a diagnostic only; closed compiled-in metric enum and rate caps; hardware series only from the active console session's agent, cross-checked against D3DKMT temperature (more than 10 °C for 10 s, or a missing edge temperature while D3DKMT has one: every agent series of that GPU, `adlx` and `adl`, written invalid with SOURCE_ERROR, SG3A-F02; every declared GPU judged whatever metrics it declares, and values without a recent verdict written invalid, SG3AR-F01; the PDH engine comparison is deferred, DEC-100 item 6); values mapped to GPUs by the PnP ids of each read (SG3A-F14); Foreground, InputIdle and GameMode apply only to the sender's session, and only the console session agent's facts trigger inventory snapshots (SG3A-F03), at most one per 10 minutes (SG3AR-F02); `ImageName` refuses every character that needs escaping (SG3A-F15); Configure carries enumerated settings only | agent identity and cap tests (V3 M3); SG3a (console host and hw tier; the service form at the staged upgrade) | ADV-09, LP-6 |
| TM-88 | (f)(a) The agent's game-list read (X3D-PLACEMENT, agent protocol 3 `GameListed`) is steered: code running as the reader writes its own `HKCU\System\GameConfigStore\Children` (undocumented, user-writable) or plants a registry link under it to make the agent read another key; oversized or malformed values; the packaged-app check opens the foreground PID, which can be reused | the read is in `perfy_win::gamestore`: keys opened with `KEY_ENUMERATE_SUB_KEYS` and `KEY_QUERY_VALUE` only, a registry link opened as itself (`REG_OPTION_OPEN_LINK`, X3D-REVIEW L2), at most 4096 subkeys, names of at most 255 characters, a path value of at most 8192 bytes, a subkey that breaks a bound skipped and counted; only the file name of `MatchedExeFullPath` is kept (no folder or profile path leaves the module); a list that changed during the walk, is truncated or did not read gives `Unknown` (L4), and pathless entries give `Unknown` unless the process is clearly not packaged (M1: not under `\WindowsApps\` and `GetPackageFullName` reports no package, on a `PROCESS_QUERY_LIMITED_INFORMATION` handle); the parsed list is cached by the key's subkey count and write time (L1); nothing is written. The wire carries only a closed enum (`Yes`, `No`, `Unknown`) with the PID and CreateTime of the agent's foreground report, and the collector keeps it only for the current foreground report of that agent (`agent_hub`), stored as `session.game_listed`. Impact of a forged answer: the X3D placement advice (A6) of the reader's own session only; it selects no PresentMon target and crosses no privilege boundary | `perfy-win` `gamestore` `os_a_link_child_is_not_followed`, `os_a_key_with_more_subkeys_than_the_bound_is_truncated`, `os_a_subkey_added_during_the_walk_marks_the_list_changed`, `os_a_subkey_without_a_path_is_counted_as_pathless`, `garbage_path_values_give_no_name`, `only_the_file_name_of_the_path_is_kept`, `os_an_unpackaged_process_is_not_packaged`; perfy-wire agent campaigns with tag 0x2A (10^6 in `slow`); X3D/D4 review 2026-10-13 (3 Medium, 4 Low, fixed f3bd7c4e, cb72065b, 91e9a959, 5d03ae26, fa0f6e8c, 136e9734, d9bd83f7) | X3D-PLACEMENT; reviews in §12.7 |
| TM-30 | (a)(d) A process other than the collector talks to the SYSTEM broker, or the broker parses hostile data as SYSTEM | broker pipe owner SYSTEM, DACL SYSTEM + `NT SERVICE\Perfy` only; the broker parses only a fixed-size Hello and checks the client SID through a checked impersonation and `RevertToSelf`; fixed-layout records validated by the collector; helper channels are anonymous pipes with explicit descriptors and a handle list | broker pipe tests (V3 M4); SG3b | ADV-02 |
| TM-92 | (b) A compromised or faulty helper (vendor code in the rmsdk or PawnIO helper, SYSTEM) floods the broker with sample or status records to drop the collector's broker connection, exhaust the broker's CPU or memory, or rotate the evidence events out of the Application log | per run, samples through a bucket of 24 a second and status records through a bucket of 4 a second with a burst of 4, both charged at each record's arrival time, stamped by the broker's reader thread (N1r2b-L01); a status beyond its bucket ends the run as malformed (T5-F01); samples beyond theirs are dropped, and the run ends when the drop allowance (240, refilled 4 a second) runs out (T5-F02, N1r2b-L02); the reader queue is a `sync_channel` of 256 records, so a full queue blocks the helper's pipe; the limit also applies during the post-resume settle phase (N1r2b-I01); the flood and first-drop error events and the state events share one budget of 30 an hour (`notice::Budget`, N1r2b-L03, DEC-137); restarts follow the backoff and `CrashLoop` (§9.5). Residuals (Info, N1r3-I01, N1r3-I02): a helper can sustain about 28 records a second without its run ending, of which the hub receives at most 24; a late `End` or `Malformed` after the deadline is reported as `Hung` | perfy-broker `supervisor_tests` `a_flooding_helper_cannot_drop_the_collector_subscription`, `a_status_flooding_helper_cannot_drop_the_collector_subscription`, `a_helper_that_keeps_flooding_is_ended`, `a_helper_that_floods_while_the_services_settle_is_ended`, `a_sustained_flood_ends_the_run`, `the_flood_limits_fit_the_subscriber_queue`, `sample_flood_events_are_limited_by_the_event_budget`, `status_flood_events_are_limited_by_the_event_budget` (fixes cf941636, e5cf4117, a37f990c, 61a9e257, 263841bf on `main`) | B1, T5-F01, T5-F02 ([audits/N1-review-2026-10-12.md](audits/N1-review-2026-10-12.md) rounds 1-3) |
| TM-31 | (e) and remote callers: AppContainer, low-integrity or network clients reach a pipe | no ACE for them; default mandatory label; `PIPE_REJECT_REMOTE_CLIENTS`; no NETWORK ACE | "low integrity denied" DACL test (V3 M3) | ADV-12 |
| TM-32 | (a)(f) A development console host collides with production names or is reachable by other users | console-host pipe names must match `perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`; names starting with `Perfy.` are refused; DACL = creating user + SYSTEM; never registers services, tasks or event sources | console-host tests | ADV-02 |

### 8.5 Services and accounts (TB7)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-33 | (d) A service token holds SeImpersonatePrivilege (granted by default to SCM-started services) or another powerful privilege, making a compromise of the collector SYSTEM-equivalent | required privileges exactly SeChangeNotifyPrivilege for both services; the never-kept list in §9.1; any addition needs an M0b result and a gate note | `sc.exe qprivs`; doctor's live token dump (SeImpersonatePrivilege present = gate failure) (V6) | LP-2, ADV-08 |
| TM-34 | (a) Interactive users send user-defined control codes 128-255 (the default service DACL grants them the CR right) | service DACL without CR, SW or write rights for IU and SU (§9.1); control handlers ignore codes of 128 and above | `sc.exe sdshow` (V6) | ADV-08, LP-2 |
| TM-35 | (f) A service runs from a user-writable path, for example through a development path override such as the `--dev-path` option of an earlier draft | service mode refuses to start unless its image is under `C:\Program Files\Perfy\` and passes the file and ancestor checks of §9.4; no override; development uses the console host | start-from-other-path test; `sc.exe qc` | ADV-08 |
| TM-36 | (a) Failure actions run a command or reboot the machine | failure actions RESTART only, no command, no reboot; set by `PerfyConfigure` (collector) and `PerfyBrokerOn` (broker) through `ChangeServiceConfig2W` with a read-back that fails the install on any difference; a repair does not re-apply them (no custom action runs on repair), and no table row can change them | `sc.exe qfailure` (SG2-50); custom-action read-back test | ADV-08 |
| TM-37 | (a) Group memberships grant more than needed or survive uninstall | Performance Monitor Users always (needed for PDH from a non-interactive logon); Performance Log Users only with FrameTiming (it allows enabling most ETW providers); never Administrators; managed by SID; the service restarts after a change; uninstall removes them and asserts that no member with the service SID remains | membership by SID after install, feature change and uninstall (V6, MSI-T1, MSI-T12) | LP-1 |
| TM-38 | (a) Probes run under a proxy account hide access gaps, so the service later needs extra rights (Perflib and ETW grant LOCAL SERVICE, not service SIDs) | M0b probes run as the real virtual account in three group states (none, +558, +559) with a token dump; placement follows those results; a source failing as the service moves to the agent, never to the broker unless admin is required | `../hardware/capabilities.md` cites the virtual-account results (SG2) | LP-1 |
| TM-39 | (c) The event source's message file points to a user-writable file | `EventMessageFile` of both sources = `%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll` (#145: the executables had no message table, so Windows could not format the events; the file is writable by TrustedInstaller only and loaded as a data file by the event reader); the services check the value against the Windows folder the OS names before use (`perfy_win::eventlog::expected_message_file`), the MSI lint and a test tie the installer to that constant | `reg query` of the event-source key | ADV-08 |

### 8.6 Data folder, settings and SYSTEM file operations (TB7)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-40 | (a) A standard user pre-creates `C:\ProgramData\Perfy` (allowed by the `C:\ProgramData` ACL), keeps WRITE_DAC as owner, plants `config.toml`, junctions or hard links, or keeps a handle opened before any DACL change (DACL changes do not affect existing handles) | the folder tree is created only by Perfy's setup code with protected descriptors at creation; a root with a foreign owner, a non-admin write, WRITE_DAC, WRITE_OWNER or DELETE ACE, or a reparse point is quarantined untouched and recreated; never authored in MSI `Directory`, `CreateFolder` or `MsiLockPermissionsEx` rows; the collector only verifies at start (§9.3) | planting fixtures by a standard user: pre-created root with a held WRITE_DAC handle, junction, hard link, planted `config.toml`, re-creation race; expected: old root quarantined untouched, nothing outside touched (V3 M3, MSI-T10/T11). A handle without delete sharing, or a file held open inside the root, makes the quarantine fail and the install end with 1603, untouched (SG2-F06; proposed for AR7, the decision is pending) | ADV-04, LP-4, MSI research |
| TM-41 | (a) SYSTEM delete, rename or ACL operations (purge, quarantine, rollback) are steered by junctions or hard links, including links that a compromised collector plants in `data\` or `logs\`; a SYSTEM folder-delete primitive can be turned into code execution through Windows Installer rollback files | every SYSTEM file operation goes through handles with `FILE_FLAG_OPEN_REPARSE_POINT \| FILE_FLAG_BACKUP_SEMANTICS` and a final-path check; quarantine and purge never follow reparse points or hard links; the store commands an administrator runs on `data\` (`migrate`, `query`, `doctor`, `diagnostics`) refuse a store file (`-wal`, `-shm`, `-journal` included) that is a reparse point, has a second link or resolves elsewhere on a handle held without delete sharing until SQLite has closed it (absent `-wal` and `-shm` created and held too), and `migrate` renames `perfy.v0.db` through the checked handle without replacing an existing name (BC-847, BC-910; residual: a `-journal` planted after the check, which a store in WAL mode does not use); purge re-verifies the root's owner, DACL and absence of reparse points first, otherwise keeps the data and logs a warning; collector and broker enforce ProcessRedirectionTrustPolicy. Residual (Info, review of f4d9cbd4): the final-path comparison is ASCII case-insensitive on the drive-letter form, so an 8.3, `subst` or UNC spelling of the data folder is refused (fails closed) | MSI-T12/T13: a junction planted in `data\` leaves its target intact; a tampered root makes purge refuse; `perfy-win` `fsobj` `a_held_file_keeps_its_name_and_stays_usable`, `datadir` `held_store_files_cannot_be_replaced_until_released`, `host::fault_tests` `os_a_failed_rename_refuses_the_start_and_leaves_the_store_usable` (BC-910) | ADV-04, LP-4, MSI research; review of the perfy.db rename d548748 (2 Low, 1 Info, fixed f4d9cbd4) and STORE-HELD-CHECK 96ffa28d (N2 run log; the review texts are not in `audits/`, §12.7) |
| TM-91 | (a)(f) The storage format v1 freeze (DEC-133, merge 86202081) and its upgrade path: an upgraded service meets an older, partly migrated, corrupt or tampered store (a compromised collector can write `data\`; an administrator runs `migrate`), and the migration or the `perfy.v0.db` to `perfy.db` rename (FZ-6) keeps the service down, loses data, follows a planted link or replaces a file | the host runs only the schema steps at start, under `perfy.lock` and before the writer opens, each one short `BEGIN IMMEDIATE` transaction with `user_version` set inside it (T4-F01, R2-F02); older blobs are rewritten later in the writer's maintenance passes, at most 4096 rows or 200 ms per pass, each batch its own transaction, the position kept in `job_state` (f3 review I2, 2fd57530), and every build decodes every blob version, so a crash leaves a readable store; an undecodable blob is moved to quarantine and the walk goes on (T4-F02); a blob newer than the build is counted apart (I5, 4f80f7b7); `open_older` never creates a file, applies the same hardening (DEFENSIVE, no trusted schema, triggers and views off) and checks the application id, the exact objects and the version (T4-F07); decoded process blocks are checked against the segment cap and their rows' tick and row counts (T4-F06, df7178a0); a failed schema step is recorded with a stable code and reported by `doctor` (R2-F05, 1677e724); the rename moves `perfy.v0.db` at start under `perfy.lock` through the checked handle and never replaces an existing name, and `query`, `doctor`, `diagnostics` and `migrate` hold the store files (TM-41, BC-910); `query` and `diagnostics` name a store still under its v0 name and a failed rename (8a2e174e). Residuals: a schema step that fails at every start keeps the service down until an administrator acts (fail closed, R2-F05, accepted as Info); while a seal or the daily job fails at every pass, the rewrite is held back (f3 review I1, open, §12.7); `MAX_BLOCK_ROWS` stays 2^22 (T4-F06, a blob that decodes to about 470 MiB needs write access to the store and a valid CRC-32C) | perfy-store `migrate_tests` `a_crash_in_the_schema_step_leaves_version_0`, `an_undecodable_blob_is_quarantined_and_the_migration_goes_on`, `a_newer_blob_stops_the_migration_and_is_not_quarantined`; the 10^6-case campaigns of the process and stage blobs and of `pcol` (`slow` tier, T4-F03); perfy-collector `host_fault_tests` `os_a_host_started_on_an_older_store_migrates_it_and_serves`; an upgrade to 0.1.299 renamed and served an existing store (N2 run log) | DEC-133, FZ-1 to FZ-6; N1 review T4-F01 to T4-F07, R2-F02, R2-F05 ([audits/N1-review-2026-10-12.md](audits/N1-review-2026-10-12.md)); freeze-branch review (5 Info) and rename review (§12.7) |
| TM-93 | (a)(f) The background relabel after a classifier upgrade (RELABEL, DEC-153) rewrites sealed label blocks, their older episodes and sessions and the day's rollups inside the service: a corrupt or crafted store (a compromised collector can write `data\`) makes it erase input data, rewrite rows that are not its own, panic or never end its pass; its CPU, memory, read views and writer transactions slow the live collection or keep the WAL from being checkpointed; compaction, retention or a second application change a block under its plan | the label group is pinned to id 10 and only its `label.*` series are read and rewritten, checked again in `apply` before anything is written (N3R-F07); a rewrite applies only while the block's ticks row and its `label.version` chunk are the ones its plan read, so a block compacted, deleted or already rewritten is stale and planned again (N3R-F01, N3R-F04); only older episode and session rows that start in a run of relabelled seconds are deleted, never past the block's last tick, with a delete bounded by the end index (N3R-F03, N3R-F06); a finished day's rollups are written again only when every row they read decodes, otherwise the old ones stay (N3R-F03); one transaction per block (failpoint `relabel.before_commit`); no `unwrap`, `expect` or indexing on stored data, stored counts capped and summed with saturation (N3R-F11, BC-66), a planner panic caught per block; a block whose own rows do not decode, or whose rewrite the store refuses 3 times, is recorded as kept (`relabel/kept/*`) and the pass goes on, other errors leave it pending, nothing is planned while the disk is full (N3R-F01, N3R-F05); the pass ends when a block it waited for is merged away (N3R-F10); below-normal priority, 50 ms/s of busy time, paused while a live second is GAME or VR or LIMITED by memory, commit or the store's disk, and on battery, on the monotonic clock (N3R-F16); one short read view per 30 min slice and none while it paces or pauses (N3R-F02); it takes turns with the Advice evaluations (`read_turns`): no relabel read phase while an evaluation runs or waits, a step ending at its next pacing point when one asks, the evaluation waiting at most 10 s for it, so the two never read together and their memory peaks cannot add up; its cost is the `self.relabel.busy` series, named by the own-cost card and doctor (N3R-F09); private bytes measured below DEC-81's 100 MB with a concurrent Advice evaluation, a pass adding about 35 MiB (analytics.md §14, N3R-F08). Residuals: the determinism limits of analytics.md §11.3 (N3R-F13); one commit holds the writer thread for about 190 ms per day block, with no back-pressure on the live frames (N3R-F15); a block whose kept record the store refuses too is skipped until the service restarts; a change of the `[analytics]` app map does not start a relabel; the residual of a pass coinciding with the peak of an Advice evaluation (about 102 MiB on the 7-day store, N3R-F08) is closed by the read turns; the Advice evaluation's own peak on a 30-day window is TM-90's and not measured; a relabel step that hangs makes an evaluation wait 10 s and then read anyway; only the background Advice worker's evaluations (as of now and for a given time) take turns: the other pipe reads (Timeline, Explain, Compare, series queries) and an Advice evaluated on the query pool when the worker did not start still read beside a relabel step; two waits that are not reads hold the relabel's turn (the writer's status for the full-disk check, up to 10 s, and a series registration inside a step, up to 30 s), so an evaluation that asks then waits its 10 s and reads beside the relabel; the relabel's per-slice state (one slice of inputs and the label columns, a few MiB estimated) stays allocated while an evaluation runs (N3R-F20) | perfy-store `relabel_tests` `corrupt_label_rows_are_errors_never_panics`, `a_second_application_of_a_rewrite_is_stale`, `only_the_label_series_of_the_label_group_are_rewritten`, `a_day_with_a_row_that_does_not_decode_keeps_its_rollups`, `the_row_delete_searches_the_end_index`, `stored_counts_near_the_limit_neither_overflow_nor_inflate_the_counts`; perfy-collector `relabel_tests` `a_block_compacted_during_its_plan_stays_pending`, `no_read_view_is_open_while_the_plan_paces`, `a_missing_label_block_does_not_widen_the_row_delete`, `a_rewrite_applied_twice_is_stale_the_second_time`, `relabel_worker_tests` `the_worker_relabels_through_the_writer_thread_and_survives_a_panic`, `a_rewrite_the_store_keeps_refusing_fails_its_block_and_the_pass_ends`, `no_block_is_planned_while_the_disk_is_full`, `a_block_not_ready_then_compacted_does_not_hold_the_pass`, `the_pause_follows_games_vr_and_the_resources_the_relabel_competes_for`, `a_pass_and_an_advice_evaluation_never_read_at_the_same_time` (39 of 75 evaluations met a read view of the relabel without the turns, none with them), `read_turns_tests` `an_evaluation_and_a_relabel_step_never_read_together`; diff review of the fixes before the relabel runs as a service (AGENTS.md §6) | RELABEL, DEC-153; N3 relabel review N3R-F01 to N3R-F16 ([audits/N3-review-2026-10-15-relabel.md](audits/N3-review-2026-10-15-relabel.md)) |
| TM-42 | (a)(f) Admin-only settings are changed (reader list, vendor folders) | the reader list is the `ReaderSid` value of `HKLM\SOFTWARE\Perfy`, written by the custom action with a protected admin-only DACL (§9.3), and the collector refuses to start without a valid reader; `config.toml` is admin-only (read for the service SID); owner and absence of non-admin write verified at start (mismatch: defaults and ConfigError); configuration changes are an admin edit followed by PARAMCHANGE, never a pipe request, except the history size and the recording switch, which the reader changes over the pipe and the service keeps in `data\settings.toml` (TM-94, TM-95) | config ACL tests; key DACL and reader type not checked by the collector (SG2-F07) | ADV-03, ADV-04 |
| TM-95 | (a)(f) The service's settings file `data\settings.toml` (#87, #88) is planted, replaced through a link, corrupted, made unreadable or left half written by a crash, so that the service records while the user stopped it, stops while the user did not, or deletes history earlier than the user chose; a clock behind the file rejects a valid one | the file lives in `data\`, which only SYSTEM, Administrators and the service can write (DACL verified at every start, §9.3); read through a handle that follows no link and refused when it is a reparse point, a folder or has a second link, at most 4 KiB, the strict TOML subset with every key, pair, code and time checked, rejected whole; a rejected file gives RS-4's defaults (recording on, Keep summaries), which keep every tier at least as long as any choice but Keep everything, and for a rejected or unreadable file (a transient lock by an antivirus or a backup included) the host runs the store with the longest history choice it recorded when that keeps more (the newest `RetentionChange` event and those of the last two days; a store that cannot be read keeps everything), until the first saved change turns it into a 12 h grace (206b); that change is recorded from the kept choice, a recording change that opens the grace records it too, and each start with an accepted file records its choice (or its grace's kept choice) again when the store lost that event (a crash before the commit, a full queue) and it keeps more than the defaults (208, BC-2932), so a rejection deletes nothing earlier than the file intended, and the reason goes, redacted and within 256 B, to the `Settings` reply, the service log and the Windows event log (plan review §3.2 Low); a file refused only because the clock is more than a day behind its last change is kept, so a stop stays a stop (plan review §3.2 Info); a write goes to `settings.toml.new` created new, synced and renamed over the file, and a failed one changes nothing; a leftover `.new` is removed at start and never read; changes run one at a time, so reads and writes never overlap. Residuals: the service and an administrator can write the file (both already control the data, TM-41); an older version without the Keep everything choice (code 7, DEC-193), installed after an uninstall that kept the data, rejects its settings file and prunes to its own defaults: raw days older than 30 days and minute rollups older than a year (docs/install.md section 6); a rejected file turns a stopped recording back on (RS-4, shown in Settings); while the clock stays more than a day behind, each change stores the file's last change time again (S6 review I3, accepted) | perfy-collector `host::fault_tests` `os_a_rejected_or_unreadable_keep_everything_file_deletes_nothing`, `os_a_stored_keep_summaries_choice_behaves_as_before_after_a_rejected_file`, `os_a_lost_keep_everything_change_is_recorded_at_start_and_a_later_rejection_deletes_nothing`; `host::retention_record_tests`; `settings_file_tests` `the_defaults_or_the_stored_choice_keep_at_least_what_any_choice_keeps`, `a_junction_in_place_of_the_file_is_rejected`, `a_hard_link_in_place_of_the_file_is_rejected`, `an_oversized_file_is_rejected_before_parsing`, `a_refused_grace_part_never_deletes_earlier_than_the_file_intended`, `a_leftover_junction_is_removed_without_its_target`, `a_failed_write_to_a_read_only_file_keeps_the_previous_settings`, `arbitrary_contents_never_panic_and_accepted_ones_round_trip` (and `slow_arbitrary_settings_campaign`); `settings_control_tests` `after_a_rejected_file_the_first_history_change_records_the_kept_choice`, `after_a_rejected_file_a_recording_change_records_the_grace_it_opens`, `a_long_rejection_is_redacted_and_fits_the_reply`, `a_clock_behind_the_file_keeps_the_stop_and_changes_are_still_saved`; `tests/settings.rs` `os_a_corrupt_settings_file_records_with_the_defaults_and_says_why`, `os_a_change_that_cannot_be_saved_is_refused_and_recording_goes_on` | DEC-185 RS-4; history-and-recording-plan §3, §3.2 |
| TM-43 | (a) A standard-user repair re-applies a table that writes a property value (reader SID, vendor folders), with a value the user chose or with an empty value | `READER_SID`, `RMSDK_DIR`, `PAWNIO_DIR` and `PERFY_*` properties are written only by the deferred custom action, never by table rows that a repair re-applies; they are never secure properties | MSI-C3, MSI-C13; MSI-T7 | MSI research |

### 8.7 MSI install, upgrade, repair and uninstall (TB9)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-44 | (a) Any standard user can repair the per-machine product (`msiexec /fa`); the repair runs standard actions and every deferred no-impersonate custom action as SYSTEM. Published classes: windows of SYSTEM processes leading to a SYSTEM shell (CVE-2023-26078, CVE-2024-38014); custom actions loading or running files from user-writable temp folders (CVE-2023-26077, CVE-2023-6080); paths built from the repairing user's environment or per-user folder properties | custom actions are deferred, no-impersonate, rolled back on failure, never run on repair and open no windows; their DLL has one source, the Binary-table entry `PerfySetup`, which the engine extracts and runs in its custom-action server (as built; the approved plan's "run only from the install folder" was dropped because the commit-time purge runs after RemoveFiles, [../design/architecture.md](../design/architecture.md) §9 item 1); their code reads only CustomActionData, starts no process, reads no environment variable, uses no current directory or temp folder, loads nothing by bare name, imports no `user32`/`shell32`, catches panics at every export (§9.8). The OS protections (MS14-049 secure repair; since 2025-10-28 an elevated custom action executed during repair needs admin authorization) are a second layer only | table lint and engine-evaluated condition truth table (MSI-C6 to MSI-C9); MSI-T6: a standard user's silent `msiexec /fa {ProductCode} /qn` exits 0 without UAC and its verbose log shows no Perfy custom action; MSI-T15 process and window audit | MSI research |
| TM-45 | (a) Property injection during maintenance: restricted public properties and `SecureCustomProperties` reach the SYSTEM server side, so a secure `READER_SID` or `PERFY_*` property could be changed by a standard user | `SecureCustomProperties` lists only the upgrade ActionProperty names; `READER_SID`, `RMSDK_DIR`, `PAWNIO_DIR` and `PERFY_*` are never secure, never in re-applied tables and read only by the custom actions. The staged bootstrap starts `msiexec` from an elevated session, so these properties reach the server without being secure | MSI-C3; MSI-T7: the log shows "Ignoring disallowed property" for each injected property *(unverified for current UAC behaviour until MSI-T7)* | MSI research |
| TM-46 | (a) A standard user adds an optional feature (FrameTiming adds a group membership; Broker adds a LocalSystem service) during maintenance: `ADDLOCAL`, `FILEADDLOCAL` and `INSTALLLEVEL` are user-passable, and whether the engine accepts them for a managed per-machine product is undocumented | feature changes only through the staged admin flow; custom actions for feature changes conditioned on admin-initiated operations; the MSI security research recommends shipping the broker as a separate `perfy-broker.msi` (open item, §12.1 item 1) | MSI-T9: standard-user `FILEADDLOCAL`, `ADDLOCAL=ALL`, `TRANSFORMS` and `PATCH` attempts change nothing *(unverified)* | MSI research |
| TM-47 | (a) Windows Installer policies weaken the model: `AlwaysInstallElevated` in both hives lets any user install any package as SYSTEM; `EnableUserControl` removes the property filter; `DisableLUAInRepair`, `SecureRepairPolicy` with allow-lists, `AllowLockdown*`, `DisableRollback` and `Logging` remove other protections | before every staged MSI run the wrapper re-reads `HKLM` and `HKCU` `Software\Policies\Microsoft\Windows\Installer` and aborts if any of these values is present; doctor reports them (`AlwaysInstallElevated`: Critical; the others: Warning; MsiInstaller event 11728 for repairs by non-admins: informational). None is set by default (§11) | MSI-C1 at every MSI run; doctor check | MSI research |
| TM-48 | (a) Formatted columns resolve user-influenced data while acting as SYSTEM: `[%VAR]`, per-user folder properties, `[SourceDir]`, `[OriginalDatabase]`, `<domain\account>` lookups in SDDL | the lint forbids them in every formatted column; the service SDDL uses literal SIDs only | MSI-C12, MSI-C16 | MSI research |
| TM-49 | (f) Elevated per-user writes (HKCU or HKU rows, per-user shortcuts, Startup entries) are redirected, or land in the system-managed admin account's profile under Administrator protection | no per-user rows; at most one non-advertised all-users shortcut; the only autostart entry is the approved HKLM Run value with a fixed quoted path (TM-70) | MSI-C13, MSI-C15 | MSI research, MSI tooling |
| TM-50 | (a) A repair uses a user-writable source, or a standard user recreates the deleted staging path and places a modified package there | packages are installed only from the admin-only staging folder (never the repository, `target\` or Downloads); secure repair checks the source hash; after the 7-day staging cleanup a repair that needs the source fails with 1612 (fail closed; a permanent admin-only package cache is an open item, §12.1 item 6) | MSI-T6 variants: source deleted gives 1612; modified package at the recreated path is refused *(unverified until MSI-T6)* | MSI research |
| TM-51 | (a) Rollback is abused, or undoes more than the failed transaction did (pre-existing data or memberships) | each rollback custom action is sequenced before its deferred action and undoes only what its own transaction journaled in `HKLM\SOFTWARE\Perfy\Setup`; the commit action clears the journal; launch condition `NOT RollbackDisabled` | MSI-C9, MSI-C21; MSI-T3 (injected failure leaves the pre-state) | MSI research |
| TM-52 | (f) An upgrade restarts the agent or UI elevated or as another account (the installer runs as SYSTEM or the system-managed admin account), or leaves components at mixed versions | the agent exits at start unless its token user is the configured reader and `TokenElevation` is 0; all components share one product version and the IPC `Hello` must match exactly; services are stopped and started by `ServiceControl`; rollback restores the previous version | MSI-T14: upgrade with agent and UI running; nothing restarted elevated or as another account | approved plan, MSI research |
| TM-53 | (b) Known WiX-specific defect classes: Burn bundles loading DLLs from temp folders as SYSTEM (CVE-2024-24810), `RemoveFolderEx` following junctions (CVE-2024-29188), extension custom actions | plain `.msi` only; no Burn bundle; no `RemoveFolderEx`; no extension custom actions (util User/Group, PermissionEx, ServiceConfig, CloseApplication, QuietExec, DTF) | MSI-C6, MSI-C14 | MSI research, MSI tooling |
| TM-54 | (c) The custom-action DLL resolves a dependency through the machine PATH, or crashes or shows UI on the user's desktop while running as SYSTEM | static CRT; import allow-list; exports exactly the custom-action entry points; CFG, CETCOMPAT, ASLR, NX; `catch_unwind` at every export returning 1603; no UI API imported | MSI-C17; `cargo xtask msi` checks the built DLL (flags, DLL imports, no C runtime DLL, exactly the `SETUP_EXPORTS`) and that the Binary stream equals it; the check on the DLL of an administrative image is pending (SG2-32) | MSI research |
| TM-55 | (a) A standard user uninstalls Perfy (availability) | per-machine products are managed; uninstall needs admin *(unverified)* | MSI-T8: standard-user `msiexec /x {ProductCode} /qn` is refused and nothing is removed; otherwise add a guard and retest | MSI research |
| TM-56 | (a) A standard-user repair stops and restarts the Perfy service, opening a squatting window | availability only; the squatting defences of TM-24 apply | MSI-T6 plus squat tests | MSI research |
| TM-83 | (a)(f) The setup dialogs (DEC-79, DEC-114, DEC-194) open a web page or change the install beyond the user's choice: a changed or property-controlled address, the page opened by an elevated or SYSTEM process, code run from a dialog control, a control that sets another property or feature state (`RMSDK_DIR`, `ADDLOCAL` of Core or `ALL`), or the detection selecting the broker without the user's box | item 211: the controls set only the three check-box properties, `PERFY_RECONFIGURE` and `PERFY_UI_ACTION` (Change), and the feature states of FrameTiming and Broker (Install, Change), Reinstall ALL (Repair) and Remove ALL (Remove), exactly the lint's list, each multi-event button ordered with EndDialog last; the detection only chooses texts, the boxes' defaults (the hardware sensors box checked when its prerequisite is found, DQ-1) and, in the execute sequence, the two pinned folders passed to `PerfyBrokerOn`; the AMD texts and link show on an AMD CPU only (lint `vendor_texts`); the only link is the Windows Installer 5.0 Hyperlink control with the fixed address `https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html` as literal text; Windows Installer opens it in the user-interface process, the interactive user's own (no custom action, nothing in an execute sequence); the link is hidden when that process is elevated (`MsiRunningElevated`); dialogs show only with the full UI, so `/qn` runs (every staged step) show none and fire no event; every control event is `EndDialog` except `RMShutdownAndRestart` (argument 0) on the one "Close and continue" button of the MsiRMFilesInUse dialog (item 207, R13-F01), published before its `EndDialog`, both rows with an Ordering: it asks Windows Installer to close the listed applications through Restart Manager, as `/qn` runs always do (with `MSIRMSHUTDOWN` 1 since 211b, ending what does not close), sets only the client property `PERFY_RM_TRIED` (its second showing offers Exit only) and runs no code of Perfy's; no control binds a property except the engine-filled `FileInUseProcess` lists of FilesInUse and MsiRMFilesInUse; the detection properties are read only by the dialog's control conditions; `RMSDK_DIR` still reaches only `PerfyBrokerOn`, which accepts the pinned folder only. Residual: the browser, not Perfy, connects to AMD's site, and the page's content is AMD's | lint rules `ui`, `vendor_texts`, `scenarios` and the mutation test `the_setup_dialogs_open_only_the_fixed_page_and_change_nothing` (another address, `http`, a property in the link, a second link, a DoAction event, a type-34 action in the execute sequence, AddLocal of Core and other property events, input controls, a dialog in the execute sequence, the detection in an execute condition or setter, an AMD text shown on another vendor) and `the_restart_manager_dialog_only_closes_the_listed_applications` (the shutdown event on another button, after the EndDialog, without an Ordering, another bound property, the dialog missing); MSI-T17 in Windows Sandbox (pending); `scripts/dev/msi-sdk-dialog.ps1` (engine evaluation of the control conditions, every dialog NoAction at UI level none); the manual interactive check of the link (pending) | DEC-79, DEC-114 |
| TM-96 | (a)(f) Item 211 (DEC-194): the double-clicked first install and Modify pass properties from a non-elevated client to the SYSTEM server. (1) The reader taken from the client's `UserSID` names the wrong account: under Administrator protection an elevated client runs as the system-managed admin account, which has a profile and would pass `PerfyConfigure`'s checks; a command line passes another account's SID as `PERFY_UI_READER`. (2) The now-secure `PERFY_RECONFIGURE` and `PERFY_PURGE` let a standard user add the LocalSystem broker (and PawnIO's hardware access), remove Frame timing, or delete the data on uninstall. (3) The default folders turn on hardware access the user did not choose | (1) `SetPerfyUiReader` runs only in the user-interface sequence, on a first install, for a local, domain, Microsoft or Entra account SID, and not in an elevated client under Administrator protection (`TypeOfAdminApprovalMode` 2) nor when an elevated command line gave `READER_SID`; the page names the account ("readable by this Windows account: [LogonUser]") before Install; `SetPerfyReaderFromUi` copies it only on a first install without `READER_SID` and only when it equals the server's `UserSID` (211b L1); the page names the account only in a non-elevated client; `PerfyConfigure` validates it as any reader (shape, SidTypeUser, a profile); a command-line value takes effect only in a first install, which needs an administrator's approval; no other table names it (lint `ui_reader`). (2) Every Perfy custom action still excludes REINSTALL and needs a first install, `PERFY_RECONFIGURE` with a real feature change, or a real uninstall; the engine is expected to refuse a standard user's maintenance change of a per-machine product or ask for an administrator's approval. (3) The broker is installed only by the user's box, Modify's Change or an admin command line; the defaults are the pinned folders only, the SDK folder on an AMD CPU and PawnIO's only when PawnIO is installed; the broker verifies every component as before (hashes, signers, ACLs) and writes to hardware only through its allow-list (DEC-107). 211c: MSI-T25 (Sandbox run of 0.1.981) showed (2) real: the engine ran a standard user's `ADDLOCAL=Broker PERFY_RECONFIGURE=1` and `REMOVE=FrameTiming PERFY_RECONFIGURE=1` elevated without a prompt. Mitigation: the error action `PerfyRefuseStandardUserChange` ends any maintenance run whose user is not an administrator (`AdminUser` unset; `Privileged` is set for that user) that passes `PERFY_RECONFIGURE` or `PERFY_PURGE` or adds or removes a feature (repair and the old product's removal in an upgrade excepted); the maintenance page disables those choices for that user and points to Settings, Change components in Perfy's window, which starts `msiexec /i {ProductCode}` through Windows' administrator approval (ShellExecuteExW "runas"; the window reads the ProductCode from Windows Installer's UpgradeCode registration, read-only). Residuals: whether the server sets `AdminUser` for an administrator's Modify started non-elevated under Administrator protection (the client does, measured; the server runs after the approval) is shown by MSI-T19 by hand; the guard rests on the engine's `AdminUser`, verified with the engine (`Session.EvaluateCondition`, both shells) and MSI-T25's rerun; the reader of a double-click is whoever starts setup (an administrator installing for another person must start it from that person's session, DQ-4). 214b (MSI-T25 of 0.1.993, BC-2935): a standard user's command line passed `UPGRADINGPRODUCTCODE` and the guard skipped itself, installing the broker; the guard now leaves out only `UPGRADINGPRODUCTCODE AND REMOVE~="ALL"` (the old product's removal in an upgrade), and `PerfyRefuseStandardUserUpgradeChange` (214c) ends such a run unless every feature goes absent (a feature-request property evaluated after REMOVE could keep the broker). Residual: a standard user can remove Perfy that way, with the uninstall clean-up skipped; it grants nothing, and the exclusion goes if MSI-T19 measures `AdminUser` set for an administrator's upgrade under Administrator protection | lint `ui_reader`, `scenarios` (the elevated window under Administrator protection sets no reader), `properties` (SecureCustomProperties exact), `a_standard_users_maintenance_may_repair_but_never_change`; `scripts/dev/msi-sdk-dialog.ps1` (the maintenance page of a standard user); `ui_settings_components`; MSI-T18 (Sandbox), MSI-T19 (Administrator protection, by hand), MSI-T25 (standard user); `perfy-broker` `jobs::tests` (`broker_on_without_the_sdk_configures_pawnio_alone`, the reader checks) | DEC-194, installer audit 2026-11-10 |
| TM-97 | (a)(e) Item 217 (DEC-197): the SYSTEM helpers run from a copy of the broker's image that the broker writes under `C:\Program Files\Perfy\helpers\`. Someone replaces or links the copy, or plants the folder as a junction, so that the helpers (which load vendor code and write hardware registers) run another image; the helpers' module audit now allows modules directly in that folder | only SYSTEM and administrators can write under the install folder (checked on the broker's own image and every ancestor at each start); the copy is opened held (no write or delete sharing), with one name, no reparse point and a final path equal to the requested one, the file and every ancestor admin-only, and compared byte for byte with the broker's image read through its own held handle, before every helper start for the broker's life; the folder itself is checked (final path, no reparse point, admin-only) before the broker removes or writes anything in it, and its handle is kept; the broker removes only plain files of its own name pattern; any failure to prepare the copy, and a helper that does not start from it, falls back to `perfy-broker.exe`. Residual: a copy left by a broker that did not stop cleanly, or whose removal a reader's open handle blocked, stays (admin-only, never started) until the next broker start, or after an uninstall | `helper_image_tests.rs` (content, replacement, stale removal, held copy cannot be changed or deleted, runs while held, folder creation and removal, a refused folder left untouched), `a_helper_whose_copy_does_not_start_runs_from_the_fallback`; the security review of 217 (no Critical, High or Medium; L1 to L3 applied) | DEC-197, BC-2937 |
| TM-84 | (a) A double-clicked upgrade (DEC-114, DEC-115) registers the folder it was opened from (`target\msi\`, Downloads, any folder) as the product's source; a later repair or missing-file resolution, which any user can start (TM-44), could read that user-writable folder as SYSTEM, so code running as the user could replace or race the package there; and an upgrade without `ADDLOCAL` could add the LocalSystem broker or reverse the FrameTiming opt-out (DEC-95) | accepted residual AR12 (DEC-115: a double-clicked upgrade works from any folder; the M3b.17 guard `PerfyRefuseUserWritableSource`, which admitted only `C:\Program Files\Perfy Setup\`, was removed in M3b.20). Reasoning: the package embeds its only cabinet, and the cached package in `%WINDIR%\Installer` is complete (`cab1.cab` measured in the cached 0.1.123 and 0.1.134, with the Media row naming the embedded cabinet), so a repair has its files without the source folder; no Perfy custom action runs on repair (TM-44), so no Perfy code reads the folder; MS14-049 secure repair is a second layer (architecture.md §7.5). Feature migration: without `ADDLOCAL`, MigrateFeatureStates gives the new product exactly the installed features (Broker, Level 1000, is never selected otherwise; no dialog control sets a feature state, TM-83), and `PerfyBrokerOn` keeps the stored, pinned `RmsdkDir` and `PawnioDir` (M3b.19). Residual: an undocumented repair path of Windows Installer that reads the registered source folder, which may be user-writable; nothing checks the package's SHA-256 between its download or build and the double-click (docs/install.md §5 tells to compare it); the upgrade itself needs the administrator's UAC approval | lint `a_double_clicked_upgrade_runs_from_any_folder` (the guard absent and refused if restored, Install's conditions exactly `READER_SID OR WIX_UPGRADE_DETECTED` and its negation, no table names `OriginalDatabase`, a custom action that would run on repair refused) and `every_custom_action_condition_excludes_repair`; `scripts/dev/msi-truth-table.ps1` (the double-clicked upgrade from a user-writable folder and the four FrameTiming and Broker combinations after MigrateFeatureStates, M3b.19; no custom action on the repair rows; the run fails on an unlisted guard); `scripts/dev/msi-sdk-dialog.ps1` (Install and the two texts per scenario); MSI-T16 (manual check, pending: after a double-clicked upgrade from a scratch folder the package is deleted and a repair succeeds without asking for the source); the manual interactive upgrade (pending) | DEC-114, DEC-115, BC-270, AR12 |

### 8.8 Hardware: drivers, PawnIO and bus mutexes (TB6)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-57 | (a) Any user creates a missing `Global\Access_*` mutex with a DACL that denies SYSTEM, or holds one (denial of service); other tools (board vendor utilities, AMD Software, HWiNFO) use the same buses | never touch a bus without its mutex; open/create failure or timeout means Contended and the cycle is skipped; `WAIT_ABANDONED` means acquired, re-initialise the device; at start the broker creates any missing mutex with an SY/BA-only descriptor and keeps the handles (§9.9); SMU reads at most 1 Hz. Implemented M9.5/M9.6: a module call can only be made in a `Session` of its bus, created while the mutex is held; 100 ms waits; contended samples. DEC-107 D3 B (SG5-F06): the rmsdk helper holds `Global\Access_PCI` around each `GetCPUParameters` (100 ms wait; a timeout skips the sample, and the helper reports `Contended` with the skipped count at least once per second, so a long hold is not taken for a hung helper, CR-R11-F01), and the broker creates that mutex also when only the SDK is configured. Residual risk: a kernel driver that uses the PCI index/data pair (00:00.0 offsets 0x60/0x64) cannot wait on the mutex, so its accesses can still interleave with Perfy's; the valid bit and range checks filter most wrong values. Accepted residuals (CR-R11-F03, F04, 2026-10-06): (1) the SDK's `Init`, its re-initialisation on `Resume` and its shutdown run without `Global\Access_PCI`, because D3 B covers the periodic `GetCPUParameters` reads only; whether `Init` reaches the SMU or SMN is not known *(unverified)*, it runs once per helper start and once per resume, and the PawnIO helper's SMN reads already check the valid bit and ranges; putting them under the mutex would make a held mutex fail the start (to decide with the next rmsdk change, measured at a staged batch). So that they run no more often than that, a record of zeros (the SDK did not fill it, item 292; a run lasted 1 239 s on 2026-11-10 and ended without a restart) is skipped with an `Unavailable{Transient}` status and is neither a failed read nor one that ends a run of them (item 292 review L1, 2026-11-16): counted, every 5 such records ended the helper and each supervisor restart ran `Init` and the shutdown again, about 6 times in that run (restarts after 1, 2, 4 and 8 s, then one every 10 minutes in `CrashLoop`). A run of skipped records that lasts 30 minutes of awake time ends the helper (`UNFILLED_LIMIT`, follow-up review L-3; a sleep of the PC does not count, item 292 security review F1), so a state that only a new `Init` clears, or one that lasts, costs at most one `Init` per 30 minutes. A record of zeros is skipped whatever its limits, the #152 record (a PPT limit of 0.2 W, every value 0) included (follow-up review I-2: it was a failed read, 5 in a row ended the helper); a record with a reading that is not 0 whose PPT limit, or two of its limits, are below 1 (#152) is still a failed read, 5 in a row end the helper; a record with a limit above 10 000 W, 10 000 A or 200 °C, or with a reading or clock setting outside the store's range of its quantity, or (item 305, DEC-221) with a single limit below 0 other than the PPT limit, or (item 304, DEC-220) with a stored reading of exactly 0 in a field the CPU reports (a field to which 600 records of readings of the broker process over at least 10 minutes gave a value other than 0, un-learned for the process when its zeros come and go among readings, passed to each helper start, so a restarted helper refuses such a record from its first one; a hold forgets its own field only), is skipped as a record of zeros is, in the same run (item 301: the record judgement the store's repair applies, `perfy_model::rmsdk::judge`; item 292 review L3 dropped such a limit), so a false refusal on hardware nobody here owns costs readings and, while it lasts, one `Init` per 30 minutes of awake time (integration security review L1), until two runs in a row end on records refused for the same field: the broker then holds the source `Unavailable{NotSupported}` with the field and its value and runs no `Init` until the next resume, broker start or the hold's daily start (integration security review M1; item 306, DEC-222: one `Init` a day, after a settle phase, while the field stays refused); a run that published readings ends the refusals counted before it (item 306 follow-up review I2), so a helper whose every run publishes one record of readings before 30 minutes of refusals is restarted every 30 minutes instead of held: up to 48 `Init` a day, within the bound of one per 30 minutes of awake time stated above (re-review I-c); a value outside its range in a field the collector does not store is dropped, not refused (M1). (2) A pre-existing `Global\Access_*` object is opened as is (`created == false`) and the broker logs neither that nor its owner; reading the owner needs a second handle with `READ_CONTROL` (a new `perfy-win` FFI path), left for the next broker change. A mutex that SYSTEM cannot open is reported by the rmsdk helper as `NotPresent` and retried every 600 s, and the broker logs the failed create as an error | simulated-board tests with real mutex code on `Local\` test names (`pawnio_helper_tests.rs`, `rmsdk_helper.rs` `os_*_pci_mutex*`, `supervisor_tests.rs` `os_a_pci_mutex_held_for_5_s_is_contended_not_hung`); `rmsdk_helper.rs` `a_run_of_records_of_zeros_is_skipped_and_the_helper_keeps_running` (one initialisation through a run of zeros), `a_run_of_records_of_zeros_ends_the_helper_at_its_limit` and `runs_of_records_of_zeros_below_the_limit_keep_the_helper_running`, `a_run_of_the_records_of_2026_11_06_is_skipped_and_the_helper_keeps_running`, `a_run_of_records_out_of_range_is_skipped_and_the_helper_keeps_running`, `a_run_of_records_of_every_kind_ends_the_helper_at_its_limit`, `a_reading_of_0_in_a_field_the_cpu_reported_is_skipped_not_sent`, `a_helper_started_with_reported_fields_refuses_a_0_from_its_first_record`, `a_single_limit_below_0_is_skipped_not_sent_nor_a_failed_read`, `a_sleep_inside_a_run_of_records_of_zeros_does_not_count_toward_its_bound`; `supervisor_tests.rs` `two_runs_that_end_on_the_same_refused_field_hold_the_source_not_supported`, `runs_that_end_on_records_of_zeros_are_restarted`, `a_restarted_helper_gets_the_fields_its_cpu_reported_and_a_hold_forgets_its_field_only`, `a_field_the_helper_un_learns_is_un_learned_for_the_broker_process`, `a_held_source_starts_the_helper_once_a_day_and_runs_once_the_field_is_no_longer_refused`; PawnIO with the real mutexes on hardware at the staged batch (security-architecture.md §6.2); SG5 | ADV-11, R6 |
| TM-58 | (f) Tests on real hardware bypass the cross-tool bus lock | injected mutex names only with a fake bus | test review at SG5 | ADV-11 |
| TM-59 | (a) PawnIO is installed with its "expose the device to non-administrators" option | at start and in doctor, the non-admin collector tries to open the PawnIO device; success gives the warning `PawnIoExposedToNonAdmins` and blocks SG5 until PawnIO is reinstalled without that option | exposure check (V3 M9) | ADV-11 |
| TM-60 | (f) A Perfy defect writes to hardware | no hardware writes beyond the register selections that reading needs (`pawnio_calls.rs`); no SPD5118 page register write and no SPD/EXPO read in v1 (DEC-105 Q3); no SMU commands; no fan control; nothing is sent to the AIO cooler (passive read, DEC-105 Q6): the HID handle is read-only and there is no cooler command encoder (DEC-107 D4, SG5-F07) | SG5 review; `the_cooler_module_has_no_output_encoder`; source scan of the agent and `perfy_win::hid` (`the_agent_and_the_hid_layer_never_write_to_a_device`) | detailed plan §3.10 |
| TM-61 | (b) The SDK's driver is not running, and Perfy would have to install a kernel driver | Perfy never installs drivers; the helper reports `DriverNotRunning`; a separate audited registration script exists only if chosen at DD1 | driver pre-flight test; DD1 record | ADV-05, DD1 |
| TM-76 | (f) A defect or a compromised input makes the PawnIO helper call a write-capable module function (MSR write, SMBus write or port selection, a Super I/O register write, a port outside the monitor) | the compile-time call allow-list (`pawnio_calls.rs`): 14 call variants over 11 functions with checked inputs, among them `Call::ReadMsr`, IntelMSR's `ioctl_read_msr` of seven constant addresses (cpu-support.md §4.4; IntelMSR has no pin and is never read or loaded before the CP.2 gate), the only value that reaches `pawnio_execute`; a runtime check against the per-module function list (`allowed(module, function)`: AMDFamily17 never gets an MSR function); each call's module named by its own arm (`Call::module`, N3B-F05); no module function name or raw input crosses the helper's channel (the broker sends only `Resume` and `Stop`) | `every_call_is_an_allow_listed_function_with_allowed_inputs` (every expressible call enumerated against the write rules), `intel_msr_calls_are_reads_of_the_seven_addresses_only`; SG5-03 | M9.5, CS-B2 |
| TM-77 | (b) A swapped `PawnIOLib.dll` or module file, or a PawnIO update, runs other code as SYSTEM or in the kernel | hash pins of `PawnIOLib.dll` (with version and signer) and of each module (size and SHA-256), files read through held handles in admin-only folders; the driver image's hash in the pre-flight; modules fetched only by `cargo xtask tools`, never committed | `hw_the_installed_pawnio_matches_the_pins`; loader refusals; the hw measurement refusing a user-owned modules folder | DEC-101, M9.1 |
| TM-78 | (f) A looping or misbehaving helper floods the buses shared with other tools | cycles of 2 s, 1 s and 5 s; a 2000-calls-per-second fuse ends the helper; 5 failed cycles end it; the broker's backoff and CrashLoop | `the_call_budget_ends_a_runaway_helper`, `repeated_call_errors_end_the_helper` | M9.5 |
| TM-79 | (a) Another tool leaves the SMBus on another port or the EC page register selected; Perfy's reads would then address the wrong device or page | the SMBus port must read 0 before each DIMM cycle (else the cycle is skipped as contended); the EC page register must read free before each read and is written back to free after it | `a_moved_smbus_port_skips_the_dimm_cycle`, `the_ec_page_register_is_left_free`, `a_busy_ec_skips_the_rest_of_the_cycle` | M9.5 |
| TM-80 | (f) The agent's cooler code writes to the cooler (a setting, firmware) | the agent reads the cooler's unsolicited status reports and writes nothing: the HID handle has read access only, the HID layer has no write path and there is no cooler command encoder (SG5-F07) | `the_agent_and_the_hid_layer_never_write_to_a_device` (source scan of the agent and `perfy_win::hid`), `the_cooler_module_has_no_output_encoder`; SG5-06 | M9.9 |

### 8.9 PresentMon and ETW (TB12)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-62 | (b)(c) The PresentMon exe is swapped, or started with arguments that elevate or target processes by name | hash-pinned PresentMon console exe (2.6.0 since item 357) verified on a held handle (§9.4, signer Intel); only a `VerifiedFile` can be started (`child::spawn`, R2-F04; the tests' unverified start is refused in release builds); started with `lpApplicationName` = its full path, fixed arguments `--process_id <foreground PID>`, `--output_stdout`, `--session_name Perfy_PM`, `--stop_existing_session`; never `--restart_as_admin` or `--process_name`; sanitized `PATH` and working folder; job and mitigations | staged PresentMon run and session reclaim test (V3 M8); SG4 | ADV-06, LP-6 |
| TM-63 | (a) Crafted process names (commas) or malformed output shift PresentMon CSV columns | rows with a wrong column count or non-numeric fields are dropped and counted; rows are joined to the collector's (PID, CreateTime) snapshot: the target's key and session rule are checked on a fresh snapshot before each PresentMon start and, before rows are handed over, on a snapshot taken after they were read (the process provider's of the same tick, or a fresh one), so a reused PID is never traced as the target (SG4-F02); PresentMon's process names are ignored | parser tests on captured output; fuzzing | ADV-10, LP-6 |
| TM-64 | (f) Code of a Performance Log Users member stops or disturbs the `Perfy_PM` session | denial of service only. Setup adds only `NT SERVICE\Perfy` to the group (with the FrameTiming feature), so user-level code can stop `Perfy_PM` only where an administrator made the user a member; the staged step `dd2-user-log-users` (DEC-96, option A) removes such a membership of the reader | `dd2-user-log-users` result (membership by SID before and after), the non-elevated token check after the next sign-in (SG4 C5) | ADV-12, DD2, DEC-96 |
| TM-81 | (a)(c) An interactive user, or user-level code posing as the agent of their session, chooses which process the service's PresentMon child traces: since M8.14 any foreground app using the 3D engine at least 30 % starts a capture without configuration | the target is only ever the foreground row of the second: the agent reports the foreground's PID, CreateTime and image name (agent protocol 2, M8.18), and the collector takes the row of that (PID, CreateTime) in its own process snapshot and refuses it when the image name differs; the row must be in the session of the agent's pipe client (never a message field), never session 0, and not a system process of the session (`dwm.exe`, `csrss.exe`, `winlogon.exe`, `fontdrvhost.exe`, `LogonUI.exe`, `consent.exe`; M8.19); the sink checks the session again on the candidate before the capture gets it; refusals are counted and logged with image names only; the capture binds the target to (PID, CreateTime) and the session and checks them on a fresh snapshot before each start and, before rows are handed over, on a snapshot taken after they were read (SG4-F02); Game Mode names no target (SG4-F04); one child at a time, 2 s debounce, backoff and crash loop as before (TM-62). Since DEC-117 a running capture is held while the same (PID, CreateTime) stays the agent's foreground in the agent's session, whatever its 3D use: the hold only extends a target the start rule accepted, the per-tick check of the running child's target stops it within one tick when the process exits, its PID is reused or its session changes, and it stops 5 s after the process leaves the foreground; a tampered agent can therefore keep one child on a target it once qualified for as long as it reports it in front. Residual, accepted (DEC-106 D1, option A): after the DD2 step the user can no longer trace processes, yet the service can capture the present timing of any foreground process of the console session that uses the 3D engine at least 30 % and is not one of the six names: an elevated window (under Administrator protection it runs as the separate admin account), a `runas` process of another account, or a SYSTEM or vendor process of the session. Owners are not checked because the collector never opens user processes (sensors.md §4.2) and the agent's report is untrusted; the data is timing only (present interval, mode, CPU and GPU busy, latency; no content, no title), of windows on the user's own screen | perfy-collector `a_tampered_agent_cannot_name_a_process_outside_its_session` (all six names), `the_sink_refuses_a_foreground_outside_the_agents_session`, `the_capture_gets_only_a_target_of_the_agents_session`, `the_agents_foreground_names_the_row_of_its_pid_and_create_time`, `a_running_target_is_held_while_in_front_and_dropped_5_s_after_it_leaves_the_foreground`; perfy-collect `a_gone_target_without_frames_stops_its_child_at_the_next_take`; SG4 | DEC-104, games track open points 1 and 2 |
| TM-65 | (a) A compromised collector uses Performance Log Users to enable ETW providers | the membership exists only while FrameTiming is installed; SG4 reviews this blast radius | membership checks by SID (V6) | LP-1 |

### 8.10 Outputs, event log and privacy (TB11)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-66 | (a)(e) Strings from processes, annotations, USB, SMBIOS, EDID or disks cause CSV formula injection, Markdown links or remote images, terminal control sequences, forged log lines (CR/LF) or bidi spoofing | one fuzzed sanitize module for every output (§9.10); URLs only from a compiled-in allow-list; data strings never passed to `ShellExecute` | sanitize campaigns; CSV, Markdown, CLI and log injection tests (SG6) | ADV-10, DEP-8 |
| TM-67 | (a)(e) Interactive users and AppContainer apps write forged entries to the Application event log | the stability watch reads WHEA-Logger 18/19/47 (17, usually a corrected PCI Express error, left out since DEC-246), Kernel-Power 41 and BugCheck 1001 from the System log only; Application Error 1000 is advisory and needs System-log corroboration; Perfy never takes status from "Perfy" Application-log events | advice rule tests (M7) | ADV-10; residual AR8 |
| TM-68 | (a)(f) Personal identifiers leak through the repository, exports, reports or logs | leakcheck reads machine identifiers at runtime (never stored) and scans tracked and staged files; scrubbed fixtures; captures only in the git-ignored `target\captures\`; exports and reports redacted by default; logs redact user-profile paths; foreground app = image name only, no window titles; raw input-idle times are not stored, only the Interactive flag; no telemetry and no network access | V8 leakcheck and redaction tests | ADV-03, V8 |
| TM-69 | (a) Another user's annotations reach the reader's reports | only readers can connect; Annotate/Mark text is bounded (one visible character at least, no invisible character, SG3A-F09), rate-limited (10 per minute and 1000 per UTC day per SID, SG3a D3), stored with the caller SID and sanitized on output (Markdown block constructs escaped at the start, SG3A-F10) | quota and sanitize tests | ADV-03 |
| TM-87 | (a)(b) AI inference (DEC-120, AI-INT merge 7a9fe4f3): the collector parses the PDH GPU process-memory instance names (`pid_<n>_luid_...`, written by the OS from any process), stores the two largest GPU memory holders per GPU (`gpu.proc.{first,second}.pid`, `.local`, `.non_local`) and names the AI runtime in Now, Timeline and Advice; hostile instance names crash the parser, or the feature reveals the reader's prompts or models | the instance-name parser is bounded and has no reachable panic (R24 review, 2026-10-10); the PDH array read keeps its byte and name caps (`perfy_win::pdh`); the AI placement uses only GPU memory held by a member of the AI workload (R24-F03, e3f9a6af); the series are ordinary store data, readable by readers only (TM-25); image names only, no command line, path, model name, prompt or log (ai-inference.md §7, DEC-80); no network access, no talk to the runtime; no new privileged code | perfy-collect `gpu` `process_memory_instance_names_parse`, `process_memory_ties_go_to_the_lower_pid_and_long_names_are_skipped`, `instance_parsers_never_panic_on_arbitrary_text` (20 000 cases: below the 10^6 of TM-15, which only the engine-name parser has, `slow_arbitrary_instance_names_never_panic_in_a_million_cases`; SG6 draft, SG6-03); R24-F01 cost measurement (1253dbcd, DEC-81) | DEC-120, R24 (review text in the session notes only, §12.7) |
| TM-98 | (a)(c)(f) G-01 (item 409): the collector service (`NT SERVICE\Perfy`) reads the System log through the local event log service (`perfy_win::systemlog`, wevtapi.dll, a new import of the collector): a forged or flooding event, a malformed render, a hung or refused query, or the read revealing what the log holds about the user (computer name, user SIDs, event data) | the channel's access list lets only SYSTEM, Administrators, Backup Operators, the SERVICE group and write-restricted tokens write to it (`channelAccess` of `wevtutil gl System`, 2026-11-22; interactive users read only), so a forged WHEA, Kernel-Power, BugCheck or Display event needs a process running as a service or an administrator; events are matched by provider and ID only, and only four System properties are rendered (provider name, event ID, record ID, time created; never the message, the data, the user SID or the computer name); each render is checked (four values of the expected types, a bounded name inside the call's buffer); a poll reads at most 2 048 events, each call within 20 s and the whole poll within 45 s (R412-F05), and the store keeps at most 100 events of one kind per UTC day (time, kind code, record ID only), in the history tier; the events only feed Advice texts and reversible steps the user takes, never a privileged action; access denied or a missing channel leaves the source Unavailable with its reason, a hang is the lane watchdog's; a query text is built from constants and integers only | `perfy_win::systemlog` tests (malformed renders, 20 000 seeded buffers, an absent channel, a refused query, live reads within their bounds); `system_log_tests.rs` (each error, absurd and unrelated records, a flood, a cleared log, a refusing store, a hang next to another source); diff review before it runs as the service; the read as the service checked at the next staged install | G-01, REL-F10; residual: a compromised service can forge events and so the Advice's crash and stability texts |

### 8.11 Agent autostart (TB2, TB7)

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-70 | (a) The HKLM Run value starts the agent for every user who signs in; a user disables it in Startup apps; the worker crashes in a loop | the agent exits at once unless its token user is the configured reader and it is not elevated; the pipe DACL denies non-readers anyway; the Run value has a fixed quoted path into the admin-only install folder; the supervisor (`--supervise`) restarts a crashed worker after 1 s doubling to 60 s and needs no new privilege; disabling it is an availability issue only (the UI offers to start the agent when Status reports `NoAgentInSession`); after an MSI upgrade nothing restarts it until the next sign-in (SG3A-F07; the Restart Manager registration is prepared and off until MSI-T14, SG3a D2) | agent kill test: back within 2 min (V6); non-reader session test | approved plan, MSI tooling |

### 8.12 UI single instance

| ID | Threat | Mitigations | Verified by | Source |
|---|---|---|---|---|
| TM-85 | (a) A process in the user's session creates `Local\Perfy.Ui.<SID>` first (or a different object of that name) so that Perfy's window never opens, or shows a window of winit's class so that a new `perfy` activates it instead | a held name only starts a search for the holder's window: the window must belong to another process of the same session and token user running the same image path as the new process (no title is trusted, none is read); without such a window within 2 s, or when the name cannot be created, the window opens anyway and the fallback is written to standard error, so squatting costs a 2 s delay; the command-line clients never use the name; activation only restores and focuses the window, sends no data and never shows a hidden window | `ui_single` tests (two processes; squatter with a decoy window of the right class; command-line clients); `perfy-win` `window` tests (own windows never match, a hidden peer is left hidden, a destroyed handle is refused) | requirement of 2026-10-09 |

## 9. Control specifications

Exact values used by the mitigations above, as the threat register and the gate checklists test them. The design
rationale for the same controls is in [../design/security-architecture.md](../design/security-architecture.md) and
[../design/ipc.md](../design/ipc.md). The approved plan is authoritative; where the package as built at M3b.14
differs from it or settles an MSI research question, the text says "as built" and §12.1 lists the questions.

### 9.1 Services

- `Perfy`: virtual account `NT SERVICE\Perfy`, SID `S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743`
  (re-checked with `sc showsid Perfy` at M3b.7, SG2-49); SID type unrestricted; own process; automatic start; quoted
  image path under `C:\Program Files\Perfy\` with the single argument `--service` (DEC-82); preshutdown 10 s; failure
  actions RESTART only (5 s / 30 s / 60 s, reset after 1 day, also for non-crash failures; no command, no reboot).
- `PerfyBroker`: LocalSystem; installed only when Ryzen Master or PawnIO is configured.
- Required privileges of both services: exactly `SeChangeNotifyPrivilege`. Never kept: SeImpersonate, SeCreateGlobal,
  SeAssignPrimaryToken, SeLoadDriver, SeDebug, SeTcb, SeBackup, SeRestore, SeTakeOwnership, SeSystemProfile.
- Service DACL of both services:
  `D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCLORC;;;IU)(A;;CCLCLORC;;;SU)`; control
  handlers ignore codes of 128 and above.
- Groups, by SID: Performance Monitor Users `S-1-5-32-558` always; Performance Log Users `S-1-5-32-559` only with
  FrameTiming; never Administrators. Managed with `NetLocalGroupAddMembers` / `NetLocalGroupDelMembers` and the
  service SID; the service restarts after a change.
- Event source `HKLM\SYSTEM\CurrentControlSet\Services\EventLog\Application\Perfy`, `EventMessageFile` = the installed
  collector exe.
- Service mode refuses to start unless the image is under `C:\Program Files\Perfy\` and passes the checks of §9.4.
- Mechanism, as built at M3b.14: services, service DACL (`MsiLockPermissionsEx`, literal SIDs) and `ServiceControl`
  come from native MSI tables; `MsiServiceConfig` (install and reinstall events) sets the required privileges, the
  SID type, the preshutdown time and the failure-actions flag; the custom action sets the failure actions through
  `ChangeServiceConfig2W` and reads back every setting with `QueryServiceConfig2W`, failing the install on any
  difference. A repair re-applies the `MsiServiceConfig` settings but not the failure actions. The resulting `sc.exe`
  output is checked after the first install (SG2-48 to SG2-50).
- A start refusal stops the service with a service-specific exit code (1 host failure, 2 extra privilege, 3 image,
  4 `UnsafeDirectoryAcl`, 5 no valid reader) and one event; RUNNING is reported before these checks run (SG2-F28).

### 9.2 Pipes

- UI pipe `\\.\pipe\Perfy.Ui.v1`:
  `O:<Perfy SID>D:P(A;;FA;;;<Perfy SID>)(A;;0x0012008B;;;SY)(A;;0x0012008B;;;BA)(A;;0x0012008B;;;<reader SID>)`.
  Readers come from the `ReaderSid` value of `HKLM\SOFTWARE\Perfy` (§9.3); each must be an `S-1-5-21-*` or
  `S-1-12-1-*` SID, and one bad entry refuses the start; no INTERACTIVE ACE. The agent pipe
  `\\.\pipe\Perfy.Agent.v1` uses the same reader ACEs. The broker pipe `\\.\pipe\Perfy.Broker.v1` has owner SYSTEM and
  a DACL of SYSTEM and `NT SERVICE\Perfy` only.
- Servers: explicit owner in the SDDL; at least one listening instance at all times (the next instance is created
  before a connected one is handed off); `first_pipe_instance`; remote clients rejected; failing to create an instance
  of their own name mid-run: log the squatter's PID and owner SID, then exit (the SCM restarts the service). Client
  identity comes only from a checked `ImpersonateNamedPipeClient` + `OpenThreadToken` + `RevertToSelf` at
  identification level (connection dropped on failure) and from `GetNamedPipeClientSessionId`, never from message
  fields.
- Clients (UI, CLI, agent, collector to broker, tests): open with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`
  and access `GENERIC_READ | FILE_WRITE_DATA`. Before writing a byte, `GetSecurityInfo` must show the owner
  `NT SERVICE\Perfy` (UI and agent pipes), `S-1-5-18` (broker pipe) or the current user (console host); in production,
  `GetNamedPipeServerProcessId` must also equal `QueryServiceStatusEx(Perfy|PerfyBroker).dwProcessId`.
- Protocol: `Hello{proto_version, build_id, client_kind}` must match exactly. Requests at most 64 KiB, responses at most
  16 MiB, sizes capped before allocation. Decoders use `deny(clippy::indexing_slicing, clippy::arithmetic_side_effects,
  clippy::unwrap_used)`, no recursion, and reject trailing bytes, overlong varints, unknown tags and bools other than
  0/1, so `encode(decode(b)) == b`.
- Requests are read-only except Annotate/Mark (at most 120 characters, at most 10 per minute per SID, stored with the
  caller SID) and, since protocol 7, `SetRetention` and `SetRecording` (TM-94: configured reader SIDs only, never
  SYSTEM, LocalService, NetworkService or Administrators; at most 10 per minute and 100 per UTC day per SID; stored
  with the caller SID; [ipc.md](../design/ipc.md) §6.2). Quotas: at most 4 connections per SID; `Hello` within 2 s;
  idle disconnect after 10 min; at most 1 concurrent Export or Explain per SID.
- Agent: identity = session id + token user SID; closed metric enum; at most 256 series, 2 samples/s per series and
  64 KiB/s per agent.
- Console host: names `perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`; `Perfy.` prefix refused; DACL = creating user
  + SYSTEM.

### 9.3 Data folder and admin-only settings

- Created by Perfy's setup code (the `PerfyConfigure` custom action), never by MSI tables, with protected descriptors
  at creation (`crates/perfy-broker/src/setup/tree.rs`; the collector's expected strings in
  `crates/perfy-collector/src/programdata.rs` are equal, SG2-F20):
  root `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;<Perfy SID>)`; `data` and `logs`
  `D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;<Perfy SID>)` (modify without WRITE_DAC or WRITE_OWNER; no
  read ACE of the root); `config.toml` `D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x120089;;;<Perfy SID>)`. No owner is written:
  the owner is the creating token's default, SYSTEM or Administrators, and both are accepted by the setup code and by
  the collector. All checks and operations use handles opened with
  `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`.
- A root is trusted when its owner is SYSTEM or Administrators, its DACL is exactly the protected DACL above, `data`
  and `logs` match theirs, and `config.toml` (if present) has one link, owner SYSTEM or Administrators and no other
  writer; a missing entry of a trusted root is created. Any other root, including one with a reparse point, is renamed
  `Perfy.quarantine-<UTC>-<16 random hex>` through a handle opened with `DELETE` only (no ownership is taken; SYSTEM's
  delete-child right on `C:\ProgramData` grants it), without touching its content, and a new root is created with
  `CreateDirectoryW` and the protected descriptor; if that returns `ERROR_ALREADY_EXISTS`, quarantine again, at most
  3 times, then fail the install. The rollback renames a quarantined root back when the name is free again.
- At start the collector only verifies the owner, the DACL, the absence of reparse points and the ownership of
  `config.toml`. Folder mismatch: refuse to start (`UnsafeDirectoryAcl` event). Config mismatch: compiled defaults and
  ConfigError. In service mode the data folder is fixed (`C:\ProgramData\Perfy\data`); `config.toml` has no data
  folder key.
- Purge (uninstall option): the commit custom action `PerfyPurge`, run only on a real uninstall with
  `PERFY_PURGE="1"`, re-verifies the whole tree, deletes without following reparse points or hard links (no
  PowerShell recursion), otherwise keeps the data and logs a warning.
- Collector and broker enforce ProcessRedirectionTrustPolicy.
- Admin-only settings: `HKLM\SOFTWARE\Perfy` (`D:P(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KR;;;BU)(A;CI;KR;;;<Perfy SID>)`,
  written by the custom action) holds `ReaderSid` from the required MSI property `READER_SID`; `RMSDK_DIR` and
  `PAWNIO_DIR` follow at M4b and M9. `config.toml` holds the `[vendors]` switches and `[log] level`.
- Service settings (TM-95): `data\settings.toml` holds the history size, a shortening's grace and the recording switch
  that the reader sets over the pipe; the collector writes it (inheriting the `data` DACL, no descriptor of its own),
  reads it strictly at start and falls back to recording on and Keep summaries when it is rejected, keeping at least
  the longest history choice the store recorded (TM-95; [architecture.md](../design/architecture.md) §4, "Service settings").

### 9.4 Vendor code loading

Applies to every vendor file loaded or executed by the helpers, the agent and the collector (PresentMon), per file and
dependencies first (`Device.dll` before `Platform.dll`):

1. `CreateFileW(GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT)` on the absolute
   allow-listed path.
2. `GetFinalPathNameByHandleW` equals the expected path; no reparse point; link count 1. ADLX and ADL
   (`vendor::Links::DriverStore`, DEC-93): at most 4 names, every other name under
   `System32\DriverStore\FileRepository`, their number equal to the link count, and their folders checked as in step 3.
   The held handle (no write or delete sharing) stops writes through every name and the rename of the held name; it
   does not stop another name from being added, renamed or deleted (measured, SG3A-F05), so the names are those of
   the enumeration, and a later name cannot change the bytes that are loaded.
3. The file and every ancestor up to the volume root, checked through handles: owner SYSTEM, Administrators or
   TrustedInstaller (`S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`); no other SID with write,
   append, delete, delete-child, WRITE_DAC or WRITE_OWNER (inherit-only ACEs and the standard `C:\` subfolder-creation
   ACE ignored; unknown ACE types fail closed).
4. SHA-256 read through the same handle is on the per-file allow-list pinned at the gate, AND the version check passes
   (FileVersion is display only). Exception (SG3a D1, option B), the agent's ADLX and ADL only: the numeric FileVersion
   is of the audited branch and at least the first audited build, before the window's end date
   (`vendor::verify_window`, entry in `perfy_model::amd_runtime`); the hash is compared with the markers of the
   audited builds only to report another build.
   Refused in SYSTEM, service and elevated processes. The agent's NVML (C-D4, CP.1): numeric FileVersion within a
   reviewed range before its end date and the expected signer, no hash (`vendor::verify_range`,
   `perfy_gpu_nvidia::pins::RANGE`); refused likewise.
5. `WinVerifyTrust` on the handle (`WINTRUST_FILE_INFO.hFile`; catalog signatures through `CryptCATAdmin*` and
   `WINTRUST_CATALOG_INFO`) with `WTD_UI_NONE`, `WTD_REVOKE_NONE` and
   `WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE` (no network), then the signer subject: ADLX/ADL =
   Microsoft Windows Hardware Compatibility Publisher (catalog); NVML = NVIDIA Corporation (embedded); Ryzen Master
   SDK = Advanced Micro Devices;
   PawnIOLib = namazso; PresentMon = Intel.
6. While the handle is held: `LoadLibraryExW(path, LOAD_LIBRARY_SEARCH_SYSTEM32)` (imports never resolve from the vendor folder; SG1-F04),
   or `CreateProcessW(lpApplicationName = path)` with `PATH=%SystemRoot%\System32;%SystemRoot%`, the install folder
   as working folder and a handle list; then close the handle.
7. After loading, `GetModuleFileNameW` equals the verified path, and an `EnumProcessModules` audit finds nothing
   outside System32 itself (no subfolder other than an allow-listed one), WinSxS, the install folder and the verified
   vendor files (exact paths; `vendor::audit_modules`), run after loading, after initialisation and after the last
   call, with the module list recorded (SG1A-F04). The audit is a snapshot: a module that vendor code loads and frees
   between two audits is not seen. Complete coverage would need a loader notification, which is not public API
   (`LdrRegisterDllNotification`); the limit is recorded here (SG1S-F07). The agent, whose session lasts the whole
   sign-in, audits after loading and initialising ADLX and ADL and then every 10 minutes while they are open (there
   is no "last call" before the end of the session; SG3A-F06); a foreign module closes both sessions. Every audit of
   a process accepts the files that process verified and still holds loaded, whichever caller loaded them, and modules
   directly in the driver-store folder of such a file (checked admin-only at verification): the agent's AMD and
   NVIDIA sources do not refuse each other's verified files (R26-F01, R26-F02). After an NVML foreign-module refusal
   whose module came with NVML and stays loaded once NVML is unloaded, the agent does not open NVML again while it
   stays (re-checked every 10 minutes; a module already in the process before the first NVML load attempt is not
   attributed to it, R26b-F02, R26c-F03; with no such listing yet, a failed listing refuses the open as `Transient`
   before NVML is loaded, N1r2b-I03).

Never `AddDllDirectory` on vendor folders. The VC runtime must resolve from System32 (`VendorRuntimeMissing`
otherwise). Vendor folders come only from admin-only settings. ADLX/ADL in System32 are updated with the AMD graphics
driver; see §12.4 for how their allow-list is pinned.

### 9.5 Ryzen Master helper sequence

- SDK folder from `RmsdkDir` in the admin-only `HKLM\SOFTWARE\Perfy` key only (written at install by `PerfyBrokerOn`; never `AMDRMSDKPATH` or another environment
  variable). M0b.5 `rm_probe`: the SDK folder (the SDK's `bin` folder), the driver service name, and the SHA-256,
  version and signer of each file come only from command-line pins written in the audited step script; there is no
  default and no environment variable.
- The 3.1.1.5478 `Device.dll` opens `\\.\AMDRyzenMasterDriverV32`, reads
  `HKLM\SOFTWARE\AMD\RyzenMasterMonitoringSDK\InstallationPath` (admin-only) to build
  `bin\AMDRyzenMasterDriver.sys`, imports `LoadLibraryW`, `CreateServiceW` and `StartServiceW`, and uses
  `Global\AMDRyzenMasterMutex` and `Global\AMDRyzenMasterSemaphore` (string scan, 2026-10-04). `Platform.dll` imports
  `Device.dll`; their other imports are NETAPI32, SETUPAPI, ADVAPI32, ole32, MSVCP140 and VCRUNTIME140_1 (SG1,
  dumpbin).
- Pre-flight: the SDK driver service recorded at M0b for the allow-listed SDK build must exist, be RUNNING and have an
  admin-only ImagePath whose file SHA-256 is allow-listed; otherwise `DriverNotRunning` (DD1).
- `CoInitializeEx`, then `CoInitializeSecurity(O:SYG:SYD:(A;;0x1;;;SY), …, RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
  RPC_C_IMP_LEVEL_IMPERSONATE, EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL)` before any vendor DLL, so a later SDK call
  cannot open COM security.
- Snapshot of services (`EnumServicesStatusExW`, drivers and Win32) and of the driver's service key before and after
  `Init`: any new service or changed ImagePath or Start value kills the helper, persists
  `rmsdk = Disabled{UnexpectedSideEffect}` and writes an event-log error.
- At most 1 call per second. A write-restricted token is adopted if M0b proves that the SDK works with it
  *(unverified)*.
- M0b.5 diagnostic exceptions: the `rm_probe` batch-2 variants (`--variants`) relax one rule each for one diagnostic
  run as SYSTEM, for example the `base-priority` and `relaxed` variants keep SeIncreaseBasePriorityPrivilege in the
  coordinator and the helper. They are listed in
  [../design/security-architecture.md](../design/security-architecture.md) §8.1 and apply only to `rm_probe`; the
  production helper (M4b) keeps the rules of this section and §9.6 (M0b5B-F06).
- Shim: `RMRONLYSDK` defined before the SDK headers; the layout of the public SDK 3.1.1.5478 headers asserted
  (`sizeof(EffectiveFreqData) == 40`, `sizeof(CPUParameters) == 192` and every offset, read at M0b.3); no SDK import
  library linked; exports wrapped in try/catch and SEH; `cl.exe /EHsc /std:c++17 /guard:cf`, dynamic
  CRT, `/CETCOMPAT` at link; `build.rs` reads `PERFY_RMSDK_DIR` (development build input only), never `AMDRMSDKPATH`.
- Implemented at M4b (not yet run as a service; SG3b first): the SDK folder from `RmsdkDir` of the admin-only
  `HKLM\SOFTWARE\Perfy` (read through the checked key handle, a plain local `...\bin` path); the allow-list
  compiled into the broker (`broker::pins::RMSDK`, the M0b.5 pins, kept equal to the step script by a test);
  the driver pre-flight and both service snapshots in the broker, which holds no vendor code (TM-20: a side
  effect kills the helper, writes `RmsdkDisabled` and an event, and the SDK stays disabled until an
  administrator deletes the value; a disabled state that cannot be read counts as disabled); the helper's records
  checked by source, sequence and state, and samples forwarded only after the side-effect check; the helper
  killed after 30 s without `Running` or 3 s of silence (judged by the records' arrival, N1r2b-L01); its samples
  and statuses rate-limited at their arrival (B1, T5-F01, T5-F02), a run ended by a sustained sample flood (an
  allowance of 240 drops refilled 4 a second, N1r2b-L02) or by any status beyond its bucket, the flood error events
  within the state events' budget of 30 an hour (N1r2b-L03); restarts with backoff and `CrashLoop`. Residuals for
  SG3b: a service change made by the SDK after the post-initialisation snapshot is not detected (the snapshots
  bracket `Init` and each resume only, SG1S-F04 keeps device arrivals out of the window, and after a resume and
  before the first helper start of the broker process (boot) the reference is taken once the services settled,
  DEC-91 and DEC-103; restarts after a failure snapshot right before the spawn); a module loaded and
  freed between two audits is not seen (§9.4 step 7).

### 9.6 Privileges, mitigations and jobs

- Helpers remove every privilege except SeChangeNotifyPrivilege (`AdjustTokenPrivileges`, `SE_PRIVILEGE_REMOVED`)
  before loading vendor code.
- Helpers, at creation through `STARTUPINFOEX`: handle list (pipe ends only), job list, CHILD_PROCESS_POLICY
  restricted, EXTENSION_POINT_DISABLE, IMAGE_LOAD_NO_REMOTE / NO_LOW_LABEL / PREFER_SYSTEM32, STRICT_HANDLE_CHECKS,
  FONT_DISABLE, HEAP_TERMINATE, bottom-up and high-entropy ASLR, CET user shadow stacks in compatibility mode.
  PROHIBIT_DYNAMIC_CODE and Win32k disable only if M0b shows that the SDK works with them. Never strict CFG, CET strict,
  block-non-CET or block-non-Microsoft (the AMD DLLs lack GUARD_CF and CETCOMPAT).
- Helper job: KILL_ON_JOB_CLOSE, ACTIVE_PROCESS = 1, 256 MiB memory, DIE_ON_UNHANDLED_EXCEPTION, CPU-rate cap.
- Collector and broker (they load no vendor DLL) call `SetProcessMitigationPolicy` first: MicrosoftSignedOnly,
  dynamic code prohibited, extension points disabled, image-load NoRemote + NoLowLabel + PreferSystem32, strict handle
  checks, font disable, RedirectionTrust enforce (each to be verified at M0b); the broker does not disable Win32k,
  because its helpers would inherit it (SG3B-F02). Agent (M4a.1): the collector's seven, applied first in
  `main` and read back (exit 1 otherwise); measured on a running worker with ADLX and ADL loaded at SG3a (Win32k
  stays allowed: the agent has windows; the child-process policy is not set, SG3A-F20). At SG2 the set exists
  (`perfy_win::process::COLLECTOR_MITIGATIONS`) but neither the collector nor the broker applies it (SG2-F03).
- Every binary calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` first in `main()`.
- Job limits and the child-process policy do not contain SYSTEM code; the boundary is loading only allow-listed vendor
  code.
- M4b: the broker creates the Ryzen Master helper with the enabled set (no dynamic-code prohibition, no Win32k
  disable: `Device.dll` imports `ole32.dll`), a 25 % CPU cap, a System32-only `PATH`, and two anonymous pipes whose
  helper ends are the only handles in the handle list. The broker itself does not disable Win32k: a run-time Win32k
  disable reaches every process it creates afterwards, whatever the creation attributes ask, and the helper's
  `ole32.dll` then fails to initialise (SG3B-F02, BC-79; measured, security-architecture.md §5). The helper's COM
  preset still resolves the COM functions at run time, so the broker imports no `ole32.dll` (BC-76). The helper runs
  under strict handle checks, so a wrong inherited handle value ends it (fail closed).
- Handle inheritance (BC-2610): a helper inherits exactly its handle list (its pipe ends), and a program the
  window starts, the agent or Explorer, inherits nothing (`perfy_win::helper::start_program`, `bInheritHandles`
  FALSE: no handle of the window reaches the session-long agent) and runs in the Windows folder or its own folder,
  never in the window's working folder, which an elevated terminal may have opened where standard users write
  (BC-2710, N4-DSR-C-01). The collector and the broker create no other process. `perfy run`'s command and the
  agent supervisor's worker are created through `std::process::Command` and inherit every inheritable handle of
  their creator by design (its standard handles); neither the CLI nor the agent makes a handle inheritable. The
  process-creation scans of the four binaries hold these rules (one scanner,
  `perfy-collector/tests/support/process_scan.rs`; N4-PRIV-04).
- Broker pipe (TM-24, TM-26, TM-30): owner SYSTEM, client mask for `NT SERVICE\Perfy` only; the broker reads only a
  fixed 72-byte `Hello`, takes the client identity from the token, and sends fixed 128-byte records; the
  collector authenticates owner and service PID before its first byte and checks every record (ipc.md §8).

### 9.7 Staged admin flow

- Claude audits the scripts and the payload, builds the bundle with `cargo xtask stage` (an in-memory ustar archive
  of the committed entry script, `PerfyAdmin.psm1`, each payload file accepted only with its audited SHA-256, and
  STAGE.txt listing the SHA-256 of every member) and prints its SHA-256 in a bootstrap of at most 12 lines that the
  user pastes into an elevated `pwsh -NoProfile` window.
- The bootstrap, one script block, (1) refuses a window that is not `pwsh` started with `-NoProfile` (each entry
  script checks `-NoProfile` again), turns module autoloading off and imports the Microsoft modules it needs from
  `$PSHOME`; (2) validates the hash and SID; (3) creates `C:\ProgramData\PerfyAdmin-<UTC>-<8 hex>` atomically with
  `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;RC;;;<reader SID>)` (created under a random name, then renamed, so an
  existing name makes the rename fail; SG1-F07), aborts if it exists and aborts if the owner or DACL read back
  differ; (4) copies the bundle into it and verifies its SHA-256, deleting the folder on mismatch;
  (5) extracts it with System32 `tar.exe` into `bundle\` and runs the entry script with `-Staging` and `-ReaderSid`.
- The entry script checks the staging folder (`Assert-PerfyStaging`), its own location and every extracted file
  against STAGE.txt (`Assert-PerfyBundle`: no unlisted file, no reparse point, every SHA-256 equal) before writing
  anything; `results\` is created fresh and an existing folder or junction is refused.
- Elevated scripts never execute, import, write, delete or re-ACL anything under user-writable paths (repository,
  `target\`, `%TEMP%`, profiles); never run git, cargo, nextest or any binary outside System32 or the staging folder;
  set `$PSModuleAutoLoadingPreference = 'None'` and import Microsoft modules from `$PSHOME`; write transcripts and
  result JSON to `results\` (created after verification, readable by the reader SID). One-shot scheduled tasks run the
  staged exe with the staging folder as working folder and are deleted afterwards. Staging folders older than 7 days
  are removed by the next staged run.
- MSI operations run through this flow, one admin `msiexec` run per install, upgrade, feature change or uninstall.
  The wrapper (SG2-39, SG2-40; not written at SG2, due before M3b.7, SG2 report §6): validate `-ReaderSid` against
  `^S-1-(5-21|12-1)-\d+-\d+-\d+-\d+$` (Microsoft Entra ID accounts since item 211); check the Installer policies first (TM-47); run
  `%SystemRoot%\System32\msiexec.exe /i <staging>\perfy-<version>-x64.msi /qn /norestart
  /l*vx <staging>\results\msi-<op>.log READER_SID=<sid>`; accept exit codes 0 and 3010 only; check the service state
  and exit code with `sc.exe query` after the install (SG2-F28). `cargo xtask stage` accepts the `.msi` by its
  SHA-256 only, so the staged package must be the audited one (SG2-F25).
- No new or changed code runs elevated or as a service before its gate or diff review; at most one staged batch per
  sub-milestone, with its expected duration stated.

### 9.8 MSI package and custom actions

Approved plan:

- Per-machine `perfy-<version>-x64.msi`, built by `cargo xtask msi` from a `--locked --offline` release build.
  Features: Core (collector, agent, UI, shortcut, event source), FrameTiming (PresentMon and Performance Log Users; on
  by default), Broker (only when Ryzen Master or PawnIO is configured). `READER_SID` is required.
- Native MSI tables for services, service configuration and permissions; agent autostart through an HKLM Run value
  with a supervisor; a few Rust custom actions (group membership, ProgramData creation and quarantine, purge) that are
  deferred, no-impersonate, rolled back on failure, never run on repair and open no windows. The plan's "run only from
  the install folder" is not kept: as built, the DLL is streamed from the Binary table (see below).
- Updating is one major upgrade of all components with one shared version; services stopped and started by the MSI;
  agent and UI cooperate with Restart Manager; automatic rollback on failure; monotonically increasing development
  versions; no auto-updater (no network access).
- A table-lint test reads the built MSI through `msi.dll` and asserts exactly the expected custom actions, conditions,
  permissions and services; a standard-user repair test proves that nothing runs as SYSTEM besides the Windows
  Installer engine.

As built at M3b.14 from the MSI research (checklist items MSI-C2 to MSI-C21 in
[gate-checklists.md](gate-checklists.md); package description and exact conditions in
[../design/architecture.md](../design/architecture.md) §7.10; golden tables `installer/expected/tables.txt`):

- Package: `ALLUSERS=1`, no `MSIINSTALLPERUSER`; summary Template `x64;1033`, Word Count bit 0x8 clear, Security = 2,
  a new PackageCode per build; no advertising; Registry rows HKLM only with fixed values; `SecureCustomProperties` =
  upgrade ActionProperty names only; no `MsiLogging` or `REINSTALLMODE` in the Property table; launch conditions
  `Privileged`, `NOT RollbackDisabled`, `NOT WIX_DOWNGRADE_DETECTED` and `VersionNT64 AND PERFY_OS_BUILD >= 22000`
  (the build read by a registry AppSearch, since Windows Installer reports VersionNT 603 on Windows 10 and 11; a
  prerequisite check, not a control); `ARPNOREPAIR`/`ARPNOMODIFY`
  are user-experience settings, not controls (`msiexec /f` still repairs).
- Custom actions: one first-party DLL, `perfy_setup.dll` (the `perfy_setup` cdylib target of `perfy-broker`), from
  one source only: the Binary-table row `PerfySetup`, extracted by the engine and run in its custom-action server
  (§12.4). Types 51 (CustomActionData setters), 3073 (deferred), 3329 (rollback) and 3585 (commit); type 19 (error) for the
  two guards `PerfyRefuseCoreRemoval` and `PerfyRefuseUnreconfiguredChange` (the third, `PerfyRefuseUserWritableSource` of BC-270, was removed by DEC-115); sequenced only in `InstallExecuteSequence`. Conditions: configure `NOT Installed`;
  FrameTiming on/off and broker on use the feature action and installed states, with
  `PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL"` in maintenance; unconfigure
  `REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE`; the purge commit action also requires `PERFY_PURGE="1"`. No condition
  is true on `REINSTALL`.
- Custom-action code: reads only CustomActionData (at most 1024 characters, strict parser) and `MsiGetMode`; no
  environment variables, current directory, relative paths or temp folders; starts no processes; no windows or message
  boxes; never `ShellExecute` or a bare-name `LoadLibrary`; never touches user profiles, `%TEMP%`, `C:\Windows\Temp` or
  `C:\Users\Public`; canonical paths are the fixed layout compiled into the DLL and shared with the collector
  (`C:\ProgramData\Perfy`, `C:\Program Files\Perfy\`), not read from HKLM, and a mismatch with CustomActionData fails
  the install; logs only through `MsiProcessMessage`; idempotent; `catch_unwind` at every export, returning 1603 on
  any error; validates the reader SID (S-1-5-21 or, item 211, S-1-12-1 shape, `SidTypeUser`, a ProfileList entry; this excludes
  `S-1-5-18/19/20` and `S-1-5-80/90/96-*`) and never defaults it from `UserSID` or `LogonUser`; on an upgrade without
  `READER_SID` it keeps the stored HKLM value.
- Custom-action build: links `windows-sys` and `windows-link` only; static CRT (link arguments in
  `crates/perfy-broker/build.rs`); allowed imports `kernel32`, `advapi32`, `msi`, `netapi32`, `ntdll`,
  `bcryptprimitives`, `api-ms-win-*` (no COM: C2-F02); forbidden `user32`, `gdi32`, `shell32`, `comctl32`, `ws2_32`,
  `winhttp`, `wininet`, `urlmon`; exports exactly the 14 entry points of `SETUP_EXPORTS` (`xtask/src/msi.rs`); CFG, CETCOMPAT, ASLR, NX; all checked on the
  built DLL by `cargo xtask msi`. The forbidden-API rule is enforced by the source-scan test
  `sources_use_no_forbidden_api` over the setup sources (it replaces clippy `disallowed-methods`, which a package
  `clippy.toml` would also apply to the broker binaries) and by the DLL-name import check; neither sees code linked
  from the standard library.
- Setup dialogs (DEC-79, DEC-114; TM-83): seven core-schema dialogs, shown only in a full-UI run; the SDK dialog
  reports the AppSearch result for `Platform.dll` and `Device.dll` in the pinned SDK folder and, when they are
  missing, offers AMD's download page through the one Hyperlink control (fixed https address, literal; hidden when
  the user-interface process is elevated). No custom action, no change to `perfy_setup.dll`, every control event
  `EndDialog`, no input control; checked by the lint rule `ui`.
- Signing: unsigned for personal staged installs. Before publication, sign every PE file and the custom-action DLL,
  build the MSI, sign it (`signtool sign /fd SHA256 /tr <RFC 3161 URL> /td SHA256 /d "Perfy <ver>"`), verify
  (`signtool verify /pa /all /tw /v`) and recompute the manifest hashes; the key is never on a disk readable from the
  developer session, and no self-signed root is added to this machine.

### 9.9 PawnIO and buses

- Mutexes `Global\Access_{ISABUS.HTP.Method,SMBUS.HTP.Method,PCI}`; missing ones are created by the broker at start
  with `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)` and the handles are kept open.
- Official signed PawnIO modules unmodified, shipped with their LGPL text; PawnIOLib verified per §9.4.
- PawnIO 2.2.0 is installed by the user before M9, without the "expose to non-administrators" option.
- As implemented (M9, security-architecture.md §6.1): pins of the driver image, `PawnIOLib.dll` and the three
  modules; the helper's call allow-list, bus sessions, 100 ms waits, call fuse, hardware-state checks; the broker's
  second supervisor with the PawnIO driver pre-flight, service snapshots and `PawnioDisabled`; the service's
  exposure check at start. Measured non-elevated: `PawnIOLib.dll` passes the loader's steps 1-5 and loads under the
  helper set plus the dynamic-code prohibition and the Win32k disable.

### 9.10 Outputs

- CSV: quote text cells, escape `"` as `""`, prefix cells starting with `=`, `+`, `-`, `@`, TAB, CR or LF (OWASP);
  numeric cells untouched; invariant culture.
- Markdown: escape `[]()<>!*_` and backticks; never emit links or images taken from data.
- CLI and logs: escape C0 and C1 controls and the bidi controls U+202A-U+202E and U+2066-U+2069; CR/LF escaped inside
  log fields; one record per line; user-profile paths redacted.
- Exports and reports: written client-side, redacted by default (`--no-redact` turns redaction off). This covers
  `perfy report`, `perfy report --hardware` (the hardware report for an issue, HR-1) and `perfy export`.

### 9.11 Build hardening and supply chain

- `.cargo/config.toml`: `[build] target = "x86_64-pc-windows-msvc"`; `rustflags = ["-C", "control-flow-guard", "-C",
  "link-arg=/CETCOMPAT", "-C", "target-cpu=x86-64-v2"]` (DEC-195); `[env] CFLAGS_x86_64_pc_windows_msvc = "/guard:cf"`;
  release profile `overflow-checks = true`.
- `cargo xtask hardening`: DYNAMIC_BASE, HIGH_ENTROPY_VA, NX and GUARD_CF from DllCharacteristics; CETCOMPAT from the
  debug-directory entry of type 20; imports and delay imports of every release exe compared with a per-exe allow-list
  (collector, broker, agent: System32 DLLs and the UCRT API sets only, no VC runtime DLL since DEC-186, never
  `ws2_32`, `winhttp`, `wininet`, `urlmon`);
  GUARD_CF, CETCOMPAT and signature of each allow-listed vendor DLL recorded.
- Env-pin check: `xtask check` fails if `LIBSQLITE3_*`, `SQLITE_MAX_*`, `CFLAGS*`, `CXXFLAGS*`, `CC`, `CXX` (and their
  target forms), `CRATE_CC_NO_DEFAULTS`, `CC_FORCE_DISABLE` or `RUSTC_WRAPPER` is set outside `.cargo/config.toml`;
  with WiX also `DOTNET_STARTUP_HOOKS`, `DOTNET_ADDITIONAL_DEPS`, `DOTNET_SHARED_STORE`, `DOTNET_ROOT`,
  `DOTNET_ROOT_X64`.
- `unsafe`: `forbid(unsafe_code)` everywhere except `perfy-win`, `perfy-gpu-amd`, `perfy-gpu-nvidia` (DEC-123),
  `perfy-broker`;
  `clippy::undocumented_unsafe_blocks = deny`; unsafe changes listed at each gate.
- Dependency policy, certification order, `deny.toml`, cooldown and trust entries: [dependencies.md](dependencies.md).
  Tool versions and hashes: [tools.md](tools.md).

## 10. Accepted residual risks

| ID | Residual risk | Why it remains | Reduction in place | Acceptance |
|---|---|---|---|---|
| AR1 | Compromise of the developer session before the elevated window runs (R13) | the privileged binaries are built in the developer session; a malicious build script, proc-macro, tool or malware there can alter them before Claude hashes them, and can replace the bootstrap text (code and hash) while it is displayed there and copied through the clipboard into the elevated window (SG0-F03) | safe-to-deploy audits of all build-time code, allow-lists, cooldown, `--locked --offline` builds in a fresh target folder; backlog B10 (isolated build account or Windows Sandbox) | decision in the approved plan, 2026-10-03; widened to the paste on 2026-10-03 (SG0-F03 option A, DEC-78) |
| AR2 | Uninstrumented std | prebuilt `std`, `core` and `alloc` are not CFG-instrumented or overflow-checked on stable Rust (no `-Z build-std`); the GUARD_CF bit therefore does not prove that every indirect call is guarded | workspace code and C objects compiled with CFG; overflow checks in release; CETCOMPAT passed explicitly | approved plan (§3.9 of the detailed plan) |
| AR3 | The hash manifest is a corruption and TOCTOU check, not an authenticity boundary | the manifest proves that the staged payload equals what Claude audited; it cannot prove that the binaries match audited source, because they are produced in the user-writable developer session (AR1). Classic UAC is not a security boundary; Administrator protection is designed so that user-level malware cannot compromise the elevated session. The staged flow keeps that property for everything that happens in the elevated window, but not for the pasted bootstrap itself, which comes from the developer session (AR1) | staged flow (§9.7) | approved plan |
| AR4 | egui tree partially unaudited (R15) | measured at M5.0 (2026-10-04): 110 crates in `perfy.exe` on normal edges, 147 in the Windows cargo-vet graph; certified by publisher trust (kennykerr 16, rerunio 11, dtolnay 7), imported audits (35), imported base plus own delta (3), own full audits (14, including winit and glutin with conditions: drag and drop off, `GLUTIN_WGL_OPENGL_DLL` refused, the EGL fallback's application-directory search mitigated by the admin-only install folder) and section 3.6 exemptions (45 UI runtime crates without build-time code, 3 dev-only) | UI-only (graph test); exemptions only for crates without build-time code; no network; input only from the collector pipe; backlog B8 (own Win32 + WGL backend, about 73 crates) | decision to keep eframe, 2026-10-03 |
| AR5 | Vendor code runs as SYSTEM (AMD SDK, PawnIOLib in helpers) and in the reader session (ADLX/ADL) | job limits and mitigations do not contain SYSTEM code; the AMD DLLs lack GUARD_CF and CETCOMPAT | allow-listed hashes and signers, side-effect detection, privilege removal, at most 1 Hz calls (R1, R12); agent part (SG3a): ADLX and ADL in the reader's medium-integrity worker under the seven mitigations (Microsoft-signed only, so only catalog-signed driver files load), accepted by signer and version window (D1), module audits at open and every 10 minutes; the ADL allocation callback keeps at most 64 MiB for the process lifetime | recorded at SG1 (2026-10-04): the M0b.5 run executes `Device.dll` and `Platform.dll` 3.1.1.5478 as SYSTEM without privileges, in a job, with the enabled mitigation set; to be accepted in the SG1 addendum after M0b.5 (SG1-15) and again at SG3b. The M0b.5 batches 1 and 2 ran on 2026-10-04 (`rm_probe` exit 6: no diagnostic variant initialised the SDK; `side_effects` empty in both result files); batch 3 (2026-10-04) initialised the SDK as SYSTEM with `wkscli.dll` preloaded (BC-64; docs/hardware/capabilities.md). Accepted at SG3b for the pinned SDK 3.1.1.5478 in the broker's rmsdk helper, after the SG3B-F01 fix (DEC-94, decision D1) |
| AR6 | Windows Installer engine escalations outside Perfy's control (CVE-2014-1814, CVE-2024-38014, CVE-2025-27727, CVE-2025-50173) | the engine runs as SYSTEM and has a recurring history; servicing changed repair behaviour in 2024 and 2025 | minimal package, no custom action on repair, Windows kept updated, MSI-T6 rerun at every gate | recorded at SG2 (2026-10-04); accepted on 2026-10-04 (DEC-88 item 2) |
| AR7 | Local denial of service | pipe squatting while services are down (clients refuse, so no data), held `Global\Access_*` mutexes (Contended), stopping `Perfy_PM` through the user's Performance Log Users membership (DD2), disabling the Run value, repairs restarting the service; proposed at SG2: a standard user who pre-creates `C:\ProgramData\Perfy` and keeps a file in it open, or holds the folder without delete sharing, makes every install fail with 1603 (SG2-F06); proposed at SG3b: a standard user who creates `\\.\pipe\Perfy.Broker.v1` while the broker is not running makes its start fail ("pipe in use"), so a broker install or upgrade rolls back and the SCM restarts fail while the name is held (SG3B-F11) | fail-closed clients, mutex timeouts, supervisor; agent part (SG3a): a squatted agent pipe that denies the reader only delays the agent (SG3A-F01), any process of the reader on the desktop can close it with `WM_CLOSE`, and after an MSI upgrade it comes back at the next sign-in (D2 prepared, off); item 207: a process of the same user that holds `Local\Perfy.Agent` and shows a decoy window of the supervisor's class delays a `--replace` start by 10 s (none when the decoy's process is younger than 30 s), after which it exits 4 and the window says so after its 30 s wait; no worse than the existing mutex squat, which already keeps the agent out; SG2-F06 fails closed (nothing followed, changed or created), and the remedy is to end the session that holds the file (sign out or restart), then remove or rename the folder as an administrator and install again; SG3B-F11: the staged `msi-upgrade` step refuses before msiexec (exit 2) while the name exists and no broker runs | recorded at SG2 (2026-10-04); SG2-F06 accepted under AR7 on 2026-10-04 (DEC-88 item 1); no written acceptance found for the SG3a and SG3B-F11 parts (SG6 draft, G-10) |
| AR8 | Forgeable Application-log entries | interactive users and AppContainer apps can write the Application log, including entries that look like Perfy's | Perfy never reads its status or stability signals from it alone (TM-67) | recorded at SG2 (2026-10-04); accepted on 2026-10-04 (DEC-88 item 2) |
| AR9 | Unsigned MSI and binaries for personal use | signing adds no authenticity when signer and installer are the same person on the same machine | audited bundle hash and admin-only staging; signing before publication (SG6) | recorded at SG2 (2026-10-04); accepted on 2026-10-04 (DEC-88 item 2) |
| AR10 | Defects in unsafe code and in-house parsers (R14) | Perfy replaces crates with small in-house code | lints, fuzz campaigns, differential tests, audits at each gate | accepted with the approved plan (DEC-67); recorded at SG0, 2026-10-03 |
| AR11 | Machine exposures outside Perfy | A board vendor utility's drivers with a privilege-escalation CVE history are loaded; the microcode predates the EntrySign fix; the writable PATH entry was fixed in the M0b.5 batch 1 on 2026-10-04 | Perfy never uses those drivers; advice D1 and D8 report them; never recommends disabling HVCI, VBS or Defender; the PATH fix leaves the risk that the path named an adversary's folder before the hold was taken (its DACL is backed up and restorable) | information only |
| AR12 | A double-clicked upgrade registers the folder it was opened from, possibly user-writable, as the product's source (TM-84) | a double-clicked upgrade works from any folder, like a normal MSI (DEC-115); the source list cannot be narrowed from the package without new SYSTEM-side code (architecture.md §7.5) | the only cabinet is embedded and the cached package is complete (measured); no custom action runs on repair; MS14-049 secure repair; docs/install.md §5 tells to check the package's SHA-256 first; MSI-T16 (pending) checks that a repair does not need the deleted package | accepted on 2026-10-06 (DEC-115) |
| AR13 | A panic during the unwind of an agent source's drop aborts the whole agent worker (N1r2b-I02) | when a source's `Drop::drop` panics inside `catch_unwind` (`contain.rs`), Rust still drops its fields during the unwind; a field drop that panics then is a panic while panicking, which aborts the process and cannot be caught. The vendor-backed sources (ADLX/ADL, NVML) run in the agent process, not in a child process as AGENTS.md §15 asks for vendor code that can crash a process | a panicking drop is counted and the source is not rebuilt after `MAX_LEAKS` = 6 (T5-F04); `perfy-agent --supervise` restarts the worker with backoff (architecture.md §6); the agent runs as the reader, so the abort costs the session's agent data only, no privilege boundary is crossed | proposed 2026-10-13 (N1 round 3); accepted on 2026-10-13 (DEC-137, PD-b3-2) |

## 11. Facts about Windows and the PC that this model uses (read-only probes, 2026-10-03)

Each bullet is a default of Windows 11 or a state that the model has to expect. The settings, the drivers and the
programs of the PC where the probes ran are not recorded. Re-verified at SG6.

- Windows 11 with VBS and HVCI running, the vulnerable-driver blocklist on and Defender on (the baseline of this model).
- **Administrator protection may be on** (`TypeOfAdminApprovalMode=2`, `EnableLUA=1`): elevation then runs as a
  separate system-managed admin account with its own HKCU and profile, and network drives are not reachable from
  elevated apps. The token of an administrator who is not elevated has Administrators as deny-only and INTERACTIVE
  enabled.
- **A user's token may be in Performance Log Users** (S-1-5-32-559): code running as that user can start ETW sessions,
  enable most providers and stop `Perfy_PM` (TM-64). The staged step `dd2-user-log-users` (DD2, DEC-96) removes such a
  membership of the reader; TM-81 holds the accepted residual (DEC-106 D1).
- **Writable PATH entry**: a machine PATH may contain a vendor SDK folder under `C:\`, modifiable by Authenticated Users
  (the `C:\` root grants `(A;;LC;;;AU)(A;OICIIO;SDGXGWGR;;;AU)`, so new root folders inherit Modify). `vcruntime140`
  and `msvcp140` are not KnownDLLs; System32 holds the Microsoft-signed VC runtime. The staged
  step `fix-path-acl.ps1` (M0b.4) protects such a folder, so that no non-admin writer is left (TM-16).
- **Board vendor utility drivers** (for example MSI's `MsIo64.sys` and `NTIOLib_X64.sys`, services MSIO and
  NTIOLib_MysticLight) may be loaded; both have a privilege-escalation CVE history (CVE-2021-27965, CVE-2024-12227, CVE-2026-6102).
  Such a utility may also install an older full Ryzen Master SDK (not licensed to the user; `AMDRMSDKPATH` may point to
  it), whose driver `AMDRyzenMasterDriverV29` 2.9.0.0 runs from `C:\Program Files\AMD\RyzenMasterSDK\bin`;
  `AMDRyzenMasterDriverV32` 3.2.0.0 runs from `\??\C:\WINDOWS\system32\AMDRyzenMasterDriver.sys` (one link, owner
  SYSTEM, SHA-256 2580552296BFDF750DF74E5FCD7AC6FF50286D5F076AFD03436B5F2345A51070, identical to the public SDK's
  `bin` copy). The public Monitoring SDK 3.1.1.5478 keeps `Device.dll` and
  `Platform.dll` in its `bin` folder. Both load with HVCI on. Perfy uses
  only the public Monitoring SDK from an admin-configured folder.
- That older copy of `Device.dll` and `Platform.dll` carries embedded AMD signatures, uses ASLR and
  NX, and lacks GUARD_CF and CETCOMPAT. System32 `amdadlx64.dll` 1.5.0.124 and `atiadlxx.dll` are
  catalog-signed by Microsoft Windows Hardware Compatibility Publisher.
- `C:\ProgramData` is
  `O:SYG:SYD:PAI(A;OICIIO;GA;;;CO)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;CI;DCLCRPCR;;;BU)`.
- Application log channel access `(A;;0x3;;;IU)(A;;0x2;;;S-1-15-2-1)` (interactive users and AppContainers can
  write); System log `(A;;0x1;;;IU)` (read only for interactive users).
- Perflib key ACL `(A;;KR;;;IU)(A;;KR;;;LS)(A;;KR;;;NS)(A;;KA;;;BA)(A;;KR;;;MU)(A;;KR;;;LU)`: LOCAL SERVICE is not a
  valid proxy for the virtual account.
- Bus mutexes: other tools create some of the `Global\Access_*` mutexes; any user can create one that is missing.
- Windows Installer, by default: no policy key under `HKLM`, `HKCU` or `HKLM\...\WOW6432Node`
  `Software\Policies\Microsoft\Windows\Installer`, so `AlwaysInstallElevated` is not set and there is no repair or UAC
  opt-out; `msi.dll` and `msiexec.exe` 5.0.26100; `msiserver` demand-start LocalSystem;
  `C:\Windows\Installer` is `O:BAG:SYD:PAI(A;OICI;0x1200a9;;;WD)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)` (any user can read
  cached packages and start a repair).
- Windows registers no JIT debugger by default (`AeDebug` without `Debugger` in both registry views); a development
  tool may register one.
- Unprivileged code can create junctions, hard links and object-manager links, but not NTFS symbolic links while
  Developer Mode is off (no SeCreateSymbolicLinkPrivilege).
- A PC whose CPU microcode predates AMD's EntrySign fix gets the day-0 advice D1.
- SG2 read-only probes (2026-10-04, [audits/SG2-2026-10-04.md](audits/SG2-2026-10-04.md) §1): `HKLM\SOFTWARE`
  grants non-administrators only
  CREATOR OWNER (keys they create), Users read, ALL APPLICATION PACKAGES read and one capability SID read, so a
  standard user cannot create `HKLM\SOFTWARE\Perfy`.

## 12. Open items and source conflicts

Deferred decisions (asked when reached, recorded in [../decisions.md](../decisions.md)):

- DD1 (M0b): the public SDK installer does not register or start its driver: report `DriverNotRunning` (default) or
  run a separate audited registration script.
- DD2 (M8): resolved, DEC-96 option A: remove the user's own Performance Log Users membership once frame timing
  works in the service (staged step `dd2-user-log-users`); the TM-81 residual after it is accepted (DEC-106 D1).
- DD3 (M3b): resolved on 2026-10-04, WiX Toolset 7.0.0 (DEC-83).

### 12.1 MSI questions, as built at M3b.14

The MSI research left these questions open for M3b. The package as built answers most of them
([../design/architecture.md](../design/architecture.md) §7.10 and §9); the SG2 audit reviewed that package. Where a
confirmation is still needed, the item says so; this model records no decision that has not been made.

1. Broker packaging: a Broker feature (Level 1000, off unless `ADDLOCAL=Broker`), as in the approved plan. MSI-T9
   (SG2-47) still decides whether it moves to a separate `perfy-broker.msi` (TM-46).
2. `READER_SID`: never secure, written only by the deferred custom action into `HKLM\SOFTWARE\Perfy`, never by
   re-applied tables (SG2-18 and SG2-28 pass). Settled as the security research required (TM-43, TM-45).
3. Service configuration: `MsiServiceConfig` for privileges, SID type, preshutdown and the failure-actions flag
   (re-applied on reinstall); failure actions by the custom action with read-back of every setting (§9.1). The
   `sc.exe` output is checked after the first install (SG2-48 to SG2-50).
4. Restart Manager: no `MSIDISABLERMRESTART`; `MSIRMSHUTDOWN` 1 since 211b (DEC-194): the programs holding Perfy's
   files that do not close when asked are ended; only Perfy's own window and agent hold them, and both tolerate being
   ended (MSI-T17, MSI-T17b). Item 237: the Error table words message 1611 only (text, no property, exact in the
   lint); it changes no behaviour.
5. Custom-action shape: no immediate custom action; `READER_SID` is validated as the first step of the deferred
   `PerfyConfigure` (architecture.md §7.10 choice 1). Settled.
6. Repair after the 7-day staging cleanup: decided, fail closed with 1612 (DEC-88 item 7; architecture.md §9
   item 8).
7. Static CRT: `perfy_setup.dll` fully static; since DEC-186 (2026-11-08) the collector, broker, agent and UI link the
   VC runtime statically and import only the UCRT API sets (the hybrid CRT), so no VC runtime DLL import remains and the
   MSI has no runtime launch condition (DEC-86's dynamic CRT replaced). Vendor DLLs still import the VC runtime; it is
   preloaded from System32 only (`preload_vc_runtime`), and a missing runtime makes that source unavailable. Residual
   (Low): fixes to the static VC runtime reach users through a Perfy rebuild only; the UCRT keeps Windows' servicing.
8. `perfy-collector --install/--uninstall`: not implemented; the MSI is the only installation path. Adding it later
   is privileged code under the major-change trigger (architecture.md §9 item 7).
9. WiX: the OSMF EULA v1.1 was accepted by choosing DD3 option A (DEC-83, `-acceptEula wix7` per call). The .NET
   runtime that runs WiX is 8.0.31 until its end of support on 2026-11-10; the move to .NET 10 was decided
   (DEC-88 item 8, an admin update before that date; architecture.md §8.1); whether it is done is checked at
   SG6 (G-07).
10. Purge property: `PERFY_PURGE`, never secure; the purge runs only as the commit action of a real uninstall.

### 12.2 Open findings of the security gates

- SG0 ([audits/SG0-2026-10-03.md](audits/SG0-2026-10-03.md)): SG0-F03 (Major) was accepted on 2026-10-03
  (option A, DEC-78): the pasted bootstrap is covered by AR1, and AR3, TM-02 and the developer-account assumption
  state the limit. SG0-F17 (Minor) is closed: SG2 checked `/DEPENDENTLOADFLAG:0x800` on all five release images, the
  PATH fix of 2026-10-04 and the planted-DLL test (SG2 report §3, row SG0-F17). Every other SG0 finding is fixed.
- SG1, SG1 addendum and SG1 sign-off: every Major and Minor finding is recorded as fixed (SG1-F01, the missing M0b.5
  components, by the components that the addendum reviewed; the others in addendum §2, sign-off §3 and §11; not
  re-verified in this refresh). M0b.5 batch 1 used the `net.exe` removal path of SG1S-F01 and cleaned up fully
  (PROGRESS, M0b.5 batch 1). The findings still open from these
  reports and from the M0b.5b review (M0b5B-F03, F05 to F08; SG1S-F04 to F07; SG1A-F15, F16, F19) are listed with
  their state at `main` and a proposed disposition in
  [audits/SG2-open-findings-2026-10-04.md](audits/SG2-open-findings-2026-10-04.md).
- SG2 ([audits/SG2-2026-10-04.md](audits/SG2-2026-10-04.md)): 0 Critical, 5 Major, 20 Minor, 18 Info, all open at
  the report commit; verdict "may proceed with conditions" (report §5). SG2-F21 and SG2-F36 (document drift) are
  fixed in the documents (`f416eb5`). The mapping to threats is in §12.3.

Decisions for SG2 (report §5 condition 5 and §8, and this refresh), all taken on 2026-10-04 (DEC-84, DEC-86, DEC-88): SG2-F06 under AR7; the deferral of
SG2-08, SG2-41, SG2-55 and the agent part of SG2-54 to M4a (SG2-F12); the re-approval of the 34 trusted entries
(G-04, approved on 2026-10-04); static CRT (SG2-F43, §12.1 item 7; decided, DEC-86); the severity of SG2-F09; the acceptance of AR6, AR7, AR8 and AR9 as
recorded in §10; the dispositions proposed in the open-findings list above.

- SG3a (report `audits/SG3a-2026-10-04.md`, agent and AMD GPU runtime gate at `49403cf`): 0 Critical, 0 Major,
  12 Minor, 8 Info; verdict "may proceed with conditions" (C1 this refresh, C2 the staged-upgrade checks, C3 the
  Minor findings fixed or scheduled, C4 the driver check). Decisions of 2026-10-04: D1 option
  B, D2 prepared and off until MSI-T14, D3 a daily cap of 1000, D4 retry after a passed start check. State after the
  SG3a-fix track: §12.5.

### 12.3 SG2 findings by threat

Each row names the code state that SG2 found at `2bbe1f1` and the open SG2 findings for the threat. The evidence is
in the SG2 report and its parts; it is not repeated here. "None" means that SG2 found no gap in the code that exists.

| Threat | State at SG2 | Open SG2 findings |
|---|---|---|
| TM-02, TM-50 | staged flow unchanged; the `.msi` payload is accepted by its SHA-256 only, and builds are not reproducible | SG2-F25 |
| TM-06 | reader SID validated by the custom action, never defaulted; wrapper check of `-ReaderSid` not written (SG2-40) | SG2-F39 |
| TM-08, TM-11 | G-02, G-03, G-05 and G-09 pass offline; bitflags 2.11.1 to 2.13.2 delta reviewed | SG2-F40, SG2-F41, SG2-F42 |
| TM-13, TM-14 | WiX verified per use and run with a cleared environment; ICE, table lint and golden diff pass; tool hashes match | SG2-F15, SG2-F34, SG2-F37, SG2-F38 |
| TM-15 | `unsafe` only in `perfy-win` and `perfy-broker`, every new block reviewed; decoder campaigns of 10^6 and 10^7 | SG2-F23, SG2-F33 |
| TM-16 | DependentLoadFlags 0x800 on all five images; static CRT for the custom-action DLL only | SG2-F43 |
| TM-24 | identification-level SQOS, owner and service-PID checks before the first write; squatters tested as the same user and a restricted token | SG2-F08, SG2-F27 |
| TM-25, TM-42 | reader-only pipe DACL; readers from `HKLM\SOFTWARE\Perfy` `ReaderSid` | SG2-F07 |
| TM-26, TM-28, TM-32 | client mask `0x0012008B` exact; no request carries a path; console-host names and DACL | none |
| TM-27 | caps before allocation, exact `Hello`, per-SID quotas, campaigns | SG2-F01 (Major), SG2-F02 (Major), SG2-F09, SG2-F26 |
| TM-29, TM-52, TM-70 | agent is a stub (`--supervise` exits 2); no agent pipe; the Run value is installed | SG2-F12, SG2-F13, SG2-F26, SG2-F27 |
| TM-31 | low integrity denied with the client mask | SG2-F11 |
| TM-33 | required privilege SeChangeNotifyPrivilege only, read back by the custom action; the collector exits 2 on any other privilege | SG2-F14 |
| TM-34, TM-36, TM-39 | codes of 128 and above refused before the handler; service DACL with literal SIDs; failure actions read back; `EventMessageFile` checked before use | SG2-F29 |
| TM-35 | fixed image path, file and ancestor checks, no override; the copied-exe start under the SCM is due at M3b.7 | SG2-F28 |
| TM-37, TM-46 | 558 at configure, 559 with FrameTiming, by SID; uninstall check of 544, 558 and 559; maintenance actions need `PERFY_RECONFIGURE="1"` | SG2-F16, SG2-F17, SG2-F22, SG2-F24 |
| TM-38 | `docs/hardware/capabilities.md` not written | SG2-F04 (Major) |
| TM-40 | tree created and quarantined only by the custom action; the collector only verifies | SG2-F06, SG2-F20, SG2-F31 |
| TM-41 | handle-based operations, `classify` before every path-based deletion; RedirectionTrust and the other collector mitigations not applied | SG2-F03 (Major), SG2-F30, SG2-F32 |
| TM-43, TM-45, TM-48, TM-49, TM-53 | Property, Registry, CustomAction and Shortcut tables equal the golden; lint string scan | SG2-F35; MSI-T7 at M3b.7 |
| TM-44, TM-54 | no custom action on repair (textual truth table); one Binary-table DLL with static CRT, the 14 `SETUP_EXPORTS`, flags and DLL imports checked | SG2-F19 (report §5 condition 3); engine truth table done at M4b.11 (`scripts/dev/msi-truth-table.ps1`) and re-run at SG3b |
| TM-47, TM-51, TM-55, TM-56 | journal in `HKLM\SOFTWARE\Perfy\Setup`, twins one step before their actions; wrapper, MSI-T scripts and injected-failure package not written | SG2-F05 (Major), SG2-F18, SG2-F22 |
| TM-66, TM-68 | sanitize on every pipe and log output; path redaction | SG2-F10 |

### 12.4 Other inconsistencies resolved here

- Service DACL: the threat-model review wrote `(A;;CCLCSWLORC;;;IU)(A;;CCLCSWLORC;;;SU)` (SW allowed); the
  least-privilege review, the detailed plan and the MSI tooling research use `(A;;CCLCLORC;;;IU)(A;;CCLCLORC;;;SU)`.
  This model uses the latter (no SW for interactive or service users); the package as built has it with literal SIDs.
- Quarantine folder name: `Perfy.untrusted-<UTC>` (threat-model review), `Perfy.quarantine-<UTC>` (detailed plan),
  `Perfy.quarantine-<UTC>-<16 random hex>` (MSI security research). As built: the plan's name with the random suffix
  and the retry limit of the research, renamed through a `DELETE` handle without taking ownership (§9.3).
- Custom-action DLL location: the approved plan said the custom actions run only from the install folder (types
  3089, 3345, 3601); both MSI research tracks assumed a DLL stored in the Binary table and extracted under
  `C:\Windows\Installer\` (types 3073, 3329, 3585). As built: the Binary table, because the commit-time purge runs
  after RemoveFiles and an installed DLL would be gone by then (architecture.md §9 item 1). The lint (SG2-20, SG2-21)
  and the MSI-T1 log check (SG2-43) follow this choice.
- Agent autostart: the reviews assumed a logon scheduled task (LP-5, ADV-08) and the MSI security research a task
  registered by the custom action; the approved plan uses an HKLM Run value with a supervisor. The MSI checklist item
  that forbids Run values (MSI-C13) is adapted to allow exactly that one value.
- FrameTiming toggle: the MSI security research reconfigures with `PERFY_RECONFIGURE=1 PERFY_FRAMETIMING=0|1` on a
  single-feature package; the approved plan has a FrameTiming feature (`ADDLOCAL` / `REMOVE`). As built: the feature,
  with conditions on the feature action and installed states plus `PERFY_RECONFIGURE="1"`; no condition is true on
  `REINSTALL`. Whether `!FrameTiming` is reliable for a feature without components is open (SG2-F17).
- ADLX/ADL pinning: the vendor-loading rule pins a SHA-256 per file, while the dependency review accepts the System32
  ADLX/ADL DLLs by catalog signature plus a version allow-list, because AMD driver updates replace them. Resolved at
  SG3a (decision D1, option B): the agent accepts ADLX and ADL by catalog signer and a version window (branch 32.0,
  build at least the audited one, end date at most 12 months out, `perfy_model::amd_runtime`); the audited hashes are
  markers that `perfy-collector doctor` compares; SYSTEM, service and elevated processes keep hash pins
  (`vendor::signer_path_allowed`).

### 12.5 SG3a findings by threat

State after the SG3a-fix track (2026-10-05); the evidence is in the SG3a report and the commits named there.

| Threat | Finding | State |
|---|---|---|
| TM-24, AR7 | SG3A-F01 squatted agent pipe ends the agent for the session (D4) | fixed: start check again, retry after 60 s doubling to 10 min |
| TM-29 | SG3A-F02 cross-check passes without an edge temperature; `adl` not covered | fixed: a missing temperature disagrees when D3DKMT has one; the verdict covers every agent source of the GPU. PDH part deferred (DEC-100 item 6) |
| TM-27, TM-29 | SG3A-F03 facts of any session postpone inventory snapshots; D3DKMT enumeration per `Gpus` | fixed: console session only, 30 s maximum wait, one enumeration a second |
| TM-68 | SG3A-F04 NT image path logged unredacted | fixed: `Redaction` matches device and UNC roots |
| TM-17 | SG3A-F05 link-rule comment claimed more than the held handle gives | fixed in the comment and §9.4; test pins the measured guarantee; DEC-93 wording corrected in the decision log (`3a10722`) |
| TM-21, AR5 | SG3A-F06 no module audit during the agent's session | fixed: every 10 minutes while open; the same in the broker's `rmsdk` helper while it samples |
| TM-52, TM-70, AR7 | SG3A-F07 no agent after an MSI upgrade until the next sign-in | D2: Restart Manager registration prepared, off until MSI-T14 |
| TM-27 | SG3A-F08 v2 tags not seeded in the campaigns | fixed |
| TM-66, TM-69 | SG3A-F09 variation selectors not escaped; blank annotations | fixed (with SG3A-F15) |
| TM-66 | SG3A-F10 Markdown block constructs from data | fixed |
| TM-27 | SG3A-F11 no server-side `Compare` window cap; timed-out query keeps its thread | cap fixed (31 days); the SQLite interrupt fixed 2026-10-12 (T3-F01, `perfy_store::interrupt`) |
| TM-69, AR7 | SG3A-F12 annotations and marks grow without bound (D3) | fixed: 1000 per SID per UTC day |
| TM-70 | SG3A-F13 first restart after 2 s | fixed: 1 s |
| TM-29 | SG3A-F14 values mapped by the list index of the open | fixed: PnP ids checked at each read |
| TM-29, TM-66 | SG3A-F15 `ImageName` accepts format characters | fixed |
| - | SG3A-F16 flaky PowerShell gate step | fixed (deterministic release of the MSI fixture objects) |
| - | SG3A-F17 documents not refreshed for M4a | this refresh and security-architecture §5 |
| - | SG3A-F18 AdviceReply counts | ipc.md corrected |
| TM-66, TM-68 | SG3A-F19 property weaker than its name; redactor word limits | property fixed; the redactor's word limits stay documented behaviour |
| TM-21 | SG3A-F20 the worker could disable child-process creation | open: needs the creation-time attribute for the worker (the supervisor starts it without an attribute list); to measure with ADLX, ADL and the shell property read |

### 12.6 SG3a fix-series review findings by threat

State after the SG3AR-fix track (2026-10-05); the evidence is in the SG3a fix-series review and the commits named
there.

| Threat | Finding | State |
|---|---|---|
| TM-29 | SG3AR-F01 a GPU declared with the ADL metric only is never judged | fixed: the `adlx` provider judges every declared GPU; values without a recent verdict are SOURCE_ERROR |
| TM-29, AR7 | SG3AR-F02 agent facts store an inventory snapshot about every 2 s, kept forever | fixed: at most one fact-triggered snapshot per 10 minutes (144 a day), the latest facts in the next allowed one |
| - | SG3AR-F03 a GPU-order mismatch reopens ADLX and ADL at the next poll | fixed: reopen after 1 s doubling to 60 s while mismatches follow each other, back to 1 s after a matching read |
| TM-18 | SG3AR-F05 `doctor` said "accepted by signer" without checking the signer, on a false premise | fixed: the text says what `doctor` checked (link rule, folder rights, version window, audited markers) and that the agent checks the signer; the comments no longer claim that the collector does not link `WinVerifyTrust` (it imports `wintrust.dll` since M8) |
| - | SG3AR-F07 document and test-comment inconsistencies | fixed here: the §12.5 DEC-93 note, a misplaced test doc comment; the source scan now also covers the collector service's crates for `verify_window` (`vendor::tests::the_collector_never_uses_the_signer_loader`). The DEC-101 D2 wording ("the agent worker is registered"; the code registers the supervisor) is left to the decision log |
| TM-68 | SG3AR-F04 `Redaction` missed the long UNC, MUP and volume roots | fixed: `\\?\UNC\`, `\??\UNC\`, `\Device\Mup\` (with a redirector component) and `\\?\Volume{GUID}\` match |

### 12.7 Reviews of 2026-10-12 to 2026-10-15 by threat

Diff reviews since SG5 for the N1 and N2 runs and the work of 2026-10-14 and 2026-10-15. The N1 reviews have a record in
[audits/N1-review-2026-10-12.md](audits/N1-review-2026-10-12.md); the freeze-branch and N2 service reviews were kept
as session notes and are copied into [audits/N2-reviews-2026-10-13.md](audits/N2-reviews-2026-10-13.md); the texts of the
others, and of R24, are kept in [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) (SG6D-F01). The open Low and Info items, with where each is tracked, are listed in
[audits/SG6-2026-10-14-draft.md](audits/SG6-2026-10-14-draft.md) §4.

| Review (date) | Record | Threats | Result |
|---|---|---|---|
| N1 T3, T4, T5 and rounds 2 and 3 (2026-10-12/13) | [audits/N1-review-2026-10-12.md](audits/N1-review-2026-10-12.md) | TM-27, TM-82, TM-91, TM-92, TM-86, AR13 | 1 High (freeze branch only), 3 Medium, all fixed; Info N1r3-I01, N1r3-I02 open (stated in TM-92) |
| Freeze branch `wt/n1-f3` (2026-10-13) | [audits/N2-reviews-2026-10-13.md](audits/N2-reviews-2026-10-13.md) | TM-91 | 5 Info; I2 to I5 fixed (2fd57530, fd4d40ce, 0a342257, 4f80f7b7), I1 open |
| N2 service track (2026-10-13) | [audits/N2-reviews-2026-10-13.md](audits/N2-reviews-2026-10-13.md) | TM-29, TM-69 | 1 Low fixed (cf5633f), I-1 handled (dba4d2e3), I-2 fixed (e8f111c), I-3 kept by decision (next step 20), I-4 no fix needed |
| perfy.db rename d548748a (2026-10-13) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §1, §1b | TM-41, TM-91 | 2 Low and 1 Info fixed (f4d9cbd4); the remaining race fixed by STORE-HELD-CHECK (96ffa28d); Info on 8.3, `subst` and UNC spellings open (TM-41) |
| Admin-script fix of the rename (2026-10-13) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §2 and 3 | TM-01, TM-91 | 2 Low fixed (07745a22) |
| Sessions (2026-10-13) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §2 and 3, BC-911 | TM-89 | clean; Info items fixed (e387ba42); one BC-911 instance open (`compare_cmd::sessions`) |
| Soak-track commits, combined (2026-10-13) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §4 | TM-27, TM-41, TM-89 | 2 Low fixed (62e865b5, f3cd2ef8); 3 Info open |
| X3D/D4 (2026-10-13/14) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §5 | TM-88, TM-82 | 3 Medium, 4 Low, all fixed (X3D-REVIEW commits) |
| Pre-release commits (2026-10-14) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §6, BC-1001, BC-1002 | TM-82, TM-27 | 1 Medium and 2 Low fixed (BOUND commits) |
| BOUND (2026-10-14) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §7 | TM-82, TM-90 | Low and Info; three done (b2a21e0f, 0441e9c3, 831600ac), two open |
| ADVICE-BG (2026-10-14) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §8 | TM-89, TM-90 | clean; 2 Low open (TM-90), fixed by ADVICE-PARTS (BC-1112) |
| N3 live-fix advice, LC-06 to ADVICE-ACTION (2026-10-15) | [audits/N3-review-2026-10-15-livefix-advice.md](audits/N3-review-2026-10-15-livefix-advice.md) | TM-90 | 2 Medium, 4 Low, 4 Info; F01 to F07 fixed (40d874f3, daa8c330, 8c5dfe95, 4309c81d, 58bbf8ff, fc450746, ce955d2c), F09 with this table; Info F08 and F10 open |
| R24 AI backend (2026-10-10, before N1) | [audits/N2-review-texts-2026-10-10-to-14.md](audits/N2-review-texts-2026-10-10-to-14.md) §9 | TM-87 | R24-F01 to F04 fixed before the merge (7a9fe4f3) |

## 13. Sources

- Approved plan (2026-10-03) and the detailed pre-condensed plan, §3.10 "Security architecture", including the
  "Installer (MSI, per-machine)" and "Updating all components = one MSI major upgrade" additions.
- Planning journals: security review `wf_e7219b8e-765` (threat model ADV-01 to ADV-12, least privilege LP-1 to LP-8,
  dependencies DEP-1 to DEP-10, with checklists); MSI research `wf_fb9cc75b-d0d` (MSI security, MSI tooling); design
  review `wf_e72bb429-52a`; hardware research `wf_79bd1fb9-077`. They are kept outside the repository with the planning
  session.
- Primary references cited by those reviews include Microsoft Learn pages on Administrator protection, DLL search
  order, named-pipe security, `WINTRUST_DATA`, `SERVICE_REQUIRED_PRIVILEGES_INFO`, Restricted Public Properties,
  `MsiLockPermissionsEx`, custom-action security and Restart Manager, plus the published MSI repair research (Mandiant
  2023 and 2025, SEC Consult 2024, Doyensec 2024, ZDI) and the WiX advisories GHSA-7wh2-wxc7-9ph5,
  GHSA-jx4p-m4wm-vvjg and GHSA-g4v6-69p6-q3p4.
