# Dependency policy and inventory

Which third-party crates and build tools Perfy may use, how each one is certified before it enters `Cargo.lock`
(cargo-vet, cargo-deny, 14-day cooldown, graph test), and the inventory seeded with the facts the security review
verified on 2026-10-03 (DEP-1 to DEP-10). The privileged binaries depend directly only on `windows-sys` (with
`windows-link`), `rusqlite` with bundled SQLite (collector) and `amd-adlx` (agent); the egui stack is UI-only.

Status: v1, 2026-10-03; UI stack onboarded 2026-10-04 (M5.0.1, M5.0.2); `amd-adlx`
onboarded 2026-10-04 (M4a.0); PresentMon 2.5.1 pinned 2026-10-04 (M8.1, §11.1), 2.6.0 since 2026-11-19 (item
357); first-party `perfy-gpu-nvidia` and the NVML runtime and documentation recorded 2026-10-10 (CP.1, no new crate);
§11.2 names the unpinned IntelMSR module (N3B-F11), 2026-10-15; checked against the code 2026-12-31 (0.3.485)

Related: [threat model](threat-model.md) (R12, R13, R15) · [gate checklists](gate-checklists.md) (SG0, SG6) ·
[tool provenance](tools.md) · [decisions](../decisions.md) · [agent rules](../../AGENTS.md).

IDs: `Mx.y`, `SG#`, `DD#`, `V#`, `R#` and `B#` are the plan's; `AR#` are the threat model's accepted residual risks.
`DEP-#`, `ADV-#` and `LP-#` are security-review findings, `VR-#` design-review findings (sources in §13).
*(unverified)* marks what is not yet checked against the real crate or tool.

## 1. Scope and rules

In scope: every crate in `Cargo.lock` that builds for `x86_64-pc-windows-msvc` (runtime, build-time and dev-only), the C
sources those crates compile, and the tools that build or check Perfy. Vendor components loaded at runtime (AMD SDKs,
PresentMon, PawnIO) follow the vendor-loading rules of the threat model; §11 only lists them.

1. **Per-binary allow-lists** (§2, DEC-57). A binary links nothing outside its list. A change to the collector,
   broker, agent or installer lists is a change to privileged code: a `security-review` of the diff runs before the
   result runs elevated or as a service (major-change trigger), and the next gate report lists it.
2. **Entry conditions** for every crate version, direct or transitive: published at least 14 days earlier (§5), no open
   RustSec advisory, licence allowed by `deny.toml` (§4), certified by cargo-vet (§3), listed in §10 and in `deny.toml`
   `[bans] allow` in the same commit.
3. **Minimal features**: `default-features = false` and an explicit feature list wherever a crate has default features;
   the UI crates are pinned exactly (`=0.37.0`, `=0.38.0`). `Cargo.lock` is committed; checks use `--locked`, release
   builds `--locked --offline` with a fresh target directory. `--all-features` is never used to build.
4. **Build-time code is privileged** (ADV-07). Build scripts and proc-macros run as the developer, in the same `target\`
   as `perfy-collector` and `perfy-broker`, and could alter them before they are hashed. Every build script, proc-macro
   and build-dependency anywhere in the workspace, UI and dev trees included, needs a safe-to-deploy certification.
5. **No network code**: no networking crate (§4), no crate whose build downloads anything, and no network DLL import in
   any Perfy executable (`cargo xtask hardening` refuses `ws2_32`, `wsock32`, `winhttp`, `wininet`, `urlmon`,
   `dnsapi` and `webio`).
6. **In-house when small** (DEC-67, DEP-8, R14): CLI parser, TOML-subset config parser, logger, wire codec, CRC32C,
   FOR64 codec, tray icon and manifests are in-house, because each crate alternative (§10.7) adds a proc-macro or 5-30
   crates to the privileged binaries. Each in-house part carries the tests DEP-8 lists: control and bidi escaping in
   logs, hand-checked TOML documents (instead of differential tests against `toml`, §12), canonical-encoding checks in
   decoders, CRC32C against the RFC 3720 B.4 vectors (check value 0xE3069283).
7. **`unsafe`** only in `perfy-win`, `perfy-gpu-amd`, `perfy-gpu-nvidia` (DEC-123) and `perfy-broker` (DEC-62);
   `forbid(unsafe_code)` elsewhere;
   every block has a `// SAFETY:` comment (`clippy::undocumented_unsafe_blocks = deny`); each gate lists the unsafe
   changes. The MSI custom actions are a target of `perfy-broker`, so they add no further exception (§12).

Adding or updating a crate (one commit per crate change):

1. State why the crate is needed and which binaries reach it (`cargo tree --locked -e normal,build`).
2. Choose the version (§3.3 step 1, §5), set minimal features, check the licence and RustSec.
3. Certify it (§3): imported audit, trusted entry, own audit, or an exemption within §3.6.
4. Update §10 (rows and recorded count), `deny.toml` (`[bans] allow`; `[bans.build]` when the crate has a build script
   or archives) and, for `libsqlite3-sys`, the SQLite provenance record (§7). Run `cargo xtask licence --notices`,
   read the change of `THIRD-PARTY-NOTICES.txt` and commit it too. The command stops on a licence it does not know and
   says where to add it, once its text is read.
5. Run `cargo xtask check` (V1). For a privileged binary, the diff review also runs before any elevated or service run.

## 2. Per-binary allow-lists

