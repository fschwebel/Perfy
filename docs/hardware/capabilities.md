# Hardware capabilities of the development PC (M0b.7)

Every provider for the development PC's parts (an AMD processor, an AM5 board and an AMD graphics card) delivers in the
released version: native sources in the collector as `NT SERVICE\Perfy` with Performance Monitor Users (558); ADLX,
ADL and the AIO cooler in the agent; the Ryzen Master SDK and PawnIO in SYSTEM broker helpers (measured 2026-10-10 and
2026-10-15, §3.3). The Intel MSR path is implemented and tested on fakes and fixtures only; it has not run on Intel
hardware (§9). The NVIDIA path ran once on NVIDIA hardware, on a rented Tesla T4 (2026-11-09, §6.1).

Status: final, 2026-10-16; wording revised and §7, §9 rechecked 2026-11-02, §10 point 8 added 2026-11-08 (M0b.7: adds
the installed service under the mitigation set (SG2R-F08, §3.3), ADL PMLog (M4a.7, §6), the batch-3 Ryzen Master fields
in production (M4b.5, §5), the PawnIO batches, pins and allowed calls (M9, DEC-107, DEC-116, DEC-118, §8), NVML
(DEC-123, §6.1), CPU support and the IntelMSR state (cpu-support.md, next steps 59 and 66, §9); first written 2026-10-04
from the M0b.2 and M0b.5 runs, non-elevated M9 checks added 2026-10-05); checked against the code 2026-12-31 (0.3.485)

Each statement is measured (date and record), documented (source) or marked *(unverified)*
([report-style.md](../dev/report-style.md) §2). Related: [../design/sensors.md](../design/sensors.md) §2 (provider
table) and §13 (probe protocol), [../design/security-architecture.md](../design/security-architecture.md) §3-§7,
[../design/cpu-support.md](../design/cpu-support.md), [../design/compatibility.md](../design/compatibility.md),
[../security/dependencies.md](../security/dependencies.md) §11,
[../security/threat-model.md](../security/threat-model.md) TM-38, gate items SG1-15 and SG2-13. Serial numbers,
account SIDs, UUIDs and MAC addresses are left out of this document (conventions.md §4).

## 1. Runs

| Run | Date (UTC) | Account and token | Process | Output |
|---|---|---|---|---|
| User, baseline | 2026-10-03 (M0b.2) | the interactive user, medium integrity, 5 standard privileges | `perfy-probe` | `user-baseline` (scratch, not committed) |
| User, mitigated | 2026-10-03 (M0b.2) | as above, collector mitigation set applied first | `perfy-probe --mitigations` | `user-mitigated` |
| Virtual account, no group | 2026-10-04 09:30 (batch 1) | `NT SERVICE\Perfy`, service SID unrestricted, required privileges SeChangeNotifyPrivilege; high integrity (S-1-16-12288), session 0, not elevated | temporary demand-start service from `C:\Program Files\Perfy\probe\` | `probe-vaccount-none.json` |
| Virtual account + 558 | same batch | as above, member of Performance Monitor Users | same | `probe-vaccount-558.json` |
| Virtual account + 559 | same batch | as above, member of Performance Log Users | same | `probe-vaccount-559.json` |
| SYSTEM, privileges removed | same batch | S-1-5-18, system integrity, 27 privileges removed, SeChangeNotifyPrivilege kept; PDH limited to provider-free (v2) objects (SG1-F15) | one-shot scheduled task | `probe-system-dropped.json` |
| `rm_probe`, batch 1 | 2026-10-04 09:31 | SYSTEM, privileges removed | helper in a job with the enabled mitigation set; a second "strict" helper adds PROHIBIT_DYNAMIC_CODE and Win32k disable | `rm-probe-rm-probe.json`, `rm-probe-helper-enabled-set.json` |
| `rm_probe`, batch 2 | 2026-10-04 11:08 | SYSTEM; SeIncreaseBasePriorityPrivilege kept only where a variant asks for it | five helper variants (§5) | `rm-probe-*.json` |

The result files are in the staging folders `C:\ProgramData\PerfyAdmin-20261004T093058Z-0127b927\results\` (batch 1)
and `C:\ProgramData\PerfyAdmin-20261004T110842Z-de62e743\results\` (batch 2). They stay out of the repository because
they hold the machine's SIDs and device facts. Every probe service run stopped with exit code 0, and the batch removed
the service, the memberships and the folders afterwards (batch 1 result JSON, steps `cleanup`,
`no-service-sid-member`, `service-removed`, `folders-removed`).

In all three group states, the virtual account's token held one privilege, SeChangeNotifyPrivilege (enabled). The
collector's start check, which requires SeChangeNotifyPrivilege to be the only privilege, therefore holds for the
account the installer configures.

Later runs used in §3 to §8 (results committed only where linked):

| Run | Date (UTC) | Account and process | Record |
|---|---|---|---|
| Ryzen Master batch 3 (M0b.5c) | 2026-10-04 13:18 | SYSTEM, helper variants | §5; `target\captures\m0b5c-batch3\` (gitignored) |
| ADL dump (M4a.7) | 2026-10-04 | the user, `adl_dump` | [m4a-adl-dump.json](m4a-adl-dump.json), §6 |
| MSI-T4, staged upgrade with the Broker feature | 2026-10-05 | installed services, 0.1.113 | [msi-tests.md](../dev/msi-tests.md) MSI-T4 |
| Staged PawnIO batch 1 | 2026-10-06 19:48 | SYSTEM, console broker | `pawnio-values-20261006T194831Z.csv`; sensors.md §10.1 |
| Staged PawnIO batch 2, then PawnIO on (0.1.143) | 2026-10-09 | same | DEC-116 (`PerfyAdmin-20261009T193454Z`) |
| Staged PawnIO batch 3, then upgrade to 0.1.220 | 2026-10-10 06:56 | same | DEC-118 (`PerfyAdmin-20261010T065618Z`; DEC-118 dates it 2026-10-11) |
| Live audit LB of the installed service | 2026-10-10 13:10-13:14 | release 0.1.228, window and agent | [live-audit-0.1.228](../design/review-notes/live-audit-0.1.228-2026-10-10.md) |
| Live audit LC of the installed service | 2026-10-15 18:08-18:26 | release 0.1.352, window and agent | [live-audit-0.1.352](../design/review-notes/live-audit-0.1.352-2026-10-15.md) |

## 2. Source matrix

46 probe sources. "ok" means the call returned data in the expected shape; failures give the API and the code.

| Sources | User | User, mitigated | VA, no group | VA + 558 | VA + 559 | SYSTEM, no privileges |
|---|---|---|---|---|---|---|
| `os.version`, `process.token` | ok | ok | ok | ok | ok | ok |
| PDH `Processor Information`, `GPU Engine`, `GPU Adapter Memory`, `GPU Local Adapter Memory`, `GPU Non Local Adapter Memory`, `GPU Process Memory`, `Energy Meter` (7 sets) | ok | ok | fail: `PdhCollectQueryData` 0x800007D5 | ok | ok | ok |
| PDH `Memory`, `Paging File`, `PhysicalDisk` (3 sets, Perflib v1 objects) | ok | ok | fail: `PdhCollectQueryData` 0x800007D5 | ok | ok | refused by design: v1 object in a privileged run (SG1-F15) |
| NtQSI classes 2, 5, 80, 88 | ok | ok | ok | ok | ok | ok |
| CPU topology, CPU sets | ok | ok | ok | ok | ok | ok |
| EMI (`amdppm` energy meters) | ok | ok | ok | ok | ok | ok |
| D3DKMT: adapter enumeration, device ids, PnP key, `ADAPTERPERFDATA`, WDDM 2.7 caps, segment sizes, statistics (7) | ok | ok | ok | ok | ok | ok |
| Storage: zero-access open, device descriptor, device number, seek penalty, power state, device temperature, NVMe health log, ATA device statistics, predict failure (9) | ok | ok | ok | ok | ok | ok |
| Storage: adapter temperature (`StorageAdapterTemperatureProperty`) | fail: `DeviceIoControl` 0x45D | fail: 0x45D | fail: 0x45D | fail: 0x45D | fail: 0x45D | fail: 0x45D |
| IP Helper: `GetIfTable2`, `GetIfEntry2`, TCP statistics | ok | ok | ok | ok | ok | ok |
| WLAN: open, RSSI, channel number, interface state | ok | ok | ok | ok | ok | ok |
| SMBIOS, PCIe link properties, effective power mode | ok | ok | ok | ok | ok | ok |
| Totals | 45 ok, 1 failed | 45 ok, 1 failed (+7 mitigation results, all applied and read back) | 35 ok, 11 failed | 45 ok, 1 failed | 45 ok, 1 failed | 42 ok, 4 failed |

Reason codes:

- 0x800007D5 is `PDH_NO_DATA`: without 558 or 559 the service SID has no access to the performance data, so every PDH
  set returns no data. Membership in either group is enough (measured). The installer always adds the service SID to
  558 (`perfy-broker` `setup::plan::GROUP_MONITOR`); 559 belongs to the frame-timing feature (M8).
- 0x45D is `ERROR_IO_DEVICE`: no storage adapter of this machine answers the adapter-temperature property, for any
  account, as sensors.md §6.2 predicted; the disk-health provider reads the device temperature instead.
- Session 0 (the virtual account) answers D3DKMT, WLAN and EMI exactly as the user's session does, so GPU load and
  VRAM, the D3DKMT temperature fallback and Wi-Fi stay in the collector (sensors.md §2 "Session 0 verified at M0b").
- Laptop scope (2026-10-31, as the user, not elevated; not in the matrix): `GetSystemPowerStatus` answered AC line 1,
  battery flag 128 (no system battery), charge 255 (unknown); `SystemBatteryState` no battery present;
  `SystemPowerCapabilities` (76 bytes) no lid, S3 and S4, no Modern Standby; no `GUID_DEVICE_BATTERY` interface;
  the effective-power-mode registration's first callback after 1.9 ms (Balanced). The virtual account was not
  probed for these; `perfy-probe`'s power entries (LAP-07) read them at the next staged probe.

## 3. Provider placement

Placement follows the virtual-account results (TM-38) and the rules of sensors.md §1: a source that works as
`NT SERVICE\Perfy` with 558 stays in the collector (C). Every native source worked, so all of them stay in the
collector, and the agent (A) and the broker (B) host only the vendor libraries and devices, which are placed by
design (§3.2).

### 3.1 Collector providers

The collector's native providers (twelve at M0b, thirteen since SSD-FILL, fifteen since LAP-03 and LAP-04, sixteen
since item 241) and their probe sources:

| Provider (`perfy-collector`) | Probe sources it depends on | VA + 558 | Placement |
|---|---|---|---|
| `cpu` | PDH `Processor Information`; NtQSI 2 and 5; CPU topology and sets | ok | C (needs 558) |
| `memory` | PDH `Memory`, `Paging File`; NtQSI 80 and 5 | ok | C (needs 558) |
| `cpu power` | EMI; fallback PDH `Energy Meter` | ok | C |
| `processes` | NtQSI 5 and 88 | ok | C |
| `gpu` | PDH `GPU Engine`, `GPU Adapter Memory`, `GPU Local/Non Local Adapter Memory`, `GPU Process Memory`; D3DKMT enumeration, segment sizes | ok | C (needs 558) |
| `gpu temperature` | D3DKMT `ADAPTERPERFDATA` | ok | C |
| `disk` | PDH `PhysicalDisk`; storage descriptor, device number, seek penalty | ok | C (needs 558) |
| `disk health nvme` | zero-access open, NVMe health log, device temperature | ok | C (slow lane) |
| `disk health ata` | zero-access open, ATA device statistics, predict failure | ok | C (slow lane) |
| `disk fill` (SSD-FILL, added 2026-10-14) | storage descriptor and device number, volume disk extents, `GetDiskFreeSpaceExW` | not probed (no privilege needed; the inventory's volume queries already run as the service) | C (slow lane) |
| `network` | `GetIfTable2`, `GetIfEntry2`, TCP statistics | ok | C |
| `wi-fi` | WLAN RSSI, channel number, interface state | ok | C |
| `power mode` (LAP-03, added 2026-11-01) | effective power mode (registration kept for the provider's life), `GetSystemPowerStatus` | effective power mode ok at M0b (one-shot read); the persistent registration and Energy saver not probed as the virtual account | C (slow lane, 1 s) |
| `battery` (LAP-04, added 2026-11-01) | `GetSystemPowerStatus`, `SystemBatteryState`, battery class IOCTLs | not probed as the virtual account; no battery here (`NotPresent`) | C (slow lane, 5 s) |
| `thermal zones` (item 241) | PDH `Thermal Zone Information`, High Precision Temperature | not probed; no zone here (`NotPresent`) | C (slow lane, 5 s) |
| `self-cost` | the process's own counters | ok (user run, console host) | C |
| inventory (not a provider: snapshots) | SMBIOS, PCIe link properties, power mode, D3DKMT caps | ok | C |

Consequences for the installer and the service:

- The service SID must be in 558. Without it, 10 PDH sets return no data, and with them the `cpu`, `memory`, `gpu`
  and `disk` providers.
- SeChangeNotifyPrivilege is the only privilege any collector source needs.
- The service results come from `NT SERVICE\Perfy` itself; LOCAL SERVICE was not used as a stand-in.

### 3.2 Agent and broker sources

These sources are placed by design (sensors.md §2) rather than by the M0b probe. ADLX in a service returns orphan
objects after logoff (R3), HID devices and vendor GPU libraries are read in the user's session, and the Ryzen Master
SDK and PawnIO need administrator rights. Source ids are those of the collector's providers, and the collector writes
every series.

| Source (id) | Process | Needs | On this machine | Evidence |
|---|---|---|---|---|
| ADLX 1.5.0.124 (`adlx`) | A | the user's session; trust of DEC-101 | 11 metrics on the discrete GPU, 6 on the iGPU | measured 2026-10-04 (M4a.3, §6); live 2026-10-10 and 2026-10-15 (§3.3) |
| ADL PMLog (`adl`) | A | as ADLX | memory activity (`gpu.util.memory`) of the discrete GPU only | measured 2026-10-04 (M4a.7, §6) |
| NVML (`nvml`) | A | an NVIDIA GPU and driver | absent: no NVIDIA GPU, source `NotPresent` | `hw_this_machine_has_no_nvml`; probe run on a rented T4 (§6.1) |
| Session values (`agent`) | A | the user's session | foreground image name, Game Mode setting | live 2026-10-15 (§3.3) |
| AIO cooler HID (the cooler source) | A | read access to the HID interface | coolant, pump and fan speed and duty | measured 2026-10-05 (§8.1); live 2026-10-10 |
| Ryzen Master SDK 3.1.1.5478 (`rmsdk`) | B, `--helper rmsdk` | SYSTEM; SDK driver V32 running; Broker feature | Tctl, PPT, VDD TDC and EDC, cHTC, voltages, with limits | batch 3 2026-10-04 (§5); in the package since 0.1.113 (MSI-T4) |
| PawnIO 2.2.0, modules 0.2.11 (`pawnio`) | B, `--helper pawnio` | SYSTEM; PawnIO installed; Broker feature with `PawnioDir` | board sensor-chip values, Tctl, 2 CCD and 2 DIMM temperatures | batches 2026-10-06 to 2026-10-10 (§8.3); in the package since 0.1.143 |
| PresentMon 2.6.0 (`presentmon`; 2.5.1 until 2026-11-19, item 357) | C, child process | 559 (FrameTiming feature) | frame metrics of the foreground game | measured non-elevated (M8.4, M8.9, sensors.md §8); checks as a service (SG4 C4) passed at 0.1.220 (DEC-118) with 2.5.1 and at 0.2.963 with 2.6.0 (`frame-timing-evidence`, 2026-11-20, item 357) |

The HWiNFO shared-memory bridge is deferred to M10 (DEC-105 (7)) and is not built. The Hardware support card on
Components (DEC-151, DEC-212, `crates/perfy/src/ui/support.rs`) reads these sources' statuses and reason codes and
leaves their placement unchanged.

### 3.3 Installed service (SG2R-F08)

The installed collector runs as `NT SERVICE\Perfy` in 558 (559 with FrameTiming) since MSI-T1 (0.1.86, 2026-10-04).
Results on the service, up to 0.1.361:

- Mitigation set: the collector applies `COLLECTOR_MITIGATIONS` before argument parsing, reads each policy back, and
  refuses to start with service-specific code 6 if one does not read back (SG2-F03, 23795cab). That the service runs
  therefore implies the set is in force *(inferred from the fail-closed start)*. No `Get-ProcessMitigation` readback
  of the installed collector is recorded (SG2-16): the staged install and upgrade read it in step
  `collector-mitigations` (SG6D-F05 in [SG6-2026-10-14-draft.md](../security/audits/SG6-2026-10-14-draft.md)), and
  no result of that step is recorded.
- Release 0.1.228, 2026-10-10 13:10-13:14 UTC (live audit LB): Sensors & coverage listed 18 sources, all Ok, with 467
  reads per per-second source at 7 min 43 s of uptime; the agent rows (ADLX, AIO cooler) and the broker rows (Ryzen
  Master Tctl, PawnIO board values, CCD and DIMM temperatures) delivered.
- Release 0.1.352, 2026-10-15 18:08-18:26 UTC (live audit LC): the Hardware support card read "8 of 8 components
  supported" (CPU, GPU, memory, board sensors, cooler, storage, network, frame timing); the agent's ADLX, AIO cooler,
  Game Mode and foreground values were present. Values on the CPU card matched the stored seconds (PPT 39.3 W against
  38-42 W, CCD temperatures 40.4 and 41.1 °C against 40.75 and 41.1 °C).
- Every part of this machine has a working source. `nvml` reports no device, because the machine has no NVIDIA GPU.
  The storage adapter temperature (0x45D, §2) is not a provider input.
- Still missing from the later reports and staged steps (searched 2026-10-16; the SG6 draft does not list them): the
  other SG2R-F08 items (SG2-11 copied-exe start, SG2-43 DLL location, SG2-48 token dump) and the Perflib event check for
  a refused non-Microsoft counter DLL (§10, open point 3).

## 4. Process mitigations

- Collector set (`perfy_win::process::COLLECTOR_MITIGATIONS`: Microsoft-signed only, dynamic code prohibited, extension
  points disabled, image load no-remote / no-low-label / prefer-System32, strict handle checks, non-system fonts
  disabled, redirection trust enforced): as the user, every policy applied and read back and every source gave the same
  result as without it (M0b.2).
- Collector process under the set (SG2 B2-F01, 2026-10-04): `perfy-collector --console --source native` as the user,
  25 s: 12 providers ok, 239 series, 0 rejected frames; 32 modules loaded, all Microsoft-signed except the
  collector's own image (loaded before the policy; MicrosoftSignedOnly governs later loads only). No third-party
  Perflib provider DLL was loaded. The console host and the service apply the same set; a policy that does not read
  back stops the process (service: event and code 6).
- Virtual account under the set: the M0b.5 probe-service runs were baseline only. The installed service runs every
  provider under the set as `NT SERVICE\Perfy` (§3.3, measured 2026-10-10 and 2026-10-15); a readback with
  `Get-ProcessMitigation` (SG2-16) is not recorded (SG6D-F05).
- Broker, helpers and PresentMon on the installed release: the staged upgrade steps compare `Get-ProcessMitigation`
  with the matrix for the roles Broker, Helper, PawnioHelper and PresentMon (`Get-PerfyMitigationProblem`,
  `scripts/admin/PerfyAdmin.psm1`); they passed at MSI-T4 (0.1.113, 2026-10-05) and at the upgrade to 0.1.220
  (2026-10-10, DEC-118).
- Broker set (`BROKER_MITIGATIONS`): the collector set (the broker imports no `user32`, `gdi32` or `win32u`); applied by
  the broker since SG2 B2-F01. Until SG3B-F02 it also disabled Win32k system calls; that policy reaches the helpers
  the broker creates (measured 2026-10-04, security-architecture.md §5), so it was removed.
- Ryzen Master helper (§5): PROHIBIT_DYNAMIC_CODE alone lets `Device.dll` and `Platform.dll` load and reach `Init`
  (batch 2 variant `dyncode`); with PROHIBIT_DYNAMIC_CODE and Win32k disable together (batch 1 "strict" helper) the
  helper ended with 0xC0000142 (`STATUS_DLL_INIT_FAILED`) before `Init`. The SDK's modules include `USER32.dll`,
  `GDI32.dll` and `win32u.dll`, so the failure is attributed to the Win32k disable *(inferred: not tested alone)*.
  Win32k disable therefore stays off for the helper (security-architecture.md §5 "only if M0b proves compatibility").
- PawnIO helper: the helper set plus PROHIBIT_DYNAMIC_CODE and the Win32k disable, without strict CFG, CET strict
  mode or Microsoft-signed-only; `PawnIOLib.dll` loads under it (measured non-elevated 2026-10-05, §8.1). As SYSTEM,
  the batch step `helper-mitigations` checks it (security-architecture.md §6.2); the batches of 2026-10-09 and
  2026-10-10 failed only the criteria DEC-116 and DEC-118 name, none of them a mitigation check.
- Agent (M4a.1, 2026-10-04, as the user): the `adlx_dump` example with the collector's seven policies applied
  first loaded the verified `amdadlx64.dll`, initialised ADLX and read both GPUs' samples; so did each policy alone.
  The agent applies the whole set (`AGENT_MITIGATIONS`); its window and the shell property read run under it. On
  0.1.361 the agent and the window matched it (`scripts/dev/process-mitigations.ps1`, SG6D-F05).

## 5. Ryzen Master Monitoring SDK (broker helper, M4b)

Allow-list entries, as pinned in the committed step scripts (`scripts/admin/steps/rm-probe.ps1`, `m0b5-batch.ps1`,
`m0b5b-batch.ps1`; also docs/security/dependencies.md):

| Item | Value |
|---|---|
| SDK folder | `C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin` (admin-only, ancestors admin-only) |
| `Device.dll` | version 3.1.1.5478, SHA-256 `8DB02788D268AAEC250B332BF343AF49CF6562AC101F1FC2F170F0BBB81BB497`, signer Advanced Micro Devices |
| `Platform.dll` | version 3.1.1.5478, SHA-256 `38FB8D5D2A815DD0AD7903E5CF5C016C992F0A3BF9E2BE718B972D6BF4669C88`, signer Advanced Micro Devices |
| Driver | service `AMDRyzenMasterDriverV32` (running, automatic start), image SHA-256 `2580552296BFDF750DF74E5FCD7AC6FF50286D5F076AFD03436B5F2345A51070` |

Results:

| Run | Variant | Load | `Init` | Side effects |
|---|---|---|---|---|
| batch 1 | enabled set, COM preset | verified (hash, version, signer, module audit) | `InitFailed` | none: no service or registry difference, no service state change |
| batch 1 | strict (+ PROHIBIT_DYNAMIC_CODE, Win32k disable) | helper ended 0xC0000142 at DLL initialisation | not reached | none |
| batch 2 | `enabled-set`, `no-com-preset`, `base-priority` (+ SeIncreaseBasePriorityPrivilege), `relaxed` (process-default mitigations, no CPU cap, SYSTEM environment, + SeIncreaseBasePriorityPrivilege), `dyncode` (+ PROHIBIT_DYNAMIC_CODE) | verified in all five | `InitFailed` in all five: `Init` returned 0 within 1 ms, last error 87 (`ERROR_INVALID_PARAMETER`); the helper's own `NetWkstaGetInfo` check returns 87 as well; no device type detected | none; handle and thread counts equal before and after `Init` |

- Because the `relaxed` variant fails the same way, the sandbox (job, mitigations, removed privileges, COM preset,
  environment) is not the cause. The static analysis of `Platform.dll` (M0b.5b) shows an OS check before any
  `Device.dll` code: `NetWkstaGetInfo(NULL, 100)` must return 0, else `Init` returns false without logging. The
  helper's own call of the same function returns 87 (`ERROR_INVALID_PARAMETER`) as SYSTEM, so this check was the
  likely cause; batch 3 confirmed it (next item).
- Batch 3 (2026-10-04 13:18 UTC, exit 0): the cause is the restricted DLL search (BC-64): `netapi32.dll` loads
  `wkscli.dll` on demand, which `LOAD_LIBRARY_SEARCH_SYSTEM32` as default directories blocks, so `NetWkstaGetInfo`
  returns 87 without reaching the workstation service; with `wkscli.dll` preloaded from System32 by full path it
  returns 0 (version 10.0) as SYSTEM and as the elevated admin. The batch-2 control (`enabled-set`) still fails
  (`Init` 0, last error 87); variant `preload` succeeds: `Init` ok in 453 ms, no side effect, no service state change,
  handles 266 to 271. First sample (idle phase): temperature 78.3 °C, PPT 77.7 W of 200 W, TDC VDD 39.5 A of 160 A,
  EDC VDD 79.5 A of 225 A, peak speed 5212 MHz, 16 cores reported; the second-CCD and SoC limit fields return -1. Raw
  records: `target\captures\m0b5c-batch3\` (gitignored). The field-by-field table, idle versus load and the RAPL / PPT
  ratio follow.
- Batch 3 readings (variant `preload`, 40 samples at 1 Hz, about 20 s idle then 20 s with 32 busy threads; from
  `target\captures\m0b5c-batch3\`, M4b):

  | Field | Idle mean | Load mean | Range | Note |
  |---|---|---|---|---|
  | `dTemperature` (Tctl) | 70.8 °C | 93.7 °C | 54.4-95.3 °C | reaches the cHTC limit under load |
  | `fPPTValue` / `fPPTLimit` | 82.4 W | 186.2 W | 46.1-198.7 W | limit 200 W |
  | `fTDCValue_VDD` / limit | 42.6 A | 128.7 A | 15.0-136.8 A | limit 160 A |
  | `fEDCValue_VDD` / limit | 78.6 A | 140.8 A | 40.5-149 A | limit 225 A |
  | `fcHTCLimit` | 95 °C | 95 °C | constant | |
  | `dPeakSpeed` | 4742 MHz | 5195 MHz | 1379-5505 MHz | `fCCLK_Fmax` 5700 MHz, `fFCLKP0Freq` 2000 MHz |
  | `fVDDCR_VDD_Power` / `fVDDCR_SOC_Power` | 55.9 / 10.8 W | 159.1 / 11.1 W | | |
  | `dAvgCoreVoltage` / `dPeakCoreVoltage` / `dSocVoltage` | 0.79 / 1.32 / 1.02 V | 1.26 / 1.27 / 1.02 V | | |
  | per-core arrays | 16 cores, all four arrays present | | | |

  At -1 throughout: `dPeakCoreVoltage_1`, `dAvgCoreVoltage_1`, `fTDCValue_VDD_1`, `fEDCValue_VDD_1` and every SoC
  and CCD TDC/EDC field. RAPL package power (PDH `\Energy Meter(*)\Power`, which counts milliwatts: the batch-3 CSV
  column `rapl_package_w` holds milliwatts, BC-77) averaged 81.0 W idle and 180.7 W under load, so RAPL / PPT is
  0.98 idle and 0.97 under load (the two series are not sampled at the same instants).
- Production helper (M4b.1-M4b.11, SG3b): `perfy-broker --helper rmsdk` preloads `wkscli.dll` as batch 3 did
  (`broker/rmsdk_helper.rs`), holds `Global\Access_PCI` around each `GetCPUParameters` (DEC-107 D3) and writes the
  series of sensors.md §3.4 (`cpu.tctl`, `cpu.ppt`, `cpu.tdc`, `cpu.edc` and their limits, `cpu.htc.limit`,
  `cpu.voltage.core`, `cpu.voltage.soc`); the helper skips a field at -1, so the second-CCD, SoC and CCD TDC/EDC
  fields above stay out of the store. Installed with the Broker feature since 0.1.113 (MSI-T4, 2026-10-05: a verified
  helper start with SeChangeNotifyPrivilege only, the collector admitted). On 0.1.352 the CPU card showed PPT 39.3 W,
  TDC 3.7 A, EDC 24.0 A and 1.080 V, matching the stored seconds (live audit LC, 2026-10-15 18:13:57Z).
- Tctl of the SDK against Tctl of PawnIO (expected to agree within 1 °C, §8.3): PawnIO minus SDK averaged +5.57 °C over
  250 paired seconds, 75 % of them more than 2 °C apart (2026-10-10 13:10-13:14 UTC, live audit LB-05), and +3.8 °C
  over 18:12-18:22 UTC on 2026-10-15 (66 % above 2 °C, LC-16). The cause is unknown; the two helpers do not sample
  at the same instants. The window compares the two only over 60 s means (DEC-127).
- The COM security preset is applied before the SDK; without it the SDK leaves COM security unset (batch 2
  `no-com-preset`: "unset by the SDK; preset applied now").

## 6. ADLX and ADL (agent, M4a)

Run 2026-10-04 as the interactive user, medium integrity, not elevated: `adlx_dump` (example of `perfy-gpu-amd`, M0b.6)
from the development build. Scrubbed result: [m0b6-adlx-dump.json](m0b6-adlx-dump.json) (no serial number: ADLX
`UniqueId` and the BIOS part number are not read, PnP strings are cut to the hardware id). The agent placement of
sensors.md §2 stands: ADLX works in the user session.

Runtime files (System32, AMD driver package 32.0.31041.3013): `amdadlx64.dll` and
`atiadlxx.dll` (sizes and hashes in the audit record), both file version 32.0.31041.3013, catalog-signed with leaf
signer Microsoft Windows Hardware Compatibility Publisher, offline verification. Each has 2 names: the System32 one and
a hard link in `System32\DriverStore\FileRepository\<package>.inf_amd64_...\`. The single-link rule refuses
them; the opt-in rule `vendor::Links::DriverStore` (M0b.6, for the SG3a decision) accepts a second name only under the
driver store and checks that name's folders too; both files pass it. ADLX imports `MSVCP140`, `VCRUNTIME140` and
`VCRUNTIME140_1` (preloaded from System32 first). The module audit (System32, WinSxS, the executable's folder, the
verified file) passed after loading (47 modules), after `ADLXInitialize` (55) and after the last call (58). Every
module ADLX loaded came from these locations, none from the driver store.

Trust since SG3a (DEC-93, DEC-101 D1): the agent accepts both runtimes by the catalog signer and a version window
(driver branch 32.0, build 31041.3013 or later, for at most 12 months) with the driver-store link rule, the folder
checks and the held handle; the SHA-256 values of the audited builds are kept as markers, and `doctor` flags a
newer, unaudited one. Vendor code that runs as SYSTEM (Ryzen Master SDK, PawnIO) keeps mandatory hash pins.

Re-audit 2026-11-10 (209 ADLX-PIN, [ADLX-PIN-2026-11-10.md](../security/audits/ADLX-PIN-2026-11-10.md)): the runtimes
of AMD driver package 32.0.32015.7029 (file version 32.0.32015.7029; ADLX 1.5.0.124, ADL 7.26.20.1616), with the
same signer, link layout and VC runtime imports, pass the hash pin, the window and the module audits after loading
ADLX and ADL. That build is now the latest audited one; 32.0.31041.3013 stays audited and the window is unchanged.

ADLX: `ADLXQueryFullVersion` 1.5.0.124, initialised with the requested 1.5.0.124. `IADLXGPUMetricsSupport3` and
`IADLXGPUMetrics3` are returned for both GPUs. Sampling interval 1000 ms, range 250-5000 ms in steps of 250; history
size range 50-150 s.

| Metric (ADLX unit) | Discrete GPU: supported, range | Discrete GPU idle sample | iGPU (Radeon): supported |
|---|---|---|---|
| GPUUsage (%) | yes, 0-100 | 0 | yes, 0-100 |
| GPUClockSpeed (MHz) | yes, 0-4450 | 0 | yes, no range (12) |
| GPUVRAMClockSpeed (MHz) | yes, 0-3000 | 1 | yes, no range |
| GPUTemperature, edge (°C) | yes, 0-110 | 34 | yes, no range |
| GPUHotspotTemperature (°C) | yes, 0-110 | 37 | no |
| GPUPower, chip (W) | no | - | yes, no range; sample 161 (implausible for the iGPU, basis unknown) |
| GPUTotalBoardPower (W) | yes, 0-242 | 12 | no |
| GPUFanSpeed (rpm) | yes, 0-6600 | 0 (zero-rpm mode) | no |
| GPUVRAM, used (MB) | yes, 0-16304 | 1898 | yes, 0-2048 |
| GPUVoltage (mV) | yes, 0-1200 | 40 | yes, no range |
| GPUIntakeTemperature (°C) | no | - | no |
| GPUMemoryTemperature (°C), Metrics1 | yes, no range (12) | 58 | no |
| NPUFrequency, NPUActivityLevel, Metrics1 | no | - | no |
| GPUSharedMemory (MB), Metrics2 | yes, 0-46648 | 181 | yes, 0-46648 |
| GPUFanDuty (%), Metrics3 | yes, 0-100 | 0 | no |

"no range (12)": the support call says supported but the range call returns `ADLX_NOT_SUPPORTED`, so the provider
must work without a range. Board power is present and chip power absent on RDNA 4, as the third-party evidence said.

Power limit (#79, GP-R1, 2026-10-17, as the user, `power_cap_probe` example, read-only): manual power tuning is
supported on the discrete GPU; `GetPowerLimitRange` gives -30 to +10 % in steps of 1, `GetPowerLimit` 0 % (the slider
is at its default). With the board-power sensor range above, the inference of GP-06 holds on this card:
the range maximum / 1.10 equals the plateau of the stored board power (GP-02). The cap in watts is the
sensor range maximum divided by (1 + range maximum / 100), times (1 + current / 100). Not verified on other cards.

MB or MiB: ADLX "MB" is MiB. `TotalVRAM` 16304 = 17 095 983 104 B as MiB (0.7 % from the D3DKMT dedicated segment,
16 974 905 344 B; 4.0 % as MB), equal to the registry `qwMemorySize`; on the iGPU 2048 (1.3 % against 3.4 %). The used
VRAM agrees too: `GPUVRAM` 1898 against 1 997 307 904 B resident in the local D3DKMT segments at the same moment (0.4 %
as MiB, 5.0 % as MB). Values are stored in bytes as MiB × 2^20.

Agent (M4a.3, M4a.5, 2026-10-04, idle, as the user): the agent's source declares 11 metrics on the discrete GPU and 6 on
the iGPU (usage, clocks, edge temperature, used VRAM, voltage); one read gave discrete GPU 0 %, 3 MHz, 46 MHz memory,
31 °C edge, 35 °C hotspot, 56 °C memory, 13 W board, 0 rpm, 0 % duty, 2458 MiB, 0.073 V; iGPU 0 %, 600 MHz, 2400 MHz
memory, 47 °C, 3 MiB, 1.28 V. The `hw` tests (`perfy-agent` `gpu::hw_tests`) check every declared value against the
ADLX support ranges above and the discrete GPU's used VRAM (MiB) against the D3DKMT bytes resident in its local
segments: 0.01-0.03 % apart (within 1 %).

ADL (M4a.7, 2026-10-04, as the user, `adl_dump` example; scrubbed result [m4a-adl-dump.json](m4a-adl-dump.json)):
`atiadlxx.dll` passes the same verification (driver-store link rule, pinned hash, version 32.0.31041.3013, catalog
signer), loads after the VC runtime, and the module audit passes after loading (40 modules), after
`ADL2_Main_Control_Create` (42) and after the last call (42). ADL lists 5 adapter entries per GPU (one per display
output; only the first carries the device's own PnP instance id, the others add a suffix), so GPUs are grouped by PCI
location. `ADL2_New_QueryPMLogData_Get` (read-only; deprecated in ADL 18.1 but still exported) answers for both GPUs:

| PMLog sensor (code) | Discrete GPU | iGPU |
|---|---|---|
| GFXCLK (1), MEMCLK (2) MHz | yes (0, 58 idle) | yes (600, 2400) |
| SOCCLK (3), VCNCLK (7) MHz | no | yes |
| TEMPERATURE_EDGE (8), TEMPERATURE_MEM (9), TEMPERATURE_HOTSPOT (27) °C | yes (31, 56, 35) | no |
| TEMPERATURE_GFX (28), TEMPERATURE_SOC (29) °C | no | yes (49, 53) |
| FAN_RPM (14), FAN_PERCENTAGE (15) | yes (0, 0) | no |
| INFO_ACTIVITY_GFX (19) % | yes | yes |
| INFO_ACTIVITY_MEM (20) % | **yes (0-2 idle)** | no |
| GFX_VOLTAGE (21) mV | yes (40) | yes (1290-1300) |
| SOC_VOLTAGE, SOC_POWER, SOC_CURRENT (16-18); ASIC_POWER (23); GFX_POWER, GFX_CURRENT (30, 31) | no | yes |
| BOARD_POWER (73) W | yes (12-18) | no |
| BUS_SPEED (40), BUS_LANES (41), BUS_CURR_MAX_SPEED (58) | yes (4, 16, 5) | 40, 41 (3, 16) |
| SMART_POWERSHIFT_* (38, 39), SS*_POWERLIMIT (46-49) | yes, all 0 | no |
| THROTTLER_STATUS (35), THROTTLE_PERCENTAGE_* (52-57) | **no** | THROTTLER_STATUS yes (0) |
| TEMPERATURE_VRVDDC, VRMVDD (10, 11), VR SOC/MVDD0/1 (24-26) | **no** | no |
| TEMPERATURE_INTAKE (74), NPU (71, 72) | no | no |

RDNA 4 therefore lacks the throttler status and the VR temperatures that motivated PMLog, and the analytics
`power` and `thermal` tags stay on the board-power and hotspot rules. Beyond ADLX it adds the memory controller activity
(the analytics `vram_bw` tag input) and the PCIe link's current speed code and lanes (the inventory already reads the
link state from the PCI device properties). The bus-speed codes are not mapped to PCIe generations *(unverified)*.

Production (M4a.7, M4a.8, 49403cf3): of the PMLog sensors only INFO_ACTIVITY_MEM is used. The agent's GPU source opens
ADL next to ADLX, matches GPUs by PnP instance id and declares memory activity where it is supported (the discrete GPU
here; not the iGPU); the collector's `adl` provider writes `gpu.util.memory` (sensors.md §5.5). The `hw` test
`hw_adl_opens_and_reads_the_memory_activity` (`perfy-gpu-amd`) checks it on this machine. ADL refused or missing
leaves the metric unsupported; ADLX keeps working.

### 6.1 NVIDIA (NVML, agent, CP.1)

`perfy-gpu-nvidia` (DEC-123: agent only, own declarations from NVIDIA's public NVML reference) loads `nvml.dll` by
signer and version range (DEC-122; sensors.md §5.7) and is tested with a first-party fake `nvml.dll`. This machine
has no NVIDIA GPU: `hw_this_machine_has_no_nvml` and `hw_no_nvidia_library_is_not_present` expect `NotPresent`.

On a rented Tesla T4 (2026-11-09, item 170; driver 616.92, NVML 13.616.92, package 0.1.947, Windows Server 2025),
`perfy-agent --probe-nvml` as a standard user read every field (fan: not supported, a passive card). The installed
service of that session did not register `nvml`; item 180 fixed this the same day, and the fix has not run on
NVIDIA hardware. The Hardware support card keeps NVIDIA readings marked unchecked (`NVIDIA_READINGS_CHECKED =
false` in `crates/perfy/src/ui/support.rs`).

## 7. Machine profile

The profile of the PC that runs the `hw` tests is not committed: `tests/machines/profile.rs` reads it at run time from
`%LOCALAPPDATA%\Perfy-dev\machine.toml` (`PERFY_MACHINE_PROFILE` overrides the path), and
`tests/machines/example-desktop.toml` documents the format with the reference desktop (#201). A profile records the
facts the `hw` tier checks (testing.md §3): topology, memory, GPUs, disks, network and the energy-meter channels,
without serial numbers or identifiers (format written at 1dc85c21, SG2 B2-F02). A profile marks an integrated GPU
`enabled = false` when Windows, D3DKMT and ADLX do not list it; the tests then check that it is not listed. The reader
(test code only, std only; its documentation lists the keys tests read) serves
`hw` tests in four crates. `perfy-collect` `hw_this_machines_inventory`, `perfy-agent`
`hw_adlx_values_are_in_this_machines_ranges` and `perfy-gpu-amd` `hw_adlx_opens_and_samples_every_gpu` check the
integrated GPU's values while the profile says it is on, and that it is not listed while the profile says it is
switched off. The board-power keys of the discrete GPU serve the agent's test and `perfy-gpu-amd`
`hw_the_discrete_gpu_power_limit_converts_within_its_slider_range`. `perfy-win`
`hw_this_machines_drives_have_their_buses_and_statistics` reads the disks' `bus`. `perfy-collect`
`inventory::battery::tests::hw_this_desktops_battery_sleep_and_chassis_facts_are_the_profiles` (LAP-05) checks the
battery, lid, Modern Standby and chassis facts against the `[power]` table (`system_battery`, `lid`,
`modern_standby`, `chassis`). The other `hw_*` tests carry their ranges in their own code; detecting the profile and
failing when none matches (testing.md §3) is still open (§10, open point 2).

## 8. PawnIO and the AIO cooler (M9)

The installed broker reads the board sensors, Tctl, the CCD and the DIMM temperatures through PawnIO as SYSTEM since
0.1.143 (2026-10-09, DEC-116); the agent reads the AIO cooler passively. Perfy writes to hardware only what reading
needs (DEC-107, AGENTS.md §6).

### 8.1 Non-elevated checks (2026-10-05)

These checks ran on this machine without elevation. They left the PawnIO device closed and loaded no module.

| Check | Result |
|---|---|
| PawnIO installation (read-only) | `C:\Program Files\PawnIO\` admin-only; `PawnIOLib.dll` 2.2.0.0 passes the loader's steps 1 to 5 against the pins (held handle, one link, admin-only file and ancestors, SHA-256, version, signer `namazso.eu`); service `PawnIO` RUNNING (demand start) with the pinned `PawnIO.sys` 2.2.0 in the driver store (`hw_the_installed_pawnio_matches_the_pins`) |
| PawnIO helper under its mitigations | the real `--helper pawnio` in a helper job, with the helper set plus the dynamic-code prohibition and the Win32k disable, loads `PawnIOLib.dll` (24 modules in the audit) and refuses a user-owned modules folder before any mutex or device access |
| PawnIO device | a zero-access open as the user was refused on 2026-10-04 (not repeated: no test opens the device) |
| Bus mutexes | not opened or created by any test on the production names |
| The AIO cooler, as the user, read only | one vendor collection (usage page 0xFF00, usage 1, 64-byte reports); a status report every ~300 ms without a query (header 0x75 0x02); decoded: coolant 38.2-38.6 °C, pump 1530-1560 rpm at 35 %, fan 671 rpm at 35 %; nothing written |

### 8.2 Modules, pins and allowed calls

- Pins (documented: [dependencies.md](../security/dependencies.md) §11.2; `perfy-broker` `broker::pins::PAWNIO`,
  equal to `xtask/src/pawnio.rs` by the test `the_broker_holds_the_same_module_pins`): PawnIO 2.2.0 (driver image,
  and `PawnIOLib.dll` by SHA-256, version and signer `namazso.eu`) and three official signed modules of release 0.2.11
  by size and SHA-256: `LpcIO.bin`, `AMDFamily17.bin`, `SmbusPIIX4.bin`. The Broker feature installs them with their
  `COPYING` into `C:\Program Files\Perfy\pawnio\` (M9.13). Vendor code run as SYSTEM keeps hash pins (DEC-101).
- IntelMSR: allow-listed for seven read-only MSRs and unpinned, so the helper does not load it (§9).
- Calls: only the `Call` values of `crates/perfy-broker/src/broker/pawnio_calls.rs` reach `pawnio_execute`. Their
  writes are the reading-related list of AGENTS.md §6 (DEC-107): the Super I/O configuration keys, index writes and
  device select 0x0B, the module's BAR scan, the NCT6687D page and index registers, the SMN index of AMDFamily17, the
  SMBus read handshake and the restored I/O-decode enable of 00:14.0. Each runs while its `Global\Access_*` mutex is
  held. No data or configuration register, MSR, SMU command, SPD5118 page register or fan setting is written.

### 8.3 Staged batches and the installed broker

The batch runs the broker's console host as SYSTEM for 120 s from the staging folder (security-architecture.md §6.2).
Expected values were written at SG5 (2026-10-05); the measured column is from the batches of §1:

| Source | Expected (2026-10-05) | Measured |
|---|---|---|
| Super I/O | the board's Super I/O chip, its chip ID word at 0x2E or 0x4E, a monitor base 8-byte aligned above 0x100 | the expected chip ID, monitor base 0x0A20 (devices line, batch 3, 2026-10-10, BC-430); the configuration slot is not printed *(unverified)* |
| Super I/O values | temperature 0 (CPU) close to Tctl, others 25-50 °C at idle; +12 V 11.8-12.4 V, +5 V 4.9-5.2 V, Vcore 0.9-1.4 V, DIMM 1.1-1.4 V; CPU_FAN1 and PUMP_SYS1 non-zero only if connected | batch 1 (2026-10-06 19:48, under load) against HWiNFO: +12 V 12.096 V, +5 V 5.070 V, System 38.5 °C, VRM MOS 46.5 °C, Chipset 39 °C, PUMP_SYS1 1558 rpm, CPU_FAN1 0 rpm (no fan); several voltage names and factors were wrong (the "DIMM" input at 0x128 is Vcore: 2.596 V as read, 1.298 V with the right factor); fixed in ab26c25b (BC-276, sensors.md §10.1) |
| CPU | Tctl equal to the SDK's `dTemperature` within 1 °C; two valid CCD registers, each a few °C from Tctl | two CCD temperatures in every Running line of batch 3 (2026-10-10) and on 0.1.352 (40.4 and 41.1 °C, 2026-10-15); Tctl of PawnIO averages 3.8-5.6 °C above the SDK's (§5), so the 1 °C expectation does not hold |
| DIMMs | two SPD5118 hubs, probably 0x51 and 0x53, 30-50 °C | hubs at 0x51 and 0x53 (`dimm=51,53`, batch 3, 2026-10-10); temperatures delivered on 0.1.228 (§3.3) |
| Contention | some contended cycles with a board vendor's utility, AMD Software or HWiNFO running; no stall | batch 2 (another monitoring tool open): 11 of 66 board lines; batch 3 (closed): 0 of 64; 2026-10-09 with such tools running: 212 of 1 081 s of the CPU group and 10 for the Super I/O group (LUI-04, sensors.md §10) |

Batch outcomes:

- Batch 1 (2026-10-06): the values were compared with HWiNFO, and the register table of the board was corrected
  (ab26c25b).
- Batch 2 (2026-10-09): every safety check passed and every value matched HWiNFO; it failed `pawnio-devices` (the
  console host lost the devices line; fixed in CR-R4-F10, BC-293) and `pawnio-contended` (HWiNFO polled the same
  bus). Both were accepted, and `msi-upgrade-pawnio` switched PawnIO on in the installed broker (0.1.143) the
  same evening (DEC-116).
- Batch 3 (2026-10-10): failed only `pawnio-devices` (`ccd=?`: another tool held `Global\Access_PCI` at the helper's
  start); the CCD temperatures were in every Running line. The batch now accepts the CCDs of the Running data
  (45e71b43), and the helper retries a timed-out detection before the devices line (67eca4b3, BC-430, in 0.1.361).
  The upgrade to 0.1.220 passed every check, frame timing included (DEC-118).
- Not yet checked by a batch: the devices line with the retry (`ccd=2`), the DR variant's system-fan registers
  (SYS_FAN1-6) and the inputs added at ab26c25b (temp11-15, vin14-15) (sensors.md §10.1; PROGRESS M9).

### 8.4 AIO cooler (agent)

Passive read only (DEC-105 (6), DEC-107 D4): the HID interface is opened with `GENERIC_READ`, `perfy_win::hid` has no
write path and Perfy has no cooler command encoder (SG5-F07, SG5-F21; source scans
`the_agent_and_the_hid_layer_never_write_to_a_device`, `the_cooler_module_has_no_output_encoder`). Measured as the
user on 2026-10-05 (§8.1) and by the released agent on 2026-10-10 (coolant 38.9 °C, pump 1 560 rpm, live audit LB);
one `hw` test of the cooler source in `perfy-agent` and
one of the HID layer in `perfy-win` check it here. Placement A holds: the agent reads the cooler in the user's session,
without a driver (sensors.md §11).

## 9. CPU support beyond this machine

[cpu-support.md](../design/cpu-support.md) extends the CPU code to every Ryzen desktop family and to Intel Core 12th to
14th generation and Core Ultra 200S (PROGRESS next step 59: tracks A to D integrated on 2026-10-15). This machine is
AMD only, so every path outside the development PC's processor is tested on synthetic layouts, fixtures and a fake
IntelMSR module (cpu-support.md §8), not on hardware. Tester checks T1 to T9 (cpu-support.md §8.4) turn these into
measurements.

| Area | By design (code) | Verified on hardware |
|---|---|---|
| Topology groups | CCDs, P-cores and E-core clusters from CPU sets and SLPI-EX, never from processor numbering (cpu-support.md §5.1) | the development PC's two CCDs (an `hw` test compares them with its fixture's layout); other layouts *(unverified)*, T2 |
| CCD temperatures (AMDFamily17) | Zen 5 desktop (family 1Ah, models 40h-4Fh) at offset 0x308; Zen 2 and Zen 3 (0x154) and Zen 4 (0x308) listed as unchecked, so those CPUs get Tctl only (`ccd=unchecked` on the devices line; the Hardware support card says so) | Zen 5 desktop only (§8.3); the others T8 |
| CPU power (EMI) | channels parsed by suffix; Intel PP0, PP1 and DRAM to `cpu.power.cores`, `cpu.power.graphics` and `cpu.power.dram` | the AMD package and 16 core channels (§2, `hw_this_machine_has_no_unknown_energy_meter_channel`); Intel channel names on one Intel laptop (a tester's report, 2026-11-11); Intel desktop *(unverified)*, T1 |
| Intel temperatures, throttle reasons, power limits | IntelMSR lane in the PawnIO helper, seven read-only MSRs (§8.2) | never run (below) |
| Classifier and advice | family-aware limits (CS-F01 plateau rule, CS-F02 thermal limit from cHTC or TjMax), tags 38-43, advice D12-D14 | fixtures F16-F21 only; of the CPU facts table, the 9950X3D row was checked against the vendor's data (`CHECKED_CPU_FACTS`), the Intel laptop rows at Intel's product pages (2026-11-11) and the Xeon row against public listings; the other desktop rows are offline knowledge, not checked at the vendor page (#59) |
| Ryzen Master SDK | the one allow-listed SDK build; no value on an Intel CPU, as it is an AMD runtime (cpu-support.md §4.5) | this CPU only *(unverified on other Ryzen)* |

IntelMSR state (2026-10-16, rechecked in the code and PROGRESS.md on 2026-11-02):

- Integrated in the broker (504a79b3..6092ac97; cpu-support.md §4.2, §9.2): `Module::IntelMsr` serves `GenuineIntel`
  only and needs no bus mutex. It has no `ModulePin`, so the helper does not load it; on an Intel CPU the lane
  reports `msr=none` with `NotPinned`. On this AMD machine `Module::serves` rejects the module.
- The IntelMSR code has run only in non-elevated tests on this AMD machine, against a fake module. The security review
  [N3-review-2026-10-15-intel-msr.md](../security/audits/N3-review-2026-10-15-intel-msr.md) measured the AMD helper
  path as unchanged (the golden transcript has the same SHA-256 on the base and on the tip) and found that the diff
  may ship to this machine with IntelMSR unpinned; its follow-ups are in
  [N3-review-2026-10-15-bfollow.md](../security/audits/N3-review-2026-10-15-bfollow.md).
- Next step 66 (CP2-PREP: N3F-F01 to F06, N3B-F02 to F10) comes before CP.2 pins the module and runs a staged batch
  on an Intel machine. Its broker part was done in N4 (b46642bf..c1a3730a), N3B-F07 by CP2-07 and N3F-F05 and F06 by
  CP2-10. CP2-08A, CP2-08B, CP2-11, N3B-F10 and the #GP code at the CP.2 gate remain (PROGRESS.md, 2026-11-02). The
  Hardware support card marks Intel readings unchecked (`INTEL_READINGS_CHECKED = false`). Of CP2-08A, the code holds
  `intel_msr::MODULE_PINNED = false`, which the card reads to say that this version does not load the module.
- Perfy has a register map for the NCT6687D-R only; other board chips (compatibility.md §3.3, CP.3) have none yet.

## 10. Open points

1. Installed collector: no `Get-ProcessMitigation` readback is recorded (SG2-16; SG6D-F05, step
   `collector-mitigations`); the providers themselves are measured under the set (§3.3).
2. Only some `hw` tests read the machine profile (GPU, disk bus and `[power]` keys), and no test detects the
   machine's profile and fails when none matches (§7; testing.md §3).
3. SG2R-F08 items not collected: SG2-11, SG2-43, SG2-48 and the Perflib event check (§3.3).
4. PawnIO: the devices line with the detection retry (`ccd=2`), the DR system-fan registers and the inputs added at
   ab26c25b, at the next staged PawnIO batch (§8.3); the configuration slot (0x2E or 0x4E) is not recorded.
5. Tctl of PawnIO averages 3.8-5.6 °C above the SDK's (§5); the cause is unknown.
6. NVIDIA (§6.1): the service's `nvml` series have not run on NVIDIA hardware. Intel CPUs (§9): IntelMSR has not run
   on hardware; next step 66, tester checks T1 to T9.
7. ADL bus-speed codes are not mapped to PCIe generations (§6).
8. Ryzen Master SDK beside AMD Software (#148): once AMD Software runs its own SDK client (`CPUMetricsServer.exe`,
   SDK 3.1.0.5397, started at logon), `GetCPUParameters` fails or returns implausible records:
   -1 at every read on 2026-11-06, a PPT limit of 0.2 W once that client was ended, a TDC limit of -7.3e24 A on
   2026-11-07. The helper starts verified and Perfy reports the source Unavailable with the hint of #153.
   Whether the SDK reads correctly when the broker's helper starts before AMD Software is not tested yet. The
   stored SoC voltage of 2026-11-06 comes from such a failing day (DEC-181).

## 11. Changes since 2026-10-04

| Milestone or item | Folded in | Source |
|---|---|---|
| M4a.3, M4a.5, M4a.7 | §3.2, §6: ADLX in the agent, ADL PMLog memory activity, trust rule | DEC-93, DEC-100, DEC-101, 49403cf3 |
| M0b.5c batch 3, M4b.1-M4b.11, MSI-T4 | §5: batch-3 fields and limits (in the text since 2026-10-04, not in its status line), production `rmsdk` helper installed since 0.1.113, Tctl against PawnIO; §3.2, §4 | SG3b, [msi-tests.md](../dev/msi-tests.md), live audits LB and LC |
| M8 | §3.2: PresentMon placement and installed checks | sensors.md §8, SG4, DEC-118 |
| M9 | §8: pins, allowed calls, three staged batches, PawnIO on since 0.1.143, AIO cooler | DEC-107, DEC-116, DEC-118, BC-276, BC-430 |
| CP.1 | §6.1: NVML, not present here | DEC-122, DEC-123, next step 12 |
| M3b, SG2R-F08 | §3.3, §4: providers on the installed service; mitigation readback still missing | live audits LB and LC, SG6D-F05 |
| CPU-SUPPORT (#59, #66) | §9: other Ryzen and Intel, IntelMSR unpinned | [cpu-support.md](../design/cpu-support.md), N3 reviews |
| DEC-151 | §3.2, §3.3: Hardware support card as the user-facing status | `crates/perfy/src/ui/support.rs` |
| hw profile (2026-11-01) | §7, §10: the integrated GPU switched off, `enabled = false`, first reader `tests/machines/profile.rs` | hw tier runs of 2026-11-01 (perfy-collect, perfy-agent) |
| RMSDK-DIAG, RMSDK-AMD-HINT, SOC-SANE (#148, #153, #160) | §10 point 8: the SDK beside AMD Software's CPU metrics | [PROGRESS.md](../dev/PROGRESS.md) rows 148, 153, 160; DEC-181 |
| LAP-03 to LAP-05, NPU-EXCLUDE, ADAPTER-DOCTOR (2026-11-01) | §2: the laptop-scope probe; §3.1: the `power mode` and `battery` providers | sensors.md §5.1 and §18, DEC-164 |