| Binary | Runs as | Third-party crates linked | Third-party build-time code | Tree for the Windows target |
|---|---|---|---|---|
| `perfy-collector.exe` | service `Perfy`, `NT SERVICE\Perfy`, no admin | `windows-sys` 0.61.2 + `windows-link` 0.2.1; `rusqlite` 0.41.1 (`default-features = false, features = ["bundled"]`) | `libsqlite3-sys` build script, with `cc`, `find-msvc-tools`, `shlex`, `pkg-config`, `vcpkg` | 13 crates, no proc-macro (§10.4) |
| `perfy-broker.exe` and its `--helper rmsdk` / `--helper pawnio` children | optional service `PerfyBroker`, LocalSystem | `windows-sys` + `windows-link` only | with feature `rmsdk` only: `cc` (+ `find-msvc-tools`, `shlex`), called by the first-party build script that compiles the C++ shim against the user's SDK headers | 2 crates linked |
| `perfy-agent.exe` | the reader account; autostart through an HKLM Run value with a supervisor | `windows-sys` + `windows-link`, `amd-adlx` (types and vtables only); NVML through the first-party `perfy-gpu-nvidia` (no third-party crate, CP.1) | none | 3 crates |
| `perfy.exe` (UI and CLI clients) | the reader account | `eframe` =0.37.0 (glow, clipboard), `egui` =0.37.0, `egui_plot` =0.38.0, `windows-sys` (through `perfy-win`) | UI-tree build scripts and proc-macros (§10.5) | 107 third-party packages linked or expanded (normal edges), 113 with build-dependencies (since item 349), 123 with the `egui_kittest` tree, 132 with all dev-dependencies: the first-party dev-dependency `perfy-store` (POWER-COVERAGE regression test) adds the collector's certified `rusqlite` set to the test tree only |
| `perfy_setup.dll` (M3b.13: the `perfy_setup` cdylib target of the `perfy-broker` package, so no new crate and the broker's graph policy applies) | msiexec custom-action server (SYSTEM), streamed from the Binary table | `windows-sys` + `windows-link` only; static C runtime (`build.rs` link arguments for the cdylib only); imports kernel32, advapi32, ntdll, msi, netapi32, bcryptprimitives and api-ms-win-core only (measured on the release build) | none | 2 crates |
| `xtask` | the developer | none (std only) | none | 0 |

Related rules (checks in §6):

- Graph test: the collector, broker and agent trees contain no proc-macro, no exempted or UI-only crate, and no
  third-party build script other than `libsqlite3-sys`.
- `windows-link` links through `kind = "raw-dylib"` and ships no import library, so the privileged binaries link no
  prebuilt library (DEP-7).
- `amd-adlx`'s `AdlxHelper` (bare-name `LoadLibraryW("amdadlx64.dll")`) is never referenced; `xtask check` fails if it
  is (licence step, `xtask/src/adlxref.rs`: any tracked `.rs` line naming it, comments included). `perfy-gpu-amd` verifies System32 `amdadlx64.dll`, loads it by full path with `LoadLibraryExW` and
  `LOAD_LIBRARY_SEARCH_SYSTEM32`, and resolves the ADLX entry points itself (DEP-6).
- `perfy.exe` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` before creating its window. This
  restricts glutin's bare-name `opengl32.dll` load (glutin 0.32.3 audit, M5.0.2), but glow's EGL fallback
  (`ApiPreference::FallbackEgl`, tried only when WGL fails) loads `libEGL.dll` and `atioglxx.dll` with
  `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`, which includes the application directory. The admin-only install directory
  covers this (DEP-4); a development build run from `target\` is exposed to the same user only. `perfy ui` refuses
  to start while `GLUTIN_WGL_OPENGL_DLL` (a library-path override read by glutin) is set.

### 2.1 First-party crates

| Crate | Third-party dependencies | First-party dependencies |
|---|---|---|
| `perfy-model` | none | none |
| `perfy-win` | `windows-sys` (+ `windows-link`) | none |
| `perfy-wire` | none | model |
| `perfy-replay` | none | model, wire |
| `perfy-collect` | none | model, win, replay |
| `perfy-store` | `rusqlite` | model |
| `perfy-analyze` | none | model |
| `perfy-ipc` | none | model, win, wire |
| `perfy-gpu-amd` | `amd-adlx` | model, win |
| `perfy-gpu-nvidia` (CP.1, DEC-123; agent only; `unsafe` and vendor FFI allowed) | none | model, win; dev: testkit, win with the test-only feature `test-dll`, gpu-amd (the cross-vendor module-audit test, R26-F01) |
| `perfy-testkit` (dev-only) | none (std only) | none |
| `perfy-elevated-tests` | none; no dev-dependencies | none (its tests run the staged executables and check the text of `PerfyAdmin.psm1`) |
| `perfy-probe` (M0b binary) | none of its own (`windows-sys` and `windows-link` through win) | win |
| `xtask` | none (std only) | none |

### 2.2 Dev-only crates

Dev-dependencies need at least safe-to-run; any build script, proc-macro or build-dependency among them needs
safe-to-deploy. `perfy-elevated-tests` has no dev-dependencies, because the elevated tier runs its binaries as an
administrator (ADV-07).

| Crate | Features | Tree effect | Purpose |
|---|---|---|---|
| `egui_kittest` =0.37.0 | `default-features = false` (no `wgpu`, `snapshot` or `eframe` feature) | +10 crates: `egui_kittest`, `kittest` 0.5.0 (0.4.0 until item 352), `serde`, `serde_core`, `serde_derive` 1.0.228, `serde_spanned` 1.1.2, `toml` 1.2.0, `toml_datetime` 1.1.2, `toml_parser` 1.1.5, `winnow` 1.0.5 | UI behaviour tests through AccessKit queries only (M5); first test in `crates/perfy/src/ui/mod.rs` |
| `toml` | not declared by any Perfy crate | none beyond `egui_kittest`'s tree, which holds 1.2.0 | planned for differential tests of the in-house TOML-subset parser (DEP-8), which do not exist (§12) |
| `perfy-testkit` (first-party) | std only | none | replaces `proptest` (`check`: seeded, reproducible property runner), `insta` (`golden::assert_text`, `golden::assert_bytes`, `PERFY_BLESS=1` rewrites), `tempfile` (`TestDir`, removed on drop) and `criterion` (in-house timing, M1b) (DEC-77) |

`proptest`, `insta`, `tempfile`, `criterion` and `wgpu` are not used (§10.7). README screenshots come from `xtask screenshots`
(`examples/gallery --readme`: eframe glow, synthetic data, `Context::request_screenshot` (`ViewportCommand::Screenshot`
with a callback since egui 0.37), PNG written with the `image`
crate already in the UI tree); eframe's `__screenshot` feature is never enabled.

### 2.3 `windows-sys` features

Compiled on 2026-10-04 (M3a.2, 27 features; 31 with the M0b.5a additions in the next paragraph): `Wdk_Graphics_Direct3D`, `Wdk_System_SystemInformation`, `Wdk_System_SystemServices` (for `RtlGetVersion`), `Win32_Devices_DeviceAndDriverInstallation`, `Win32_Devices_Properties`, `Win32_Foundation`, `Win32_Security`, `Win32_Security_Cryptography`, `Win32_Security_Cryptography_Catalog`, `Win32_Security_Cryptography_Sip` (M0b.3: `WTHelperProvDataFromStateData` and `WTHelperGetProvSignerFromChain` are declared only with it), `Win32_Security_WinTrust`, `Win32_Storage_FileSystem`, `Win32_NetworkManagement_IpHelper`, `Win32_NetworkManagement_Ndis`, `Win32_NetworkManagement_WiFi`, `Win32_System_IO`, `Win32_System_Ioctl`, `Win32_System_LibraryLoader`, `Win32_System_Performance`, `Win32_System_Power`, `Win32_System_SystemInformation`, `Win32_System_Threading`, `Win32_System_WindowsProgramming`, `Win32_System_Console` (M2a.C2: `SetConsoleCtrlHandler` for the console host), `Win32_UI_WindowsAndMessaging` (M2a.15: `PowerRegisterSuspendResumeNotification` constants `DEVICE_NOTIFY_CALLBACK` and `PBT_*`; no window is created), `Win32_Security_Authorization` (M3a.2: SDDL and SID text conversion for the pipe security descriptors and the restricted-token tests), `Win32_System_Pipes` (M3a.2: named-pipe servers and clients). Neither adds a crate or a DLL import outside the hardening allow-list. Hand-written definitions for what 0.61.2 lacks live in
`perfy-win` with asserted sizes and an OS-build allow-list (`LAYOUT_BUILDS`).

Added on 2026-10-04 for the SG1 fixes and the M0b.5 batch (no new crate, no new imported DLL beyond the binaries'
allow-lists): `Win32_System_ProcessStatus` (`K32EnumProcessModules`, module audit, SG1-F04),
`Win32_System_Services` (service dispatcher and read-only SCM queries, SG1-F17 and SG1-12),
`Win32_System_JobObjects` (helper job), `Win32_System_Com` and `Win32_Security_Authorization` (COM security preset
of the Ryzen Master helper), `Win32_System_Registry` (read-only snapshot of the service keys, SG1S-F03).

Added on 2026-10-04 for M2b.12 (no new crate; the functions are in `kernel32.dll`, already imported):
`Win32_System_Diagnostics_ProcessSnapshotting` (`PssCaptureSnapshot` with `PSS_CAPTURE_THREADS` only, for the
collector's own thread count, `perfy_win::selfproc`).

Added on 2026-10-04 for M3b.12 (no new crate): `Win32_System_ApplicationInstallationAndServicing` (`msi.dll`: the
custom-action session `MsiGetPropertyW`, `MsiGetMode`, `MsiProcessMessage`, and read-only package databases for the
MSI table lint, `perfy_win::msi`) and `Win32_NetworkManagement_NetManagement` (`netapi32.dll`:
`NetLocalGroupAddMembers`, `NetLocalGroupDelMembers` and `NetLocalGroupGetMembers` by SID,
`perfy_win::groups`). `msi.dll` is imported only by the custom-action DLL and the lint tool, `netapi32.dll` only by
the custom-action DLL; their allow-lists name them (`xtask/src/msi.rs`, `xtask/src/hardening.rs`; architecture.md
§7.4), and no shipped executable imports them.

Added on 2026-10-04 for M4a.1 (no new crate; agent only): `Win32_UI_Input_KeyboardAndMouse` (`GetLastInputInfo`,
`user32.dll`), `Win32_System_RemoteDesktop` (`WTSGetActiveConsoleSessionId` and `ProcessIdToSessionId`,
`kernel32.dll`) and `Win32_Graphics_Gdi` (only the `HBRUSH` type of `WNDCLASSEXW`; no `gdi32.dll` function) for
`perfy_win::window` and `perfy_win::session`. The shell property read (`perfy_win::shellprop`) resolves `ole32.dll`,
`propsys.dll` and `shell32.dll` from System32 at run time and declares `IPropertyStore` and `PROPVARIANT` by hand, so
it adds no feature and no import.

Added on 2026-10-05 for SG3a decision D2 (no new crate; `kernel32.dll`, already imported): `Win32_System_Recovery`
(`RegisterApplicationRestart` for the agent's supervisor, `perfy_win::session::register_restart_after_update`; the
constant that guards the call is on since BC-185, so `perfy-agent.exe` imports it from `kernel32.dll`).

Added on 2026-10-06 for BC-185 (no new crate; test support only): `Win32_System_RestartManager` (`rstrtmgr.dll`:
`RmStartSession`, `RmRegisterResources`, `RmShutdown`, `RmRestart`, `RmEndSession` in `perfy_win::rstmgr`), called
only by the agent's integration test that closes and restarts a test agent the way an installer does; no shipped
binary imports `rstrtmgr.dll`. The module is compiled into every consumer of perfy-win and dropped at link time; a
call from shipped code fails `cargo xtask hardening` (the DLL is on no allow-list), and the per-commit test
`xtask` `hardening::tests::no_binary_may_import_the_restart_manager` keeps it off every allow-list (R9-F06).

Added on 2026-10-05 for M9.8 (no new crate; agent only): `Win32_Devices_HumanInterfaceDevice` (`hid.dll`:
`HidD_GetAttributes`, `HidD_GetPreparsedData`, `HidD_FreePreparsedData`, `HidP_GetCaps`) for `perfy_win::hid`, the
supported AIO cooler's HID interface; the interfaces are listed through `cfgmgr32.dll` (`perfy_win::device`), and the
reports are read with `ReadFile` (`kernel32.dll`) on a read-only handle: nothing is sent to the cooler (DEC-107). The
agent's import allow-list names `hid.dll` and `cfgmgr32.dll` (M9.9).

Added on 2026-11-01 for N3B-F07 (CP2-07; no new crate or version; `kernel32.dll`, already imported):
`Win32_System_Kernel`, which declares `PROCESSOR_NUMBER` and so gates `GetCurrentProcessorNumberEx` in
`Win32::System::Threading` (windows-sys 0.61.2, `Threading/mod.rs:136-137`), for
`perfy_win::affinity::current_processor` (the PawnIO helper's per-core check in the broker, cpu-support.md §4.2).

Added on 2026-11-01 for PG-04 (no new crate or version): `Win32_System_Time` (`GetDynamicTimeZoneInformation`,
`GetTimeZoneInformationForYear`, `SystemTimeToTzSpecificLocalTimeEx`, `SystemTimeToTzSpecificLocalTime` (N4-WIN-01,
the conversion with "Adjust for daylight saving time automatically" off), `FileTimeToSystemTime` and
`SystemTimeToFileTime` in `kernel32.dll`; `EnumDynamicTimeZoneInformation` in `advapi32.dll`, on the window's
import allow-list) for `perfy_win::tz`, the window's local time in every Windows time zone.
`DYNAMIC_TIME_ZONE_INFORMATION` ends with a `bool` field in windows-sys, so `perfy_win::tz` fills a hand-written
mirror with a byte in its place, its layout asserted against the windows-sys type.

Added on 2026-11-01 for PG-09 (no new crate or version; `kernel32.dll`, already imported): `Win32_Globalization`
(`GetUserDefaultUILanguage`; `LCIDToLocaleName` in the tests only) for `perfy_win::locale::ui_language`, the
display language from which the window chooses a system font with Chinese, Japanese or Korean glyphs.

Added on 2026-11-22 for item 414 (no new crate or version; `kernel32.dll`, already imported by every binary):
`Win32_System_Diagnostics_Debug` (`GetErrorMode`, `SetErrorMode` and the `SEM_*` flags) for
`perfy_win::errormode`, which every binary calls first in `main()` so that a DLL the loader cannot map returns its
error instead of a modal dialog ([../design/architecture.md](../design/architecture.md) §2).

Added on 2026-11-22 for item 409 (no new crate, version or feature: `Win32_System_EventLog` has been compiled since
M3b.6 for `ReportEventW`): the collector's new import `wevtapi.dll`, for `EvtQuery`, `EvtNext`, `EvtRender`,
`EvtSeek`, `EvtCreateBookmark`, `EvtCreateRenderContext` and `EvtClose` in `perfy_win::systemlog`, the read of the
System log ([../design/sensors.md](../design/sensors.md) §20, TM-98). The collector's import allow-list names it
(`xtask/src/hardening.rs`), and the collector resolves its static imports from System32 only
(`/DEPENDENTLOADFLAG:0x800`). The static imports of System32's `wevtapi.dll` hold no network DLL (`dumpbin
/dependents`, review R412, 2026-11-23: the C runtime and core API sets, `ntdll`, `RPCRT4`, `bcrypt`); it reaches the
local event log service only. The next gate report lists it as a change of the collector's list (§1 rule 1).

Added on 2026-11-25 for item 431 (DEC-248 HRS-5; no new crate, version or feature): the same import `wevtapi.dll`
for `perfy.exe` (the window and `perfy report --hardware`), through `perfy_win::systemlog::newest_with_text`, which
reads the newest Application-log event of the provider `PerfyBroker` with event ID 4, written by the running broker
service's process, and its data string (the broker's Super I/O chip IDs line). The user's own process reads the local
event log service as the signed-in user, with a 2 s budget; nothing is written. `perfy.exe`'s import allow-list
names it (`xtask/src/hardening.rs`); it resolves its static imports from System32 only. The next gate report lists it
as a change of the UI's list (§1 rule 1).

Added on 2026-12-21 for item 266 (S-F13; no new crate or version; `user32.dll`, already imported by `perfy.exe`):
`Win32_System_StationsAndDesktops` (`GetProcessWindowStation`, `GetThreadDesktop`, `GetUserObjectInformationW`,
`UOI_FLAGS` and `UOI_NAME`; in the tests also `CreateWindowStationW`, `SetProcessWindowStation`,
`CloseWindowStation`, `CreateDesktopW`, `SetThreadDesktop` and `CloseDesktop`) for `perfy_win::dialog::interactive`;
`MessageBoxW` from the feature `Win32_UI_WindowsAndMessaging`, compiled before, for `perfy_win::dialog::error_box`;
`RegisterRawInputDevices` (in the tests also `GetRegisteredRawInputDevices`) from `Win32_UI_Input`, compiled before
as a part of `Win32_UI_Input_KeyboardAndMouse`, for `perfy_win::dialog::stop_raw_input`: the box `perfy.exe` shows
when its window cannot start or stops ([../design/ui.md](../design/ui.md) §1.3). Only `perfy.exe` calls them; no
import list changes. Added on 2026-12-22 for the same box (no new crate, version or feature): `GetSystemMetrics`
with `SM_REMOTESESSION` from `Win32_UI_WindowsAndMessaging` (`user32.dll`, already imported by `perfy.exe`) for
`perfy_win::session::is_remote_session`.

Also added, each with its code (no new crate or version; every function is in a DLL on the import allow-list of the
binaries that call it):

- `Win32_System_EventLog` (2026-10-04, M3b.6): `ReportEventW`, `advapi32.dll`; the `Evt*` functions above since item
  409.
- `Win32_System_Diagnostics_Etw` (2026-10-04, M8.2): `ControlTraceW`, `advapi32.dll` (`perfy_win::etw`, the stop of
  the PresentMon session).
- `Win32_Storage_Packaging_Appx` (2026-10-14, X3D-REVIEW M1): `GetPackageFullName` and `GetPackagesByPackageFamily`,
  `kernel32.dll` (`perfy_win::gamestore`, `perfy_win::package`).
- `Win32_UI_Shell` (2026-11-10, 211c): `ShellExecuteExW`, `shell32.dll` (`perfy_win::helper::start_elevated` and
  `open_url`, called by the window only).
- `Win32_Devices_Display` (2026-11-12, item 223): `GetDisplayConfigBufferSizes`, `QueryDisplayConfig` and
  `DisplayConfigGetDeviceInfo`, `user32.dll` (`perfy_win::display`).
- `Win32_Graphics_Gdi`, compiled since M4a.1, also serves `MonitorFromWindow`, `MonitorFromPoint`, `GetMonitorInfoW`
  and `EnumDisplayMonitors`, `user32.dll` (`perfy_win::display` since item 406, `perfy_win::workarea`).

Every feature enabled in `crates/perfy-win/Cargo.toml`, the only crate that declares `windows-sys` (51 at 0.3.485):
`Wdk_Graphics_Direct3D`, `Wdk_System_SystemInformation`, `Wdk_System_SystemServices`,
`Win32_Devices_DeviceAndDriverInstallation`, `Win32_Devices_Display`, `Win32_Devices_HumanInterfaceDevice`,
`Win32_Devices_Properties`, `Win32_Foundation`, `Win32_Globalization`, `Win32_Graphics_Gdi`,
`Win32_NetworkManagement_IpHelper`, `Win32_NetworkManagement_Ndis`, `Win32_NetworkManagement_NetManagement`,
`Win32_NetworkManagement_WiFi`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_Security_Cryptography`,
`Win32_Security_Cryptography_Catalog`, `Win32_Security_Cryptography_Sip`, `Win32_Security_WinTrust`,
`Win32_Storage_FileSystem`, `Win32_Storage_Packaging_Appx`, `Win32_System_ApplicationInstallationAndServicing`,
`Win32_System_Com`, `Win32_System_Console`, `Win32_System_Diagnostics_Debug`, `Win32_System_Diagnostics_Etw`,
`Win32_System_Diagnostics_ProcessSnapshotting`, `Win32_System_EventLog`, `Win32_System_IO`, `Win32_System_Ioctl`,
`Win32_System_JobObjects`, `Win32_System_Kernel`, `Win32_System_LibraryLoader`, `Win32_System_Performance`,
`Win32_System_Pipes`, `Win32_System_Power`, `Win32_System_ProcessStatus`, `Win32_System_Recovery`,
`Win32_System_Registry`, `Win32_System_RemoteDesktop`, `Win32_System_RestartManager`, `Win32_System_Services`,
`Win32_System_StationsAndDesktops`, `Win32_System_SystemInformation`, `Win32_System_Threading`, `Win32_System_Time`,
`Win32_System_WindowsProgramming`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_Shell`,
`Win32_UI_WindowsAndMessaging`.

The custom-action DLL (`perfy_setup`) uses these features through `perfy-win` and adds none.

Feature names that are easy to miss: D3DKMT functions are under `Wdk_Graphics_Direct3D`; `NtQuerySystemInformation`
under `Wdk_System_SystemInformation`; `SYSTEM_PROCESS_INFORMATION`, `SYSTEM_THREAD_INFORMATION` and
`QueryProcessCycleTime` under `Win32_System_WindowsProgramming`; the EMI IOCTLs and power notifications under
`Win32_System_Power`; `DEVPKEY_PciDevice_CurrentLinkSpeed` and `CurrentLinkWidth` only under
`Win32_NetworkManagement_WiFi`; the catalog signature functions under `Win32_Security_Cryptography_Catalog`.

Not in `windows-sys` 0.61.2: `SYSTEM_MEMORY_LIST_INFORMATION` (class 80), `SystemProcessIdInformation` (class 88), the
full `SYSTEM_PROCESS_INFORMATION` and `SYSTEM_THREAD_INFORMATION` layouts, and COM method bindings. `perfy-win` holds
hand-written, OS-build-allow-listed definitions for these; sources reachable only through COM get minimal hand-written
vtables (for example `IPropertyStore`) or a non-COM alternative, decided in M0b.

## 3. Certification with cargo-vet

### 3.1 Setup

- Tool: cargo-vet 0.10.3 (2026-10-22; 0.10.2 until 2026-11-19), required for `trusted-publisher` entries (install and hash in
  [tools.md](tools.md)).
- Platform filter (DEC-08): `.cargo/config.toml` sets `[build] target = "x86_64-pc-windows-msvc"` (present since
  M0.2). `cargo metadata` does not apply `[build] target`, so cargo-vet alone sees every platform (cargo-vet issues
  #579 and #652); at M5.0.2, with the UI stack, 0.10.2 asked for 339 crates, wayland, x11, atspi and wasm ones
  included. The gate therefore runs `cargo vet --locked --frozen
  --cargo-arg=--filter-platform=x86_64-pc-windows-msvc` (`xtask/src/check.rs`), which gives 146 third-party crates
  instead of the 341 in `Cargo.lock`. Build output is under `target/x86_64-pc-windows-msvc/`.
- The filtered `cargo metadata` graph still unifies features across platforms: `android-activity` (Android only)
  enables `cc`'s `parallel` feature, so cargo-vet sees `jobserver` and `getrandom` under `cc` although no
  Windows build compiles them (`cargo tree`, which the graph test uses, resolves features per target). Thirteen
  crates of the cargo-vet graph are in this situation (§10.8); they are certified like the others.
- M0.6: `cargo vet init`, then `cargo vet import` for `mozilla`, `google`, `bytecode-alliance`, `isrg`,
  `embark-studios` and `zcash`; `supply-chain/` (including `imports.lock`) is committed. The M0.2 lockfile holds no
  third-party crate, so `init` creates no exemption.
- Per-commit gate (V1): `cargo vet --locked --frozen` with the platform filter (offline) plus the recorded-count check
  (§10.1), when the change touches a manifest, the workspace configuration or `xtask`, and always with
  `cargo xtask check --full` (§6). Imports are refreshed only by `cargo vet` without `--frozen`, at sub-milestone ends
  and gates; the `imports.lock` diff is reviewed.

### 3.2 Criteria

| What | Minimum criterion |
|---|---|
| Crate linked into a shipped binary (`perfy-collector`, `perfy-broker`, `perfy-agent`, `perfy`, installer custom action) | `safe-to-deploy` |
| Build script, proc-macro or build-dependency anywhere in the workspace, UI and dev trees included | `safe-to-deploy` |
| Dev-dependency that runs no code at build time | `safe-to-run` (cargo-vet default) |
| First-party workspace crate (`publish = false`) | not audited by cargo-vet; reviewed at the gates |

### 3.3 Certification order

1. **Imported audit**: pin the newest version that an imported audit covers, when no advisory applies
   (`cargo update -p <crate> --precise <version>`). On 2026-10-03 this gives `smallvec` 1.15.2 and `pkg-config` 0.3.32;
   newer versions exist.
2. **Own trusted entry** (§3.4). cargo-vet never imports peers' `[[trusted]]` entries; they only feed
   `cargo vet suggest` (resolver comment "We never import trusted entries"). The trust Mozilla and Bytecode Alliance
   place in kennykerr therefore does not cover `windows-sys` for Perfy.
3. **Own audit** (§3.5), recorded in `supply-chain/audits.toml`.
4. **Exemption**, only within §3.6.

### 3.4 Own trusted entries

Named publisher trust with an expiry was approved during planning (DEC-58). Each entry carries a `notes`
rationale and an end date no more than 12 months after its creation, and is re-approved at every gate.

| Publisher | Identity | Crates | Scope | Criterion | Rationale |
|---|---|---|---|---|---|
| kennykerr | `user-id = 64539` | `windows-sys`, `windows-link` (all binaries); since M5.0.2 for the UI tree only: `windows`, `windows-core`, `windows-collections`, `windows-future`, `windows-numerics`, `windows-result`, `windows-strings`, `windows-threading`, `windows-implement`, `windows-interface`, `windows-targets`, `windows_x86_64_msvc` (also covering `windows-sys` 0.52.0, and 0.60.2 until item 349) | all binaries (windows-sys, windows-link); UI only (the rest) | safe-to-deploy | Microsoft's generated Windows bindings; the UI reaches the `windows` crate through `accesskit_windows` (UI Automation). Every version in the lockfile was published by kennykerr (crates.io API, 2026-10-04) |
| rust-lang/cc-rs | `trusted-publisher = "github:rust-lang/cc-rs"` | `cc`, `find-msvc-tools` | build time (`libsqlite3-sys`, broker shim) | safe-to-deploy | releases since `cc` 1.3.0 (2026-07-18) are published only through crates.io Trusted Publishing from that repository, so no user publisher exists |
| dtolnay | `user-id = 3618` | `proc-macro2` 1.0.107, `quote` 1.0.47, `syn` 2.0.119 and 3.0.9, `unicode-ident` 1.0.27, `thiserror` and `thiserror-impl` 2.0.21 (entries written M5.0.2, versions of item 349; the `serde` crates, also his, are certified by imported audits) | UI and dev only | safe-to-deploy | proc-macro stack of the UI tree |
| rerunio | `user-id = 197939` (login `rerunio`, name Rerun; co-owner with emilk of every egui crate, sole owner of `kittest`; crates.io owners API, 2026-10-04) | `eframe`, `egui`, `egui-winit`, `egui_glow`, `egui_plot`, `egui_kittest`, `emath`, `ecolor`, `epaint`, `epaint_default_fonts`, `kittest` (entries written M5.0.2; every locked version was published by rerunio; item 352: the egui crates 0.37.0 of 2026-10-15, `egui_plot` 0.38.0 of 2026-10-19 and `kittest` 0.5.0 of 2026-10-05 too, crates.io API 2026-11-19) | UI and dev only | safe-to-deploy | egui release account; no registry audits any egui crate |

All entries end on 2027-09-30. cargo-vet 0.10.2 accepted the entries in the commit that brings their crates in.

### 3.5 Own audits

| Crate | Version | Kind | Criterion | Content | Redone when |
|---|---|---|---|---|---|
| `bitflags` | 2.11.1 → 2.13.2 | delta | safe-to-deploy | done 2026-10-04 (M5.0.1): `egui` 0.36.2 requires `^2.13` (crates.io dependency list), and the collector links the same version through `rusqlite`. No registry audits a 2.12 or 2.13 release (`cargo vet suggest`, imports refreshed 2026-10-04). Every changed file read (641 lines added, 92 removed, 12 files): new declarative macros for the `#[bitflags(flag_name = ...)]` attribute, `Flags::all_named()`, `iter_equal_names()`, lint allow-lists moved; no `unsafe`, build script, proc-macro, dependency or I/O added. A change to the collector's tree: `security-review` of the diff before the collector next runs elevated or as a service, listed in the next gate report | any version change |
| `rusqlite` | 0.40.2 | full | safe-to-deploy | done 2026-10-03 (M1a.12): the 7.6k non-test lines compiled with `default-features = false, features = ["bundled"]` (70 unsafe blocks, 22 unsafe fns, 4 Send/Sync impls, 1 callback; 263 `unsafe {` in the whole crate, tests included). Condition: `Connection::column_metadata` (use-after-free from safe code: it returns pointers SQLite frees on a schema change) and four other methods are banned in `clippy.toml` | any version change, any added feature |
| `libsqlite3-sys` | 0.38.2 | full | safe-to-deploy | done 2026-10-03 (M1a.12): Rust code, build script (writes only `OUT_DIR`, starts only cl.exe and lib.exe through `cc`, no network) and bindings (the 64 functions rusqlite uses and 494 constants match `sqlite3.h`); `sqlite3.c` and `sqlite3.h` by provenance (§7). Conditions: `LIBSQLITE3_SYS_USE_PKG_CONFIG` and `LIBSQLITE3_FLAGS` pinned (§8) | any version change, with §7 |
| `rusqlite` | 0.40.2 → 0.41.1 | delta | safe-to-deploy | done 2026-11-19 (item 351): every changed non-test line of the 22 changed files compiled with `default-features = false, features = ["bundled"]` (+840/-498 lines with tests) and `Cargo.toml`. Mostly the move to edition 2024 (unsafe blocks inside unsafe fns: 79 to 115 in those files, cfg-gated items included; `&raw mut` out-pointers) and `modern_sqlite` gates dropped for the new minimum SQLite 3.45.3. New: column and value text or blob reads return an empty slice for a length ≤ 0; owned values bound without a copy, empty blobs through `sqlite3_bind_zeroblob64`; `column_names` returns an iterator; `RowIndex`, `BindIndex` and `Name` require `Copy`; `pragma_query_one`; `file_control` (safe, typed opcodes, argument types match `sqlite3.h`); unsafe `set_clientdata` and `get_clientdata`. `busy_handler` now stores a boxed closure as client data after installing it, so an allocation failure in `sqlite3_set_clientdata` frees a handler that stays installed (use-after-free on OOM). No build script, proc-macro, dependency or I/O added; Send/Sync impls unchanged. Conditions: `clippy.toml` adds `file_control` (can re-enable memory-mapped I/O, which the store pins off), `set_clientdata` and `get_clientdata` to the bans; `busy_handler` stays banned (Perfy uses `busy_timeout`) | any version change, any added feature |
| `libsqlite3-sys` | 0.38.2 → 0.39.1 | delta | safe-to-deploy | done 2026-11-19 (item 351): whole build script read again (bundled path unchanged except that `SQLITE_ENABLE_MEMORY_MANAGEMENT` left the fixed defines, 18 remain; `LIBSQLITE3_FLAGS` still comes after them; SQLCipher moved to the optional `sqlcipher-src`, off), `src/lib.rs` unchanged, `src/error.rs` import order. Bundled SQLite 3.54.1 byte-identical to sqlite.org (§7). Bindings: the 85 `sqlite3_*` functions named in the compiled rusqlite files match `sqlite3.h` 3.54.1 in argument count and types, and 509 of 512 integer constants equal the header (the other 3 are aliases), checked mechanically. Conditions unchanged (§8) | any version change, with §7 |
| `amd-adlx` | `0.1.0@git:6c16577f11aff8e8f9f349ee4dc725a8a681b51c` | full | safe-to-deploy | done 2026-10-04 (M4a.0): all 4,425 Rust lines (16 files), manifest, licence and README of `Samples/rust/amd-adlx`. No build script, proc-macro, dependency or feature. 96 `repr(C)` vtable and interface structs, checked mechanically against the C vtables of the SDK headers of the same commit (scratch copy, not committed): 94 match in method order and argument count, 2 display interfaces are absent from the public headers and unused. 921 `unsafe` tokens: 918 fn-pointer types, 2 unsafe blocks and 1 unsafe fn, all in the helper loader (bare-name `LoadLibraryW`, `GetProcAddress`, `FreeLibrary`; no other powerful import). Conditions: `AdlxHelper` never referenced (licence step); interfaces past `IADLXGPUMetrics`/`IADLXGPUMetricsSupport` used only after `QueryInterface` returned them; agent only (graph test). cargo-vet treats a git package as first-party unless `[policy.amd-adlx] audit-as-crates-io = true` (set), which makes this audit required | every SHA change |
| UI-tree build-time crates not covered by an import or a trusted entry (M5.0.2, 2026-10-04; scope and findings in each `notes` field of `supply-chain/audits.toml`, working notes not committed) | see below | full or delta | safe-to-deploy | build scripts, proc-macros and build-dependencies reviewed completely; the runtime code compiled for `x86_64-pc-windows-msvc` with the resolved features reviewed for unsafe code and powerful imports (the `rusqlite` precedent); code for other platforms out of scope and named as such | any version change |
| `winit` | 0.30.13 | full (Windows code) | safe-to-deploy with conditions | about 440 unsafe lines of Win32 FFI. Findings: the OLE drop target uses the storage medium a drag source returns without checking its type and frees it with `DragFinish` (memory corruption from a malicious drag source on the same desktop at the same or a higher integrity level), `QueryInterface` aborts; the registered message `Winit::ExecMsg` calls a pointer taken from `WPARAM` (same-desktop senders at the same or a higher integrity level); `uxtheme.dll` loaded by bare name; `Icon::from_rgba` size check can overflow in u32. Conditions applied by Perfy: drag and drop off (`crates/perfy/src/ui/mod.rs`, tested), no icon from a path, no `msg_hook`, no `DeviceEvents::Always`, DLL search restricted to System32 before the window, install under Program Files (re-verified with eframe 0.37.0 and egui-winit 0.37.0, item 352). Not fixed upstream yet: report to winit is a follow-up | any version change |
| `ahash` | 0.8.12 | full | safe-to-deploy | features `no-rng`, `std`; build script reads `CARGO_CFG_TARGET_ARCH` and runs `rustc --version` through `version_check`; 3 SIMD unsafe blocks compiled (AES-NI paths are not: the build target, x86-64-v2 since DEC-195, has no `aes`); fixed hash keys, weak HashDoS resistance, acceptable for UI-internal maps | any version change |
| `parking_lot_core` | 0.9.12 | full (Windows backend) | safe-to-deploy | keyed events and WaitOnAddress resolved with `GetModuleHandleA` and `GetProcAddress` (no library loading); about 85 unsafe uses reviewed | any version change |
| `unicode-general-category` | 1.1.0 | full | safe-to-deploy | build script writes only `OUT_DIR/category.rs` from bundled data tables; no unsafe | any version change |
| `getrandom` | 0.3.4 | full (Windows backend) | safe-to-deploy | in the cargo-vet graph only (through `jobserver`, §3.1); `ProcessPrng` through raw-dylib; build script runs `$RUSTC -vV` | any version change |
| `jobserver` | 0.1.34 | full (Windows code) | safe-to-deploy | in the cargo-vet graph only (`cc`'s `parallel` feature, §3.1); named semaphores, reads `CARGO_MAKEFLAGS`/`MAKEFLAGS`/`MFLAGS`, spawns nothing | any version change |
| `bytemuck_derive` | 1.9.3 → 1.10.2 | delta | safe-to-deploy | proc-macro; enum support for `NoUninit` with a const padding assertion; token generation only | any version change |
| `litrs` | 0.4.1 → 1.0.0 | delta | safe-to-deploy | build-time (through `document-features`); literal parsing, no unsafe, no I/O | any version change |
| `log` | 0.4.29 → 0.4.33 | delta | safe-to-deploy | build-time (through `gl_generator`) and UI runtime; key type change, no unsafe change | any version change |
| GL build chain: `glutin` 0.32.3, `glutin-winit` 0.5.0, `glutin_egl_sys` 0.7.1, `glutin_wgl_sys` 0.6.1, `khronos_api` 3.1.0, `gl_generator` 0.14.0, `xml-rs` 0.8.29 | see entries | full | safe-to-deploy | `glutin` (with conditions): about 160 unsafe blocks of WGL/EGL FFI; `opengl32.dll` loaded by bare name with `LoadLibraryW` (System32 only after Perfy's `SetDefaultDllDirectories`) or from the path in `GLUTIN_WGL_OPENGL_DLL`; the EGL fallback loads `libEGL.dll`, then `atioglxx.dll`, with `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` (application directory included); driver-trust gaps (unclamped `set_len` after `wglChoosePixelFormatARB`, no NULL check on extension strings). Conditions applied: `perfy ui` refuses to start while `GLUTIN_WGL_OPENGL_DLL` is set (tested), System32-only DLL search, `/DEPENDENTLOADFLAG:0x800`, admin-only install directory (re-verified with eframe 0.37.0, item 352: a third context attempt, a compatibility profile, through the same display; no other library loaded). The `_sys` crates generate bindings into `OUT_DIR` from the bundled Khronos XML (`khronos_api`: 64 XML and 2 IDL text files, no binaries) with `gl_generator` and `xml-rs` (`forbid(unsafe_code)`, no external entities); `glutin_wgl_sys` adds the static `opengl32` import. `libloading` 0.8.9 (runtime, UI) was audited in the same pass instead of exempted | any version change |
| `log` | 0.4.33 → 0.4.34 | delta | safe-to-deploy | done 2026-11-19 (item 352): the egui 0.37 crates require `^0.4.34`, the lowest version taken (0.4.35 is published through Trusted Publishing from `github:rust-lang/log`, not a Perfy trusted publisher); a new `alloc` feature (enabled by `std`) now gates `set_boxed_logger` and `impl Log for Box<T>`, bodies unchanged; no unsafe change, dependency, build script or I/O | any version change |
| `smallvec` | 1.15.2 → 1.16.0 | delta | safe-to-deploy | done 2026-11-19 (item 352): `egui` and `epaint` 0.37 require `^1.16`, and the collector links the same version through `rusqlite`. 1.16.0 (2026-09-01, published by jdm) is the lowest accepted version; no registry audits a 1.16 release. Both versions formatted with the same rustfmt and compared: only the nightly-only `debugger_visualizer` feature removed (crate attribute, natvis reference, two dev-dependencies) and `use` declarations grouped; no code, `unsafe`, dependency or build change. Later 1.16.x add unsafe code in `push` and `retain`, and 1.16.4 and 1.16.5 come from a new owner (`alejandro-vaz`, the repository moved to `github.com/smallvec/smallvec`): not taken. A change to the collector's tree: `security-review` of the diff before the collector next runs elevated or as a service, listed in the next gate report | any version change |
| Item 349 delta audits (2026-11-19; findings in each `notes` field of `supply-chain/audits.toml`) | see below | delta | safe-to-deploy; safe-to-run for the dev-only `memchr`, `serde_spanned`, `toml_datetime` | every changed file read; each delta at most 331 changed lines (`.cargo_vcs_info.json`, `Cargo.toml.orig` and bundled `Cargo.lock` files not counted). No import covers any release between the audited ones (the six registries' `audits.toml` fetched and indexed on 2026-11-19) | any version change |
| `arrayvec` | 0.7.6 → 0.7.8 | delta | safe-to-deploy | UI runtime (`kurbo`, `polycool`): a safe `spare_capacity_mut` (bounds-checked slice); `extend` forgets a counted zero-sized element instead of dropping it (double-drop fix); 16-bit length type on 16-bit targets; no other unsafe change | any version change |
| `autocfg` | 1.5.0 → 1.5.1 | delta | safe-to-deploy | build time: test refactor only (the shell-script wrapper replaced by the test binary) | any version change |
| `bytemuck_derive` | 1.10.2 → 1.12.1 | delta | safe-to-deploy | proc-macro: `syn` 3 (trusted dtolnay); `derive(NoUninit)` follows the `Pod` rules for generic `repr(transparent)` and `repr(packed(1))` types, fields still asserted; `where` clauses forwarded; token generation only | any version change |
| `cfg-if` | 1.0.4 → 1.0.5 | delta | safe-to-deploy | deprecation note in the documentation only | any version change |
| `font-types` | 0.12.5 → 0.12.7 | delta on the exempted 0.12.5 | safe-to-deploy | UI runtime: shortest-decimal `Display` of the fixed-point types (safe code); a new `TableDataRef` behind the `bytemuck` feature, which `read-fonts` enables, with one unsafe block (header cast after a length check in the only constructor, alignment 1 asserted at compile time, `AnyBitPattern` header): sound, and not called by `read-fonts` 0.41.0. Audited rather than covered by moving the exemption because of that block; 0.12.6 and 0.12.7 are published by dfrg (fontations), 0.12.5 by cmyr | any version change |
| `jobserver` | 0.1.34 → 0.1.35 | delta | safe-to-deploy | cargo-vet graph only (§3.1): library unchanged; the Windows dependency moves from `getrandom` 0.3 to 0.4 (0.4.3 certified by imported deltas from the own 0.3.4 audit: isrg 0.3.4 → 0.4.0 → 0.4.1, Bytecode Alliance → 0.4.2, Mozilla → 0.4.3; on Windows no dependency besides `cfg-if`, a build script that reads only `CARGO_CFG_SANITIZE`) | any version change |
| `litrs` | 1.0.0 → 1.0.1 | delta | safe-to-deploy | build time (`document-features`): literal-parsing fixes (a panic on a multi-byte suffix, an overflowing cast at 256 raw-string hashes, empty unicode escapes); no unsafe in the crate | any version change |
| `log` | 0.4.34 → 0.4.35 | delta | safe-to-deploy | no source change apart from a documentation attribute; the first release through Trusted Publishing from `github:rust-lang/log` | any version change |
| `memchr` | 2.7.5 → 2.8.3 | delta | safe-to-run | dev only: an out-of-bounds pointer computation in the packed-pair finder fixed (upstream issue 225); the raw x86-64 helpers become `unsafe fn`; an `unreachable_unchecked` length hint backed by `find_raw`'s contract; owned finder builders | any version change |
| `pin-project-lite` | 0.2.16 → 0.2.17 | delta | safe-to-deploy | UI runtime (`tracing`): macro bodies unchanged (documentation, lint settings, expected compiler output) | any version change |
| `serde_spanned`, `toml_datetime` | 1.1.1 → 1.1.2 | delta | safe-to-run | dev only: no source change (manifest include patterns, lint list, licence boilerplate) | any version change |
| `tracing-attributes` | 0.1.30 → 0.1.31 | delta | safe-to-deploy | proc-macro, cargo-vet graph only: constant-expression field names in `#[instrument]`; token generation only | any version change |
| `version_check` | 0.9.4 → 0.9.5 | delta | safe-to-deploy | build time (`ahash`): documentation and manifest normalisation; the `rustc --version` probe unchanged | any version change |

Imports do not suffice for SQLite: Mozilla's `rusqlite` and `libsqlite3-sys` audits are delta-only chains whose
baselines (0.27.0 and 0.25.2) are not imported and which end at 0.37.0 and 0.35.0; Google's audits of both are
`ub-risk` only (DEP-2). Still so on 2026-11-19 (item 351, the six registries' `audits.toml` read): the 0.41.1 and
0.39.1 updates are certified by own delta audits on top of the M1a.12 full audits.

### 3.6 Exemptions

- Allowed only for a crate that links solely into `perfy.exe` or is dev-only, **and** has no build script, is not a
  proc-macro and is not a build-dependency.
- Each exemption carries a written rationale in its `notes`.
- The graph test fails if an exempted or UI-only crate appears in the collector, broker or agent graph.
- SG0 checks that no exemption exists for a crate with a build script, a proc-macro or a build-dependency role.
- M5.0.2: 48 exemptions in `supply-chain/config.toml`, 45 UI runtime crates at safe-to-deploy and 3 dev-only crates
  (`toml`, `toml_parser`, `winnow`, through `egui_kittest`) at safe-to-run, none with a build script, proc-macro or
  build-dependency role (checked against `cargo metadata` targets and the build edges); 7 of them (`fax`, `glifo`,
  `quick-error`, `tiff`, `weezl`, `zune-core`, `zune-jpeg`) are not compiled for Windows. The list is §10.8.
- Item 352 (2026-11-19, egui 0.37): the exemptions of `accesskit`, `accesskit_consumer`, `accesskit_windows`,
  `accesskit_winit`, `glifo`, `vello_common` and `vello_cpu` moved to the versions egui 0.37 requires after a scan
  of each delta (no unsafe code added outside tests, no file, process, network, environment, registry or
  library-loading call, no build script or proc-macro); `unicode-properties` 0.1.5 (through `epaint` 0.37; no
  unsafe code, no dependency) is exempted; `hashbrown` 0.16.1 left the graph, its exemption kept as the root of
  Mozilla's imported delta audits to 0.17.1, which certify `hashbrown` 0.17.1. Still 48 exemptions, none with a
  build script, proc-macro or build-dependency role.
- Item 349 (2026-11-19, semver-compatible updates): the exemptions of `arboard` (3.7.0), `uuid` (1.29.0), `toml`
  (1.2.0), `toml_parser` (1.1.5) and `winnow` (1.0.5) moved after a scan of each delta (`arboard` and `toml_parser`
  read in full): no unsafe code added in the compiled feature set, no file, process, network, environment, registry
  or library-loading call, no build script or proc-macro; `uuid`'s new unsafe `NonNilUuid` constructors are behind
  its `v1` to `v8` features, which are off. `font-types` 0.12.7 adds an unsafe block under a feature Perfy enables,
  so its exemption stays at 0.12.5 as the root of an own delta audit (§3.5) instead of moving. The `web-time` 1.1.0
  exemption is removed: Mozilla's registry now holds a full safe-to-deploy audit of that version (§3.3 step 1;
  `cargo vet` without `--locked` reported the exemption as unnecessary). 48 exemption entries remain; two of them
  (`hashbrown` 0.16.1, `font-types` 0.12.5) are only roots of delta chains, so 46 crates of the graph rely on an
  exemption alone; none has a build script, proc-macro or build-dependency role.

### 3.7 Coverage

- M1a.12 (collector, 11 crates): imported audits cover `bitflags` 2.11.1, `smallvec` 1.15.2, `fallible-iterator`
  0.3.0, `fallible-streaming-iterator` 0.1.9, `shlex` 2.0.1, `pkg-config` 0.3.32 and `vcpkg` 0.2.15 (Mozilla, Google,
  Bytecode Alliance; all safe-to-deploy); `cc` 1.4.7 and `find-msvc-tools` 0.1.13 are covered by the
  `github:rust-lang/cc-rs` trusted-publisher entries (end 2027-09-30); `rusqlite` and `libsqlite3-sys` by own audits.
- Imported audits covered 7 of the 26 crates in the collector, broker and agent trees (counted while `pco` was still
  planned, DEP-2).
- Planning estimate (2026-10-03), UI tree of about 117 crates: imported audits cover 16; 31 can only be covered by
  own publisher trust; 24 need delta audits; 46 have no audit anywhere, including every egui, glutin, winit,
  accesskit, image and vello crate (DEP-4).
- M5.0.2 (2026-10-04), the 147 crates of the Windows cargo-vet graph (`Vetting Succeeded (98 fully audited, 1
  partially audited, 48 exempted)`): 41 by imported audits alone, 4 by imported audits plus an own delta audit
  (`bitflags`, `bytemuck_derive`, `litrs`, `log`), 38 by trusted entries (kennykerr 18, rerunio 11, dtolnay 7,
  `github:rust-lang/cc-rs` 2), 16 by own full audits (`rusqlite`, `libsqlite3-sys` and 14 UI-tree crates), 48 by
  exemptions. Of the 134 crates new at M5.0.2, every build script, proc-macro and build-dependency is certified
  safe-to-deploy without exemption.
- M4a.0 (2026-10-04), 148 crates (`Vetting Succeeded (99 fully audited, 1 partially audited, 48 exempted)`): the
  git package `amd-adlx` by its own full audit; checked to fail (`missing ["safe-to-deploy"]`) when the audit names
  another revision.
- Item 352 (2026-11-19), egui 0.37: still 148 crates and `Vetting Succeeded (99 fully audited, 1 partially audited,
  48 exempted)`; the egui crates by the rerunio entries (publishers recorded in `imports.lock`), `log` and
  `smallvec` by imported audits plus own delta audits, the rest of the changed crates by exemptions (§3.6).
- Item 349 (2026-11-19), semver-compatible updates: 146 crates, `Vetting Succeeded (98 fully audited, 2 partially
  audited, 46 exempted)`. `windows-sys` 0.60.2, `windows-targets` 0.53.5 and `windows_x86_64_msvc` 0.53.1 left the
  graph (`arboard` 3.7.0 accepts `windows-sys` 0.61.2); `getrandom` 0.4.3 entered it through `jobserver` 0.1.35
  (cargo-vet graph only). Certified by imported audits: `pkg-config` 0.3.34, `tracing-core` 0.1.36, `getrandom`
  0.4.3 (deltas from the own 0.3.4 audit) and `web-time` 1.1.0 (instead of its exemption); by the dtolnay entries:
  `proc-macro2` 1.0.107, `syn` 3.0.9, `thiserror` and `thiserror-impl` 2.0.21, `unicode-ident` 1.0.27 (publisher
  recorded in `imports.lock`); 14 crates by own delta audits (§3.5); 5 by moved exemptions (§3.6). `imports.lock`
  keeps the publisher records of the three crates that left the graph (`cargo vet prune` not run).

## 4. cargo-deny configuration (`deny.toml`)

Written at M0.6 for cargo-deny 0.20.2. V1 runs `cargo deny --frozen check`; `cargo deny fetch` runs at each
sub-milestone end and before each gate.

| Section | Setting | Value | Reason |
|---|---|---|---|
| `[graph]` | `targets` | `["x86_64-pc-windows-msvc"]` | same platform filter as cargo-vet |
| `[graph]` | `all-features` | `true` | feature-gated code (`rmsdk`, `failpoints`) is checked too; builds never use `--all-features` |
| `[licenses]` | `allow` | `MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `MPL-2.0` | permissive only; anything else fails, the GPL, AGPL and LGPL families included |
| `[licenses]` | `exceptions` | `clipboard-win` 5.4.3 and `error-code` 3.4.0: `BSL-1.0`; `epaint_default_fonts` 0.37.0 (0.36.2 until item 352): `OFL-1.1` and `Ubuntu-font-1.0` (written M5.0.2, exact versions) | crate-scoped (decision DEC-59); their texts are in `THIRD-PARTY-NOTICES.txt`, which the package installs and About opens (SG6-12, [publishing.md](../dev/publishing.md)) |
| `[licenses]` | `confidence-threshold`, `unused-allowed-license` | `0.93`, `allow` | licence texts are matched strictly; an allowed licence no crate uses is no finding |
| `[licenses.private]` | `ignore` | `true` | the first-party members (`publish = false`) are Perfy itself, GPL-3.0-or-later (DEC-155, `LICENSE`); the allow-list above stays a list of third-party licences, so a GPL dependency still fails |
| `[bans]` | `allow` | exactly the crates of §10 | true allow-list: any other crate fails |
| `[bans]` | `deny` | networking crates (`reqwest`, `hyper`, `ureq`, `isahc`, `curl`, `curl-sys`, `native-tls`, `rustls`, `tungstenite`, `tokio`, `mio`, `socket2`, `h2`, `openssl`, `openssl-sys`), `duckdb`, `bincode`, each with its reason (§10.7) | explicit, although the allow-list already excludes them |
| `[bans]` | `multiple-versions` | `warn` | the UI tree carries `windows-sys` 0.52 and 0.61 (and 0.60 until item 349) |
| `[bans]` | `wildcards`, `allow-wildcard-paths` | `deny`, `true` | no `*` requirements; the first-party path dependencies carry no version |
| `[bans.build]` | `allow-build-scripts` | the first-party `perfy-collector`, `perfy-broker`, `perfy-agent`, `perfy` and `perfy-probe`; `libsqlite3-sys`; the 17 UI-tree build scripts: `ahash`, `glutin`, `glutin-winit`, `glutin_egl_sys`, `glutin_wgl_sys`, `khronos_api`, `num-traits`, `parking_lot_core`, `proc-macro2`, `quote`, `serde`, `serde_core`, `thiserror`, `unicode-general-category`, `windows_x86_64_msvc` 0.52.6, `winit`, `zerocopy` (each third-party crate at its exact version; 18 until item 349, when `windows_x86_64_msvc` 0.53.1 left the graph) | build-time code allow-list |
| `[bans.build]` | `executables` | `deny` | no binary blobs |
| `[bans.build]` | `include-archives` | `true`, with checksum bypasses only for the `windows_x86_64_msvc` import libraries (UI only): `lib/windows.0.52.0.lib` (SHA-256 24d8cbc4...efde0), and `lib/windows.0.53.0.lib` (34b8a864...bb285) until item 349, checked at M5.0.2 to hold only x86-64 short import members and import-descriptor objects (sections `.idata$2`-`$6` and `.debug$S`, no code section) | prebuilt `.lib` files are accepted only there |
| `[advisories]` | `yanked` | `deny` | |
| `[advisories]` | `unmaintained` | `all` | |
| `[advisories]` | `maximum-db-staleness` | `P30D` | a local advisory database older than 30 days fails the check |
| `[sources]` | `unknown-registry`, `allow-registry` | `deny`, the crates.io index | crates.io only |
| `[sources]` | `unknown-git` | `deny` | |
| `[sources]` | `allow-git` | the ADLX repository `https://github.com/GPUOpen-LibrariesAndSDKs/ADLX` only (written M4a.0), or the soft-fork URL if `amd-adlx` is ever forked (mirror and work branches, fork objectives written as tests; VR-14) | |

An advisory that cannot be fixed is accepted in writing in a gate report before any `ignore` entry is added.

Behaviour of cargo-deny 0.20.2 that the file relies on:

- `wildcards = "deny"` also reports path dependencies without a version; `allow-wildcard-paths = true` accepts them for
  unpublished crates (the workspace sets `publish = false`). `amd-adlx` carries `version = "=0.1.0"` next to `git` and
  `rev` (M4a.0).
- The workspace members appear in `[bans] allow`, and the first-party crates with a build script in
  `allow-build-scripts`.
- Licence fields written as `MIT/Apache-2.0` (for example `fallible-iterator` 0.3.0 and `vcpkg` 0.2.15) are read as
  `MIT OR Apache-2.0` (no `clarify` entry).

## 5. Cooldown

- No crate version younger than 14 days enters `Cargo.lock`, direct or transitive, new or updated, unless it fixes a
  RustSec advisory (DEC-61).
- The age is the crates.io publication date (`created_at` from the crates.io API, queried with a generic User-Agent,
  V8), checked during the audit and recorded in §10 (Published column).
- Each gate checks that no `Cargo.lock` version is younger than 14 days unless it fixes an advisory.
- Since Rust 1.100 (DEC-244, 2026-11-19), `.cargo/config.toml` also sets `[registry] global-min-publish-age = "14 days"`
  (RFC 3923, stable in Cargo 1.100): `cargo update`, `--precise` included, resolves no version younger than 14 days.
  A version that fixes a RustSec advisory is let in with `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow` for that one
  command. A `--locked` build does not check ages again, so the gate-time check above stays. The xtask test
  `resolution_keeps_the_14_day_cooldown` fails if the setting is removed.
- Example: `cc` 1.6.0 and `insta` 1.49.0 were published on 2026-10-03; `cc` 1.6.0 cannot enter before 2026-10-17.
- M5.0.2 (UI onboarding, checked 2026-10-04 against the crates.io API for all 348 third-party `Cargo.lock` entries,
  every platform; cut-off 2026-09-20): pinned below the newest release for the cooldown: `font-types` 0.12.5 (0.12.6
  of 2026-10-03), `thiserror` and `thiserror-impl` 2.0.20 (2.0.21 of 2026-09-23), `uuid` 1.26.1 (1.27.0 of
  2026-10-02), and, outside the Windows graph, `async-recursion` 1.1.1, `calloop` 0.14.4, `libc` 0.2.189,
  `libredox` 0.1.24, `siphasher` 1.0.3, `wasm-bindgen` 0.2.128 with its macro crates, `js-sys` and `web-sys`
  0.3.105, `wasm-bindgen-futures` 0.4.78 (which also drops `tokio` from `Cargo.lock`). No pinned-away release fixes
  a RustSec advisory (`cargo deny check advisories` clean on the fetched database). Pinned to the newest version an
  imported audit covers (§3.3 step 1): `cfg-if` 1.0.4, `serde`, `serde_core` and `serde_derive` 1.0.228,
  `proc-macro2` 1.0.106, `unicode-ident` 1.0.18, `version_check` 0.9.4, `autocfg` 1.5.0, `arrayvec` 0.7.6,
  `pin-project-lite` 0.2.16, `either` 1.16.0, `half` 2.5.0, `crc32fast` 1.4.2, `flate2` 1.1.5 (which drops
  `miniz_oxide` 0.9 and `zlib-rs`), `simd-adler32` 0.3.7, `zerocopy` and `zerocopy-derive` 0.8.27, `tracing` 0.1.41,
  `tracing-core` 0.1.34, `tracing-attributes` 0.1.30, `memchr` 2.7.5. Pinned to the lowest version the dependents
  accept, to keep own delta audits small: `bytemuck_derive` 1.10.2, `log` 0.4.33, `jobserver` 0.1.34 (0.1.35 would
  add `getrandom` 0.4).
- Item 352 (2026-11-19, egui 0.37; cut-off 2026-11-05, every version checked against the crates.io API): `eframe`,
  `egui`, `egui-winit`, `egui_glow`, `egui_kittest`, `emath`, `ecolor`, `epaint`, `epaint_default_fonts` 0.37.0
  (2026-10-15), `egui_plot` 0.38.0 (2026-10-19), `kittest` 0.5.0 (2026-10-05), `accesskit` 0.25.2,
  `accesskit_consumer` 0.39.2, `accesskit_windows` 0.35.2, `accesskit_winit` 0.34.2 (2026-10-25),
  `unicode-properties` 0.1.5 (2026-10-31), `vello_common` and `vello_cpu` 0.2.0 and `glifo` 0.3.0 (2026-08-07;
  newer releases exist, `epaint` 0.37 requires `vello_cpu` ^0.2.0). Pinned to the lowest version the dependents
  accept, to keep own delta audits small: `smallvec` 1.16.0 (1.16.6 of 2026-11-18 is too young) and `log` 0.4.34.
- Item 349 (2026-11-19, the remaining semver-compatible updates; cut-off 2026-11-05, applied by the resolver,
  DEC-244; dates in §10.4 and §10.8). Updated to the newest release past the cooldown: `arboard` 3.7.0, `arrayvec`
  0.7.8, `autocfg` 1.5.1, `bytemuck_derive` 1.12.1, `cfg-if` 1.0.5, `font-types` 0.12.7, `jobserver` 0.1.35, `litrs`
  1.0.1, `log` 0.4.35, `memchr` 2.8.3, `pkg-config` 0.3.34, `proc-macro2` 1.0.107, `serde_spanned` 1.1.2, `syn`
  3.0.9, `thiserror` and `thiserror-impl` 2.0.21, `toml` 1.2.0, `toml_datetime` 1.1.2, `toml_parser` 1.1.5,
  `tracing-attributes` 0.1.31, `tracing-core` 0.1.36, `unicode-ident` 1.0.27, `uuid` 1.29.0, `version_check` 0.9.5,
  `winnow` 1.0.5; `getrandom` 0.4.3 added. Newer releases the resolver kept out as too young: `pin-project-lite`
  0.2.18, `serde_spanned` 1.1.3, `syn` 3.0.10, `toml` 1.2.1, `toml_datetime` 1.1.3, `uuid` 1.29.1 to 1.29.3.
  Pinned to the newest version an imported audit covers (§3.3 step 1), because no import covers a later release and
  the delta to the newest compatible one exceeds what an own delta audit reads (about 400 changed lines; sizes from
  `cargo vet suggest`): `serde`, `serde_core` and `serde_derive` 1.0.228 (they move as a set through exact
  requirements; `serde_derive` 1.0.229: 555 lines), `either` 1.16.0 (1.19.0: 564), `simd-adler32` 0.3.7 (0.3.10:
  500), `half` 2.5.0 (2.7.1: 590; not compiled for Windows), `crc32fast` 1.4.2 (1.5.4: 1,648), `flate2` 1.1.5
  (1.1.10: 2,207; it would also add `miniz_oxide` 0.9.1 and `zlib-rs` 0.6.8, which no import covers at those
  versions), `zerocopy` and `zerocopy-derive` 0.8.27 (0.8.63: about 39,000 and 57,000), `tracing` 0.1.41 (0.1.44:
  about 62,000, mostly generated macro tests). Also kept: `smallvec` 1.16.0 (§3.5), and outside the Windows graph
  `wasm-bindgen` 0.2.128 with its macro crates, `js-sys` and `web-sys` 0.3.105 and `wasm-bindgen-futures` 0.4.78,
  which move as a set: `wasm-bindgen-futures` 0.4.80 would add `tokio`, banned in `deny.toml`, to `Cargo.lock`.
  The other crates outside the Windows graph moved to the newest compatible release past the cooldown.

## 6. Automated checks

| Check | When | Fails on |
|---|---|---|
| `cargo vet --locked --frozen --cargo-arg=--filter-platform=x86_64-pc-windows-msvc` | V1, manifest changes | a crate without certification |
| recorded vetted-crate count | V1, manifest changes | a count different from §10.1; catches a silent loss of the platform filter (issue #579) |
| `cargo deny --frozen check` | V1, manifest changes | a licence, ban, build-script, archive, source or advisory violation |
| graph test (from M0.3) | V1, code changes | a crate outside its package's allow-list in `cargo tree --locked --all-features` over normal and build edges (first-party crates included; a listed crate that is absent passes), so a proc-macro, an exempted or UI-only crate, or a third-party build script other than `libsqlite3-sys` in the collector, broker or agent tree; a test feature (`fault-battery`, `failpoints`, `test-dll`) enabled in a shipped tree |
| `AdlxHelper` reference check (inside the licence step, `xtask/src/adlxref.rs`) | every commit (V1) | any tracked `.rs` line naming it, comments included |
| environment-variable pin check | every commit (V1) | §8 |
| `xtask licence` | every commit (V1) | AMD SDK headers (for example `ICPUEx.h`, `ADLX*.h`), stray binaries (`*.exe`, `*.dll`, `*.sys`, `*.lib`, `*.msi` and others, by extension and by content, outside an allow-list), AMD copyright outside vendored MIT code, PawnIO modules without their LGPL text, a `THIRD-PARTY-NOTICES.txt` that differs from a fresh build of the package's notices (`xtask/src/notices.rs`) |
| `sqlite_build_is_pinned` test | V1 (nextest), changes that reach `perfy-store` | `sqlite_version()` or the full `PRAGMA compile_options` list differs from the golden file |
| `cargo xtask hardening` | every release exe, gates | an import or delay import outside the per-exe allow-list (System32 DLLs only; no VC runtime DLL since DEC-186); a missing GUARD_CF, CETCOMPAT, DYNAMIC_BASE, HIGH_ENTROPY_VA or NX flag; static imports not limited to System32 (`DependentLoadFlags` 0x800); a missing or wrong manifest or icon; test-double code in the image; elevated tests whose source fails the name check (`xtask/src/elevnames.rs`, DEC-169; a passing release test binary gets the name-check record that `cargo xtask stage` requires) |
| `cargo deny fetch`, `cargo vet` without `--frozen` | sub-milestone ends, gates | refresh only; the resulting diffs are reviewed |
| SQLite provenance (§7) | each `libsqlite3-sys` change, each gate | a byte difference with sqlite.org's amalgamation |
| gate review | SG0 to SG6 | trusted entries not re-approved, cooldown violations; SG6 re-vets every dependency |

V1 is the per-commit gate, `cargo xtask check`. "Manifest changes" are a changed manifest, workspace configuration or
`xtask`, "code changes" also any changed package (`xtask/src/gatescope.rs`); `cargo xtask check --full` runs every
check ([testing.md](../dev/testing.md#2-per-commit-gate-v1)).

The allow-lists of the graph test (`xtask/src/graph.rs`) are derived from §2 and §10; a change to either goes into the
same commit.

## 7. SQLite provenance

- `libsqlite3-sys` 0.39.1 (since item 351) bundles SQLite 3.54.1. The crate's `sqlite3.h` in the local cargo cache
  reads `SQLITE_SOURCE_ID "2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76"`
  (read 2026-11-19). Before: 0.38.2 with SQLite 3.53.2, `SQLITE_SOURCE_ID "2026-06-03 19:12:13
  d6e03d8c777cfa2d35e3b60d8ec3e0187f3e9f99d8e2ee9cac695fd6fcdf1a24"` (read 2026-10-03).
- At every `libsqlite3-sys` update and every gate: download sqlite.org's amalgamation zip of the same version (generic
  User-Agent), verify its SHA3-256 against sqlite.org, compare `sqlite3.c` and `sqlite3.h` byte for byte with the
  crate's `sqlite3/` copies, record the result below and in the gate report, and record the gap to the newest SQLite
  release and why it matters or not. Perfy opens no foreign database and runs no foreign SQL.
- Build pinning: `sqlite_build_is_pinned` (`crates/perfy-store/tests/sqlite_build.rs`) checks `sqlite_version()`, the
  default `trusted_schema` and the full `PRAGMA compile_options` list against a golden file. The crate's build script
  sets 18 fixed defines (19 up to 0.38.2, which also set `ENABLE_MEMORY_MANAGEMENT`), among them FTS3, FTS5, RTREE,
  DBSTAT, STAT4, SOUNDEX, COLUMN_METADATA, USE_URI and `ENABLE_LOAD_EXTENSION=1` (which enables the C function
  `sqlite3_load_extension` on every connection by default; the SQL function stays off). `LIBSQLITE3_FLAGS` (§8) removes extension loading, URI filenames, double-quoted string
  literals, shared cache and the features Perfy does not use, and sets the `trusted_schema` default to off; cl.exe
  applies the last `/D` or `/U`, and the flags come after the fixed defines. Confirmed on 2026-10-03: the golden lists
  `OMIT_LOAD_EXTENSION`, `OMIT_SHARED_CACHE`, `DQS=0`, no FTS, RTREE, DBSTAT, SOUNDEX, COLUMN_METADATA or URI option,
  and `default trusted_schema 0`; `ENABLE_API_ARMOR` and `THREADSAFE=1`, which rusqlite relies on, stay. Confirmed
  again on 2026-11-19 with 0.39.1 (item 351); the golden changed in three lines: `sqlite_version` 3.53.2 → 3.54.1;
  `ENABLE_MEMORY_MANAGEMENT` gone (the build script no longer sets it: `sqlite3_release_memory()` becomes a no-op,
  each connection keeps its own page cache instead of one shared LRU group, and a failed allocation under a soft
  heap limit is no longer retried after freeing cache; Perfy never calls `sqlite3_release_memory()` and sets no heap
  limit, and each connection's cache stays bounded by its `cache_size`); `MAX_SCHEMA=10000000` added (SQLite
  3.54.0's new default limit on the number of schema objects, listed because 3.54 defines it).
- The C objects are compiled with `/guard:cf` through the `CFLAGS_x86_64_pc_windows_msvc` pin (§8). Without it, the
  GUARD_CF bit of the exe would not show that SQLite's indirect calls are guarded (DEP-3).
- Connection settings that limit what SQL can do (storage design): `trusted_schema=OFF`, `cell_size_check=ON` (off
  only while the rows of a damaged store are copied into a new one, `perfy-store` `quarantine_step.rs` and
  `stage_rows.rs`), `DBCONFIG_DEFENSIVE`; no statement cache.

| Checked | `libsqlite3-sys` | SQLite | Amalgamation SHA3-256 | Byte comparison | Newer SQLite releases | Assessment |
|---|---|---|---|---|---|---|
| 2026-10-03 (seed) | 0.38.2 (2026-08-08) | 3.53.2 (2026-06-03) | not yet checked | pending (M1a) | 3.53.3 (2026-06-26) and 3.53.4 (2026-07-24) shipped further fixes (DEP-3) | pending (M1a) |
| 2026-10-03 (M1a.12) | 0.38.2 (2026-08-08), the newest release | 3.53.2 (2026-06-03) | `sqlite3.c` 44fd61b9f93b4155105cb2d80c957ae6c64a8b5bd6ed51a4992f0dbd438e4e11, equal to the value in sqlite.org's 3.53.2 release log; amalgamation zip 81142986038e18f96c4a54e1a72562ae17e502a916f2a7701eff43388cbf1a40 (downloaded from sqlite.org over HTTPS) | `sqlite3.c`, `sqlite3.h`, `sqlite3ext.h` identical to the zip's copies | 3.53.3 (2026-06-26) and 3.53.4 (2026-07-24): "fixes for problems in 3.53.0 [to 3.53.3] mostly coming from AIs", no detail in the release notes; no `libsqlite3-sys` release bundles them yet | Perfy opens only its own database under `C:\ProgramData\Perfy`, runs only its own SQL and sets `trusted_schema=OFF`, `cell_size_check=ON` and `DBCONFIG_DEFENSIVE`; move to a `libsqlite3-sys` release bundling 3.53.4 or later once it passes the cooldown |
| 2026-11-19 (item 351) | 0.39.1 (2026-10-25); 0.40.0 (2026-11-11) is inside the 14-day cooldown | 3.54.1 (2026-10-16) | amalgamation zip `sqlite-amalgamation-3540100.zip` (2,990,966 bytes, downloaded from sqlite.org over HTTPS) 92281c86e2957f9b9305890f9ac04204caa7b677cc868dc326d942689df28e30, equal to the value on sqlite.org's download page; `sqlite3.c` (9,582,521 bytes) e2b869d3003b33c942b7dd7063604fbc53553e1b66609570df39b9b7b558ee81, equal to the value in the 3.54.1 release log; `sqlite3.h` (695,729 bytes) 15ef3f5dbc4a7a980f828fa0d1e473cee5a124e7bb77e9bc70fc0bfa3f9a2af8 | `sqlite3.c`, `sqlite3.h`, `sqlite3ext.h` (39,547 bytes) identical to the zip's copies | none: 3.54.1 is the newest release on sqlite.org's download page; it fixes a heap-buffer overflow on 32-bit builds (64-bit builds unaffected) and other 3.54.0 problems; 3.54.0 brought SRW locks for SQLite's non-recursive mutexes on Windows, the `SQLITE_LIMIT_SCHEMA` and `SQLITE_LIMIT_TRIGGER_STEPS` limits and authorizer calls for functions in `DEFAULT` clauses | the gap of M1a.12 (3.53.3 and 3.53.4) is closed; the same exposure as before: Perfy opens only its own database and runs only its own SQL |

## 8. Environment-variable pinning

Pinned in `.cargo/config.toml` `[env]`:

| Variable | Value | Status | Reason |
|---|---|---|---|
| `CFLAGS_x86_64_pc_windows_msvc` | `/guard:cf` | present since M0.2 | Control Flow Guard for C/C++ objects (bundled SQLite, Ryzen Master shim) |
| `CXXFLAGS_x86_64_pc_windows_msvc` | `/guard:cf` | since SG0 (forced) | the same for C++ objects |
| `LIBSQLITE3_SYS_USE_PKG_CONFIG` | `0` | M1a.12 (forced) | any other value, even an empty one, links an external, unaudited `sqlite3` instead of the bundled source |
| `LIBSQLITE3_FLAGS` | `-DSQLITE_OMIT_LOAD_EXTENSION -USQLITE_ENABLE_LOAD_EXTENSION -USQLITE_USE_URI -DSQLITE_DQS=0 -DSQLITE_TRUSTED_SCHEMA=0 -USQLITE_ENABLE_FTS3 -USQLITE_ENABLE_FTS3_PARENTHESIS -USQLITE_ENABLE_FTS5 -USQLITE_ENABLE_RTREE -USQLITE_ENABLE_DBSTAT_VTAB -USQLITE_SOUNDEX -USQLITE_ENABLE_COLUMN_METADATA -DSQLITE_OMIT_SHARED_CACHE` | M1a.12 (forced), effect pinned by `sqlite_build_is_pinned` | §7 |

All pins use `force = true`: Cargo's `[env]` does not override a variable already present in the environment
otherwise. The environment check (`xtask/src/envpins.rs`, run by `cargo xtask check`, `hardening`, `manifests`,
`stage`, `msi`, `screenshots` and `bench-format`) fails on any other value of a pinned variable and on every other
variable that changes the compiler, linker, flags, wrapper or toolchain. What the build reads, per the M1a.12 audit
(bundled path):

- `libsqlite3-sys` build script: `LIBSQLITE3_SYS_USE_PKG_CONFIG`, `LIBSQLITE3_FLAGS` (tokens starting with `-D`, `-U` or
  `SQLITE_`), `SQLITE_MAX_VARIABLE_NUMBER`, `SQLITE_MAX_EXPR_DEPTH`, `SQLITE_MAX_COLUMN` (passed unchecked as `-D`
  values; rejected by the check). `LIBSQLITE3_SYS_BUNDLING` is read only with `buildtime_bindgen`, which is off.
  Unchanged in 0.39.1 (item 351); its new `rerun-if-env-changed` lines cover only SQLCipher's OpenSSL variables.
- `cc` (1.4.7 at M1a.12, 1.11.0 since item 350): `CC`, `CFLAGS`, `AR` and `ARFLAGS`, each as `<VAR>_x86_64-pc-windows-msvc`, `<VAR>_x86_64_pc_windows_msvc`,
  `HOST_<VAR>` and `<VAR>` (flags are joined and come after the build script's defines, so they could override them);
  `CRATE_CC_NO_DEFAULTS`, `CC_FORCE_DISABLE`, `CC_SHELL_ESCAPED_FLAGS`, `CC_KNOWN_WRAPPER_CUSTOM`,
  `CC_ENABLE_DEBUG_OUTPUT`; `RUSTC_WRAPPER` (as a C compiler wrapper for known cache tools); `CARGO_ENCODED_RUSTFLAGS`
  (cc turns `-Ccontrol-flow-guard` into `/guard:cf`, so the `CFLAGS` pin is redundant but kept; since 1.5.0 it
  forwards `-C target-feature` entries to GCC and Clang only, so nothing changes for cl.exe: the SQLite compile of
  item 350's review read `-MT -O2 -Z7 -Brepro -W0 /guard:cf` and no `/arch`). Since 1.8.0
  `CC_PREFER_CLANG_CL_OVER_MSVC` picks clang-cl instead of cl.exe (refused, item 350). `CXXSTDLIB` (all prefix and
  target forms) names a C++ standard library that a C++ build (the broker shim) adds to its link, and since 1.6.0
  `CXXSTDLIB_STATIC` links it statically (refused since item 359, security review of item 350, F01). cl.exe and link.exe also read `CL`, `_CL_`, `LINK` and `_LINK_`; since
  1.9.0 cc re-runs when they, `INCLUDE`, `EXTERNAL_INCLUDE` or `LIBPATH` change.
- `find-msvc-tools`: the Visual Studio variables (`VCINSTALLDIR`, `VSINSTALLDIR`, `WindowsSdkDir` and others) and `PATH`;
  in a developer prompt cl.exe comes from `PATH`. These are set by the Visual Studio environment and are not checked.

The WiX step (`xtask/src/tools.rs`) has a check of its own: it refuses to run while one of the 15 variables of
`DOTNET_HOOK_VARIABLES` is set (`DOTNET_STARTUP_HOOKS`, `DOTNET_ADDITIONAL_DEPS`, `DOTNET_SHARED_STORE`, `DOTNET_ROOT`
and its `_X64` and `(x86)` forms, `DOTNET_HOST_PATH`, `DOTNET_ROLL_FORWARD`, and the `CORECLR_*` and `COR_*` profiler
variables), clears the environment of the WiX process, and sets `DOTNET_CLI_TELEMETRY_OPTOUT=1` and `DOTNET_NOLOGO=1`.
It also refuses to run without .NET 10 or with a `wix.runtimeconfig.dev.json` next to `installer/wix.runtimeconfig.json`
([tools.md](tools.md), "WiX Toolset 7.0.1").

Allowed build input: `PERFY_RMSDK_DIR` (broker shim with feature `rmsdk`; development build input only, never read at
runtime). `AMDRMSDKPATH` is never read.

## 9. Tool provenance

[tools.md](tools.md) records the version, source, install-time verification and installed-file SHA-256 of every
developer tool (Rust toolchain, cargo-nextest, cargo-deny 0.20.2, cargo-vet 0.10.3, PSScriptAnalyzer, MSVC, Windows
SDK). Rules:

- A prebuilt tool is installed only after its archive hash matches the published digest; a mismatch aborts.
- cargo-vet has no prebuilt Windows binary after v0.10.0 (2024-10-03), and 0.10.0 cannot express trust in
  Trusted-Publishing crates, so 0.10.3 is built from crates.io with `--locked` (residual risk in §12).
- Each gate re-checks the installed versions and hashes against tools.md.
- Downloads use a generic User-Agent and carry no personal identifier.
- `playwright-core` 1.63.0 (npm, Apache-2.0, no dependencies) is a dev-only tool of the assisted Gigabyte facts
  session (`scripts/dev/facts/gigabyte-assisted/`, DEC-113): pinned exactly with a committed `package-lock.json`,
  installed with `npm ci --ignore-scripts`, subject to the same 14-day cooldown as crates. It is not a crate, is not
  in `Cargo.lock`, never ships and never runs in Perfy or elevated; provenance in [tools.md](tools.md).

DD3 (M3b) chose WiX as the MSI build tool (DEC-83). Facts from the MSI tooling research, with the package pinned today
(`xtask/src/tools.rs`, [tools.md](tools.md)):

| Item | Value |
|---|---|
| Tool | WiX Toolset 7.0.1 since item 356 (released 2026-10-26, a security release; 7.0.0 of 2026-04-06 before; v6 gets security fixes only until 2027-02-05; v3-v5 unsupported): NuGet `wix` .NET tool package, command-line form, core schema only (no extensions, WixUI, Burn or managed custom actions) |
| Package | `wix.7.0.1.nupkg`, 4,586,487 bytes, net8.0 only, published 2026-10-26T22:44:44Z (7.0.0: 4,584,451 bytes, 2026-04-06T23:15:03Z) |
| Package SHA-512 (base64) | `nHKhfUNeDGQvK6bXhCSklSb810PMLQS9HgU9Hsri3RLWP6piAceVd0kON3Vmd/Wo199/VJjmS/mWAY6+F7N9cA==` |
| Source | commit `642f1a0f7c857ffa4fc9fa3f9d1433aab895dd29` (tag `v7.0.1`) |
| Signatures | nuget.org repository signature, certificate SHA-256 `1F4B311D9ACC115C8DC8018B5A49E00FCE6DA8E2855F9F014CA6F34570BC482D` (valid until 2027-05-18); author signature `CN=FireGiant`, certificate SHA-256 `3B1DB2FB5F2AA8D88962B1ADDBEFE9A740A571C3353B6F195F66B98ADBB603E2` (valid until 2027-10-09) |
| Pinning | NuGet cannot hash-pin a tool package: pin by version, package SHA-512, signatures and a SHA-256 list of every extracted file, in a dedicated folder |
| Licence | source MS-RL; binaries under the OSMF EULA v1.1, which every command requires accepting (`-acceptEula wix7`, error WIX7015 otherwise); accepting is a project decision; no fee for use outside revenue-generating activity |
| Launch | `C:\Program Files\dotnet\dotnet.exe exec --runtimeconfig <repository>\installer\wix.runtimeconfig.json <tool folder>\tools\net8.0\any\wix.dll`, on .NET 10 (item 712), absolute paths, no PATH lookup, no `dotnet tool run` |

The alternative was own MSI authoring through `msi.dll` (`windows-sys` feature
`Win32_System_ApplicationInstallationAndServicing`), which adds no crate and no tool (estimated 1-2 weeks of work).
`cargo-wix` 0.3.9 (defaults to WiX v3) and `cargo-packager` 0.11.8 (downloads WiX 3.11 at build time) are unsuitable.

## 10. Inventory

### 10.1 Recorded count

The V1 check compares this value with the number of third-party crates that `cargo vet` certifies for the Windows
target. Since M5.0.2 it counts the distinct registry and git packages of `cargo metadata --all-features
--filter-platform x86_64-pc-windows-msvc` (`xtask/src/inventory.rs`), the graph cargo-vet checks; `Cargo.lock` also
lists the crates of other platforms (341 third-party entries since item 349, 348 at M5.0.2).

`vetted-crates: 146`

| Date | Milestone | Count | Change |
|---|---|---|---|
| 2026-10-03 | M0.2 | 0 | `Cargo.lock` holds only the first-party `xtask` |
| 2026-10-03 | M1a.12 | 11 | `rusqlite` 0.40.2 and `libsqlite3-sys` 0.38.2 (own audits), `cc` 1.4.7 and `find-msvc-tools` 0.1.13 (trusted publisher), `bitflags` 2.11.1, `smallvec` 1.15.2, `fallible-iterator` 0.3.0, `fallible-streaming-iterator` 0.1.9, `shlex` 2.0.1, `pkg-config` 0.3.32, `vcpkg` 0.2.15 (imported audits) |
| 2026-10-03 | M0b.2 | 13 | `windows-sys` 0.61.2 and `windows-link` 0.2.1 (trusted publisher kennykerr, end 2027-09-30); features enabled as code needs them, at that date `Win32_Foundation` and `Win32_System_LibraryLoader` (all of them: §2.3) |
| 2026-10-04 | M5.0.1 | 13 | `bitflags` 2.11.1 → 2.13.2 (published 2026-09-10; imported audits to 2.11.1 plus own delta audit), required by `egui` 0.36.2 |
| 2026-10-04 | M5.0.2 | 147 | the 134 crates of the UI stack (§10.8; cargo vet: 98 fully audited, 1 partially, 48 exempted) |
| 2026-10-04 | M4a.0 | 148 | `amd-adlx` 0.1.0 at git `6c16577f11aff8e8f9f349ee4dc725a8a681b51c` (own full audit; cargo vet: 99 fully audited, 1 partially, 48 exempted) |
| 2026-11-16 | 288 | 148 | `clipboard-win` 5.4.1 → 5.4.3 (published 2026-10-23, past the 14-day cooldown): 5.4.1 was yanked, which `cargo deny`'s advisories check refuses; the exemption (§3.6) moved to 5.4.3 after the delta was read: the HTML fragment read from the clipboard is copied through a bounds-checked slice (5.4.1 checked its size, not its start, before `ptr::copy_nonoverlapping`), a 5 ms sleep between attempts to open the clipboard, documentation; no `unsafe`, build script or dependency added |
| 2026-11-19 | 350 | 148 | `cc` 1.4.7 → 1.11.0 and `find-msvc-tools` 0.1.13 → 0.1.15 (published 2026-11-02 and 2026-10-19 through Trusted Publishing from `github:rust-lang/cc-rs`, crates.io API; the trusted entries cover them once `cargo vet` fetched their publisher); changelog 1.5.0 to 1.11.0 read for MSVC: `-Brepro` and the `/guard:cf` pin unchanged in the build output, the new `CC_PREFER_CLANG_CL_OVER_MSVC` refused by the environment check; `sqlite_build_is_pinned` unchanged |
| 2026-11-19 | 351 | 148 | `rusqlite` 0.40.2 → 0.41.1 and `libsqlite3-sys` 0.38.2 → 0.39.1 (published 2026-10-28 and 2026-10-25 by gwenn, crates.io API; 0.42.0, 0.43.0 and `libsqlite3-sys` 0.40.0 were too young), bundled SQLite 3.53.2 → 3.54.1; own delta audits (§3.5), provenance (§7); no crate added to or removed from any tree; three new `clippy.toml` bans; `sqlite_build_is_pinned` golden changed in three lines (§7) |
| 2026-11-19 | 352 | 148 | egui 0.37: `eframe`, `egui`, `egui_kittest` 0.36.2 → 0.37.0 and `egui_plot` 0.37.0 → 0.38.0 with their crates (§10.8); `hashbrown` 0.16.1 out, `unicode-properties` 0.1.5 in; `smallvec` 1.15.2 → 1.16.0 (collector tree too) and `log` 0.4.33 → 0.4.34 by own delta audits (§3.5) |
| 2026-11-19 | 349 | 146 | remaining semver-compatible updates (§5): 14 crates by own delta audits (§3.5), 5 exemptions moved and the `web-time` exemption replaced by Mozilla's imported audit (§3.6), `pkg-config` 0.3.32 → 0.3.34 (collector tree, build time) and `tracing-core` 0.1.34 → 0.1.36 by imported audits, the dtolnay crates by their trusted entries; `windows-sys` 0.60.2, `windows-targets` 0.53.5 and `windows_x86_64_msvc` 0.53.1 out (`arboard` 3.7.0), `getrandom` 0.4.3 in (cargo-vet graph only, through `jobserver` 0.1.35; imported deltas from the own 0.3.4 audit) |

### 10.2 Direct crates: identity

Facts verified on 2026-10-03 by the security review (DEP-6, DEP-7, DEP-10) unless marked otherwise.

| Crate | Version or pin | Published | Licence | crates.io publisher | Used by | Needed from |
|---|---|---|---|---|---|---|
| `windows-sys` | 0.61.2 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | every binary, through `perfy-win` | first FFI code (M0.3 to M0b.2) |
| `windows-link` (through `windows-sys`) | 0.2.1 | not recorded | MIT OR Apache-2.0 (local manifest) | kennykerr | every binary | with `windows-sys` |
| `rusqlite` | 0.41.1 since item 351 (2026-11-19; 0.42.0 and 0.43.0 were too young), `default-features = false, features = ["bundled"]`; 0.40.2 at entry | 2026-10-28 (0.40.2: 2026-08-08) | MIT | owners thomcc, gwenn; 0.41.1 published by gwenn | collector (`perfy-store`) | M1a |
| `libsqlite3-sys` (through `rusqlite`) | 0.39.1 since item 351 (0.40.0 was too young); 0.38.2 at entry | 2026-10-25 (0.38.2: 2026-08-08) | MIT | owners thomcc, gwenn; 0.39.1 published by gwenn (crates.io API, 2026-11-19) | collector | M1a |
| `cc` | 1.11.0 since item 350 (2026-11-19; 1.11.1 and 1.11.2 were too young), 1.4.7 at entry (1.5.0, 1.5.1 and 1.6.0 were too young) | 2026-11-02 (1.4.7: 2026-09-18) | MIT OR Apache-2.0 | Trusted Publishing from `github:rust-lang/cc-rs` (all releases since 1.3.0) | build time: `libsqlite3-sys` and the broker shim (feature `rmsdk`) | M1a.12 |
| `amd-adlx` | 0.1.0, git `GPUOpen-LibrariesAndSDKs/ADLX` path `Samples/rust/amd-adlx`, `rev = "6c16577f11aff8e8f9f349ee4dc725a8a681b51c"` ("ADLX SDK v2.0", committed 2026-09-10; on 2026-10-04 the only commit that touches the crate, so also the newest one past the 14-day cooldown; the 5 later commits of the repository change other folders) | not on crates.io (404); commit date 2026-09-10 | MIT (AMD, 2021-2025) | none (AMD repository) | agent (`perfy-gpu-amd`) | M0b.6 (ADLX capability dump); entered at M4a.0 |
| `eframe` | =0.37.0 since item 352 (=0.36.2 at M5.0.2), `default-features = false, features = ["accesskit", "clipboard", "default_fonts", "glow"]` (`clipboard`, forced before, is a feature of its own since 0.37: the copy buttons need it) | 2026-10-15 | MIT OR Apache-2.0 | owners emilk and rerunio; this version published by rerunio (197939) | `perfy.exe` | M5.0.2 |
| `egui` | =0.37.0 since item 352 (=0.36.2 at M5.0.2), `default-features = false, features = ["default_fonts", "monochrome_emoji_fonts"]` (0.37 moved the Noto Emoji and emoji icon fonts of `epaint_default_fonts` behind the second feature; on, the window keeps its glyphs); requires `bitflags` ^2.13, `smallvec` ^1.16, `log` ^0.4.34 | 2026-10-15 | MIT OR Apache-2.0 | owners emilk and rerunio; published by rerunio | `perfy.exe` | M5.0.2 |
| `egui_plot` | =0.38.0 since item 352 (=0.37.0 at M5.0.2), `default-features = false` (no default features exist; `serde` off) | 2026-10-19 | MIT OR Apache-2.0 (verified) | owners emilk and rerunio; published by rerunio | `perfy.exe` | M5.0.2 |
| `egui_kittest` (dev) | =0.37.0 since item 352 (=0.36.2 at M5.0.2), `default-features = false` | 2026-10-15 | MIT OR Apache-2.0 | owners emilk and rerunio; published by rerunio | UI tests | M5.0.2 |
| `toml` (dev, not declared) | 1.2.0, through `egui_kittest` (§10.8) | 2026-11-04 | MIT OR Apache-2.0 | epage | `egui_kittest`; planned for `perfy-model` differential tests | §12 |

### 10.3 Direct crates: risk facts

| Crate | Size | `unsafe` | Build script / proc-macro | Dependencies (Windows target) | Advisories (2026-10-03) | Certification |
|---|---|---|---|---|---|---|
| `windows-sys` 0.61.2 | 334k generated lines | not recorded | none | `windows-link` 0.2.1 only | none | trusted: kennykerr (64539) |
| `windows-link` 0.2.1 | 33 lines | not recorded (a macro emitting `raw-dylib` extern blocks) | none | none | none | trusted: kennykerr (64539) |
| `rusqlite` 0.40.2 | 15.6k code lines; 7.6k compiled for Perfy | 70 unsafe blocks in the compiled non-test code (263 `unsafe {` in the crate, tests included) | none | `bitflags`, `fallible-iterator`, `fallible-streaming-iterator`, `libsqlite3-sys`, `smallvec` (local manifest) | none (RustSec not queried offline; checked at gates) | own full audit (done, M1a.12) |
| `rusqlite` 0.41.1 (item 351) | 11,156 → 11,498 lines in the files compiled for Perfy (tests and comments included) | 366 `unsafe {` in the crate, tests included (edition 2024 wraps the bodies of unsafe fns) | none | unchanged | none in the local advisory database (`cargo deny --frozen check`, 2026-11-19) | own full audit 0.40.2 plus own delta audit |
| `libsqlite3-sys` 0.38.2 | SQLite 3.53.2 C amalgamation plus bindings | FFI bindings | build script (uses `cc`) | build-dependencies `cc`, `pkg-config`, `vcpkg` | none in RustSec; SQLite gap in §7 | own full audit + §7 |
| `libsqlite3-sys` 0.39.1 (item 351) | SQLite 3.54.1 C amalgamation plus bindings | FFI bindings | build script (uses `cc`) | unchanged (`sqlcipher-src` optional, off) | none in the local advisory database (`cargo deny --frozen check`, 2026-11-19); no newer SQLite (§7) | own full audit 0.38.2 plus own delta audit + §7 |
| `cc` | not recorded | not recorded | no build script of its own (1.4.6 checked locally) | `find-msvc-tools`, `shlex` | none | trusted publisher `github:rust-lang/cc-rs` |
| `amd-adlx` at `6c16577f11af` | 4,425 Rust lines in 16 files (system, gpu, perfmon, display, desktop, gputuning, powertuning, i2c, settings3d, multimedia, vgm, helper) | 921 unsafe tokens: 918 fn-pointer types, 2 unsafe blocks and 1 unsafe fn in the helper loader | none (checked M4a.0) | none | none | own full audit (done M4a.0) |
| `eframe`, `egui` 0.37.0 | part of the UI tree (§10.5) | not recorded | none of their own (UI tree: 17 build scripts, 5 proc-macros) | 107 packages on normal edges (§2) | none (2026-10-04) | trusted: rerunio (197939) |
| `egui_plot` 0.38.0 | not recorded | not recorded | none | `egui`, `emath`, `ahash`, `nohash-hasher` | none | trusted: rerunio (197939) |
| `egui_kittest` 0.37.0 | not recorded | not recorded | none | +10 crates, including `serde_derive` (proc-macro) | none | trusted: rerunio (197939); `serde_derive` 1.0.228 by imported audits (Google, ISRG, Mozilla) |
| `toml` 1.2.0 (through `egui_kittest`) | not recorded | not recorded | none | `serde_core`, `serde_spanned`, `toml_datetime`, `toml_parser`, `winnow` | none | exemption (safe-to-run) |

### 10.4 Privileged trees

Collector (13 crates):

| Crate | Pulled by | Role | Version to lock | Certification |
|---|---|---|---|---|
| `windows-sys` | `perfy-win` | runtime | 0.61.2 | trusted kennykerr |
| `windows-link` | `windows-sys` | runtime | 0.2.1 | trusted kennykerr |
| `rusqlite` | `perfy-store` | runtime | 0.41.1 (2026-10-28; 0.40.2 until item 351) | own audits |
| `libsqlite3-sys` | `rusqlite` | runtime and build script | 0.39.1 (2026-10-25; 0.38.2 until item 351) | own audits |
| `bitflags` | `rusqlite` (and `egui` in the UI tree) | runtime | 2.13.2 (2026-09-10) since M5.0.1; 2.11.1 (newest with an imported audit) before | imported audits to 2.11.1, own delta audit 2.11.1 → 2.13.2 |
| `smallvec` | `rusqlite` (and `egui` in the UI tree) | runtime | 1.16.0 (2026-09-01) since item 352, the lowest version `egui` 0.37 accepts; 1.15.2 (newest with an imported audit) before | imported audits to 1.15.2, own delta audit 1.15.2 → 1.16.0 |
| `fallible-iterator` | `rusqlite` | runtime | 0.3.0 (2023-05-22) | imported |
| `fallible-streaming-iterator` | `rusqlite` | runtime | 0.1.9 (2018-05-02) | imported |
| `cc` | `libsqlite3-sys` | build | 1.11.0 (2026-11-02; 1.4.7 until item 350) | trusted publisher |
| `find-msvc-tools` | `cc` | build | 0.1.15 (2026-10-19; 0.1.13 until item 350) | trusted publisher |
| `shlex` | `cc` | build | 2.0.1 (2026-05-17) | imported |
| `pkg-config` | `libsqlite3-sys` | build | 0.3.34 (2026-08-14, published by sdroege) since item 349, newest with an imported audit (Mozilla delta 0.3.32 → 0.3.34); 0.3.32 before | imported |
| `vcpkg` | `libsqlite3-sys` | build | 0.2.15 (2021-06-19) | imported |

`pkg-config` and `vcpkg` are present although the build uses the bundled SQLite: `rusqlite` 0.41.1 (as 0.40.2) declares
`libsqlite3-sys` without `default-features = false`, and the default feature `min_sqlite_version_3_45_3`
(`min_sqlite_version_3_34_1` up to 0.38.2) enables both; `bundled` enables `cc` (local manifests, 2026-10-03 and
2026-11-19). `rusqlite`'s own defaults (`cache`, `ffi-sqlite-wasm-rs`) stay off:
they would add `hashlink`, `hashbrown` and `foldhash` and put an 18-crate wasm subtree (`sqlite-wasm-rs`,
`wasm-bindgen`, `js-sys` and others) into `Cargo.lock` (DEP-3).

Broker: `windows-sys`, `windows-link`; with feature `rmsdk` its build also runs `cc`, `find-msvc-tools` and `shlex`
(optional build-dependency `cc = "=1.11.0"` since item 350, M0b.3). The graph check holds two broker policies: normal edges (what the
exe links, no `cc` crate) and normal plus build edges (the three `cc` crates allowed); both run with all features.
Agent: `windows-sys`, `windows-link`, `amd-adlx` (M4a.0: no build script, no proc-macro, no dependency of its own; the
graph test allows it in the agent only).

### 10.5 UI tree facts (`perfy.exe`, DEP-4)

- Measured at M5.0.2: `perfy` reached 110 third-party packages on normal edges, 116 with build-dependencies
  (`autocfg`, `cfg_aliases`, `gl_generator`, `khronos_api`, `version_check`, `xml-rs`) and 126 with the
  `egui_kittest` dev tree; `Cargo.lock` held 348 third-party entries for all platforms (wayland, x11, objc2,
  android and wasm crates included), the Windows cargo-vet graph 147. The planning estimate was about 117 and 330.
- 17 build scripts in the UI tree (§4 list; 15 compiled for `perfy.exe`, `serde` and `serde_core` only for the
  tests). 5 proc-macros on normal edges: `bytemuck_derive`, `document-features`, `thiserror-impl`,
  `windows-implement`, `windows-interface`; `serde_derive` in the dev tree.
- Two `windows-sys` versions (0.52, 0.61) and one `windows_x86_64_msvc` crate (0.52.6) that ships a prebuilt import
  library (the only `include-archives` bypass, §4). Until item 349 also `windows-sys` 0.60 and `windows_x86_64_msvc`
  0.53.1: `arboard` 3.7.0 accepts `windows-sys` 0.61.
- The minimal eframe feature set forced egui-winit's `clipboard` feature (`arboard`, `clipboard-win`, `error-code`)
  until 0.36; since eframe 0.37 (item 352) `clipboard` is a feature of its own, enabled because the window copies
  text (Support, Sensors & coverage), so the same three crates stay. eframe pulls a non-optional `image`/png
  stack. `epaint` 0.37.0 always pulls `vello_cpu`, `peniko`, `kurbo`, `skrifa`, `read-fonts`, `harfrust` and
  `unicode-properties`.
- Item 352 (egui 0.37, 2026-11-19): 110 packages on normal edges and 116 with build-dependencies, as before
  (`hashbrown` 0.16.1 out, `unicode-properties` 0.1.5 in); the same 18 build scripts and 5 proc-macros; `winit`
  0.30.13 and the GL build chain unchanged, their conditions re-verified (§3.5).
- Item 349 (semver-compatible updates, 2026-11-19): 107 packages on normal edges and 113 with build-dependencies
  (`cargo tree -p perfy --target x86_64-pc-windows-msvc`, distinct registry packages; the same count gives 110 and
  116 at item 352): `windows-sys` 0.60.2, `windows-targets` 0.53.5 and `windows_x86_64_msvc` 0.53.1 out; 17 build
  scripts, the same 5 proc-macros on normal edges. `winit` and the GL build chain unchanged; the Windows clipboard
  code of `arboard` is unchanged in 3.7.0.
- Licences outside the allow-list: `clipboard-win` 5.4.3 and `error-code` 3.4.0 are BSL-1.0; `epaint_default_fonts`
  0.37.0 is `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0` (crate-scoped exceptions, §4).
- glow uses `ApiPreference::FallbackEgl`, whose EGL path loads `libEGL.dll` and `atioglxx.dll` by name with
  `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` (§2: admin-only install directory).
- `perfy.exe` imports (release build, M5.0.2): `user32`, `imm32`, `gdi32`, `opengl32`, `dwmapi`, `uxtheme`,
  `uiautomationcore`, `combase`, `ole32`, `oleaut32`, `shell32`, `advapi32`, besides `kernel32`, `ntdll`,
  `bcryptprimitives` and the CRT; no network DLL. With `wevtapi` (item 431, §2.3), these are its per-exe allow-list
  in `xtask/src/hardening.rs`.
- winit's OLE drop target is unsound against a malicious drag source (winit audit, §3.5): `perfy ui` creates its
  window with drag and drop off.
- Accepted under R15: UI-only, no build-time exemption, no network, input only from the collector pipe. B8 (own Win32 +
  WGL egui backend) stays in the backlog (§10.7).

### 10.6 Advisories on 2026-10-03

- RustSec advisory-db (2,268 entries): no open advisory affects the resolved versions of the planned trees.
- 2026-10-04 (M5.0.2, after `cargo deny fetch`): `cargo deny --frozen check` reports no advisory, unmaintained or
  yanked crate in the Windows graph of 147 crates.
- `rand` 0.9.5, `crossbeam-epoch` 0.9.21 and `anyhow` 1.0.104 are at or past the fixes for RUSTSEC-2026-0097 (fixed
  in 0.9.3), RUSTSEC-2026-0204 (0.9.20) and RUSTSEC-2026-0190 (1.0.103). RUSTSEC-2022-0048 (`xml-rs`) was withdrawn.
- Not used, listed for the record: `tracing-subscriber` (RUSTSEC-2025-0055, log poisoning through ANSI escapes, fixed in
  0.3.20; the in-house logger escapes control and bidi characters), `bincode` (RUSTSEC-2025-0141, unmaintained),
  `ttf-parser` (RUSTSEC-2026-0192, unmaintained; `epaint` uses `skrifa` and `harfrust` instead).

### 10.7 Rejected or replaced candidates

| Candidate | Facts (2026-10-03) | Decision |
|---|---|---|
| `pco` 1.0.3 (2026-08-01, Apache-2.0, sole owner mwlon) | 13 crates in the always-on service: `better_io` 0.2.0, `dtype_dispatch` 0.2.1, `half` 2.7.1, `rand_xoshiro` 0.6.0, `rand_core` 0.6.4, `cfg-if`, `zerocopy` 0.8.59, plus at build time `zerocopy-derive` (proc-macro, 44.7k lines), `syn`, `quote`, `proc-macro2`, `unicode-ident`. `pco`: 13.3k lines, 52 unsafe blocks, 46 unsafe fns, 33 unaligned or unchecked pointer operations; `half`: 8.9k lines, 84 unsafe sites, 51 transmutes; `zerocopy`: 31k lines. No registry audits `pco`, `better_io`, `dtype_dispatch` or `rand_xoshiro`; `half` is audited up to 2.5.0, `zerocopy` up to 0.8.27. Estimated gain: 0.8-1.1 B/sample against about 1.37 for a simpler codec, i.e. tens of MB/day (DEP-1) | rejected for v1 (DEC-42, DEC-43): in-house FOR64 in safe Rust under `forbid(unsafe_code)`. M2c measures `pco` 1.x on the captured week in a scratch crate outside the workspace; it is proposed again only if it cuts the projected 1-year database size by at least 30 %, after full audits of `pco`, `better_io`, `dtype_dispatch` and `rand_xoshiro` and delta audits of `half` and `zerocopy`, and with approval (B9) |
| eframe default features | pull `wgpu`, wayland, x11, `links` (webbrowser) and `web_screen_reader` | minimal features (§10.2); `persistence` also stays off |
| `wgpu` 30.0.1 (2026-08-22, gfx-rs) through `egui_kittest`'s `wgpu` and `snapshot` features | +57 Windows dev crates: wgpu with dx12, vulkan, gles and metal backends, `naga`, `ash`, `gpu-allocator`, `renderdoc-sys`, `rayon`, `crossbeam`, `anyhow`, `colored`, `dify`, `tempfile`, `open` (launches programs) | no GPU pixel-snapshot tests (DEC-54); AccessKit behaviour tests and glow screenshots instead |
| `insta` 1.49.0 (2026-10-03, Apache-2.0, mitsuhiko) | brings `similar`, `console`, `tempfile` | replaced by `perfy-testkit` `golden::assert_text` |
| `tempfile` 3.27.0 (2026-03-11, Stebalien) | 7 crates on its own | replaced by `perfy-testkit` `TestDir` |
| `proptest` 1.11.0 (2026-03-24, proptest-rs) | 14 crates with `default-features = false, features = ["std"]`; 26 with the defaults, including `rusty-fork` (forks test processes), `wait-timeout`, `tempfile`, `bit-set` | replaced by `perfy-testkit` `check` (DEC-77): seeded and reproducible, no shrinking |
| `criterion` (proposed by the reviews for benchmarks) | not on the dev-dependency allow-list; tree not measured | replaced by in-house timing in `perfy-testkit` (DEC-77, M1b) |
| own Win32 + WGL egui backend instead of eframe | about 73 crates instead of 117 (no winit, glutin, arboard, image, BSL-1.0 crates or prebuilt import libraries); an estimated 1-1.5k lines of new unsafe code in `perfy-win` | keep eframe for v1 (DEC-53); backlog B8 |
| dropping `default_fonts` and loading Segoe UI at runtime | no font licence to carry, but rendering varies with the Windows build | rejected; crate-scoped licence exceptions (DEC-59) |
| `clap`/`argh`, `tracing-subscriber`, `toml` + `serde`, `serde` + `postcard`, `crc32c`, `tray-icon` + `muda`, `embed-manifest` | each adds a proc-macro (`serde_derive`, `clap_derive`) or 5-30 crates to the privileged binaries (DEP-8) | in-house replacements (§1 rule 6) |
| networking crates (`reqwest`, `hyper`, `ureq`, `isahc`, `curl`, `native-tls`, `rustls`) | Perfy has no network access by design (VR-14) | banned in `deny.toml` |
| `duckdb` 1.10506.0 | without `bundled`, its build script downloads prebuilt archives over HTTP; `bundled` compiles the C++ engine (about 9 min in a reference Windows CI, MSVC path-length failures) and pulls `arrow` 58 next to 60 | banned in `deny.toml` |
| `bincode` 3.0.0 | flagged unmaintained (RUSTSEC-2025-0141, 2025-12-16) | banned in `deny.toml` |
| `libloading` | loads libraries by name or path, without Perfy's handle-based checks | not used; vendor DLLs load only through the verified loader in `perfy-win` |
| crates.io `adlx` 0.0.0-alpha.1 (2024-05-01) | ADLX 1.4 bindings, mostly unpublished, dependabot-only commits since 2025-09 | not used; `amd-adlx` from AMD's repository instead |

### 10.8 Crates added at M5.0.2 (UI stack)

The 134 crates the UI onboarding added to the Windows cargo-vet graph (the 13 earlier ones are in §10.4). Published
dates from the crates.io API (generic User-Agent), 2026-10-04; all on or before the cooldown cut-off 2026-09-20.
Rows changed at item 352 (egui 0.37, 2026-11-19) give the new versions, their dates from the crates.io API on
2026-11-19, all on or before that day's cut-off 2026-11-05. So do the rows changed at item 349 (semver-compatible
updates, same day and cut-off; §5).
"Compiled into" follows `cargo tree` (per-target feature resolution); "none" marks crates that only cargo-vet's
`cargo metadata` view contains (§3.1). Own audits and exemptions carry their rationale in `supply-chain/`.

| Crate | Version | Published | Licence | crates.io publisher | Build-time role | Compiled into | Certification |
|---|---|---|---|---|---|---|---|
| `accesskit` | 0.25.2 | 2026-10-25 | MIT OR Apache-2.0 | DataTriny | - | UI | exemption (safe-to-deploy) |
| `accesskit_consumer` | 0.39.2 | 2026-10-25 | MIT OR Apache-2.0 | DataTriny | - | UI | exemption (safe-to-deploy) |
| `accesskit_windows` | 0.35.2 | 2026-10-25 | MIT OR Apache-2.0 | DataTriny | - | UI | exemption (safe-to-deploy) |
| `accesskit_winit` | 0.34.2 | 2026-10-25 | Apache-2.0 | DataTriny | - | UI | exemption (safe-to-deploy) |
| `adler2` | 2.0.1 | 2025-06-09 | 0BSD OR MIT OR Apache-2.0 | oyvindln | - | UI | imported (bytecode-alliance, mozilla) |
| `ahash` | 0.8.12 | 2025-05-08 | MIT OR Apache-2.0 | tkaitchuck | build script | UI | own full audit |
| `arboard` | 3.7.0 | 2026-10-15 | MIT OR Apache-2.0 | 1PasswordCratePublisher | - | UI | exemption (safe-to-deploy) |
| `arrayvec` | 0.7.8 | 2026-07-02 | MIT OR Apache-2.0 | bluss | - | UI | imported to 0.7.6 (google) + own delta 0.7.6 -> 0.7.8 |
| `autocfg` | 1.5.1 | 2026-05-22 | Apache-2.0 OR MIT | cuviper | build time | UI | imported to 1.5.0 (google, zcash) + own delta 1.5.0 -> 1.5.1 |
| `bytemuck` | 1.25.2 | 2026-07-19 | Zlib OR Apache-2.0 OR MIT | Lokathor | - | UI | exemption (safe-to-deploy) |
| `bytemuck_derive` | 1.12.1 | 2026-09-11 | Zlib OR Apache-2.0 OR MIT | Lokathor | proc-macro | UI | imported to 1.9.3 (google, mozilla) + own deltas 1.9.3 -> 1.10.2 -> 1.12.1 |
| `byteorder-lite` | 0.1.0 | 2024-04-07 | Unlicense OR MIT | fintelia | - | UI | exemption (safe-to-deploy) |
| `cfg-if` | 1.0.5 | 2026-09-16 | MIT OR Apache-2.0 | rust-lang-owner | build time | UI | imported to 1.0.4 (bytecode-alliance, isrg) + own delta 1.0.4 -> 1.0.5 |
| `cfg_aliases` | 0.2.2 | 2026-07-16 | MIT | zicklag | build time | UI | imported (embark-studios, mozilla) |
| `clipboard-win` | 5.4.3 | 2026-10-23 | BSL-1.0 | DoumanAsh | - | UI | exemption (safe-to-deploy) |
| `color` | 0.3.3 | 2026-05-05 | Apache-2.0 OR MIT | tomcur | - | UI | exemption (safe-to-deploy) |
| `crc32fast` | 1.4.2 | 2024-05-20 | MIT OR Apache-2.0 | srijs | - | UI | imported (google) |
| `cursor-icon` | 1.2.0 | 2025-05-25 | MIT OR Apache-2.0 OR Zlib | kchibisov | - | UI | exemption (safe-to-deploy) |
| `document-features` | 0.2.12 | 2025-10-24 | MIT OR Apache-2.0 | ogoffart | proc-macro | UI | imported (mozilla, zcash) |
| `dpi` | 0.1.2 | 2025-05-02 | Apache-2.0 AND MIT | kchibisov | - | UI | exemption (safe-to-deploy) |
| `ecolor` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `eframe` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `egui` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `egui-winit` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `egui_glow` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `egui_kittest` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | dev only | UI tests (dev) | trusted rerunio (197939) |
| `egui_plot` | 0.38.0 | 2026-10-19 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `either` | 1.16.0 | 2026-05-20 | MIT OR Apache-2.0 | cuviper | - | UI | imported (google, mozilla) |
| `emath` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `epaint` | 0.37.0 | 2026-10-15 | MIT OR Apache-2.0 | rerunio | - | UI | trusted rerunio (197939) |
| `epaint_default_fonts` | 0.37.0 | 2026-10-15 | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 | rerunio | - | UI | trusted rerunio (197939) |
| `error-code` | 3.4.0 | 2026-08-15 | BSL-1.0 | DoumanAsh | - | UI | exemption (safe-to-deploy) |
| `euclid` | 0.22.14 | 2026-03-18 | MIT OR Apache-2.0 | nical | - | UI | imported (mozilla wildcard) |
| `fax` | 0.2.7 | 2026-04-27 | MIT | s3bk | - | none (not compiled for Windows) | exemption (safe-to-deploy) |
| `fdeflate` | 0.3.7 | 2024-12-06 | MIT OR Apache-2.0 | fintelia | - | UI | imported (google) |
| `fearless_simd` | 0.4.1 | 2026-05-16 | Apache-2.0 OR MIT | LaurenzV | - | UI | exemption (safe-to-deploy) |
| `flate2` | 1.1.5 | 2025-10-24 | MIT OR Apache-2.0 | Byron | - | UI | imported (bytecode-alliance, google, zcash) |
| `foldhash` | 0.2.0 | 2025-08-23 | Zlib | orlp | - | UI | imported (bytecode-alliance, google, mozilla) |
| `font-types` | 0.12.7 | 2026-10-15 | MIT OR Apache-2.0 | dfrg | - | UI | exemption (safe-to-deploy) at 0.12.5 + own delta 0.12.5 -> 0.12.7 |
| `getrandom` | 0.3.4 | 2025-10-14 | MIT OR Apache-2.0 | josephlr | build script, build time | none (not compiled for Windows) | own full audit |
| `getrandom` | 0.4.3 | 2026-06-17 | MIT OR Apache-2.0 | Trusted Publishing `github:rust-random/getrandom` | build script, build time | none (not compiled for Windows; through `jobserver` since item 349) | own full audit 0.3.4 + imported deltas to 0.4.3 (isrg, bytecode-alliance, mozilla) |
| `gl_generator` | 0.14.0 | 2019-10-03 | Apache-2.0 | brendanzab | build time | UI | own full audit |
| `glifo` | 0.3.0 | 2026-08-07 | Apache-2.0 OR MIT | LaurenzV | - | none (not compiled for Windows) | exemption (safe-to-deploy) |
| `glow` | 0.17.0 | 2026-03-07 | MIT OR Apache-2.0 OR Zlib | grovesNL | - | UI | exemption (safe-to-deploy) |
| `glutin` | 0.32.3 | 2025-04-30 | Apache-2.0 | kchibisov | build script | UI | own full audit |
| `glutin-winit` | 0.5.0 | 2024-06-08 | MIT | kchibisov | build script | UI | own full audit |
| `glutin_egl_sys` | 0.7.1 | 2025-01-12 | Apache-2.0 | kchibisov | build script | UI | own full audit |
| `glutin_wgl_sys` | 0.6.1 | 2025-01-12 | Apache-2.0 | kchibisov | build script | UI | own full audit |
| `guillotiere` | 0.7.0 | 2026-03-18 | MIT/Apache-2.0 | nical | - | UI | exemption (safe-to-deploy) |
| `half` | 2.5.0 | 2025-03-14 | MIT OR Apache-2.0 | VoidStarKat | - | none (not compiled for Windows) | imported (mozilla) |
| `harfrust` | 0.12.0 | 2026-07-03 | MIT | behdad | - | UI | exemption (safe-to-deploy) |
| `hashbrown` | 0.16.1 | 2025-11-20 | MIT OR Apache-2.0 | rust-lang-owner | - | none (not in the graph since item 352) | exemption (safe-to-deploy), kept as the root of the imported deltas to 0.17.1 |
| `hashbrown` | 0.17.1 | 2026-05-09 | MIT OR Apache-2.0 | rust-lang-owner | - | UI | imported deltas (mozilla) from the exempted 0.16.1 |
| `image` | 0.25.10 | 2026-03-10 | MIT OR Apache-2.0 | 197g | - | UI | exemption (safe-to-deploy) |
| `itertools` | 0.15.0 | 2026-06-16 | MIT OR Apache-2.0 | jswrenn | - | UI | exemption (safe-to-deploy) |
| `jobserver` | 0.1.35 | 2026-07-06 | MIT OR Apache-2.0 | rust-lang-owner | build time | none (not compiled for Windows) | own full audit 0.1.34 + own delta 0.1.34 -> 0.1.35 |
| `khronos_api` | 3.1.0 | 2019-04-01 | Apache-2.0 | brendanzab | build script, build time | UI | own full audit |
| `kittest` | 0.5.0 | 2026-10-05 | MIT OR Apache-2.0 | rerunio | dev only | UI tests (dev) | trusted rerunio (197939) |
| `kurbo` | 0.13.1 | 2026-05-13 | Apache-2.0 OR MIT | tomcur | - | UI | exemption (safe-to-deploy) |
| `libloading` | 0.8.9 | 2025-09-21 | ISC | nagisa | - | UI | own full audit |
| `linebender_resource_handle` | 0.1.1 | 2025-09-16 | Apache-2.0 OR MIT | DJMcNab | - | UI | exemption (safe-to-deploy) |
| `litrs` | 1.0.1 | 2026-10-12 | MIT OR Apache-2.0 | LukasKalbertodt | build time | UI | imported to 0.4.1 (mozilla) + own deltas 0.4.1 -> 1.0.0 -> 1.0.1 |
| `lock_api` | 0.4.14 | 2025-10-03 | MIT OR Apache-2.0 | Amanieu | - | UI | exemption (safe-to-deploy) |
| `log` | 0.4.35 | 2026-10-30 | MIT OR Apache-2.0 | Trusted Publishing `github:rust-lang/log` | build time | UI | imported to 0.4.29 (google, mozilla) + own deltas 0.4.29 -> 0.4.33 -> 0.4.34 -> 0.4.35 |
| `memchr` | 2.8.3 | 2026-07-08 | Unlicense OR MIT | BurntSushi | dev only | none (not compiled for Windows) | imported to 2.7.5 (google, zcash) + own delta 2.7.5 -> 2.8.3 (safe-to-run) |
| `miniz_oxide` | 0.8.9 | 2025-06-09 | MIT OR Zlib OR Apache-2.0 | oyvindln | - | UI | imported (bytecode-alliance) |
| `moxcms` | 0.8.1 | 2026-03-07 | BSD-3-Clause OR Apache-2.0 | awxkee | - | UI | exemption (safe-to-deploy) |
| `nohash-hasher` | 0.2.0 | 2020-02-17 | Apache-2.0 OR MIT | twittner | - | UI | imported (embark-studios) |
| `num-traits` | 0.2.19 | 2024-05-03 | MIT OR Apache-2.0 | cuviper | build script | UI | imported (bytecode-alliance) |
| `once_cell` | 1.21.4 | 2026-03-12 | MIT OR Apache-2.0 | matklad | - | UI | exemption (safe-to-deploy) |
| `parking_lot` | 0.12.5 | 2025-10-03 | MIT OR Apache-2.0 | Amanieu | - | UI | exemption (safe-to-deploy) |
| `parking_lot_core` | 0.9.12 | 2025-10-03 | MIT OR Apache-2.0 | Amanieu | build script | UI | own full audit |
| `peniko` | 0.6.1 | 2026-05-15 | Apache-2.0 OR MIT | waywardmonkeys | - | UI | exemption (safe-to-deploy) |
| `pin-project-lite` | 0.2.17 | 2026-02-27 | Apache-2.0 OR MIT | Trusted Publishing `github:taiki-e/pin-project-lite` | - | UI | imported to 0.2.16 (bytecode-alliance, google, mozilla) + own delta 0.2.16 -> 0.2.17 |
| `png` | 0.18.1 | 2026-02-14 | MIT OR Apache-2.0 | 197g | - | UI | exemption (safe-to-deploy) |
| `polycool` | 0.4.0 | 2025-10-23 | MIT OR Apache-2.0 | jneem | - | UI | exemption (safe-to-deploy) |
| `proc-macro2` | 1.0.107 | 2026-07-19 | MIT OR Apache-2.0 | dtolnay | build script, build time | UI | trusted dtolnay (3618) |
| `profiling` | 1.0.18 | 2026-05-04 | MIT OR Apache-2.0 | aclysma | - | UI | exemption (safe-to-deploy) |
| `pxfm` | 0.1.30 | 2026-07-06 | BSD-3-Clause OR Apache-2.0 | awxkee | - | UI | exemption (safe-to-deploy) |
| `quick-error` | 2.0.1 | 2021-05-07 | MIT/Apache-2.0 | tailhook | - | none (not compiled for Windows) | exemption (safe-to-deploy) |
| `quote` | 1.0.47 | 2026-07-19 | MIT OR Apache-2.0 | dtolnay | build script, build time | UI | trusted dtolnay (3618) |
| `raw-window-handle` | 0.6.2 | 2024-05-17 | MIT OR Apache-2.0 OR Zlib | Lokathor | - | UI | imported (mozilla) |
| `read-fonts` | 0.41.0 | 2026-07-03 | MIT OR Apache-2.0 | cmyr | - | UI | imported (google, mozilla) |
| `scopeguard` | 1.2.0 | 2023-07-17 | MIT OR Apache-2.0 | Amanieu | - | UI | exemption (safe-to-deploy) |
| `self_cell` | 1.3.0 | 2026-07-16 | Apache-2.0 OR GPL-2.0-only | Voultapher | - | UI | exemption (safe-to-deploy) |
| `serde` | 1.0.228 | 2025-09-27 | MIT OR Apache-2.0 | dtolnay | build script | UI tests (dev) | imported (google, isrg, mozilla) |
| `serde_core` | 1.0.228 | 2025-09-27 | MIT OR Apache-2.0 | dtolnay | build script | UI tests (dev) | imported (isrg, mozilla) |
| `serde_derive` | 1.0.228 | 2025-09-27 | MIT OR Apache-2.0 | dtolnay | proc-macro | UI tests (dev) | imported (google, isrg, mozilla) |
| `serde_spanned` | 1.1.2 | 2026-10-08 | MIT OR Apache-2.0 | epage | dev only | UI tests (dev) | imported to 1.1.1 (mozilla) + own delta 1.1.1 -> 1.1.2 (safe-to-run) |
| `simd-adler32` | 0.3.7 | 2023-07-24 | MIT | mcountryman | - | UI | imported (google) |
| `skrifa` | 0.44.0 | 2026-07-04 | MIT OR Apache-2.0 | cmyr | - | UI | imported (google, mozilla) |
| `smol_str` | 0.2.2 | 2024-05-14 | MIT OR Apache-2.0 | Veykril | - | UI | exemption (safe-to-deploy) |
| `static_assertions` | 1.1.0 | 2019-11-03 | MIT OR Apache-2.0 | nvzqz | - | UI | imported (bytecode-alliance) |
| `syn` | 2.0.119 | 2026-07-15 | MIT OR Apache-2.0 | dtolnay | build time | UI | trusted dtolnay (3618) |
| `syn` | 3.0.9 | 2026-10-12 | MIT OR Apache-2.0 | dtolnay | build time | UI | trusted dtolnay (3618) |
| `thiserror` | 2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | dtolnay | build script | UI | trusted dtolnay (3618) |
| `thiserror-impl` | 2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | dtolnay | proc-macro | UI | trusted dtolnay (3618) |
| `tiff` | 0.11.3 | 2026-02-10 | MIT | 197g | - | none (not compiled for Windows) | exemption (safe-to-deploy) |
| `toml` | 1.2.0+spec-1.1.0 | 2026-11-04 | MIT OR Apache-2.0 | epage | dev only | UI tests (dev) | exemption (safe-to-run) |
| `toml_datetime` | 1.1.2+spec-1.1.0 | 2026-10-08 | MIT OR Apache-2.0 | epage | dev only | UI tests (dev) | imported to 1.1.1 (mozilla) + own delta 1.1.1 -> 1.1.2 (safe-to-run) |
| `toml_parser` | 1.1.5+spec-1.1.0 | 2026-10-09 | MIT OR Apache-2.0 | epage | dev only | UI tests (dev) | exemption (safe-to-run) |
| `tracing` | 0.1.41 | 2024-11-27 | MIT | hds | - | UI | imported (mozilla) |
| `tracing-attributes` | 0.1.31 | 2025-11-26 | MIT | hds | proc-macro | none (not compiled for Windows) | imported to 0.1.30 (bytecode-alliance, mozilla) + own delta 0.1.30 -> 0.1.31 |
| `tracing-core` | 0.1.36 | 2025-12-18 | MIT | hds | - | UI | imported (bytecode-alliance, mozilla; mozilla delta 0.1.34 -> 0.1.36) |
| `unicode-general-category` | 1.1.0 | 2025-09-16 | Apache-2.0 | wezm | build script | UI | own full audit |
| `unicode-ident` | 1.0.27 | 2026-10-12 | (MIT OR Apache-2.0) AND Unicode-3.0 | dtolnay | build time | UI | trusted dtolnay (3618) |
| `unicode-properties` | 0.1.5 | 2026-10-31 | (MIT OR Apache-2.0) AND Unicode-3.0 | Manishearth | - | UI | exemption (safe-to-deploy), item 352 |
| `unicode-segmentation` | 1.13.3 | 2026-06-01 | MIT OR Apache-2.0 | Manishearth | - | UI | imported (mozilla wildcard) |
| `uuid` | 1.29.0 | 2026-10-23 | Apache-2.0 OR MIT | KodrAus | - | UI | exemption (safe-to-deploy) |
| `vello_common` | 0.2.0 | 2026-08-07 | Apache-2.0 OR MIT | LaurenzV | - | UI | exemption (safe-to-deploy) |
| `vello_cpu` | 0.2.0 | 2026-08-07 | Apache-2.0 OR MIT | LaurenzV | - | UI | exemption (safe-to-deploy) |
| `version_check` | 0.9.5 | 2024-07-25 | MIT/Apache-2.0 | SergioBenitez | build time | UI | imported to 0.9.4 (google) + own delta 0.9.4 -> 0.9.5 |
| `web-time` | 1.1.0 | 2024-03-01 | MIT OR Apache-2.0 | daxpedda | - | UI | imported (mozilla) since item 349; exemption before |
| `weezl` | 0.1.12 | 2025-11-11 | MIT OR Apache-2.0 | 197g | - | none (not compiled for Windows) | exemption (safe-to-deploy) |
| `windows` | 0.62.2 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-collections` | 0.3.2 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-core` | 0.62.2 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-future` | 0.3.2 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-implement` | 0.60.2 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | proc-macro | UI | trusted kennykerr (64539) |
| `windows-interface` | 0.59.3 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | proc-macro | UI | trusted kennykerr (64539) |
| `windows-numerics` | 0.3.1 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-result` | 0.4.1 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-strings` | 0.5.1 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-sys` | 0.52.0 | 2023-11-15 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-sys` | 0.60.2 | 2025-06-12 | MIT OR Apache-2.0 | kennykerr | - | none (not in the graph since item 349) | trusted kennykerr (64539) |
| `windows-targets` | 0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows-targets` | 0.53.5 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | none (not in the graph since item 349) | trusted kennykerr (64539) |
| `windows-threading` | 0.2.1 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | - | UI | trusted kennykerr (64539) |
| `windows_x86_64_msvc` | 0.52.6 | 2024-07-03 | MIT OR Apache-2.0 | kennykerr | build script | UI | trusted kennykerr (64539) |
| `windows_x86_64_msvc` | 0.53.1 | 2025-10-06 | MIT OR Apache-2.0 | kennykerr | build script | none (not in the graph since item 349) | trusted kennykerr (64539) |
| `winit` | 0.30.13 | 2026-03-02 | Apache-2.0 | kchibisov | build script | UI | own full audit |
| `winnow` | 1.0.5 | 2026-11-05 | MIT | epage | dev only | UI tests (dev) | exemption (safe-to-run) |
| `xml-rs` | 0.8.29 | 2026-08-06 | MIT | kornelski | build time | UI | own full audit |
| `zerocopy` | 0.8.27 | 2025-09-06 | BSD-2-Clause OR Apache-2.0 OR MIT | joshlf | build script | UI | imported (mozilla) |
| `zune-core` | 0.5.3 | 2026-08-07 | MIT OR Apache-2.0 OR Zlib | etemesi254 | - | none (not compiled for Windows) | exemption (safe-to-deploy) |
| `zune-jpeg` | 0.5.15 | 2026-03-26 | MIT OR Apache-2.0 OR Zlib | etemesi254 | - | none (not compiled for Windows) | exemption (safe-to-deploy) |

## 11. Non-crate components

Not crates and not vetted by cargo-vet; the vendor-loading rules of the threat model govern them (path, file and
ancestor ACLs, SHA-256 on a held handle, version, signer, no network revocation lookup).

| Component | Version | Licence | Runs in | Expected signer |
|---|---|---|---|---|
| Ryzen Master Monitoring SDK (public) | 3.1.1.5478, installed by the user at M0b | AMD SDK licence; never redistributed; its headers are read only at build time from the user's SDK folder (`PERFY_RMSDK_DIR`) | `--helper rmsdk` under the broker | Advanced Micro Devices (embedded Authenticode) |
| Ryzen Master Monitoring SDK, as installed (checked read-only 2026-10-03) | 3.1.1.5478 in `C:\Program Files\AMD\RyzenMasterMonitoringSDK\` (`AMDRMMONITORSDKPATH`); `bin\Device.dll` SHA-256 8DB02788D268AAEC250B332BF343AF49CF6562AC101F1FC2F170F0BBB81BB497, `bin\Platform.dll` 38FB8D5D2A815DD0AD7903E5CF5C016C992F0A3BF9E2BE718B972D6BF4669C88; driver `AMDRyzenMasterDriver.sys` 3.2.0.0 (service `AMDRyzenMasterDriverV32`, System32 copy identical to the SDK's, automatic start, running); folder and every ancestor admin-only; all 78 PE files validly signed (7 AMD, 71 Qt for the bundled sample app) | as above | `--helper rmsdk` (M4b) | Advanced Micro Devices; the driver catalog by Microsoft Windows Hardware Compatibility Publisher |
| ADLX and ADL runtime | `amdadlx64.dll` 1.5.0.124, `atiadlxx.dll` 7.26.20.1616 (System32, from AMD driver 32.0.32015.7029) | AMD driver files; ADL headers MIT (own FFI); ADLX SDK headers under AMD's restrictive licence and not used (only the MIT `amd-adlx`) | agent | Microsoft Windows Hardware Compatibility Publisher (catalog); accepted by signer and version window (SG3a D1, option B: branch 32.0, build at least 32.0.31041.3013, until 2027-10-04), the SHA-256 values of the audited builds 32.0.31041.3013 (SG3a) and 32.0.32015.7029 (209 ADLX-PIN, [ADLX-PIN-2026-11-10.md](audits/ADLX-PIN-2026-11-10.md)) kept as markers (`perfy_model::amd_runtime`; `perfy-collector doctor` flags another build) |
| ADL SDK headers (source of the hand-written ADL FFI, M4a.6) | `https://github.com/GPUOpen-LibrariesAndSDKs/display-library` at commit `84c881cb2136f04287eb3af12de00a9e2867aa9e` (2025-04-11, "ADL 18.1 update"; fetched read-only with git on 2026-10-04, approved); only `include/adl_defines.h`, `include/adl_structures.h` and `include/adl_sdk.h` are used | MIT, stated in the header of each of the three files (AMD's copyright line for 2016-2022, then "MIT LICENSE: Permission is hereby granted, free of charge, ..."); the repository has no licence file. Not used: the samples (an "AS IS" notice without a grant) and `Public-Documents` (ADL SDK EULA). No header is committed: `perfy-gpu-amd/src/adl.rs` re-types the few structures and constants it needs, with a provenance comment | agent (with the ADL runtime above) | not applicable (source text) |
| NVML runtime (CP.1) | `nvml.dll` of the NVIDIA driver (System32 for DCH drivers, else `NVIDIA Corporation\NVSMI`) | NVIDIA driver file, never redistributed | agent | NVIDIA Corporation (embedded Authenticode); accepted by signer and FileVersion range `[8.17.15.5000, 8.17.17.0)` (drivers 5xx and 6xx) until 2027-10-10, no hash (C-D4; `perfy_gpu_nvidia::pins`) |
| NVML API documentation (source of the hand-written NVML declarations, CP.1, C-D1) | NVIDIA's NVML API Reference, `docs.nvidia.com/deploy/nvml-api/latest/` (last updated 2026-09-09; function signatures, structure members, enumerator names), and the archived R535 reference `docs.nvidia.com/deploy/archive/R535/nvml-api/` for the numeric values the current pages do not print; read on 2026-10-10 with a generic User-Agent | documentation pages (NVIDIA terms of use); `nvml.h` itself, with its royalty-free notice that requires NVIDIA's disclaimer "in the user documentation and internal comments to the code", is not used, fetched for the declarations or committed. Perfy restates interface facts (names, member order and types, numeric values) in its own declarations (`perfy-gpu-nvidia/src/ffi.rs`, `codes.rs`), so the header's disclaimer requirement does not arise; to review if a header-derived declaration is ever added | agent (with the runtime above) | not applicable (documentation) |
| PresentMon console exe | 2.6.0 (2.5.1 until 2026-11-19), bundled in the FrameTiming feature (DEC-95, M8.1; §11.1) | MIT | collector child process | Intel Corporation (embedded Authenticode) |
| PawnIO | 2.2.0, installed by the user before M9, without the "expose to non-administrators" option (§11.2) | driver GPL-2.0-or-later with an exception for IOCTL-only and LGPL callers; PawnIOLib LGPL-2.1 or later; modules LGPL-2.1 | `--helper pawnio` under the broker | `PawnIOLib.dll`: `namazso.eu` (embedded Authenticode, `O=namazso`); the driver catalog by Microsoft Windows Hardware Compatibility Publisher |
| PawnIO modules | 0.2.11, the official signed release (§11.2); never committed, fetched by `cargo xtask tools pawnio-modules-fetch` | LGPL-2.1-or-later (the release's `COPYING` travels with them) | loaded into the PawnIO driver by `--helper pawnio` | PawnIO's own module signature, checked by the driver; Perfy binds each file by SHA-256 |
| VC++ runtime | the build toolset's static libraries (`libvcruntime`, `libcmt`, `libcpmt`), linked in (DEC-186) | Microsoft | every exe; the Universal CRT comes from Windows through its API sets | Microsoft (toolset pinned in security/tools.md) |

### 11.1 Bundled third-party executables

The MSI bundles one third-party executable, PresentMon (DEC-95). It is not a crate: cargo-vet and cargo-deny do not
cover it. Its rules: a pinned release at least 14 days old; never committed (`cargo xtask licence` refuses its file
name and any executable); never downloaded at run time; fetched once by `cargo xtask tools presentmon-fetch` into
`%LOCALAPPDATA%\Perfy-tools\presentmon-<release>\` and re-verified (size, SHA-256, Authenticode signer and thumbprint)
before every use by `cargo xtask tools presentmon-verify` and by `cargo xtask msi`; verified again by the collector
on a held handle before every start (vendor rules, security-architecture.md §3). Its licence text is committed as
`installer/third-party/PresentMon-LICENSE.txt` with a pinned SHA-256 (licence scan) and installed next to it.

| Item | Value |
|---|---|
| Release | GitHub `GameTechDev/PresentMon`, tag `v2.6.0` (a lightweight tag on commit `e13fce6acdb55a808fd8318175a56863e532d95f`, branch `release/2.6.0`), published 2026-09-21 17:30 UTC; asset `PresentMon-2.6.0-x64.exe` uploaded 2026-09-21 17:23 UTC by the release author, the same account that published and uploaded 2.5.1 |
| Why this release | Item 357 (2026-11-19): the newest release, 59 days old, past the 14-day cooldown; DEC-102 had kept 2.5.1 through SG4 and left 2.6.0 to a separate pin change. |
| URL | `https://github.com/GameTechDev/PresentMon/releases/download/v2.6.0/PresentMon-2.6.0-x64.exe` |
| Size, SHA-256 | 980,320 bytes; `b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af`, equal to the digest GitHub publishes for the asset |
| Signature | Authenticode (embedded), status Valid ("Signature verified."); leaf `CN=Intel Corporation, O=Intel Corporation, S=California, C=US`, SHA-1 thumbprint `BF07AF4995EFFDB3CAA3466D6AB616136A1762CC`, SHA-256 `9DFB5A13762590C757C829F8716CFAFAB5B8864B72C4F19727E054D34B78DF5F`, serial `41751522E5A625D84E2F4EB83167D0CE`, RSA 3072, code-signing EKU only, issued by Sectigo Public Code Signing CA R36 (`0BC5E76773D2E44FC9903D4DFEFE451553BBEC4A`) under Sectigo Public Code Signing Root R46 (`CCBBF9E1485AF63CE47ABF8E9E648C2504FC319D`), valid 2026-08-01 to 2027-08-01; timestamped by Sectigo Public Time Stamping Signer R37 (`E97818A928DA150A9FE1BF9CCC7AABB9A00EEEAC`), so the signature stays valid after the certificate expires |
| Signing certificate renewal | Decision of 2026-11-19 (item 357): the new leaf certificate is accepted and its thumbprint replaces the previous one in `xtask/src/presentmon.rs`. Reason: a yearly renewal of an expired certificate. The certificate that signed 2.5.1 (`4B923D74...`, below) expired on 2026-08-10; the new one (with a new key pair) has the same subject, the same issuing CA and root, the same timestamp signer, and the release comes from the same account; the asset's SHA-256 equals GitHub's digest. The collector's run-time check pins the leaf signer name `Intel Corporation`, which is unchanged |
| Version | No version resource (no `VS_VERSIONINFO`; `Get-Item` reports no file version, `--help` prints `PresentMon 2.6.0`). The release is bound to the file by the SHA-256; the collector's verifier requires the resource to stay absent (`VersionRule::Absent`) |
| Image flags | x64; ASLR (high entropy), NX, Control Flow Guard (DllCharacteristics 0xC160, as 2.5.1); linked 2026-08-31 21:47 UTC |
| Licence | MIT, Copyright (C) 2017-2024 Intel Corporation (`LICENSE.txt` at the tag commit, 1,067 bytes, SHA-256 `4c949341b1893c8c6ad82f7fb4eedf622cd1fd9c22a9af8f19b2dac19d1947b6`, unchanged since 2.5.1, so `installer/third-party/PresentMon-LICENSE.txt` stays). The repository's `THIRD_PARTY.txt` lists ADL (MIT), NVAPI (MIT) and CEF (BSD-3-Clause) notices for the service and the capture application, which the console executable does not contain *(not verified against the binary)* |
| Changes that reach Perfy (source at the two tag commits, read as data) | The console sources changed in `CommandLine.cpp`, `CsvOutput.cpp`, `MainThread.cpp`, `OutputThread.cpp` and `PresentMon.hpp` only: a new opt-in `--write_display_metadata` (columns `VidPnSourceId`, `LayerIndex` after `PresentFlags` and `PresentId` last), an overflow counter read through a getter, and no pruning during ETL replay. The flags Perfy passes, their defaults, the header and rows for its arguments (28 columns), `Console.cpp` (output encoding) and the exit paths are unchanged. In `PresentData`, the trace session adds the D3D12 pipeline-state events only when `mTrackD3D12ShaderCompilation` is set (the console never sets it) and two Intel-PresentMon frame-type events only with `--track_frame_type`; the providers enabled for Perfy's arguments are unchanged. The consumer (`PresentMonTraceConsumer.cpp`, new `InterPresentActivity`) and the shared metrics code changed (OS flip events, per-display attribution), so the values can differ from 2.5.1's; a real capture checks them (sensors.md §8) |
| Runs in | the collector's child process, FrameTiming feature only (sensors.md §8) |
| Before 2.6.0 | 2.5.1 from 2026-10-04 (M8.1) to 2026-11-19: tag `v2.5.1` (commit `3e06c7dcb922e411bae38503b51ab501be61c37f`), published 2026-06-29 23:58 UTC, chosen as the newest console release at least 14 days old on 2026-10-04 (v2.6.0 was 13 days old; v2.5.0 has no downloadable asset); `PresentMon-2.5.1-x64.exe`, 956,768 bytes, SHA-256 `9bec3083069f58f911e6a512f4806db51a27bd096103087bc1d05ef54c80a191`; leaf certificate SHA-1 `4B923D748E9EBE27252FDBA244342C1888A2D23E`, SHA-256 `1A4AFC490479AAD190BB2A57C1AC26B1E0E6A16F56A990F02AE8CBC72008E88C`, same subject and issuer, valid 2025-08-10 to 2026-08-10, timestamped by the same R37 signer; no version resource; DllCharacteristics 0xC160; the same licence text |

### 11.2 PawnIO and its modules (M9.1)

PawnIO is installed by the user (DEC-33); Perfy never installs it, never starts its driver and never ships
`PawnIOLib.dll`. The broker's PawnIO helper loads `PawnIOLib.dll` from the admin-only `PawnioDir` setting through
the vendor loader (security-architecture.md §3: held handle, one link, admin-only file and ancestors, SHA-256,
version, signer) and loads three official signed modules, which Perfy ships: the Broker feature installs them with their `COPYING` into
`C:\Program Files\Perfy\pawnio\` (M9.13, §12). A fourth, IntelMSR, is allow-listed for read-only MSR reads but has
no pin and is never loaded until the CP.2 gate (cpu-support.md §9.2). The pins
are compiled into the broker (`perfy-broker` `broker::pins::PAWNIO`); the module pins are also in
`xtask/src/pawnio.rs`, and a test keeps both equal. Read read-only on 2026-10-05; `hw_the_installed_pawnio_matches_the_pins`
repeats the check of the installation (loader steps 1 to 5 on `PawnIOLib.dll`, driver pre-flight), loading nothing.

| Item | Value |
|---|---|
| Installation | `C:\Program Files\PawnIO\` (`PawnIOLib.dll`, `PawnIOLib.h`, `PawnIOUtil.exe`, `uninstall.exe`); folder and files owned by Administrators, no write right for standard users (admin-only under the loader rules) |
| `PawnIOLib.dll` | 39,248 bytes, FileVersion 2.2.0.0, SHA-256 `D71F62627D66983BB9F5B1C269F27BCD8C1B8A46E794377A6330F84C198F4443`; Authenticode Valid, leaf `E=admin@namazso.eu, CN=namazso.eu, O=namazso, L=Debrecen, C=HU`, SHA-1 thumbprint `F380DCC9F706E2756A5047B832FFE719E1BC35F5`, valid to 2027-08-05, timestamped; imports `ntdll.dll` and `kernel32.dll` only (no VC runtime); DllCharacteristics 0x0160 (high-entropy ASLR, dynamic base, NX; no CFG, not CET compatible) |
| PawnIOLib behaviour (source tag `2.2.0` of `namazso/PawnIO`, read as data) | `pawnio_open` is `NtOpenFile(\Device\PawnIO, GENERIC_READ \| GENERIC_WRITE)`; `pawnio_load` and `pawnio_execute` are `NtDeviceIoControlFile` (IOCTL codes 0x821 and 0x841 of device type 41394, buffered); the function name is cut to 31 characters; no SCM, registry or file access |
| Driver | service `PawnIO`, kernel driver, demand start, running; image `\SystemRoot\System32\DriverStore\FileRepository\pawnio.inf_amd64_a72a2f969b8b7496\PawnIO.sys`, 136,504 bytes, FileVersion 2.2.0.0, SHA-256 `FCA6E7D58B0CF38DBB913A2B9E532F48629145D395F454B16A9F58E97B8D3940`, catalog-signed (`PawnIO.cat`) by Microsoft Windows Hardware Compatibility Publisher; the INF sets the device descriptor `D:P(A;;GA;;;SY)(A;;GA;;;BA)` (the "expose" option changes it). A zero-access open of the device as the user was refused on 2026-10-04 |
| Module release | GitHub `namazso/PawnIO.Modules`, tag `0.2.11` (commit `52a7e536dff3e53c96917a28caac5e0fa6510696`), published 2026-08-30 01:59 UTC (36 days before the pin, past the 14-day cooldown); asset `release_0_2_11.zip`, 69,582 bytes, SHA-256 `43608cb89bc84247fef1368a139013f7d043e17db6d6c8dfc9b46bf0905a81f4`, equal to the GitHub asset digest |
| Modules used | `LpcIO.bin` 18,076 bytes `b3896a1cab0d808fca31fe2ebcae045d59dac690da87b17c858bb8da357eb45e`; `AMDFamily17.bin` 10,652 bytes `dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91`; `SmbusPIIX4.bin` 42,404 bytes `91f9b4b1c39e3d399ce48477a89d8f6bd3e58a2241064a4daec3a1513dff56e5`. Allow-listed, not pinned: `IntelMSR.bin` (cpu-support.md §4.4: `ioctl_read_msr` of seven constant addresses, on `GenuineIntel` only); its size and SHA-256 are taken from the official release file at the CP.2 gate, until then the helper never reads or loads it, and `cargo xtask licence` already refuses the file by name (`NEVER_COMMITTED`). Not used: the other 20 modules, among them `RyzenSMU` (SMU commands) |
| Licence | `COPYING` of the release, the LGPL 2.1 text (27,032 bytes, CRLF, SHA-256 `1e7e6bae5a5bde32f1ae5a7c37a082d1ab03cf89354f7f936ac40be9e39a6531`), installed next to the modules unchanged; source: the tag above |
| Functions Perfy calls | the compile-time allow-list of the helper (security-architecture.md §6), per module: IntelMSR gets `ioctl_read_msr` only, AMDFamily17 no MSR function; module functions that write MSRs, select an SMBus port, change the SMBus clock or write a Super I/O register other than the device select are never called |

### 11.3 Facts data files (DEC-113)

`crates/perfy-analyze/data/oem.tsv` (OEM system BIOS facts) and `crates/perfy-analyze/data/boards.tsv` (retail board
facts) are data, not code: they are compiled into `perfy-analyze` with `include_str!`, and so into `perfy.exe` and
`perfy-collector.exe`, and parsed by bounded parsers that never panic (property tests over mutated input). They add
no crate, no build script and no network access: the developer fetchers of `scripts/dev/facts` run outside Perfy, and
`cargo xtask facts` (standard library only) builds the files.

Licence note: only facts are stored, never vendor text. A row holds identifiers and measurements (vendor, SMBIOS
product or system key, chipset, socket, memory type, slot count, maximum capacity, BIOS version, BIOS date; `oem.tsv`
also the vendor's model name and its catalog's domain), and each vendor's header line names its official sources by
domain. No description, release note, manual text, image, URL path or other vendor prose is committed; the downloaded
pages, catalogs, archives and manual texts stay in the gitignored `target\facts\` cache. Text fields are restricted
to printable ASCII within length caps, so no markup or instruction-like text can enter. `cargo xtask licence` and
leakcheck run on the files at every commit.

### 11.4 Fonts of the window (DEC-174)

`perfy.exe` embeds two fonts with `include_bytes!` (`crates/perfy/src/ui/fonts.rs`): Inter (text) and Lucide (icons).
They are assets, not crates: no code, no build script, nothing loaded at run time from outside the executable. They
are committed cut down to the characters and icons the window uses, under `assets/fonts/`, with their provenance and
the exact way they were made in [assets/fonts/README.md](../../assets/fonts/README.md). The rules of a dependency
apply to them: a pinned release at least 14 days old, the SHA-256 of every committed file pinned in the licence scan
(`xtask/src/licence.rs` `HASHED_ASSETS`), the licence texts committed next to them and compiled into Settings, About,
and a parse check in the tests (`ui::fonts`). egui parses them with `skrifa` and shapes text with `harfrust`, the
crates already in the UI tree (§10.8).

| Font | Release | Licence | Files | Size in `perfy.exe` |
|---|---|---|---|---|
| Inter | 4.1 (GitHub `rsms/inter`, 2024-11-16) | SIL OFL 1.1 (no Reserved Font Name) | Regular, Medium, SemiBold, cut down to Latin, Greek, Cyrillic, punctuation and symbols, tabular digits by default | 372,172 bytes |
| Lucide | `lucide-static` 1.61.0 (npm, 2026-10-21) | ISC; the icons derived from Feather under MIT (both notices in the licence file) | 86 icons (`assets/fonts/icons.txt`) | 32,128 bytes |

The cutting tool, fontTools 4.67.0, is a developer tool recorded in [tools.md](tools.md); it never ships.

## 12. Residual risks and open points

Residual risks (accepted in planning; details in the [threat model](threat-model.md)):

- R12 supply chain: reduced by allow-lists, cargo-vet, cargo-deny, trusted-entry expiry, cooldown and gates.
- R13 build-time compromise in the developer session (AR1, no separate build account): reduced by safe-to-deploy audits
  of all build-time code, not eliminated. B10 (separate build account or Windows Sandbox builds) stays in the backlog.
- R14 defects in unsafe code and in-house replacements (AR10).
- R15 egui tree: 113 crates on normal and build edges, 36 of them compiled under an exemption (AR4, §10.5, §3.6).
- Prebuilt `std`, `core` and `alloc` are not CFG-instrumented or overflow-checked on the stable toolchain (AR2, LP-8).

Open points:

- cargo-vet (0.10.3 as 0.10.2 before) is built from crates.io sources, so its own dependency tree ran build code in the
  developer session; Perfy's cargo-vet setup does not certify that tree.
- `toml` dev-dependency: the `toml` 1.2.0 stack is in the dev tree through `egui_kittest` (exempted at safe-to-run,
  §3.6). The DEP-8 differential tests can use it once `perfy-model` declares it as a dev-dependency; until then
  hand-checked documents stand in (`crates/perfy-model/src/toml_subset_tests.rs`).
- `serde_derive` 1.0.228 (dev tree) is covered by imported audits (resolved at M5.0.2).
- `rerunio` is user-id 197939 (recorded at M5.0.2, §3.4).
- winit 0.30.13 drop-target unsoundness, `Winit::ExecMsg` and the glutin driver-trust gaps (§3.5) are worth
  reporting upstream; Perfy's conditions make them unreachable or accepted.
- The MSI custom actions (M3b): no separate crate. `perfy_setup` is the cdylib target of `perfy-broker`, so its
  `#[unsafe(no_mangle)]` exports are inside a crate already allowed to contain `unsafe`.
- Static CRT (`-C target-feature=+crt-static`): decided by DEC-186 for every executable (the hybrid CRT: the UCRT
  from Windows), and the Ryzen Master shim compiles with `/MT`; the custom-action DLL is fully static.
- DD3 (M3b): settled, WiX (DEC-83; 7.0.1 since item 356, §9).
- PawnIO modules in the MSI (M9.12, DEC-105): the Broker feature installs the three pinned modules and `COPYING`
  into `C:\Program Files\Perfy\pawnio\`; `cargo xtask msi` takes them from the verified `pawnio-modules-0.2.11`
  folder, checks each copy against its pin, and the lint checks the packed bytes (`--pinned`); the lint record
  carries `pawnio_modules`.
- `windows-sys` 0.100 is expected to rename every feature (research); the move from 0.61.2 is a deliberate migration
  with its own review, not a routine update.

## 13. Sources

- Approved plan, 2026-10-03 (decisions): §3, §4.1, §4.4, §4.7, §4.8, §9, §10.
- Detailed pre-condensed plan (technical detail): §3.0, §3.3, §3.7, §3.8, §3.9, §3.10, §4 (M0.5, M0.6, M0.8), §5 (V1,
  V8, V9), §8 (R12-R15), §9 (B8-B10).
- Security review `wf_e7219b8e-765`: DEP-1 to DEP-10 and the dependencies checklist; ADV-06 and ADV-07; LP-8.
- Design review `wf_e72bb429-52a`: items A14 and VR-14 (licence and source policy, networking bans, soft-fork rule).
- Research `wf_79bd1fb9-077`: rust-ecosystem findings (versions, DuckDB, bincode, advisories); gpu-amd and critic
  findings on `amd-adlx`, PawnIO and PresentMon licences.
- MSI research `wf_fb9cc75b-d0d`: WiX 7.0.0 provenance and licence, `perfy-msi-ca` and `perfy-setup` rules, static CRT
  question.
- Local read-only checks, 2026-10-03: manifests of `rusqlite` 0.40.2, `libsqlite3-sys` 0.38.2, `windows-sys` 0.61.2,
  `windows-link` 0.2.1 and `cc` 1.4.6 under `%USERPROFILE%\.cargo\registry\src`, and `libsqlite3-sys`'s `sqlite3.h`.
