# Sensors: sources, placement, probing and collector runtime

This document lists every sensor source Perfy reads: where it runs (collector, agent or broker helper), what it
needs and how often it is read. "This machine" and "here" are the development PC (an AMD processor, board and
graphics card). It also fixes the vendor code loading rules, the M0b probe protocol, the collector runtime and
threading model, the time base, entity identity and the status reason codes.

Status: v1 design, 2026-10-03 (from the planning phase); §5.7 NVML added for CP.1, 2026-10-10 (stored series not
checked on NVIDIA hardware); §17 estimated whole-PC power added, 2026-10-14; §18 power source and battery added,
2026-11-01 (LAP-03 to LAP-05; not checked as the service on a laptop); checked against the code 2026-12-31 (0.3.485)

Sources: approved plan §4.3; detailed plan §3.1-§3.2, §3.10; research tracks windows-native, cpu-ryzen-master, gpu-amd,
sensors-thirdparty and critic (`wf_79bd1fb9-077`); design review A3, A4, A8, VR-08, VR-11 (`wf_e72bb429-52a`); security
review LP-1 to LP-7, ADV-05, ADV-06, ADV-09, ADV-11 (`wf_e7219b8e-765`). Where they differ, the approved plan wins.
Values measured on this machine during planning are marked "measured"; anything still to be confirmed is marked
*(unverified)*. Related documents: [architecture.md](architecture.md), [ipc.md](ipc.md), [storage.md](storage.md),
[analytics.md](analytics.md), [metrics.md](metrics.md).

## 1. Placement and rules

- Placement: **C** = collector (`NT SERVICE\Perfy`, Session 0), **A** = agent (reader account, user session),
  **B** = broker helper (SYSTEM, `perfy-broker` child).
- M0b probed every native source as the user and as the real virtual account (§13): each one works as the service
  account with its group memberships ([capabilities.md](../hardware/capabilities.md) §2), so none moved. A new
  source that fails under the service account goes to the agent, never into the broker unless admin rights are
  truly required (R7).
- OS FFI lives only in `perfy-win`; vendor FFI only in `perfy-gpu-amd` and `perfy-gpu-nvidia` (agent) and
  `perfy-broker`.
- Providers never fail the collector: a missing prerequisite gives `Unavailable{reason}` (§16).
- PDH counters are added with `PdhAddEnglishCounterW` and read as binary values. Text output is never parsed: the user
  format may use a decimal comma, and a localized language pack would localize counter names.
- PDH array reads (item 259, P-F16): each `pdh::Query` keeps one 8-byte aligned buffer across the reads of its
  counters, so a read is one `PdhGet*CounterArrayW` call; on `PDH_MORE_DATA` the buffer grows to the reported size plus
  an eighth and the call is repeated (at most four calls; a reported size above 16 MiB is an error before any
  allocation). `Query::read_array_into` and `read_raw_array_into` fill a kept `pdh::Samples` or `pdh::RawSamples`
  holding every instance name in one string, so a reader called every tick allocates nothing per instance; the
  owned `read_array` and `read_raw_array` remain for one-off reads. Every item and name pointer is checked against
  the length PDH reports written; a malformed array is an error and no item. Measured (`slow_bench_array_reads`,
  release, development PC, 2026-11-17), median per read before and after: `GPU Engine` (454 instances) 0.30 and
  0.11 ms, `GPU Process Memory` (41) 16.5 and 4.1 µs, `Processor Information` (34) 5.0 and 1.4 µs. The CPU, disk
  and GPU providers and the shared `GPU Engine` collection (`gpu_engine::Engines` is an `Arc<pdh::Samples>`) read
  into kept arrays; the memory and thermal-zone providers (one to three instances) keep the owned read. A
  provider borrows its kept arrays and its other state for the length of `sample()`, never moves them out across
  a call that can panic: the runtime keeps a provider that panicked and calls it again, so state left moved out
  would stay empty until the service restarts (BC-2984; the CPU provider's raw array may be left empty, which its
  next read refills). Per
  `sample()` (`slow_bench_pdh_providers_per_sample`, release, medians of three runs before and after): GPU 1.27-1.32
  and 0.73-0.92 ms, `process_gpu` 0.91-1.11 and 0.73-0.83 ms; the CPU provider's saving (about 0.04 ms by the
  read figures) is inside its run-to-run spread (0.4 to 2.2 ms on a loaded PC).
- Units are SI regardless of `LOCALE_IMEASURE`. Storage resolutions per quantity: [storage.md](storage.md) §9. Metric
  names, units, kinds and resolutions per series: [metrics.md](metrics.md).
- Budget (V5): mean ≤ 15 ms CPU per second (1.5 % of one core, DEC-81), p95 ≤ 20 ms/s, < 100 MB private bytes per
  process. Measured on the console host with every native provider (`perfy-collector/tests/overhead.rs`,
  [overhead.md](../dev/overhead.md)): `QueryProcessCycleTime` divided by a TSC frequency calibrated against QPC,
  cross-checked with `GetProcessTimes` over 10 min, idle (S1) and compiling (S2). The stored self-cost series
  (source `collector`) cover the collector's own process; the other Perfy processes are measured in the soak records.
  PresentMon has its own budget: ≤ 1.5 % of one core at 60 Hz (M8).

## 2. Provider table

| Domain | Source | Key metrics (SI) | Needs | Cadence | Where | M |
|---|---|---|---|---|---|---|
| CPU load, clocks | PDH `Processor Information(*)` | % time, utility, privileged, DPC, interrupt; % performance; MHz; % performance limit and flags; parked flag from CPU sets | 558 membership (PDH from a service) | 1 Hz | C | M2a |
| CPU queue, threads | NtQuerySystemInformation (NtQSI) class 5 and class 2 | ready threads per CPU, per-thread time, context switches | none | 1 Hz | C | M2a |
| CPU power | Energy Meter Interface (EMI) IOCTLs on the processor driver's meter | package, core, graphics and DRAM energies where reported (J), power (W; not PPT) | none (device DACL grants Everyone read) | 1 Hz | C | M2a |
| CPU topology | `GetLogicalProcessorInformationEx`, `GetSystemCpuSetInformation` | CCD / core / SMT map, L3 per CCD, parked flags | none | start; parked flags 1 Hz | C | M2a |
| CPU temperature, limits | Ryzen Master Monitoring SDK `GetCPUParameters` via C++ shim | Tctl, PPT/TDC/EDC value and limit, cHTC limit, Vcore/VSoC | admin (LocalSystem helper), SDK driver running | ≤ 1 Hz | B | M4b |
| Memory | PDH `Memory`, `Paging File`; `GlobalMemoryStatusEx` (total); NtQSI class 5 (Memory Compression) | available, commit and limit, pages input/s, repurposed/s, standby lifetime, compression | none | 1 Hz | C | M2a |
| Processes | NtQSI class 5 | CPU and thread time, working set, private bytes, I/O bytes; top-8 union per resource | none | 1 Hz | C | M2a |
| GPU load, VRAM | PDH `GPU Engine`, `GPU Adapter Memory`, `GPU Process Memory`; D3DKMT adapter, segment and node queries | utilisation per engine class, dedicated / shared / non-local bytes | none (Session 0 verified at M0b) | 1 Hz | C | M2b |
| GPU fallback | D3DKMT `ADAPTERPERFDATA`, `WDDM_2_7_CAPS` | temperature; HAGS state | none | 1 Hz; caps at start | C | M2b |
| GPU sensors | ADLX (own loader, `amd-adlx` vtables), current sample | usage, clocks, edge / hotspot / memory temperature, board power, fan, VRAM, voltage; power and hotspot limits | user session | 1 Hz; limits every 60 s | A | M4a |
| NVIDIA GPU sensors | NVML (`nvml.dll` of the driver; own declarations; signer and version range) | utilisation (GPU, memory controller), clocks, die temperature, board power, fan %, VRAM used, P-state, clock-event reasons, PCIe generation, width and throughput | user session; NVIDIA driver | 1 Hz | A | CP.1 |
| GPU extras | ADL PMLog query (`ADL2_New_QueryPMLogData_Get`) | memory activity | user session | 1 Hz | A | M4a |
| Disks | PDH `PhysicalDisk(*)` mapped to `disk/<model>/<serial>` | busy, read / write latency, queue, bytes/s, IOPS | none | 1 Hz | C | M2b |
| Disk health | storage IOCTLs on zero-access handles | temperatures, wear, TB written, errors, UDMA CRC count, NVMe thermal-throttle counters | none | NVMe 30 s; ATA 10 min; spun-down HDD skipped | C (slow lane) | M2b |
| Disk fill level | `GetDiskFreeSpaceExW` on the fixed volumes of each disk (§6.3) | used share and free bytes of the disk's volumes | none | 60 s | C (slow lane) | SSD-FILL, 419 |
| Network | `GetIfTable2` / `GetIfEntry2`; WLAN `rssi`, `interface_state` only | rx / tx bytes, errors, discards, link speed, RSSI | none | 1 Hz | C | M2b |
| Power state (§18) | effective-power-mode registration (version 2, kept for the provider's life); `GetSystemPowerStatus` | effective power mode, Energy saver | none | 1 Hz | C (slow lane of its own) | LAP-03 |
| Battery (§18) | `GetSystemPowerStatus`, `CallNtPowerInformation(SystemBatteryState)`; battery class `QUERY_TAG` and `QUERY_INFORMATION` on `GUID_DEVICE_BATTERY` | AC line, charge, remaining energy, charge or discharge rate; design and full-charge capacity, cycles | none (read access to the battery device *(not measured as the service)*) | 5 s; static information every 10 min | C (slow lane of its own) | LAP-04 |
| Thermal zones (§19) | PDH `Thermal Zone Information(*)` | ACPI zone temperatures (`board.temp.zone`) | none (read as the service on a PC with a zone *(not measured)*) | 5 s | C (slow lane of its own) | 241 |
| System log (§20) | `EvtQuery` on the System channel, seven events by provider and ID | hardware errors, crashes, driver resets, low virtual memory (events, no series) | read access to the System channel | 5 min | C (slow lane of its own) | 409 |
| Inventory, changes | SMBIOS, BAR size, EDID, power scheme, microcode, pagefile, `.wslconfig` hash, HAGS, VBS/HVCI, PATH ACL hygiene, network adapters, PCI and USB devices, batteries, chassis, lid, Modern Standby, Windows build; BitLocker shell property | snapshots and change events | none | start, resume, hourly, device change | C (+A) | M2b / M7a |
| Frame timing | PresentMon 2.6.0 console child | frame time, GPU busy, CPU busy / wait, display latency | Performance Log Users (FrameTiming feature) | per frame, reduced per second | C | M8 |
| Board, fans, DIMMs | PawnIO: LpcIO, AMDFamily17, SmbusPIIX4 | VRM / chipset / system temperatures, 15 voltages, 8 fans, Tctl and per-CCD temperatures, DIMM temperatures (SPD / EXPO data: not in v1, DEC-105 Q3) | admin (PawnIO device), installed PawnIO | CPU 1 s; Super I/O 2 s; DIMMs 5 s | B | M9 |
| Cooler | the supported AIO cooler's HID interface, passive read only (DEC-105 Q6) | coolant °C, pump and fan rpm and duty | HID access in the user session | 1 s | A | M9 |
| User session | `GetLastInputInfo`, the foreground process, Game Mode, Windows' game list ([ipc.md](ipc.md) §7.2) | input in the last 60 s, foreground image, Game Mode on, foreground listed as a game | user session | 1 s; Game Mode and the game list 30 s | A | M4a |
| Display refresh (active) | the foreground window's monitor (`MonitorFromWindow`, `GetMonitorInfoW`), the active display path of that source (`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`, `DisplayConfigGetDeviceInfo`) and its `targetInfo.refreshRate` ([ipc.md](ipc.md) §7.2, agent protocol 6) | the refresh rate Windows runs the display that shows the foreground window at, Hz (`session.display.refresh`); the EDID in the inventory gives only the monitor's preferred timing | user session (the service in session 0 is refused) | the window and its monitor looked at every second; read at a change and every 5 s | A | 406 |
| Display of the foreground window | the same monitor's source name, matched against the sources of the connected displays' paths (`connected()`'s list and order, agent protocol 7), from the same read as the rate (`perfy_win::display::showing`, item 483) | the index of that display in the inventory's display list, virtual monitors left out (`session.display.index`, 0 is `display.0`), so the GAME advice reads that display's facts (item 483: resolved to its monitor, `display.<i>.monitor`, in the inventory snapshot of its second) | user session | with each refresh read | A | 466 |

No native CPU or motherboard temperature exists on this board: no ACPI thermal zone, `Thermal Zone Information` and
`Power Meter` have no instances, `MSAcpi_ThermalZoneTemperature` is not supported (measured). CPU temperature therefore
needs the Ryzen Master SDK (M4b) or PawnIO (M9).

## 3. CPU

### 3.1 PDH `Processor Information`

- One persistent query with wildcard arrays: `PdhAddEnglishCounterW` + `PdhGetFormattedCounterArrayW` with
  `PDH_FMT_DOUBLE | PDH_FMT_NOCAP100` (utility can exceed 100 %). Instances: `0,0` … `0,31`, `0,_Total`, `_Total`
  (34 instances on this machine, one processor group and one NUMA node). Windows does not document what the two
  numbers are with several groups or nodes; the provider reads the baseline's names and takes the scheme under
  which they map every logical processor once: (group, number in the group), (node, index in the node) or (node,
  number in the group) (PG-07, `cpu::InstanceMap::choose`); a name that maps no processor is ignored *(unverified on
  machines with several groups or nodes: tester check T10)*.
- Counters: `% Processor Time`, `% Processor Utility`, `% Privileged Time`, `% DPC Time`, `% Interrupt Time`,
  `% Processor Performance`, `Processor Frequency` and, where the PC has them, `% Performance Limit` and
  `Performance Limit Flags`. `Actual Frequency`, `Parking Status` (parking comes from the CPU sets, §3.2) and the
  `% C1 Time` to `% C3 Time` counters are not read.
- Stored granularity (storage size control): per logical processor only the busy share and the parked state; per
  core the actual frequency (maximum of the two SMT siblings) and the effective clock; every other value per CCD
  and total.
- The first collection returns `PDH_CSTATUS_INVALID_DATA` for rate counters (0xC0000BBA for arrays, 0xC0000BC6 for
  single counters); every later sample checks the CStatus of each item.
- The `\System` object is never used: any of its counters costs 2-8 ms per collection because the whole object is
  collected (measured). Ready threads come from the NtQSI class-5 thread states; context switches and system calls
  from NtQSI class 2 (SystemPerformanceInformation, 21.7 µs measured).
- Derivations: `Actual Frequency` = `Processor Frequency` × `% Processor Performance` / 100, where
  `Processor Frequency` is the nominal 4300 MHz; an effective clock comparable to HWiNFO = `Actual Frequency` ×
  `% Processor Time` / 100. `% Performance Limit` stayed at 100 and `Performance Limit Flags` at 0 in every sample
  (flag bits undocumented); PPT, TDC, EDC and thermal limiting happen in the SMU and are not visible here.
- No fallback is built. NtQSI class 8 (buffer exactly 48 bytes × 32 processors), 83 or 108 (21-38 µs) would give
  the times without PDH.
- Cost: 0.36 ms per collection for 12 counters × 34 instances (measured).
- Implemented (M2a, `providers::cpu`, source `pdh-cpu`): 7 counters (`% Processor Time`, `% Processor Utility`,
  `% Privileged Time`, `% DPC Time`, `% Interrupt Time`, `% Processor Performance`, `Processor Frequency`); series
  `cpu.busy` and `cpu.parked` (CPU sets, 0/1, State) per logical processor; `cpu.freq.actual` and
  `cpu.freq.effective` (maximum over the SMT siblings of actual × busy) per core; `cpu.busy`, `cpu.utility`,
  `cpu.privileged`, `cpu.dpc`, `cpu.interrupt`, `cpu.performance` (Ratio, 0.001) and `cpu.freq.actual` (Hz, 1 MHz)
  per CCD and package, as means over their logical processors. The factory performs the baseline collection; the
  first sample after construction or resume is invalid with RESET. `% C1-C3 Time` are not stored. `sample()` takes
  0.9-1.1 ms median in a debug build (measured, including `GetSystemCpuSetInformation`).
- Busy and aggregates (M2a.8): `cpu.busy` comes from the raw `% Processor Time` data (`PdhGetRawCounterArrayW`:
  idle time and timestamp, 100 ns): busy = 1 − Δidle / Δtime, clamped to 0-1 with CLAMPED. Idle time is accounted
  at timer-tick granularity: on nearly idle processors it exceeds the elapsed time (measured: 9 % of items at 300 ms
  intervals, 38 % at 150 ms) and sometimes steps back (20 of 6,800 intervals); PDH then marked the formatted item
  `PDH_CSTATUS_INVALID_DATA` (67 of 3,400 items), which made idle processors SOURCE_ERROR. A step back larger than
  the interval, a missing baseline and Δtime ≤ 0 stay invalid. The other formatted counters had no invalid item in
  3,400 (`% Processor Utility`, `% Privileged Time`, `% DPC Time`, `% Interrupt Time`, `% Processor Performance`,
  `Processor Frequency`). A processor whose performance or nominal frequency reads 0 has no actual frequency.
  Aggregates: a core takes the maximum over the siblings that have a value, a CCD or package the mean over the
  processors that have one; both are flagged ESTIMATED when a processor is missing and invalid only when none has a
  value (one bad processor used to invalidate its CCD and the package).
- Performance limit (cpu-support.md §4.3, CS-A3): `% Performance Limit` and `Performance Limit Flags` are added to
  the same query when the system has them (a missing counter adds no series and keeps the others); per package
  `cpu.performance.limit` (Ratio, 0.001: the minimum over the logical processors, not clamped; the plausible range
  is 0-105 %) and `cpu.performance.limit.flags` (Count, State: the OR over the logical processors of the values
  that are whole numbers in 0 to 2^32 − 1; flag bits undocumented). Both are appended after the other series,
  ESTIMATED when a processor has no value and invalid when none has one. Recorded for Explain and tester reports
  (check T4); no tag uses them.

### 3.2 Topology, parking and X3D state

- `GetLogicalProcessorInformationEx` (RelationProcessorDie, RelationCache, RelationProcessorCore): 2 dies;
  logical processors 0-15 = CCD0 with 96 MiB L3 (3D V-Cache die, cores 0-7); 16-31 = CCD1 with 32 MiB; 16 cores × 2 SMT
  threads, all EfficiencyClass 0 (measured).
- Core groups (cpu-support.md §5.1, CS-A1, `Layout::from_topology`): the `ccdC` level of the entity tree is a core
  group. Each package is partitioned by die when die records cover every logical processor, else by unified L3, else
  not at all; within a partition whose cores have several EfficiencyClass values (Intel hybrid), the cores of the
  highest class form one group and each lower class one group per shared level-2 cache (an E-core cluster). Groups
  are numbered within the package by their lowest logical processor; cores keep their global rank. No decision uses
  the processor numbering. Here (one class, two dies) this gives the same two CCDs and keys as before (checked by the
  fixture of this layout and the `hw_` test against this machine). Synthetic layouts of seven other CPUs and their
  goldens: `crates/perfy-collect/tests/fixtures/cpu/`, `tests/golden/cpu-layout-<name>.txt` (unverified until a
  tester report, T2).
- `GetSystemCpuSetInformation`: Parked bit (bit 0 of AllFlags) every tick; SchedulingClass (undocumented) is parsed
  and not used.
- 3D V-Cache optimizer: the inventory reads the state of the `amd3dvcacheSvc` service and of the `amd3dvcache` driver
  (`x3d.*`, §12); the driver's `Preferences` key is not read. Game Mode, which switches the driver to cache
  preference and parks CCD1, shows in the effective power mode (`PowerRegisterForEffectivePowerModeNotifications`,
  `EFFECTIVE_POWER_MODE_V2`), which the collector reads in session 0 (§18); the agent reads the user's Game Mode
  setting (`HKCU\Software\Microsoft\GameBar`, `AutoGameModeEnabled`).

### 3.3 CPU power (EMI)

- 16 EMI v2 interfaces (`GUID_DEVICE_ENERGY_METER`) on the ACPI processor devices, served by Microsoft's AmdPPM driver
  (`amdppm.sys`). Found with `CM_Get_Device_Interface_ListW`, opened with `CreateFileW(GENERIC_READ)`. Device DACL
  `D:(A;;0x1201bf;;;WD)(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;RC)`: no privilege needed (measured).
- IOCTLs: `IOCTL_EMI_GET_VERSION`, `IOCTL_EMI_GET_METADATA_SIZE`, `IOCTL_EMI_GET_METADATA`,
  `IOCTL_EMI_GET_MEASUREMENT` (0x224000, 0x224004, 0x224008, 0x22400C). AbsoluteEnergy in picowatt-hours,
  AbsoluteTime in 100 ns.
- Channels: `RAPL_Package0_PKG` (on the logical-processor-0 device, with Core0) and `RAPL_Package0_Core0_CORE` …
  `RAPL_Package0_Core15_CORE`. The interface suffix is the core's first logical processor: core N = logical processors
  2N and 2N+1; cores 0-7 are on CCD0.
- Conversion: J = pWh × 3.6e-9; W = ΔE / Δt with Δt from AbsoluteTime; a counter decrease sets RESET. Derived:
  CCD0 cores W, CCD1 cores W, non-core W = package − Σ cores.
- RAPL package power is not PPT: its scope (cores only, or including the I/O die) is undocumented for family 1Ah
  model 44h. The RAPL / PPT ratio measured on 2026-10-04 was 0.98 at idle and 0.97 under load
  ([capabilities.md](../hardware/capabilities.md) §5).
- No fallback is built. PDH `Energy Meter` gives the same energies (Energy in pWh, Power in mW averaged per interval,
  Time in ms; `_Total` reads 0); only `perfy-probe` and `rm_probe` read it.
- Implemented (M2a, `providers::power`, source `emi`): per channel `cpu.power.package` / `cpu.power.core` (W, 0.1 W)
  and `cpu.energy.package` / `cpu.energy.core` (J per tick, Delta, 1 mJ, counter bits 64); `cpu.power.cores` per CCD
  and package; `cpu.power.noncore` per package. RAPL core N of package P is the N-th core of that package in
  topology order. The first sample after construction or resume, a decrease of energy or time, and the tick after a
  failed measurement are invalid with RESET or SOURCE_ERROR, never zero.
- Channels by suffix (cpu-support.md §4.1, CS-A3): `RAPL_Package<P>_PP0` (Intel, all cores; seen with `_PKG`,
  `_PP1` and `_DRAM` on a Core i5-8250U laptop, tester check T1, 2026-11-11) gives `cpu.power.cores` of the package when
  no core channel of that package exists, and `cpu.power.noncore` = package − PP0; it has no energy series.
  `RAPL_Package<P>_PP1` (Intel integrated graphics) gives `cpu.power.graphics` (W) and `cpu.energy.graphics` (J per
  tick, 64-bit counter) on the package. On Intel no core group gets a power value. `RAPL_Package<P>_DRAM` (the memory)
  gives `cpu.power.dram` and `cpu.energy.dram` on the package (item 221). Any other name (`_PSYS`, another driver's
  naming) gets no series; the inventory lists it as `emi.unknown_channels` (section 12). Here every channel is known
  (`hw_` test).
- Latency (measured at M2a, release build): reading the 16 meters takes 0.7-1.5 ms median on an idle machine but
  8-29 ms median and up to 106-214 ms at worst while other builds load the CPU; single meters stall for 10-114 ms.
  This exceeds the fast-lane soft budget (20 ms). Decision (M2a.7): the provider runs at 1 s on a slow lane of its
  own (`Cadence { period_us: 1_000_000, lane: Lane::Slow }`): its own thread, still group 1, LATE after the 300 ms
  grace, a hang after 2 s. Measured with parallel builds running (40 rounds, debug build): the 16 meters read one
  after the other take 7-27 ms median, 52-68 ms p90, 58-110 ms max; read concurrently from 16 scoped threads,
  2-5 ms median, 15-22 ms p90, 26-39 ms max; PDH `Energy Meter(*)\Energy` (18 instances) 3-5 ms median, 24-34 ms
  p90, 39-53 ms max. Concurrent reads would fit the fast lane only at the median and cost 16 thread starts per
  tick, and there is no IOCTL that reads several meters at once; the own lane with sequential reads is kept as the
  simpler option.

### 3.4 Ryzen Master Monitoring SDK (broker helper `rmsdk`, M4b)

- SDK: the public "AMD Ryzen Master Monitoring SDK" 3.1.1.5478, installed by the user under AMD's EULA. Perfy never
  ships its DLLs, driver or headers. A full SDK that a board vendor's utility may install is not used (its
  licence requires an agreement signed with AMD); a machine variable such as `AMDRMSDKPATH` may point to it and is never
  read.
- Call: `GetCPUParameters` only; no `GetPMTableData` (the public SDK 3.1.1.5478 headers declare neither it nor an
  `RMRONLYSDK` switch, M0b.3). Fields, with -1 meaning not
  available: `eMode`; per-core effective frequencies (`stFreqData`, `EffectiveFreqData`); `dPeakCoreVoltage(_1)`,
  `dSocVoltage`, `dAvgCoreVoltage(_1)` (V); `dTemperature` (Tctl, °C); `dPeakSpeed` (MHz); `fPPTLimit`, `fPPTValue`,
  `fVDDCR_VDD_Power`, `fVDDCR_SOC_Power` (W); TDC and EDC limits and values for VDD (and `_1`), SOC and CCD (A);
  `fcHTCLimit` (°C); `fFCLKP0Freq`, `fCCLK_Fmax` (MHz). The helper judges each record with the judgement of a whole
  record below, the one the store's repair applies (`rmsdk_helper::judge` calls `perfy_model::rmsdk::judge`; item
  301), and sends a record of readings as a sample without the fields it drops. It judges with the fields its CPU
  reports (item 304, DEC-220; `perfy_model::rmsdk::Learner`):
  - a field is reported once 600 records of readings, the first and the last at least 10 minutes apart, gave it a
    value other than 0, counting only the records with at least three of the six stored readings other than 0
    (follow-up review L2: one record made it reported, and a CPU that never fills a field could lose its readings
    for the rest of the broker process after one garbage record). The development PC's records of readings hold the
    six readings at one a second; the records the SDK did not fill that the judgement keeps held at most two (a PPT
    and a TDC over 115 s on 2026-11-08, a PPT alone in 4 413 records over 74 minutes on 2026-11-10), so none of them
    counts, and the ten minutes add a margin against a fuller garbage record. A CPU that reports fewer than three
    of the six readings learns nothing: its zeros are dropped, as by the judgement of version 3;
  - a reported field whose zeros come and go among readings is un-learned for the broker process (follow-up review
    L3): 10 runs of records refused for its 0, each starting right after a record of readings, within an hour, with
    more records of readings than such refusals since the first of those runs. Its zeros are dropped again for a
    day, then it is learned again from fresh evidence, and at most two fields are un-learned within a day (re-review
    N3: a SDK that flickers field after field would otherwise un-learn them one after another for as long as the
    broker runs; a third field that meets the rule within the day keeps refusing its zeros, bounded by the hold); the
    helper says so once, a `Running` status whose code names
    the field (`Tctl of 0 dropped again: 10 runs of 0 in 1 h`), which the supervisor publishes as a `Running` status
    (the state event `rmsdk: Running: Tctl of 0 dropped again: ...`, once per field, within the budget of the
    helper's statuses; follow-up review N1, N2) and takes over. The SDK's failures come in runs (a run counts once
    however long it lasts) and the development PC's data holds no run of zeros right after a record of readings,
    so its garbage un-learns nothing; a CPU that reads a field as 0 at times loses at most those 10 runs, then its
    garbage zeros in that field pass as before;
  - the supervisor learns from the samples it publishes with the same rules, and passes the fields to each helper
    start (`--reported <bits> --unlearned <bits>`, decimal bits of the six stored readings, no field in both; no
    wire change); a hold (below) forgets its field only (follow-up review L1), so that the start ending the hold
    learns that field again while the others keep refusing their zeros;
  - at a broker start the set is empty until 10 minutes of records of readings have been read: a record of zeros
    beside readings in that window is kept with its zeros dropped, as by the judgement of version 3, and lies after
    the store repair's cover, so no repair refuses it later (storage.md §10). Keeping the set across broker starts
    would close that window; not built (DEC-220 states the option recommended).

  A refused record never reaches a sample:
  - a record whose PPT limit, or two or more of its PPT, TDC, EDC and cHTC limits, are present and below 1 (W, A,
    °C), beside a reading that is not 0 or with no reading present, is a failed read (#152, BC-2909: on 2026-11-06,
    after AMD Software's own SDK client had run, `GetCPUParameters` returned success with a PPT limit of 0.2 W and
    every value 0; DEC-125's per-value ranges hold 0, so those values were stored as readings; that record, its every
    reading 0, is a record of zeros, skipped as below, follow-up review I-2). It counts as one of the helper's failed
    reads (`MAX_READ_FAILURES`, then the supervisor's restarts and `CrashLoop`), its detail naming the limit;
  - every other refused record is skipped, as a sample on a held PCI mutex is: a record of zeros (item 292, D4: from
    2026-11-08 to 2026-11-10, in runs of up to 21 minutes, records with Tctl 0 °C, PPT 0 W, TDC and EDC 0 A and core
    voltage 0 V, some beside a TDC limit of 3 910.9 A or an EDC limit of 9.8e8 A, were stored, and the 7-day CPU
    temperature chart of Measurements fell to 0 °C), a record with a limit above its ceiling or a value outside its
    range (item 301), a record with a single limit below 0 other than the PPT limit (item 305) and a record with a
    reading of 0 in a field the CPU reports (item 304). No sample, an `Unavailable{Transient}` status per record that
    names its kind ("every reading 0", or the field with its value and unit, `EDC limit 9.8e8 A too high`, `TDC
    limit -2.0 A below 0`, `SoC voltage 2.3 V`, `Tctl 0 C`), and neither
    a failed read nor one that ends a run of failed reads; the next record with readings follows `Running` (review
    L1: counted, every 5 records of zeros ended the helper and each restart initialised the SDK again, while the SDK
    fills its record again on its own; one run lasted 1 239 s on 2026-11-10 and ended without a restart). A run of
    skipped records, whatever their kinds, that lasts 30 minutes (`UNFILLED_LIMIT`: its last record read that long after
    its first, no sample between them, in awake time: a step of the loop longer than `STEP_MAX`, 10 s, spans a sleep of
    the PC and does not count, item 292 security review F1) ends the helper after the status "every reading 0 for
    1800 s" (its last record one of zeros) or "values out of range for 1800 s", and the supervisor's restart initialises
    the SDK again, so a state that only a new `Init` clears, or one that lasts, costs at most one `Init` per 30 minutes
    (follow-up review L-3). So a false refusal on hardware nobody here owns costs readings and, while it lasts, one
    restart and `Init` per 30 minutes (TM-57; integration security review L1), until two runs in a row end on records
    refused for the same field (the code of the run's end status names the field of its last record,
    `rmsdk_helper::refusal_code`): the supervisor then holds the source `Unavailable{NotSupported}` with that record's
    detail, the field and its value, and starts no helper until a system resume (whose start settles first), the next
    broker start (integration security review M1, AGENTS.md section 15) or, a day after the hold began, its daily start
    (item 306, DEC-222: `supervisor::HOLD_RETRY` on the supervisor's clock, which counts a sleep; the start settles
    first as after a resume, then one `Init`; a run that ends on the same field holds the source again for a day, one
    that reads goes on). The hold's status says so, within the wire's 64 characters: `not readings (SoC voltage 2.3 V);
    retried in 24 h`. A run that published readings ends what the runs before it refused (follow-up review I2), so a
    later refusal needs two runs in a row again: a hold's daily run that read for days would otherwise hold the
    source again at its first end on the same field. Runs that end on records of zeros are restarted as before.
- Judgement of a record (item 301, DEC-217, `perfy_model::rmsdk::judge`, BC-2997). Rule (2026-11-16): a record that
  holds any physically impossible value is not readings and is refused whole, since one impossible value shows that
  the SDK did not fill the record. The exceptions are the values a record of readings drops: a reading or clock
  setting of exactly 0 in a field the machine has not reported is a field the SDK did not fill or one the CPU does
  not support (the shim zeroes `CPUParameters` before each call, so such a field reads 0 in every record), and a single
  limit from 0 to below 1 other than the PPT limit is a limit the CPU may not have (a CPU may report one as 0 rather
  than -1;
  #152 review M1, as the broker's helper has dropped it since #152), and a value outside its range in one of the six
  fields the collector does not store (the average core voltage, the peak core clock, the VDD and SoC powers and the
  two clock settings) is dropped as if absent (integration security review M1, 2026-11-17: no stored value depends on
  them, and their ranges rest on 40 samples of one PC, so a range that a CPU's normal value left would refuse every
  record of that CPU). The readings are the fields that are neither limits (PPT, TDC, EDC, cHTC) nor the clock
  settings `fFCLKP0Freq` and `fCCLK_Fmax`, which the collector does not store. Each check takes the value the store
  keeps: a stored field rounded to the resolution of its series (`Field::as_stored`, integration security review I1:
  a Tctl of 0.05 °C, a step of 0.125 °C, is stored as 0 °C and judged as 0; a SoC voltage of 0.4996 V is stored as
  0.500 V); a refusal names the value as read. The checks, in this order (the order decides which reason a refused
  record gives, and with it whether the helper skips it or counts a failed read):
  0. a value outside its range in a field the collector does not store is dropped, as if absent;
  1. a record whose every reading present is 0, at least one present, is refused ("every reading 0", item 292),
     whatever its limits, low or high, and its clock settings: judged first, so that every record of zeros is skipped
     alike, the record of #152 among them (item 292 follow-up review I-2);
  2. the limits below 1 (W, A, °C; #152): a PPT limit below 1, or two or more limits below 1, refuse the record; a
     single other limit from 0 to below 1 is dropped, and one below 0 refuses the record at step 4;
  3. a limit above the ceiling of its unit refuses the record: 10 000 W for the PPT limit, 10 000 A for the TDC and
     EDC limits, 200 °C for the cHTC limit. A limit is a setting, and "unlimited" settings read high (the store's
     ranges end at the same ceilings), so the PPT ceiling is ten times the highest setting found, the PPT limit of
     1 000 W that boards set for PBO limits "Motherboard" *(forum reports)*, and the TDC and EDC ceiling is the same
     number in amperes (10 000 W at 1 V; no TDC or EDC setting of PBO "Motherboard", nor the range a BIOS accepts
     for manual limits, is documented). Limits rarely change, so a ceiling below a real setting would refuse every
     record of that machine; silicon shuts down far below 200 °C. Item 292 review L3 had dropped a limit above a
     ceiling of 3 000 W, 3 000 A or 200 °C and kept the rest of the record; one impossible value now refuses it whole.
     A reading or clock setting outside its physical range refuses the record too: the store's range of its quantity
     (Tctl -40 to 200 °C; the PPT, VDD and SoC powers 0 to 3 000 W; TDC and EDC 0 to 3 000 A; the core voltages 0
     to 3 V; the SoC voltage 0.5 to 2 V, DEC-181; the clocks 0 to 15 000 MHz), as does a value that is not finite.
     In any other record a reading or clock setting of exactly 0 is dropped;
  4. a single limit below 0 other than the PPT limit refuses the record (item 305, DEC-221, 2026-11-18; `not
     readings (TDC limit -2.0 A below 0)`, skipped by the helper as a value out of range is, not a failed read): no
     limit setting is negative, and a CPU reports a limit it does not have as 0 or -1 (absent);
  5. a stored reading of exactly 0 in a field the machine reports refuses the record (item 304, DEC-220,
     2026-11-18; `not readings (Tctl 0 C)`, the first such field): the six readings the store keeps (Tctl, the PPT
     power, the TDC and EDC currents, the peak core and SoC voltages) can be reported, once a record of readings
     gave the field a value other than 0 (`perfy_model::rmsdk::Reported`; the broker's set above, the repair's from
     the store's usable samples, [storage.md](storage.md) §10). No such reading of a running CPU that reports the
     field is 0: the package draws power and current while it runs the call, its cores and SoC are powered, and at
     the stored resolutions (0.125 °C, 0.1 W, 0.1 A, 0.001 V) only values below half a step are 0. A Tctl of 0 °C
     needs sub-ambient cooling: a CPU passing through it loses the records read within 0.0625 °C of 0, and one held
     inside that step for 30 minutes would hold the source, which no cooling does while the CPU works (accepted).
     Checks 4 and 5 come last, so a record the judgement of version 3 refused keeps its reason, and with no field
     reported the judgement is that of version 3 on every record without a single limit below 0.

  A refusal's detail names the field and its value in at most 46 printable ASCII characters (`not readings (PPT
  limit 0.2 W)`; a limit above its ceiling adds `too high`: `not readings (EDC limit 9.8e8 A too high)`, and a
  single limit below 0 adds `below 0`), which the
  broker's status detail holds after `GetCPUParameters: `. The helper and the store's one-time repair apply this one
  judgement, so they agree on every record (`perfy-model` `rmsdk::tests::the_broker_and_the_repair_agree_on_any_record`:
  what the broker keeps of a record, as stored, the repair keeps whole whatever the store reports). `rmsdk::VERSION`
  (4 since a reading of 0 in a reported field and a single limit below 0 refuse the record, items 304 and 305; 3
  since the broker judges the stored
  fields as stored and drops a field it does not store outside its range; 2 since the helper applies it) is raised
  when the judgement or the broker's verdicts refuse or drop more, so that the repair runs again over the records stored
  before ([storage.md](storage.md) §10; `perfy-broker` `broker::rmsdk_version_tests` compares the broker's verdicts
  with the judgement's over 20 000 seeded records and pins the version). Checked on the development PC's stored
  records of 2026-10-17 to 2026-11-16 (`perfy export` of the ten series, the `perfy-model` example `rmsdk_judge`;
  1 073 065 records): 31 469 refused, on 2026-11-06 (30 027: 28 723 low limits during #152, 1 296 records of zeros, 3
  limits above their ceiling, 5 SoC voltages below 0.5 V), 2026-11-08 (82 records of zeros), 2026-11-09 (120 records
  of zeros) and 2026-11-10 (1 239 records of zeros and the record holding only a PPT limit of 7.8e8 W); none of the
  1 035 217 records of the 15 other days with data, each of which holds the ten fields (the export leaves out flagged
  samples, so none of those was flagged). Checked again with the ceilings at 10 000 W and A (a new export of the four
  days, 2026-11-17): the same 31 469 refusals; the 4 limits above their ceiling are 5.0e4 A (twice), 1.8e6 A and
  7.8e8 W. These counts were taken with the judgement as item 301's track first wrote it (the low limits before the
  records of zeros, and a single limit below 1 other than the PPT limit refused unless it was 0): the judgement now
  gives the records of zeros with low limits as "every reading 0" and keeps a record whose single limit below 1 is
  not the PPT limit, so its counts by reason, and its total by a few records at most, differ; the repair's dry run
  logs them at the first start of the build. The 6 379 records of those four days that the judgement keeps hold
  fewer than the ten fields, and the export cannot tell a field the SDK left out (-1) from a sample the writer
  flagged: the repair also refuses those whose missing value was flagged and is not 0 (a SoC voltage of 0 V, flagged
  since DEC-181, was dropped; since item 304 it refuses its record where the SoC voltage is reported). Their count
  needs a read of the store, which the data folder's DACL gives to the
  service and administrators only; the repair's dry run logs it at the first start of the build
  ([storage.md](storage.md) §10). Refused since item 304 (DEC-220; exports of 2026-10-19 to 2026-11-18, 2026-11-18,
  1 056 373 records, judged by the example with the fields reported in them, the six readings): the records of a
  reading of 0 beside readings, 1 701 on 2026-11-06 (1 680 of a PPT of 4.4 W beside a Tctl and core and SoC voltages
  of 0) and 91 on 2026-11-09 (a PPT of 2 979.6 W beside an EDC of 0), so 33 260 refused in all (3.1 %): 2026-11-06
  31 727 of its 31 728 records, 2026-11-09 211 of 269, 2026-11-08 82 of 198, 2026-11-10 1 240 of 5 653; no stored
  reading of 0 on the other days. Kept although they are not readings, open: records of a few fields with values
  inside their ranges and no reading of 0 stored, on 2026-11-08 116 records of PPT 141 W above a PPT limit of
  116.5 W and TDC 458 A above a TDC limit of 386 A, on 2026-11-09 58 records of a Tctl alone, on 2026-11-10 4 413
  records of a PPT of 8 W alone. A record that a broker of version 2 or 3 (from 2026-11-16) kept with its zeros
  dropped is stored without those fields, and the repair cannot tell it from a record without them.
- Shim (feature `rmsdk`, `perfy-broker`): `build.rs` reads `PERFY_RMSDK_DIR` (a development build input, never read at
  runtime); a missing folder or header with the feature on is a build error. `rm_shim.cpp` defines `RMRONLYSDK` before
  the SDK headers and asserts the layout of the public SDK 3.1.1.5478 headers, read at M0b.3:
  `sizeof(EffectiveFreqData) == 40` (`uLength` and four array pointers, `dFreq`, `dState`, `dCurrentFreq`,
  `dCurrentTemp`), `sizeof(CPUParameters) == 192` and every field offset; a header of another flavour fails the build
  instead of shifting fields (the planning value of 24 bytes does not match the public SDK). Built with
  `cl.exe /EHsc /std:c++17 /guard:cf`, `/MT` (the VC runtime linked in, the UCRT from Windows, DEC-186), `/CETCOMPAT`
  at link. Every export is wrapped in `try/catch` and
  SEH. `GetPlatform` is looked up under both export names (`GetPlatform`, `?GetPlatform@@YAAEAVIPlatform@@XZ`); the
  public SDK declares it `extern "C"`.
  SDK-owned arrays are copied at once. Feature off: `Unavailable{BuiltWithoutFeature}`. `--all-features` is never used.
- Runtime sequence (the broker makes steps 1, 2, 4 and 6, the helper steps 3, 5 and 7):
  1. SDK folder from the admin-only `RMSDK_DIR` setting ([architecture.md](architecture.md) §7.3), never from
     environment variables.
  2. Pre-flight: the SDK driver service pinned for the allow-listed SDK build must exist, be RUNNING, and have
     an admin-only ImagePath whose file SHA-256 is allow-listed; otherwise `DriverNotRunning` and the SDK is never
     initialised (DD1: Perfy only reports it, no script registers the driver).
  3. Privileges removed; `CoInitializeEx`, then `CoInitializeSecurity(O:SYG:SYD:(A;;0x1;;;SY), -1, NULL, NULL,
     RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE, NULL, EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL, NULL)`
     before any vendor DLL; a later call by the SDK gets `RPC_E_TOO_LATE`.
  4. Snapshot `EnumServicesStatusExW(SERVICE_DRIVER | SERVICE_WIN32)` and the driver's service key.
  5. Preload `wkscli.dll` from System32; load Device.dll, then Platform.dll, through §9; `Init` once. The loaded
     modules are audited then and every 10 minutes.
  6. Second snapshot: any new service or changed ImagePath or Start value kills the helper, persists
     `rmsdk = Disabled{UnexpectedSideEffect}` and writes an event-log error.
  7. Poll at most once per second (AMD guidance, to avoid loading the SMU); un-initialise and initialise again after
     a resume (`EnablePowerMonitorFromResume` is not called). Each `GetCPUParameters` runs while
     `Global\Access_PCI` is held (DEC-107 D3 B, SG5-F06; 100 ms wait, a timeout skips the sample and retries after
     250 ms; security-architecture.md §6). A skip that the retry recovers sends no status; `Contended` goes out
     from the second skip in a row (item 495: with a board vendor's service holding the mutex about every 2.5 s,
     the helper sent about 2 900 status records an hour). Each retried sample comes 250 ms late, since calls stay
     a full second apart: on the development PC 534 samples in 10 minutes instead of 600, the collector carrying
     the latest one between them.
- Implemented (M4b): the helper (`perfy-broker --helper rmsdk`, security-architecture.md §4), the broker's supervision
  and pipe (ipc.md §8-§9), and the collector's broker client (`perfy-collector/src/broker_client.rs`): source
  `rmsdk` on `cpu/pkg0`, series `cpu.tctl`, `cpu.ppt`, `cpu.ppt.limit`, `cpu.tdc`, `cpu.tdc.limit`, `cpu.edc`,
  `cpu.edc.limit` (VDD), `cpu.htc.limit`, `cpu.voltage.core` (peak), `cpu.voltage.soc`; a field the SDK reports as -1
  or as a non-finite value is not written, any other value is passed as the store keeps it, rounded to the resolution
  of its series as the record judgement takes it (one outside the metric's plausible range is flagged IMPLAUSIBLE,
  DEC-125, so the flag is that of the stored value: a value read within half a step outside its range is stored on
  the range's edge unflagged, which keeps the repair of DEC-217 reversible, integration follow-up review SR-05); a
  sample is written once, at the first tick that finds it, the next ticks write nothing while it is within 1.8 s
  (one period and 0.8 s), and it is STALE after that (item 309, ING-12, DEC-223; before, the latest sample was
  written again at every tick for 2.5 s); while the broker is absent the
  source is `Unavailable{BrokerNotRunning}` and while the helper is not running it carries the broker's reason. A
  `Contended` status (a sample skipped on a held `Global\Access_PCI`, retried 250 ms later) carries the latest
  sample the same way while it is within 1.8 s, without writing it again (BC-351; it was written again flagged
  ESTIMATED). The
  service starts the client only when the `PerfyBroker` service exists, and lists `rmsdk` and `pawnio` as
  `Unavailable{BrokerNotRunning}` with "the hardware sensors service could not be queried: <error>" when its query
  of the service manager fails (item 619); the console host starts it with `--broker-pipe`, and without it lists
  both as `Unavailable{DisabledByConfig}` with "this console host reads the hardware sensors service only when
  started with --broker-pipe <name>" (item 619, as #181 for PresentMon). A console host started with a `--source`
  other than `native` (synthetic, none, replay) runs no hardware provider and lists neither (a provider would join
  a replay's runtime and add a sample group to its store); the window reads their absence on a console host's pipe
  as "not read by this console collector", never as not installed.
  Batch 3 (capabilities.md §5): -1 for the second-CCD voltage, TDC and EDC values and every SoC and CCD TDC/EDC
  field; the VDD TDC/EDC, PPT, cHTC (95 °C), Fmax and FCLK values are reported.
- Why a separate SYSTEM helper: the SDK needs admin rights, and Device.dll imports `CreateServiceW`, `StartServiceW`,
  `OpenSCManagerW`, `RegSetValueExW`, `CoInitializeSecurity`, `CoCreateInstance` and `CoSetProxyBlanket`.
- Stock limits (the board's BIOS may override them; the values in force are read at runtime): PPT 200 W, TDC 160 A,
  EDC 225 A, Tj 95 °C, Fmax 5550 MHz on CCD0 and 5750 MHz on CCD1.
- Two Ryzen Master drivers exist: V29 from a board vendor utility's SDK folder and V32 from System32 (AMD Software
  brings it). The public SDK uses V32 (`AMDRyzenMasterDriverV32`), the only one allow-listed.

## 4. Memory and processes

### 4.1 Memory

- PDH `\Memory`: `Available Bytes`, `Committed Bytes`, `Commit Limit`, `Page Faults/sec`, `Pages Input/sec`,
  `Pages Output/sec`, `Transition Pages RePurposed/sec`, the three Standby Cache counters (Reserve, Normal Priority,
  Core), `Modified Page List Bytes`, `Free & Zero Page List Bytes`,
  `Long-Term Average Standby Cache Lifetime (s)`; `\Paging File(*)\% Usage` (instance `_Total`).
- NtQSI class 80 (SystemMemoryListInformation, 176 bytes, unprivileged): zero, free and modified pages, standby pages
  per priority 0-7, cumulative repurposed pages per priority. Standby Reserve = priorities 0-4, Normal = 5, Core = 6-7
  (matches PDH, measured). Only `perfy-probe` reads it; the provider takes these values from PDH.
- Memory compression: working set of the `Memory Compression` process from the class-5 snapshot.
- No fallback is built; `GlobalMemoryStatusEx` gives `mem.total` only.
- Physical pressure and commit pressure are separate signals (scores in [analytics.md](analytics.md) §5.2). This
  machine shows commit pressure (peak 99.6 % of the commit limit) with 19-35 GB available (measured).
- Implemented (M2a, `providers::memory`, source `pdh-mem`, entity `mem`): `mem.total` (`GlobalMemoryStatusEx`,
  which PDH lacks), `mem.available`, `mem.used` (total − available), `mem.commit`, `mem.commit.limit`, `mem.standby`
  (sum of the three Standby Cache counters), `mem.modified`, `mem.free` (Free & Zero), all Byte at 1 MiB;
  `mem.standby.lifetime` (s, 1 s); `mem.pagefile.usage` (`Paging File(_Total)`, Ratio 0.001); `mem.page_faults`,
  `mem.pages_input`, `mem.pages_output`, `mem.repurposed` (1/s, 1/s resolution; first sample after construction or
  resume invalid with RESET). NtQSI class 80 is not used yet (PDH gives the same list sizes). This provider does not
  write memory compression: `mem.compressed` (entity `mem`) comes from the process provider's class-5 snapshot
  (§4.2, source `nt-proc`). `sample()` takes about 0.2 ms (measured).
- The page-file counter is optional (item 465, 2026-12-06): on a PC without a page file the `Paging File` object may
  be missing (the counter cannot be added) or hold no instance. `mem.pagefile.usage` is described once a page file
  was read, normally at the provider's baseline collection (a page file first read later is described from the next
  tick on); until then it is left out and every other memory series samples, where the whole source was Unavailable
  or the series a source error every second. The inventory's `pagefile.mode` says `none` there. Not measured on a PC
  without a page file: the provider's tests give each of the three possible answers (no object, no instance, a read
  error) through its `Counters` trait.

### 4.2 Processes and threads

- NtQSI class 5 (SystemProcessInformation) once per tick, read by the process provider for the process,
  ready-queue and compression metrics: all processes including protected ones and other users', 2.8 ms for 386
  processes and about 9,100 threads (measured).
- Cost (M2a.7, release build, 100 calls, 370-420 processes and 8,600-9,100 threads, measured while five other
  builds ran): the kernel call is CPU-bound (thread CPU time from `QueryThreadCycleTime` equals wall time) and
  dominates. Before (fresh 1 MiB buffer per call, owned parse with one `Vec` per process): min 2.2-3.1 ms, median
  6.7-7.2 ms, p95 7.3-9.4 ms; owned parse alone 0.3 ms. After (`nt::ProcessReader` keeps its buffer and grows it only
  on `STATUS_INFO_LENGTH_MISMATCH`; `ProcessView` decodes names and threads lazily, without allocating): min
  1.9-2.5 ms, median 5.6-6.5 ms, p95 6.4-8.1 ms, of which walking every view and thread takes about 0.03 ms. The
  remaining cost is the kernel's enumeration (about 0.6 µs per thread); the 8-23 ms seen in M2a.2 were debug builds
  under load plus the per-call allocation. Open: re-measure on an idle machine (V5).
- Layouts are hand-written `#[repr(C)]` structures from phnt (SYSTEM_PROCESS_INFORMATION 0x100 bytes followed by
  0x50-byte thread entries) behind an OS-build allow-list; an unknown build gives `Unavailable{OsBuildNotAllowed}`
  (R5). A pure self-check, `nt::check_layout` (PG-02), reads one class-5 snapshot by facts every build holds (the
  entry chain, the idle process first, PID 4 named `System`, the calling process with its image name, each of its
  threads naming it in `ClientId.UniqueProcess` at 0x28, the calling thread listed) and names the first that
  fails: a diagnostic for a tester's `perfy-probe` on an unlisted build; the service still refuses the build.
  `perfy-probe` runs it on every build (`nt::check_own_layout`: a snapshot taken by the probe on its own thread)
  and writes the fact `layout_check` of `os.version` beside `layout_allowed`: `passed`, `failed: <check>` (the
  check's stable name, such as `threads-owned`) or `not read: <error>`.
- Identity: (PID, CreateTime); parent tree. The image name comes from class 5, never the path. The process provider
  never calls `OpenProcess`: the default process DACL grants only the user, SYSTEM and the logon SID.
- Fields read: user and kernel time; working set; private page count; I/O transfer counts (file, network and device,
  not disk-only); handles (stored as the system total); parent PID; session; per-thread time deltas every second
  (single-thread saturation).
- Stored: the per-second union of the top 8 processes per resource; every second while ACTIVE, every 10 s while IDLE
  ([storage.md](storage.md) §5).
- Per-process GPU data comes from PDH (§5.2). Per-process disk and network attribution through ETW is backlog B2.
- No fallback is built (PDH `Process V2(*)`, instances `name:pid`, costs 6.6 ms per collection, measured).
- Implemented (M2a.8, `providers::process`, source `nt-proc`, 1 s): one provider owns the snapshot, so it is not
  shared through `TickCtx`. The class-2 counters are read just before it, and intervals come from the monotonic
  clock read right after it. Thread baselines (item 259, P-F16): the previous time of each thread is kept per
  process instance, in the snapshot's order, and found in that order, since a snapshot lists the threads of a
  process in the same order from tick to tick (new ones at the end, exited ones gone); an instance where a
  thread is not among the next five previous entries while some are left (another order, more than four exits
  in a row, or a new thread while the last previous ones exited) has its previous threads indexed once for that
  tick. Before, every thread of the system was looked up in one map and inserted into another each second.
  Measured (release, the development PC loaded by other builds, about 6 200 threads,
  `slow_bench_thread_baselines`, three runs): 62 to 67 µs per tick against 192 to 207 µs; no instance of about
  410 needed the index in three runs of `os_sample_cost_is_reported`. Series, all Gauge:

  | Metric | Entity | Unit | Resolution | Content |
  |---|---|---|---|---|
  | `proc.count` | `sys` | count | 1 | processes, without the idle process (PID 0) |
  | `proc.threads` | `sys` | count | 1 | threads of those processes |
  | `proc.handles` | `sys` | count | 1 | handles of those processes |
  | `cpu.queue.ready` | `sys` | count | 1 | threads in state Ready or DeferredReady (`q` numerator; analytics divides by the unparked logical processors) |
  | `cpu.context_switches` | `sys` | 1/s | 1/s | class 2, 32-bit counter, wrap handled |
  | `cpu.system_calls` | `sys` | 1/s | 1/s | class 2, 32-bit counter, wrap handled |
  | `cpu.thread.max_busy` | `sys` | ratio | 0.001 | `t`: busiest thread's share of one logical processor; above 1 (thread times advance in clock ticks) clamped and CLAMPED |
  | `cpu.thread.saturated` | `sys` | count | 1 | `k`: threads at ≥ 0.9 in the process that owns the busiest thread |
  | `mem.compressed` | `mem` | B | 1 MiB | working set of `Memory Compression`; 0 when the process does not exist |

  Rates, `t` and `k` are invalid with RESET on the first sample after construction or resume and after an interval
  under 50 ms. Thread deltas are keyed by (TID, CreateTime), process deltas by (PID, CreateTime): a reused PID is a
  new instance without deltas, and a counter that goes backwards gives none (BC-04, BC-05). A malformed snapshot is
  a transient error that leaves every baseline unchanged. Cost (release, about 400 processes and 9,000 threads,
  other builds running): `sample()` median 6.9 ms, of which the snapshot 6.2-6.4 ms and the derivation (thread
  and instance maps, top-N) 0.4-0.45 ms.
- Per-process data (provider side done): each tick builds a `ProcessTick`, the union of the top 8 by CPU time,
  private bytes, I/O bytes (read + write) and GPU engine use (M8.12; processes with nothing for a resource are not
  ranked for it, for the GPU below 1 % of the busiest class, `GPU_RANK_MIN` [P]; ties to the lower PID), at most
  32 rows, plus an "other" bucket (process count, CPU time, private bytes, I/O bytes of the rest). A row holds PID,
  CreateTime, parent PID, image name, CPU time delta (100 ns), working set, private bytes, I/O read and write byte
  deltas, thread count, the busiest thread's share and ID, the saturated threads, the session, the two `perfy run`
  marks and the GPU engine use. The image name comes from class 5, decoded once per instance; the class-88 path is
  not read, because full paths can contain user names (DEC-80: image names only).
- Runtime channel (M2a.30): the row types live in `perfy_model::process` (`ProcessRow`, `OtherBucket`,
  `ProcessTick`, `ProcessSection`). `sample()` writes its `ProcessTick` with `FrameWriter::put_processes`; the
  lane sends it with its report; the assembler bounds it (at most `MAX_ROWS` = 32 rows: rows beyond are folded
  into the "other" bucket, repeated instances dropped, both counted in `truncated_process_rows`) and keeps it
  as the `ProcessSection` of the frame of that tick (one provider per group and tick; a second section, a
  section whose report comes after its frame closed, and a section whose frame is not emitted are counted in
  `dropped_process_sections`). The supervisor hands it to `FrameSink::processes` just before `FrameSink::frame`
  of the same group and tick; the default sink drops it, and the sink of the service and of the console host gives
  it to the analytics and queues it for the writer thread (`FrameSender::send_processes`, M2a.31).
- Store (M1b.20, [storage.md](storage.md) §5-§7): `proc_image` and `proc_instance` interning with the parent
  instance, process rows in stage rows and `proc_block` blobs at seal, `proc_day` aggregates and retention
  ([storage.md](storage.md) §10).
  - Sparse rule: the ACTIVE/IDLE decision is the analytics idle gate, which needs the whole frame, so the provider
    emits every second and the writer keeps every row while ACTIVE and only ticks on a 10 s grid while IDLE. The
    collector's analytics runs the gate (`perfy-analyze`, analytics.md §8 a) on the live frames and sets the keep
    hint `ProcessSection::activity`; without analytics the hint is `Unknown` and every second is stored.
  - GPU engine use per process: collected (M8.12, below), stored and read by the classifier (M8.13).
  - perfy-replay: process rows are trace records since trace format version 2 (M2a.40); version 3 adds the GPU
    engine use, 4 the foreground application, 5 the session and 6 the `perfy run` marks. Live per-process views
    use `perfy_wire::processes::ProcessSnapshot` ([ipc.md](ipc.md)).
- GPU engine use per process (M8.12, `providers::process_gpu`): the process provider reads
  `\GPU Engine(*)\Utilization Percentage` (a provider-free query: the object loads no Perflib DLL) through the
  collection it shares with the GPU provider (below), which it makes
  right before the class-5 snapshot; each instance's PID (§5.2 grammar) is joined to that PID's instance in the
  same snapshot, which gives the (PID, CreateTime) key. Per process and class, the value is the busiest engine of
  the class over the hardware render adapters (the D3DKMT filter of §5.1: LUIDs of the Meta virtual monitor, of
  the Basic Render Driver and of compute-only adapters such as an NPU are ignored, an unknown LUID re-enumerates at
  most every 30 collections), as a fraction
  0-1, for the classes the workload rules read: 3D, Compute and Video Codec (analytics.md §4). A process without an
  engine instance used no GPU (0); a process whose instances have no valid value yet, the first collection after
  start or resume and a failed collection give no value. Instance names are untrusted text: names over 256 bytes
  or outside the grammar are skipped and counted, at most 4,096 PIDs are kept per collection, values are clamped
  to 0-1. A PID reused between the PDH collection and the snapshot is not detected (PDH reports the reused name as
  a counter that went backwards, which is not a valid value). Cost (release, this machine, idle desktop, 25 PIDs
  with engine instances, 10 collections): median 0.60 ms, max 0.82 ms per second, 4 % of the 15 ms/s budget
  (DEC-81).
- One `GPU Engine` collection per tick (item 259, `providers::gpu_engine`): the process provider and the GPU
  provider (§5.2) both need the counter each second and each kept a query of its own, so the object was collected
  and its array read twice per tick. Both now read through a reader of one share: the first reader of a tick
  collects, the other takes the same instances. A reader never takes a collection twice and takes another
  reader's only while it is younger than 500 ms, so a provider that is alone (the other absent, unavailable or
  late) collects at each of its reads as before, and a value is always the share of an engine's time since the
  collection before it. The share's first collection has no rate; each provider still drops the first collection
  it sees after a resume. Failure isolation: a failed collection gives the readers of that tick no engine data
  and the next is tried normally; a reader that finds the share held by another thread waits at most 50 ms, then
  goes on without engine data for the tick and does not wait again while it stays held, so a call that hangs in
  PDH hangs one provider; a panic inside a collection leaves the share usable. A collection that hangs holds
  the share for as long as it hangs, and the runtime keeps its provider objects, so the other reader would get
  no engine data until the service restarts (BC-2979): a reader that finds one and the same collection in
  progress at 3 of its reads in a row (at least 2 s, the fast lane's hang limit, against 0.5 to 0.8 ms for a
  normal collection) leaves that share to the hung thread and opens a new query, which the other readers join,
  the hung one too once its call returns; nothing waits on the old share or frees what it uses. The GPU
  provider's memory
  counters stay in its own query and are written also when the engine data is missing. Measured (release, the
  development PC under other load, `slow_one_engine_collection_per_tick_cpu`, median of 40 ticks, both readers):
  1.07 and 1.23 ms of CPU per tick with the shared collection against 1.25 and 1.56 ms with a collection each
  (0.18 and 0.33 ms less per second in two runs).

## 5. GPU

### 5.1 Inventory and identity (D3DKMT, collector)

- `D3DKMTEnumAdapters2`, then `D3DKMTQueryAdapterInfo` per adapter. Query type values from the local Windows SDK
  `d3dkmthk.h` (the Microsoft Learn page lists the members without values): ADAPTERTYPE = 15, NODEMETADATA = 25,
  PHYSICALADAPTERDEVICEIDS = 31, PHYSICALADAPTERPNPKEY = 41, NODEPERFDATA = 61, ADAPTERPERFDATA = 62,
  ADAPTERPERFDATA_CAPS = 63, GPUVERSION = 64, DRIVER_DESCRIPTION = 65, WDDM_2_7_CAPS = 70; plus ADAPTERADDRESS,
  SEGMENTSIZE and DRIVERVERSION. All adapters report WDDM 3.2.
- dxgkrnl validates exact buffer sizes: `D3DKMT_ADAPTER_PERFDATA` 64 bytes, `D3DKMT_NODE_PERFDATA` 56 bytes,
  NODEMETADATA 78 bytes (`#pragma pack(1)` in the header; Perfy's FFI uses packed layouts).
- Filter (`perfy_win::d3dkmt::classify`; the 14 type bits of `D3DKMT_ADAPTERTYPE` from the SDK's `d3dkmthk.h`,
  2128-2167): keep adapters with RenderSupported set and SoftwareDevice, IndirectDisplayDevice and ComputeOnly
  (WDDM 2.6) clear. This drops the Meta Virtual Monitor indirect-display adapter (ADAPTERTYPE 0x342), which aliases
  the graphics card's IDs, PnP key and performance data and would double-count (a VRAM-size filter would keep it), the
  Microsoft Basic Render Driver (0x105), and a compute-only (MCDM) adapter such as an NPU whatever RenderSupported
  says (NPU-EXCLUDE, BC-2660; no NPU here: whether `D3DKMTEnumAdapters2` lists one and which bits it sets are
  unverified). Their LUIDs are ignored by the PDH sources (§5.2). Seconds stored before NPU-EXCLUDE keep an NPU that
  set RenderSupported as a GPU instance.
- Placement (`perfy_collect::providers::gpu::place`, NPU-EXCLUDE; pure, tested on fixture adapter lists of this
  desktop, an Intel NPU laptop, an AMD XDNA laptop and a hybrid laptop): class Gpu gives a GPU; class Compute gives
  a compute-only adapter, listed apart (`Inventory::compute`: an identity for diagnostics, never a series or a
  `gpu.N` fact), except a PCI display controller (`DEVPKEY_PciDevice_BaseClass` 0x03, read for compute-only
  adapters only, once per enumeration) that also sets RenderSupported: a GPU running an MCDM driver (a datacenter
  card), which stays a GPU so that its NVML series stay matched. A compute-only adapter whose base class cannot be
  read is not a GPU. Any other class, unreadable flags, a missing PnP key, an entity that cannot be built and a
  duplicate entity (the first adapter keeps it) are ignored. Every PDH source ignores the LUIDs of compute-only and
  ignored adapters alike (`Inventory::non_gpu_luids`), so an NPU's items never ask for a re-enumeration. On a PC
  whose NPU passed the old filter, the first inventory snapshot after the upgrade drops it from the `gpu.N` facts
  and the GPUs after it in entity order move down one index (§12; Advice pairs devices by identity, #85a, so its
  post-BIOS checks and stability watch raise no alert across the shift: `perfy-collector` `npu_shift_tests`).
- Diagnostics for testers (ADAPTER-DOCTOR, `providers::gpu::adapter_rows`): `perfy-collector doctor` lists every
  adapter with its PCI ids, type bits, class, placement, PCI base class, most recent device power state
  (`DEVPKEY_Device_PowerData`; whether it follows a GPU's runtime D3 is unverified) and the PDH engine type names of
  its LUID (escaped, at most 16 of 32 bytes), with no LUID or instance id (compatibility.md §5). Read once per run,
  as the user; the service never reads the power state. This desktop on 2026-11-01: the virtual monitor (0x342,
  ignored), the graphics card (0x230B, D0, engines `3D`, `Compute 0`, `Copy`, `Security 1`, `Timer 0`,
  `Video Codec Engine`, `Video JPEG 0`) and the Basic Render Driver (0x105, ignored, D0); the integrated GPU is
  switched off.
- Identity: entity `gpu/<PnP instance id>` from PHYSICALADAPTERPNPKEY (equal to `Win32_VideoController.PNPDeviceID`
  and to ADLX `IADLXGPU::PNPString`): the query returns the registry path of the device key's `Device Parameters`
  subkey, so the id is the three components after `\Enum\` (enumerator, device id, instance id), stored upper
  case. The LUID is a per-boot join key, remapped at start, when a PDH instance name
  carries an unknown LUID, and after a TDR or driver restart.
- VRAM: the D3DKMT dedicated segment size, 16,974,905,344 B (managed by VidMm; denominator for usage % and spill), and
  the registry `HardwareInformation.qwMemorySize`, 17,095,983,104 B (physical size reported by the driver); both are
  stored. `Win32_VideoController.AdapterRAM` is never used (capped at 4,293,918,720).
- HAGS from WDDM_2_7_CAPS, not from the registry: 0xB on the graphics card (supported and enabled), 0x8 on the iGPU.
  PresentMon GPU timings therefore carry a bias of about 0.5 ms (§8).

### 5.2 PDH GPU counters (collector)

- Sets read: `GPU Engine` (`Utilization Percentage`; `Running Time` for the instance names only); `GPU Adapter
  Memory` (`Dedicated Usage`, `Shared Usage`); `GPU Process Memory` (`Local Usage`, `Non Local Usage`). Memory values
  are bytes. `GPU Local Adapter Memory`, `GPU Non Local Adapter Memory` and the `Total Committed` counters are not
  read.
- Engine instance grammar:
  `pid_<pid>_luid_0x<High:08X>_0x<Low:08X>_phys_<idx>_eng_<nodeOrdinal>_engtype_<name>`. The name may contain spaces
  and digits, so everything after `_engtype_` is the name; `eng_N` equals the D3DKMT node ordinal. Adapter memory
  instances are `luid_…_phys_N`; local and non-local instances are `luid_…_phys_N[_part_M]`.
- Stored engine classes per adapter and per process: 3D, Compute, Copy, VideoCodec, Other. Values are summed over PIDs
  per engine and clamped to 100 % (one instance read 101.5 %); adapter GPU % = the busiest engine (Task Manager rule).
  Item 411 (BC-3144): a node of the VideoCodec class can run its work on several hardware units, and PDH gives its
  running time over the second, so it reads up to that many times 100 %: on an AMD card with two media units, the
  `Video Codec Engine` node of one process read 195.5-196.6 % under a saturated HEVC encode (item 404's measurement),
  and the provider passed the reading as read, which the runtime flags IMPLAUSIBLE (above 105 %), so neither
  `gpu.util.video_codec` nor PDH's `gpu.util` reached the classifier in exactly the saturated seconds. Windows gives no
  count of the units behind a node (D3DKMT's node metadata names its engine type only), so the reading is not divided
  by such a count: up to `VIDEO_CODEC_UNITS_MAX` (4) units' time plus the 5 % drift, it is a saturated engine, stored
  as 100 % with CLAMPED (`providers::gpu::clamp_engine_ratio`, for the class and for the adapter's busiest engine when
  it is a codec node); above that, implausible. The other classes keep one engine's range. A node of two units with one
  unit busy also reads 100 %; a stream on that unit is then encoder-bound, while a second stream could use the other
  unit, which the reading cannot show.
  Item 433 (BC-3242): the sum over processes of one engine exceeds 100 % when several processes run on it at once
  (concurrent contexts, a WSL or VM workload beside a desktop program): a test PC read `gpu.util` 163.9 % and the
  reading was flagged IMPLAUSIBLE, as the sum was judged against the range of one process's engine time. The provider
  counts the process instances that contributed to each engine (`aggregate_engines`, `AdapterUtil::Value::sharers`,
  per class: the contributors of the class's busiest engine). Each process's reading of an engine must be within one
  engine's maximum (the range of `gpu.util`, 105 %; the video codec class keeps its 4 units plus the 5 % drift,
  BC-3144). The sum over the processes of an engine is not bounded: a bound of the contributors times that maximum
  can never fail once each contributor is within it, so none exists (review R433-F02), and a counter fault whose
  excess is spread over processes is stored as a saturated engine, not detected. Processes that share an engine and
  add up above 100 % are a saturated engine, stored as 100 % with CLAMPED as Task Manager caps an engine at 100 %;
  two processes at 55 % each are therefore stored as a saturated engine, although the engine may have been busy for
  less (the readings only bound its busy time from below by the largest contribution; review R433-F06). One process
  alone above one engine's maximum, a NaN, an infinity and a negative value stay implausible: that check applies to
  every engine of a class, so a class with such a reading on any engine is judged as one process's reading, whichever
  engine is the busiest (R433-F03), and a single garbage reading is not excused by an idle neighbour. `gpu.util` is
  judged as the class of the busiest engine; when several classes read the same busiest value, it is implausible if
  it is so for any of them, whatever the order of the classes (R433-F05). DEC-125 stands: the range of `gpu.util` is
  unchanged (it is the range of one engine's reading), the provider stays the one that judges what a sum of several
  engine readings may be, and nothing outside the bound is dropped or clamped, only flagged by the runtime. A
  saturated engine hides how many processes share it; the classifier reads it as 100 %.
- Per-process memory includes cross-process shared allocations, so process values are never summed. The dGPU adapter
  `Shared Usage` baseline is not zero (1.79 GB measured): spill detection uses per-process trends.
- Instance churn: about 470-900 engine instances; one wildcard query; 0.44-0.56 ms per collection (measured).
- The counters answer in session 0 as the service account (M0b, [capabilities.md](../hardware/capabilities.md) §2).
- Implementation (M2b.1, `perfy_collect::providers::gpu::factory`, source `pdh`): per hardware GPU `gpu.util` (busiest
  engine) and `gpu.util.{3d,compute,copy,video_codec,other}` (ratio, 0.001), `gpu.vram.dedicated` and `gpu.vram.shared`
  (bytes, 1 MiB). Engine type names are classified ignoring case, spaces and instance digits (`High Priority 3D` is 3D,
  `Video Decode 1` and `Video Codec 0` are video_codec, `Video JPEG`, `Security` and `Timer` are other); a class is its
  busiest engine. Only classes with an engine on the adapter are described (M2b.8), from the `GPU Engine(*)\Running
  Time` instance names (a raw counter, valid after one collection) read by a one-off query at construction and after
  `DeviceChange`; an adapter without any engine instance then gets every class. The graphics card and the integrated
  GPU of this machine (since switched off) had all five classes. Video decode and encode share `video_codec` because
  AMD's VCN engines do both. `Running Time` is read only for its instance names. An adapter without engine instances (no
  process uses it) reads 0; the first sample after start, resume or device change is invalid with RESET (BC-02). An
  unknown LUID in an instance name re-enumerates the adapters (at most every 30 ticks); an adapter found then but not
  described is added and described again (BC-460: the device notification can come before the adapter is listed); LUIDs
  that still match no adapter are ignored.
- Per-process GPU memory (AI.1, [ai-inference.md](ai-inference.md) §3): the same provider reads `GPU Process
  Memory` `Local Usage` and `Non Local Usage` (instances `pid_<pid>_luid_…_phys_N`) and stores, per hardware GPU, the
  two processes with the most memory resident there (local + non-local; ties to the lower PID) as
  `gpu.proc.{first,second}.pid` (count, 1), `.local` and `.non_local` (bytes, 1 MiB); a rank without a process has no
  value. Only PIDs are stored; the classifier joins them with the process rows of the same second (the image name
  comes from the row). `Dedicated Usage` is not used: it counts more than is resident (desktop window manager on
  2026-10-10: 2.35 GB dedicated, 1.16 GB local, 1.34 GB in use on the whole adapter). Instance names longer than
  128 bytes or outside the grammar, PID 0, other physical adapters, invalid, negative or non-finite values are
  skipped; at most 8192 (adapter, process) pairs are read per collection. When PDH refuses the counters the six
  series are source errors and the rest of the provider works.
- Withdrawn (item 434, review R433-F01, BC-3243): a series `gpu.vram.unattributed`, the adapter's dedicated usage minus
  the sum of the processes' `GPU Process Memory` `Dedicated Usage`, cannot be computed from these counters and is not
  tried again. A process's `Dedicated Usage` includes the allocations it shares with other processes, so the sum over
  processes counts them several times: measured on the development PC, 31 process instances added up to 2.04 times
  the adapter's `Dedicated Usage` (21.8 GiB against 10.4 GiB), and the remainder was 0 B in every collection while
  10.4 GiB were in use. The processes' `Local Usage` sums to less than the adapter's, but nothing shows that the
  difference is memory that no process holds (it may be evicted or not resident). Memory that a WSL or VM GPU
  workload holds stays in the adapter's total and in no Windows process; the counters of this section cannot say how
  much, and nothing is stored for it. The metric catalogue holds no such series.

### 5.3 D3DKMT statistics and fallback

- `D3DKMTQueryStatistics` (adapter and segment queries: `BytesCommitted`, `BytesResident`, `TotalBytesEvicted`) is
  not read by the collector: `gpu.vram.evicted`, the spill evidence it would give, is in the catalogue as planned and
  has no provider. Only `perfy-probe`, the ADLX dump example and a hardware test call it. Per-process statistics need
  a process handle and the function is documented as "Reserved for system use"; per-process GPU data comes from PDH
  only.
- `ADAPTERPERFDATA` gives the temperature without a vendor library, and the reference of the agent's cross-check
  (§5.6): Temperature (units of 0.1 °C; plausible on the dGPU) and FanRPM (0 rpm is valid:
  zero-rpm fan mode at idle). Power, MemoryFrequency, node Frequency and Voltage are zero or implausible on RDNA 4 with
  this driver and are ignored. The iGPU reports plausible temperature, clocks and a Power value in tenths of a percent
  (basis undocumented).
- Implementation (M2b.1, `perfy_collect::providers::gpu::temperature_factory`, source `d3dkmt`): `gpu.temp` (°C, 0.1)
  for each GPU that answers ADAPTERPERFDATA; 0 is the "not reported" sentinel (invalid, BC-08); any other value is
  kept, and one outside the metric's plausible range is flagged IMPLAUSIBLE (DEC-125; it was a source error above
  150 °C). The `adlx` cross-check never uses an implausible D3DKMT temperature as its reference. A failed query reopens
  the adapters (at most every 30 ticks), since a handle may predate a TDR.
- Settle time of the collector's D3DKMT calls (item 261, candidate S-F01 of the audit of 2026-11-15;
  `perfy_collect::providers::gpu_settle`): the temperature read ran once per GPU and second whatever the outcome
  of the read before, and every provider enumerated the adapters at each device change, also while a display
  driver was reset, replaced or hung. A settle time is 10 s, doubled by each further unhealthy call up to 60 s,
  and back to 10 s after 60 healthy calls in a row. Two scopes: a D3DKMT call slower than its limit (100 ms for a
  temperature read, which takes about 0.03 ms; 2 s for an enumeration, the hang limit of the fast lane) or an
  enumeration that fails starts the settle time of every D3DKMT call of the providers (`Gate::global`): no
  further GPU is read in that tick, and none until it is over. A temperature read that fails quickly starts the
  settle time of that GPU only, so a GPU whose reads keep failing does not lower the rate of another one whose
  driver answers. The series not read are source errors. An enumeration that is due waits until the gate's
  settle time is over and, in the temperature provider, until no GPU settles or one whose last read failed (or
  that the last enumeration did not list) is out of its own settle time; it does not wait for every GPU's settle
  time to be over at once, which two GPUs failing one tick apart could make wait for good (BC-2978). A GPU still
  settling is not read by that enumeration: it keeps its new handle and is read once its own settle time is over.
  The one after a failed read (at most every 30 ticks, as before) is made first then, before the reads; a
  device change that came meanwhile is taken then by the temperature provider, the PDH provider (§5.2) and the
  process provider's adapter filter (§4.2), each described again before its next tick when its set changed. An
  enumeration that was not made, or failed, teaches nothing: an unknown LUID stays unknown and a device change
  stays to be taken (BC-784). A healthy source is never paused, and the period of the reads stays 1 s.
  The enumerations at the construction of the providers go through the gate too (`gpu::inventory_gated`): a
  provider built during a settle time, or whose enumeration fails or is slow (which starts one), describes no GPU,
  answers `Absent` (`Transient`) and takes its GPUs at the first tick after the settle time, described before the
  next; an enumeration that lists no GPU still makes it Unavailable (`NotPresent`). In the temperature provider a
  described GPU whose read fails when the set is taken again (device change) stays described and is read again
  after its own settle time; a GPU not described yet whose read fails (at the start, or new at a device change: a
  driver not up yet) is read again under its own settle time and described once it answers, or left out after 5
  failed reads, about two minutes (`Absent`, `NotSupported` when no GPU is left). The inventory snapshot's GPU
  part (§12) is read through the gate as well, first in the snapshot: not read (a settle time, or an enumeration
  that fails or is slow), `gpu.error` starts with "not read yet: the D3DKMT calls settle after a slow or failed
  call", and the inventory thread (`inventory::GpuKeep`, BC-784) puts the GPU part it read last in its place, so
  the store records no removal of the GPU facts; the other facts are stored at once. With no GPU part read yet
  since the start, the snapshot is held back until one is read, and sunk with `gpu.error` at the bound below, as a
  failed enumeration was before the gate; a stop meanwhile sinks nothing. The snapshot is taken again 50 ms after
  the end of the settle time (before the temperature provider's next read, which on a GPU whose read is slow every
  time starts the next one); a retry that finds a settle time running waits for its end again. Bound (BC-91): 3
  retries (`GPU_RETRIES`, about 70 s at the gate's back-off) within 5 minutes of the first snapshot not read
  (`GPU_RETRY_WINDOW`); then the GPU part is left to the next scheduled or triggered snapshot. From the end of an
  episode whose retries did not read the GPU part, the snapshots that carry the kept facts also carry `gpu.error`
  = "not read since <UTC time of the last read>: <error of the last failed enumeration, or that the D3DKMT calls
  kept settling>; the GPU facts are those of that read" (`GPU_STALE`), the same text in every snapshot, so a driver
  whose enumeration keeps failing is recorded as one `gpu.error` change event; the first snapshot that reads the
  GPU part drops it (one more event, beside the GPU facts that changed). A failure that a retry recovers from
  records nothing. A retry takes the
  whole snapshot: the collector injects the snapshot function behind its recording switch (#88), so a retry of
  the GPU part alone needs a reader injected by `perfy-collector` *(open)*. An enumeration that succeeds is
  stored as it is (a GPU added is a change), unless it lists fewer GPUs than the GPU part read last (item 471,
  BC-3261: an adapter leaves the list while its driver is replaced; a driver install gave `gpu.count` 1, 0, then 1
  again 3 s later, every `gpu.0.*` fact recorded as removed and added). The snapshot then carries that part,
  without `gpu.error`, and is taken again 10 s later (`GPU_FEWER_DELAY`, the gate's first settle time; after the
  end of a settle time that runs then); the first snapshot that lists the GPUs again ends the episode and records
  nothing. Bound: 3 retries (`GPU_FEWER_RETRIES`, 30 s) within 60 s of the first snapshot (`GPU_FEWER_WINDOW`);
  after it the first snapshot that lists fewer GPUs is stored as it is, so a GPU removed is a change recorded
  that much later. A failed read during this episode carries the kept part as above and neither ends the episode
  nor restarts its bound; an enumeration that lists fewer GPUs ends an episode of failed reads. When the bound
  passes with the reads since failed or not made (an external GPU unplugged, then the D3DKMT calls fail), the
  listing the episode saw last becomes the kept part, so the removal is recorded and the "not read since" text
  names that listing's time. The kept part lives on the inventory thread only: the first snapshot after a
  collector start has none, so an enumeration that lists no GPU then is stored as it is. The D3DKMT
  reference of the agent's GPU cross-check
  (`agent_gpu::d3dkmt_reference`, §5.4)
  enumerates and reads through the gate too: its adapter list is kept only from an enumeration that succeeded (one
  that lists no GPU included); until one does, it answers nothing and asks again at its next call. A read that
  fails, or a GPU the kept list does not have, opens the adapters again 30 s after the last enumeration, so a
  handle that predates a driver reset or a device change is replaced; the kept list stays meanwhile and when that
  enumeration is not made or fails (BC-784). While the reference of a GPU that was compared cannot be read (a
  settle time, adapters that wait to be opened again), the cross-check keeps that GPU's count of disagreeing ticks
  and its verdict for 120 ticks (`agent_gpu::HOLD_TICKS`: the longest settle time plus the 30 s), so an excluded
  GPU stays excluded; after them it counts as a GPU without a D3DKMT temperature, which has nothing to compare
  and is not excluded. A compared GPU the agent drops from its declaration keeps its state the same way: each
  tick it is not judged counts as a tick without its reference, so dropping it and declaring it again neither
  ends an exclusion nor starts its count again (review R2 L1, BC-2983). States exist only for GPUs compared with a
  D3DKMT reference, real adapters of this PC with a D3DKMT temperature; they are capped at 64
  (`agent_gpu::MAX_COMPARED`, a number of such adapters no PC has). Past the cap, states that are not excluded go
  before excluded ones, undeclared GPUs before declared ones within each group, the one closest to the end of its
  hold first, so an agent cannot evict an exclusion by declaring other GPUs. The known-GPU enumeration that judges an
  agent's GPU declaration (`agent_hub`) goes through the gate as well; a declaration that no enumeration made for it
  could judge yet is judged again at the agent's next message. GPUs of an older listing are accepted for now only within
  64 s of the first failed or postponed enumeration since the last one that succeeded (the longest settle time, the time
  of the failing call and the hub's next attempt), a window of the hub that no declaration or connection restarts;
  after it they are withdrawn ([ipc.md](ipc.md) §7.3). The doctor command's one-off `adapter_rows`
  read stays outside the gate.

### 5.4 ADLX (agent, M4a)

- Runtime `amdadlx64.dll` from System32 (1.5.0.124 audited), catalog-signed by Microsoft Windows Hardware Compatibility
  Publisher. Loaded by Perfy's verified loader (§9); `ADLXInitialize` and `ADLXTerminate` resolved by Perfy. `amd-adlx`
  (MIT, git dependency pinned to a full commit SHA, at least `6c16577f11af`, ADLX SDK v2.0) provides types and vtables
  only; its `AdlxHelper` (bare-name `LoadLibraryW`) is never referenced, and `xtask check` fails if it is.
- Interfaces, referred to by IID name (for example `L"IADLXGPUMetrics1"`), not by header file:
  - `IADLXGPUMetrics`: TimeStamp (ms), GPUUsage (%), GPUClockSpeed and GPUVRAMClockSpeed (MHz), GPUTemperature (edge,
    °C), GPUHotspotTemperature (°C), GPUPower (chip, W), GPUTotalBoardPower (W), GPUFanSpeed (rpm), GPUVRAM (MB),
    GPUVoltage (mV), GPUIntakeTemperature (°C);
  - `IADLXGPUMetrics1` (ADLX ≥ 1.3): GPUMemoryTemperature; `IADLXGPUMetrics2` (≥ 1.4): GPUSharedMemory (MB);
    `IADLXGPUMetrics3` (≥ 1.5): GPUFanDuty (%).
  `amd-adlx` does not declare the Metrics1/2/3 and Support1/2/3 vtables: `perfy-gpu-amd/src/ext.rs` does, with the
  names, the order and the C signatures of their methods, and nothing else of AMD's headers (kept: DEC-263).
- Mode: current sample (`GetCurrentGPUMetrics`, below). ADLX's history mode (`StartPerformanceMetricsTracking`,
  reference-counted, and `GetGPUMetricsHistory`) is not used, because it changes a driver state.
- Every metric is checked with its `IsSupported*` call; the supported metrics are logged per GPU at each open. RDNA 4
  support (M0b.6, [capabilities.md](../hardware/capabilities.md) §6): 12 of 16 metrics on the graphics card; board power
  present, chip power, intake temperature and the NPU metrics absent; memory temperature supported without a range (a
  supported metric may have no range). ADLX "MB" is MiB (M0b.6, against D3DKMT bytes); values are stored in bytes.
- In a service, ADLX ≥ 1.4 is limited and returns `ADLX_ORPHAN_OBJECTS` after logoff (R3), hence the agent. ADLX is
  re-initialised after resume.
- Two AMD driver branches ship different runtimes (RDNA 4: ADLX 1.5.0.124 / ADL 7.26.10.1609; RDNA 2 iGPU: 1.4.0.121 /
  7.25.10.1590); the System32 copy depends on install order.
- Implemented (M4a.3): the agent's `gpu` source (`perfy-agent/src/gpu.rs` over `perfy_gpu_amd::monitor`) opens ADLX as
  the dump does (verified file with the driver-store link rule, DEC-93; catalog signer and version window, the audited
  hashes only marking a known build, DEC-101 D1; VC runtime from System32; module audit after loading, after
  `ADLXInitialize` and every 10 minutes), once per session, when `Configure` allows it (`[vendors] adlx = auto`).
  **Current-sample mode, not history mode**: `GetCurrentGPUMetrics` once per `gpu_interval_ms` (1 s), so nothing is
  tracked or set in the driver (`StartPerformanceMetricsTracking` is a reference-counted driver state shared with AMD
  Software); the QPC time of the read goes with the values. The declaration lists, per GPU, the metrics of the closed
  `AgentMetric` set whose `IsSupported*` is true and the others with `NotSupported`; chip power, intake temperature, NPU
  and shared memory are logged only (the iGPU's chip power reads an implausible 57-161 W, capabilities.md §6). Units to
  SI: % to ratio, MHz to Hz, MiB to bytes, mV to V. A refused runtime is the source status with its reason (retried
  every 10 minutes), a failed read reopens after 5 s, a read whose GPU list (PnP ids, in order) differs from the one at
  open reopens after 1 s, doubling to 60 s while the mismatch repeats (SG3AR-F03), a resume (`PBT_APMRESUMEAUTOMATIC` to
  the worker's window) reopens. The collector's `adlx` provider (`perfy-collector/src/agent_gpu.rs`) writes the console
  session agent's values (series `gpu.util`, `gpu.clock`, `gpu.clock.memory`, `gpu.temp`, `gpu.temp.hotspot`,
  `gpu.temp.memory`, `gpu.power.board`, `gpu.fan.speed`, `gpu.fan.duty`, `gpu.vram.used`, `gpu.voltage`,
  `gpu.power.limit`, `gpu.temp.hotspot.limit`, source `adlx`), registered when the declaration changes; each
  reading is written once, at the first tick that finds it, the next ticks write nothing while it is within one
  interval plus 0.8 s, and it is STALE after that (item 309, ING-12, DEC-223; before, values were written again
  until two intervals plus 0.5 s). The agent keeps each GPU's ADLX timestamp (`IADLXGPUMetrics::TimeStamp`, ms)
  and sends no ADLX values of a GPU whose sample's timestamp did not advance since its previous read (item 309,
  ING-07, `gpu::advanced`): the agent stamps each read with its own QPC, so the same sample would reach the
  collector as a new reading. On the development PC reads a second apart advance the timestamp by about 1,000 ms
  (hw test `hw_adlx_timestamps_advance_between_reads_a_second_apart`). A driver that does not keep the
  timestamp would silence the GPU for good (security review of item 309, M2): after three reads in a row whose
  values change while the timestamp stays (`gpu::STAMP_READS`), the driver is taken not to keep it until the
  session reopens: every read of the GPU is sent (a repeat cannot be told from an idle GPU's reading) and the
  source is Degraded `NotSupported` naming the GPU. With a kept timestamp, three reads in a row that repeat both
  the timestamp and the values are a frozen sample: nothing is sent and the source is Degraded `Hung`, which an
  advance or new values end. Without one, a frozen sample takes 60 reads in a row that repeat the values
  (`gpu::UNKEPT_FROZEN_READS`): on 2026-11-16 the graphics card's 13 stored ADLX values stayed the same at idle, while
  its timestamp advanced, for up to 14 reads in a row (security review of item 309, N2: at three, an idle GPU was
  judged frozen and its state flipped with its load, a warning each time). Values compare bit for bit (a NaN
  repeats as itself); each change of state is logged. Three reads: a sample ADLX gives again repeats its values
  exactly, so one read within ADLX's own refresh does not decide, and a GPU loses at most 3 s of values. The
  collector writes the values of a Degraded agent source and reports the source Degraded with the agent's reason
  (`FrameWriter::degraded`; it was dropped). Live here (2026-10-04, idle): 17 series (11 on the graphics card, 6 on
  the iGPU); edge temperatures equal to D3DKMT's (31 and 53 °C), used VRAM equal to PDH dedicated usage (2.25 GiB,
  3.0 MiB).

- Limits (#79, `gpu::caps_of`): `gpu.power.limit` is the board power limit in effect, from the ADLX manual power tuning
  getters (`GetPowerLimit`, `GetPowerLimitRange`: a percentage, converted with the maximum of the board-power sensor's
  range; read at open and every 60 s, never set); `gpu.temp.hotspot.limit` is the maximum of the hotspot sensor's
  range. Both are sent with every read; a GPU without one declares it unsupported, and after a failed re-read no power
  limit is sent until a good one.

### 5.5 ADL Overdrive8 PMLog (agent, M4a)

- `atiadlxx.dll` from System32 (7.26.20.1616 audited, driver 32.0.32015.7029); hand-written FFI from the MIT-licensed
  ADL headers: `ADL2_Main_Control_Create` / `Destroy`, adapter enumeration and `ADL2_New_QueryPMLogData_Get`, which
  reads the driver's current sensor table.
- Sensors (ADL_PMLOG ids): THROTTLER_STATUS (35, bitmap of throttling in the last period);
  THROTTLE_PERCENTAGE_TEMP_GFX, TEMP_MEM, TEMP_VR, POWER, TDC, VMAX (52-57); INFO_ACTIVITY_MEM (20); BUS_SPEED (40);
  BUS_LANES (41); BUS_CURR_MAX_SPEED (58); TEMPERATURE_MEM, VRVDDC, VRMVDD (9-11); edge and hotspot temperatures (8,
  27); FAN_RPM, FAN_PERCENTAGE (14, 15); GFX_VOLTAGE (21); ASIC_POWER (23); BOARD_POWER (73); TEMPERATURE_INTAKE (74).
  Each sensor's supported flag is checked; RDNA 4 support: [capabilities.md](../hardware/capabilities.md) §6.
- Use: `INFO_ACTIVITY_MEM` only (below).
- Source of the FFI (M4a.6, SG3a-06): the MIT headers `include/adl_defines.h`, `adl_structures.h` and `adl_sdk.h` of
  `GPUOpen-LibrariesAndSDKs/display-library` at commit `84c881cb2136f04287eb3af12de00a9e2867aa9e` (ADL SDK 18.1,
  2025-04-11), recorded in [../security/dependencies.md](../security/dependencies.md) §11; no header is committed. ADL
  18.1 deprecates `ADL2_New_QueryPMLogData_Get` in favour of the `ADL2_Overdrive8_PMLog_ShareMemory_*` functions,
  which start and stop logging in the driver (a driver state change) and need a D3DKMT device handle, so Perfy does
  not use them.
- Implemented (M4a.7, M4a.8): `perfy_gpu_amd::adl` (own minimal FFI: `ADL2_Main_Control_Create` with a bounded
  allocation callback, `ADL2_Main_Control_Destroy`, `ADL2_Adapter_NumberOfAdapters_Get`,
  `ADL2_Adapter_AdapterInfo_Get`, `ADL2_New_QueryPMLogData_Get`; counts capped at 64 adapters and 256 sensors; layouts
  size-asserted), `monitor::AdlMonitor` (verified loader with the driver-store link rule, module audits), the
  `adl_dump` example and capabilities.md §6. RDNA 4 has no throttler status and no VR temperatures; of the PMLog
  sensors only `INFO_ACTIVITY_MEM` is used: the agent's GPU source opens ADL next to ADLX, matches GPUs by PnP
  instance id (the first adapter entry of each PCI location), declares `MemoryActivity` (code 12) where it is
  supported, and the collector's `adl` provider writes `gpu.util.memory` (ratio, LSB 1 %). ADL refused or missing
  leaves the metric unsupported with the reason; ADLX keeps working.

### 5.6 Trust in agent GPU data

Agent GPU series are cross-checked against the D3DKMT temperature; on disagreement they are written invalid, so
analytics and advice do not use them ([ipc.md](ipc.md) §7.3).

Implemented (M4a.3, temperature only): the `adlx` provider compares each GPU's edge temperature with D3DKMT's
`ADAPTERPERFDATA` temperature of the same GPU; after 10 consecutive seconds more than 10 °C apart, every value of that
GPU is written invalid with SOURCE_ERROR (analytics and advice never use invalid samples) until they agree again,
and from the first second apart until then (or until they agree) invalid with STALE (item 309, ING-07: those 9 s
were written as readings; `agent_hub::Verdict::Suspect`). The judge compares the edge temperature of the last
reading for two intervals plus 0.5 s, so one read the agent leaves out (ADLX timestamp not advanced) is no
disagreement. While the reference cannot be read, only an exclusion is held (for 120 ticks, DEC-240): a count
below the exclusion agrees until the reference is read again, which goes on from the kept count (security
review of item 309, L1: a Suspect verdict held through a settle time of up to a minute kept the values STALE).
When D3DKMT has a temperature for the GPU, a missing or stale agent edge temperature counts as a disagreement, so an
agent cannot pass by leaving it out; the verdict is kept in the agent hub and the `adl` provider (memory activity)
follows it (SG3A-F02). The `adlx` provider judges every GPU of the declaration, also one declared with the ADL
metric only, and each provider writes the values of a GPU without a verdict of the last 2.5 s invalid with
SOURCE_ERROR, so no agent value is used unjudged (SG3AR-F01). A GPU for which D3DKMT has no temperature has nothing
to compare and its values are used. An NVIDIA GPU is judged the same way with its NVML die temperature (§5.7). The PDH
engine comparison (ADLX usage against `gpu.util`) is not implemented *(open: busy-engine and ADLX usage differ by
definition; a threshold needs load measurements)*.

### 5.7 NVML (agent, CP.1)

- Runtime `nvml.dll`, shipped with the NVIDIA driver: System32 for DCH drivers, else
  `<Program Files>\NVIDIA Corporation\NVSMI` (NVIDIA's NVML API Reference; the Program Files folder from HKLM
  `ProgramFilesDir`, never the environment). Trust (C-D4, DEC-122): the §9 steps with the embedded Authenticode signer
  `NVIDIA Corporation` and a numeric file version in `[8.17.15.5000, 8.17.17.0)` (drivers 5xx and 6xx) until 2027-10-10
  (`perfy_gpu_nvidia::pins::RANGE`, `perfy_win::vendor::verify_range`), no hash pin; refused to SYSTEM, service and
  elevated processes. System32 uses the driver-store link rule, NVSMI a single link. Settled by the
  probe report of the third T4 session (#170, 2026-11-09, driver 616.92, NVML 13.616.92, standard user): the version
  scheme `8.17.1X.YYYY` for driver `(X-10)YY.YY` holds (file version 8.17.16.1692; first seen with 497.33); the signer
  and the System32 link rule accepted `System32\nvml.dll`; after `nvmlInit_v2` NVML had loaded a second `nvml.dll`
  from its driver-store folder (`DriverStore\FileRepository\<driver>.inf_amd64_<hash>`), which both module audits
  accepted because it lies directly in the driver-store folder of the verified file's other name
  (`vendor::audit_modules`, R26-F02 option a); every field read.
- Declarations (C-D1): written by hand from NVIDIA's public NVML API Reference (2026-09-09; numeric values the current
  pages do not print from the archived R535 reference); no header text is used or committed, so NVIDIA's header
  disclaimer does not apply ([dependencies.md](../security/dependencies.md) §11). 24 read-only symbols (22 before item
  411) resolved with `GetProcAddress`, with the documented fallbacks: `nvmlInit_v2` to `nvmlInit`, the `_v2` count and
  handle pair to the unversioned pair (never mixed), `nvmlDeviceGetFanSpeed_v2` to `nvmlDeviceGetFanSpeed`,
  `nvmlDeviceGetCurrentClocksEventReasons` to the deprecated `nvmlDeviceGetCurrentClocksThrottleReasons`. Versioned
  structures whose version encoding the documentation does not state are avoided: `nvmlDeviceGetMemoryInfo` (v1) and
  `nvmlDeviceGetTemperature` (deprecated, kept for binary compatibility) instead of their `_v2`/`V` forms.
- Reads per GPU (series of source `nvml`, SI units):

  | Series | NVML call | NVML unit | Note |
  |---|---|---|---|
  | `gpu.util` | `nvmlDeviceGetUtilizationRates` `.gpu` | % | share of the period with a kernel running |
  | `gpu.util.memory` | same, `.memory` | % | memory controller; AI design input |
  | `gpu.clock`, `gpu.clock.memory` | `nvmlDeviceGetClockInfo` graphics, memory | MHz | |
  | `gpu.temp` | `nvmlDeviceGetTemperature` (GPU die) | °C | compared with D3DKMT (§5.6) |
  | `gpu.power.board` | `nvmlDeviceGetPowerUsage` | mW | GPU and its circuitry; 1 s average from Ampere on |
  | `gpu.fan.duty` | `nvmlDeviceGetFanSpeed_v2` per fan (highest) | % | intended speed; may exceed 100 % |
  | `gpu.vram.used` | `nvmlDeviceGetMemoryInfo` `.used` | bytes | |
  | `gpu.pstate` | `nvmlDeviceGetPerformanceState` | P0-P15 | unknown (32) left out |
  | `gpu.clock.reasons` | `nvmlDeviceGetCurrentClocksEventReasons` | bit mask | low 32 bits; 0x4 power cap, 0x8 hardware slowdown, 0x20/0x40 thermal, 0x80 power brake |
  | `gpu.pcie.tx`, `gpu.pcie.rx` | `nvmlDeviceGetPcieThroughput` | KB/s over 20 ms | read as KiB/s *(unverified)* |
  | `gpu.pcie.gen`, `gpu.pcie.width` | `nvmlDeviceGetCurrPcieLinkGeneration`, `...Width` | | the link slows down at idle |
  | `gpu.pcie.gen.max`, `gpu.pcie.width.max` | `nvmlDeviceGetMaxPcieLinkGeneration`, `nvmlDeviceGetMaxPcieLinkWidth` | | item 411 (G-12): the highest generation and width "possible with this device and system" (a generation 2 card on a generation 1 bus reports 1); the `pcie_slow` tag compares the current link with them while the card is busy |

  The energy counter (`nvmlDeviceGetTotalEnergyConsumption`, mJ) and the total memory are read for the probe report
  only. New series: `gpu.pstate`, `gpu.clock.reasons`, `gpu.pcie.tx`, `gpu.pcie.rx`, `gpu.pcie.gen`, `gpu.pcie.width`;
  item 411: `gpu.pcie.gen.max`, `gpu.pcie.width.max` (agent metrics 29 and 30). The classifier reads the clock-event
  reasons as the driver's throttle status (SW Power Cap the `power` tag; SW or HW Thermal Slowdown the `thermal` tag;
  HW Thermal Slowdown alone the `gpu_hw_thermal` tag; analytics.md §6). NVIDIA's power limit is not read: the SW Power
  Cap reason is the driver's statement that the limit set the clock, and no item gives the limit's value.
- GPU identity: NVML's PCI bus id is matched to the one present PCI device of vendor 0x10DE at the same bus, device
  and function (`perfy_win::pci::location`); its PnP instance id gives the entity `gpu/<PnP instance id>`, the same as
  D3DKMT's and the AMD path's. No match, or several (Windows does not give the PCI segment): not declared, logged.
- "Not supported" is a normal state: GeForce has "limited support" and any call may answer NOT_SUPPORTED. Each field is
  read once at open; the fields that answer are declared, the others carry the reason of their NVML code
  (`NOT_SUPPORTED`, `FUNCTION_NOT_FOUND`, `DEPRECATED` and the argument errors: `NotSupported`; `DRIVER_NOT_LOADED`,
  `LIBRARY_NOT_FOUND`, `NOT_FOUND`: `NotPresent`; `NO_PERMISSION`: `NeedsElevation`; any other code: `Transient`).
- Implemented (CP.1): crate `perfy-gpu-nvidia` (agent only, DEC-123); the agent's `nvidia` source has the ADLX
  source's lifecycle (refusal or absence retried every 10 minutes, a failed read or a changed device count reopens
  after 5 s, module audit every 10 minutes, a resume reopens); after a foreign-module refusal whose module came with
  NVML (absent before the process's first NVML load attempt, so a module an earlier session left behind still counts,
  R26c-F03, T5-F05; when the listing before that first attempt fails, the open is refused as `Transient` before
  NVML is loaded and retried, N1r2b-I03)
  and stays loaded once NVML is unloaded, NVML is not opened again while it stays; the
  source re-checks every 10 minutes (R26-F02, R26b-F02). Reads ask only for the
  declared, supported fields of the declared GPUs; PCIe throughput every 5 s when its call takes more than 10 ms
  (R26-F07). The agent's `gpus` merge puts the AMD GPUs first, then the NVIDIA ones, in the one `Gpus` declaration,
  and sends one `GpuStatus`: `Ok` when a vendor runs and no other is refused or Degraded, `Degraded` when one runs
  (Ok or Degraded) and another is refused (R26-F03) or a vendor is Degraded (security review of item 309, N1: an
  Ok NVML source hid the AMD source's Degraded timestamp or frozen sample), with a refusal's reason first and each
  such vendor's name, reason and detail, otherwise the most telling reason with each vendor's detail ("<vendor>:
  <reason>: <detail>" joined by "; "; each vendor's detail is cut to an equal share of the wire's 256 bytes, so that the
  status always encodes, item 309, BC-3049). A vendor switched off (`Disabled`) beside another keeps a part of its
  own, "<vendor>: DisabledByConfig: " without a detail, so that the window shows it off rather than Ok (item 339,
  BC-3030): with a running vendor the status is `Degraded` to carry it, with the off vendor's reason only when no
  other vendor has a part; with vendors that do not run, it follows their parts in `Unavailable`; with every vendor
  off it stays `Disabled`. The module audits are process-wide: every vendor's audit accepts the files any vendor
  verified and loaded, and modules directly in the driver-store folder of such a file (§9 step 7, R26-F01, R26-F02).
  `[vendors] adlx` (`Configure.gpu`) switches both vendors until `Configure` gains a switch of its own. The collector's
  `nvml` provider writes the series and follows the `adlx` provider's verdicts; the judge uses the NVML die temperature
  of an NVIDIA GPU (§5.6). Tests: a first-party fake `nvml.dll` (`perfy-gpu-nvidia/examples/fake_nvml`, a current and an
  older driver) with scripted values, NOT_SUPPORTED per field, missing `_v2` symbols and initialisation failures, loaded
  in test builds only (`vendor::load_test_dll`, feature `test-dll`); the production loader refuses it.
  `perfy-agent --probe-nvml <file>` writes one redacted JSON report (every field of every GPU with its call duration,
  the loader's verdict, the resolved symbols, the process modules after `nvmlInit_v2` or at a module-audit refusal, by
  folder and name). Status: the probe read a Tesla T4 on 2026-11-09 (every field but the fan, which a passive card does
  not have); the stored `nvml` series have not been checked against another tool on NVIDIA hardware, and the window
  marks them unchecked (`support::NVIDIA_READINGS_CHECKED`; [compatibility.md](compatibility.md) §7).
- The window's view of the runtime (HR-5, `perfy::ui::local::nvml_runtime`): Components' "Vendor runtimes
  and drivers" lines and the hardware report (`perfy report --hardware`) show the file version of System32
  `nvml.dll`, opened under the agent loader's link rule and folder-rights check and its version resource read,
  without loading it and without a trust verdict (the agent's signer and version-range check above stays the one
  that decides); "not installed (no NVIDIA display driver)" when System32 has none (a driver that puts it only under
  NVSMI reads the same), and a refusal in the error colour with its reason. The line helps a tester's report say
  which driver a GPU ran; the window never loads the file.

## 6. Storage devices

### 6.1 Throughput and latency

- PDH `PhysicalDisk(*)`: instances `N X:` (`0 D:`, `1 C:`, `_Total`), N = disk number. Counters: `% Idle Time`,
  `Avg. Disk sec/Read`, `Avg. Disk sec/Write`, `Current Disk Queue Length`, `Disk Read Bytes/sec`,
  `Disk Write Bytes/sec`, `Disk Reads/sec`, `Disk Writes/sec`; busy = 100 − `% Idle Time` on
  disks with a seek penalty (see the busy rule below for the others).
- Mapping disk number to device through a zero-access handle on `\\.\PhysicalDriveN`: `IOCTL_STORAGE_GET_DEVICE_NUMBER`
  (0x2D1080), `IOCTL_STORAGE_QUERY_PROPERTY` (0x2D1400) with StorageDeviceProperty (0), StorageAdapterProperty (1) and
  StorageDeviceSeekPenaltyProperty (7); volumes through `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` (0x560000). Entity
  `disk/<model>/<serial>`; PDH disk numbers are remapped whenever the instance set changes. Serial numbers are read at
  runtime and never committed.
- Equivalent source, not used: `IOCTL_DISK_PERFORMANCE` deltas (1-2 µs per disk, unprivileged).
- Implementation (M2b.2, `perfy_collect::providers::disk::factory`, source `pdh`): per disk `disk.busy` (ratio, 0.001,
  busy rule below), `disk.{read,write}.bytes` (B/s, 1 KiB/s), `disk.{read,write}.ops` (1/s, 0.1),
  `disk.{read,write}.latency` (s, 1 µs; invalid when no operation completed) and `disk.queue` (count, 1). Model =
  product id, prefixed with the vendor id unless it is empty, generic (`NVMe`, `ATA`) or repeated; serial from the
  device descriptor (`perfy_win::storage::Disk::serial_number`, trimmed); a disk without serial number gets
  `no-serial-<12 hex>`, the first 48 bits of the SHA-256 of its device instance key (the PnP instance of its
  `GUID_DEVINTERFACE_DISK` interface, lower case, matched by device number; stable while the disk stays on the same
  port, never the disk number), so two disks of one model without serial numbers keep distinct keys (M2b.7); `no-serial`
  alone only when that key is unavailable. Rate counters cannot be read after one collection (the whole array fails with
  `PDH_CSTATUS_INVALID_DATA`, measured), so the instance list comes from `Current Disk Queue Length`; the first sample
  after start, resume or device change is invalid with RESET (BC-02). Disk numbers are re-resolved whenever the instance
  set changes and on the tick after a device change; a disk found then but not described is added and described again
  (BC-460: the device notification can come before PDH lists the disk). The health providers (section 6.2) do the
  same with the disks they enumerate on every tick.
- Busy rule (M2b.5): on a disk with a seek penalty, or whose seek penalty is unknown, `disk.busy` = 1 − `% Idle
  Time` / 100 (one command at a time, so time with a command outstanding is busy time). On a disk without a seek
  penalty (SSD, NVMe), `% Idle Time` counts any outstanding request, flushes included, and saturates long before the
  device does; there `disk.busy` = average transfers in flight = reads/s × `Avg. Disk sec/Read` + writes/s ×
  `Avg. Disk sec/Write` (Little's law; equal to `Avg. Disk Queue Length` to 3 decimals, measured), capped at 1
  without the CLAMPED flag (above 1, transfers overlap). Measured on the NVMe disk, 12 one-second samples each, 1 −
  idle versus transfers in flight: background activity (200-700 IOPS) 0.07-0.21 versus 0.014-0.11; one synchronous
  4 KiB writer with a flush per write (1,600-3,300 IOPS) 0.92-0.96 versus 0.17-0.53; four such writers (4,000-4,500
  IOPS) 0.99-1.00 versus 1.05-4.1 (stored as 1). The idle HDD reads 0 with both.
- On the development PC: C: is an NVMe SSD (no seek penalty); D: is an 8 TB hard disk
  (SATA, drive-managed SMR, seek penalty, not reported as zoned).

### 6.2 Health (slow lane)

- Zero-access handles: these IOCTLs do not depend on the device DACL, so no privilege is needed (measured).
- NVMe:
  - StorageDeviceTemperatureProperty (52) and the adapter variant (51): 3 sensors, warning 84 °C, critical 88 °C on
    the development PC's drive; read by `perfy-probe` only, the provider takes the temperature from the health log;
  - SMART / Health log 0x02 through StorageDeviceProtocolSpecificProperty (50) or the adapter variant (49), ProtocolType
    3 (NVMe), DataType 2 (log page), value 2, length 512: critical warning, composite temperature (K), available spare
    and threshold, percentage used, data units read and written, power-on hours, power cycles, unsafe shutdowns, media
    errors, Thermal Management Temperature 1/2 transition counts and total times, warning and critical composite
    temperature times;
  - StorageDeviceEnduranceProperty (62) is not read;
  - cost 0.65 ms (temperature), 0.34 ms (log) (measured); cadence 30 s.
- SATA HDD:
  - StorageDeviceTemperatureProperty (warning 60 °C), read by `perfy-probe` only;
  - ATA Device Statistics log 0x04 through the protocol-specific query (ATA = 2, log page = 2): page 0 (the list of
    supported pages) first, then page 1 (power-on hours, resets, sectors written and read), page 5 (current and
    highest temperature) and page 7 (Solid State Device Statistics: the Percentage Used Endurance Indicator, a SATA
    SSD's wear), each only when page 0 lists it (all three when page 0 is not answered) and each on its own, so a
    page a drive lacks or refuses costs only its own values (PG-03; at most four log reads per drive);
  - `IOCTL_STORAGE_PREDICT_FAILURE` (0x2D1100, FILE_ANY_ACCESS): PredictFailure plus SMART READ DATA attributes 5
    (reallocated), 9 (power-on hours), 12 (power cycles), 194 (temperature), 197 (pending), 198 (uncorrectable), 199
    (UDMA CRC errors: a nonzero count on the development HDD; advice alerts only on an increase);
  - cost 22.1 ms (temperature) and 77.4 ms (SMART): blocking device commands, so they run on the slow lane, every
    10 min; skipped when `GetDevicePowerState` reports the disk off. Whether these queries wake a spun-down disk is
    *(unverified)*.
- Not available unprivileged: `SMART_GET_VERSION` / `SMART_RCV_DRIVE_DATA`, ATA and SCSI pass-through,
  `MSFT_StorageReliabilityCounter`, `MSStorageDriver_FailurePredictStatus`, the SATA adapter temperature (error 1117),
  the UnsafeShutdownCount property (61).
- Implementation (M2b.9, `perfy_collect::providers::disk_health`): two slow-lane providers on the entity of the PDH
  disk provider (`disk/<model>/<serial>`, disk numbers re-resolved at every sample), using only the existing read-only
  control codes (`IOCTL_STORAGE_QUERY_PROPERTY`, `IOCTL_STORAGE_PREDICT_FAILURE`):
  - source `nvme`, every 30 s (group 2), health log 0x02: `disk.temp` (composite, K − 273, the convention of nvme-cli
    and smartctl *(unverified)*, BC-315), `disk.wear` (percentage used), `disk.spare`, `disk.critical_warning` (state),
    `disk.media_errors` and `disk.unsafe_shutdowns` (lifetime counts, gauges), `disk.written` (bytes per tick from the
    data units, delta) and `disk.throttle.time` (TMT1 + TMT2 seconds per tick, delta of 32-bit counters);
  - source `ata`, every 10 min (group 6), on SATA and ATA buses: `disk.temp` (statistics page 5, else the low byte of
    SMART 194), `disk.reallocated` (SMART 5), `disk.pending` (197), `disk.uncorrectable` (198) and
    `disk.crc_errors` (199), raw values as gauges, and `disk.wear` (statistics page 7's Percentage Used Endurance
    Indicator, a SATA SSD's wear, as a ratio like `nvme`'s, PG-03; described only for a drive that is solid-state or
    lists page 7, so a hard disk has no wear series, LV-01, BC-2870; a source error when the statistics read
    fails); skipped while `GetDevicePowerState`
    reports the disk off (invalid, no flag);
  - power state (item 265, S-F08): a device that `GetDevicePowerState` reports powered down is not queried,
    whatever its protocol, since a health query is a device command that would bring a hard disk Windows spun
    down, or an NVMe drive in a low-power device state, back up. Its series are invalid without a flag for that
    tick and its counters of the read before stay, so the first read after it gives the deltas over the time in
    between. A power state that cannot be read does not stop the query. The periods are unchanged;
  - deadline (item 265, S-F08): each health read runs on a thread of its own (`perfy-disk-query`) and is waited
    for until a deadline: NVMe 5 s (a read takes 0.3 to 0.7 ms), ATA 20 s (about 120 ms on a spinning disk,
    several seconds on one that its own timer spun down), and 40 s for all the reads of one call (`sample()`,
    `on_event()`), the read of a disk that arrives in it and the 250 ms grace after each cancel included, below
    the 60 s after which the runtime judges such a call as hung (`slow_hard_limit_us`; the 20 s left cover the
    enumeration and the seek-penalty query of an arriving ATA disk); before, the rebuild for an arriving disk
    had a budget of its own and a call could reach 80 s. A read still out at its deadline is asked to be
    given up (`perfy_win::device::cancel_synchronous_io`, `CancelSynchronousIo`, on a thread of its own,
    `perfy-disk-cancel`, one request at a time per read) and, when it has not returned 250 ms later, left to its
    thread: the disk's series are source errors, the other disks are read, and no other read of that disk is started
    until the one that is out returns (it is asked again to give up at each tick), also when the disk leaves the
    enumeration and comes back meanwhile: its slot is kept aside with the read until that returns (BC-2201; before, each
    removal and return of a hung disk left one more blocked thread). The request can block as long as the read does:
    measured on 2026-12-29 on a synchronous read of a named pipe, only for requests made as the read starts (18 of 8,341
    runs, and none of 3,532 with the first request at least 20 ms later); not seen, nor excluded, on a disk. Until both
    have returned, the disk is not read again. So a drive that does not answer its health read holds at most two
    threads, not the lane, and at most 32 reads are out at once per provider: 64 threads in all, one per disk number
    probed. A read that panics is an error of its disk.
    The enumeration of the disks (an open and a descriptor query per disk number) has no deadline *(open)*;
  - a series is described per drive, from what one read of the drive offered when it was found (BC-2870): an ATA
    drive whose SMART data lacks an attribute, or that gives no temperature in statistics page 5 or SMART 194, and an
    NVMe drive whose composite temperature is 0 K, have no such series; a failed read or a spun-down drive offers
    everything but the ATA wear;
  - both probe `\\.\PhysicalDrive0` to `63`, the PDH disk provider's and the inventory's bound (`MAX_DISK_NUMBER`;
    32 before PG-03);
  - the bus of a drive comes from its device descriptor (`perfy_win::storage::bus_name`: `nvme`, `sata`, `ata`,
    `raid`, `scsi`, `sas`, `usb`, `spaces`, `sd`, `mmc`, `virtual`, `file-backed`, `other`; PG-03);
  - lifetime counts are gauges, so the first sample is valid and an increase is visible between two samples (D6);
    deltas are invalid with RESET on the first read, after resume or a failed read, and on a decrease (BC-02,
    BC-05); a composite of 0 K is "not reported" (invalid, no flag; BC-08); a spare, wear or temperature outside its
    metric's plausible range is kept and flagged IMPLAUSIBLE (DEC-125; it was SOURCE_ERROR);
  - a health log whose power-on hours and power cycles are both 0 (a page of zeros: a drive that answers has been
    powered on at least once), or whose power-on hours are below those of the drive's latest accepted log (the
    count never goes back; an equal count is a reading), is not a reading: a failed read, SOURCE_ERROR for that
    read, the deltas starting again with RESET (item 309, ING-11, `disk_health::judged`; before, a zeroed page would
    have stored 0 % spare, 0 wear and no errors with flag NONE). A drive whose power-on hours stay below that log
    for 3 logs in a row (`disk_health::HOURS_BACK_READS`; 90 s at the 30 s cadence) has had its count reset or
    replaced (a firmware update, a drive swapped under the same disk number): the third refused log's count becomes
    the drive's count from then on, the source is Degraded `Transient` for that tick with the old and new counts,
    and the next log is read (security review of item 309, L3; before, the drive was refused until the collector
    restarted). One log back is a misread; three in a row are the drive's count. They count only when they follow
    each other and agree, each the same count as the one before or one hour more (`HOURS_BACK_SLACK`, the count's
    step at the 30 s cadence): any other read between them (a reading, a failed or late read, a log of zeros) and
    a log that disagrees start the run again (security review of item 309, N5: three back logs with failed reads
    between them, or with unrelated counts, became the drive's count). At the factory a drive that
    answers only logs of zeros does not count as answering;
  - a factory without a disk of its protocol gives `Unavailable{NotPresent}`, one whose disks all fail the query
    gives the error's reason. Measured here (hw test, 2026-10-04): NVMe read 0.53 ms, ATA read 122 ms.

### 6.3 Fill level and free space (slow lane, DEC-147, item 419)

- Purpose: the SSD fill advice (advisor.md D11, SSD-FILL) compares long writes on a drive above its fill threshold
  with those of the same drive when emptier; the free space advice on the Windows drive (advisor.md D17, item 419)
  compares the free bytes with the free space Microsoft gives for Windows updates, in GB. The inventory has no sizes
  or free space, and a fill level or a free space there would write a change event at every hourly diff, so they are
  series.
- Implementation (`perfy_collect::providers::disk_fill`): source `volume`, every 60 s (group 4, slow lane), two
  gauges per physical disk on the entity of the PDH disk provider (`disk/<model>/<serial>`, disk numbers re-resolved
  at every sample, BC-04): `disk.fill`, the used share (0 to 1) of the disk's volumes, sum of size minus free bytes
  over the sum of sizes, and (item 419) `disk.free`, the sum of their free bytes (B, 1 MiB resolution), both from
  `GetDiskFreeSpaceExW` on each drive root (total free bytes, whatever the quotas;
  `perfy_win::volume::letter_space`, which checks the letter again before the query: a fixed drive whose root is a
  volume mount point, so that a letter remapped since the survey never reaches a `subst`, removable, optical or
  network drive, FILL-HARDEN L1). The fill levels of the disks are described first and their free space after, in
  the same disk order. The free space of a disk with several drive letters is theirs together, not the Windows
  drive's: a volume entity does not exist (§15), and D17 reads the sum as an upper bound of the Windows drive's free
  space. A store written before item 419 has no `disk.free` series: its minutes read as not measured, never 0
  ([../dev/storage-format.md](../dev/storage-format.md) §10).
- The volumes of a disk are the letters of the inventory's `disk.N.volumes` (the same mapping,
  `disk_fill::letters_on`): fixed local drive letters (`fixed_drive_letters`: removable, network, `subst` and optical
  drives are left out) whose extents (`IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`, zero access) are on the disk; a spanned
  volume counts on each disk it spans; a letter whose extents cannot be read is on no disk. Only disks with at least
  one fixed volume are described; a factory without one gives `Unavailable{NotPresent}`; a disk that gains a volume
  is described before the next tick (BC-460). A USB disk that reports itself fixed, and a VHDX or iSCSI disk whose
  backing store is on the network, pass these filters (FILL-HARDEN I1): they are local volumes on a disk number, so
  they are counted; Perfy starts no network connection (Windows mounted them), and a space query that stalls on
  them is contained by the slow lane's watchdog (§14).
- A disk's sample is left out with a reason (`NoFill`), from both series: no fixed volume left (invalid, no flag); a
  volume whose space cannot be read (missing, access denied, a locked BitLocker volume), sizes no drive has (no size,
  more free than size, above 2^60 bytes) or a disk no longer found (invalid, SOURCE_ERROR). One failing volume leaves
  out only its disk's samples, never a share or a free space of the other volumes; the other disks are still written.
  A free space above 2^60 bytes (26 volumes at the limit) is stored flagged IMPLAUSIBLE (DEC-125). No privilege; no
  device command (the space query is answered by the file system).

## 7. Network

- Discovery: `GetIfTable2` at start, on a device change and every 5 ticks; only HardwareInterface rows are kept.
- Per tick: `GetIfEntry2` per interface (about 25 µs; `MIB_IF_ROW2`): in and out octets, errors, discards, receive and
  transmit link speed (the Wi-Fi PHY rate changes constantly). 64-bit deltas.
- Identity: `net/<InterfaceGuid>`; never ifIndex or PDH `Network Interface` instance names (description-based,
  escaped, with `_2` … `_5` suffixes; that set also costs 1.15 ms for 7 counters and its `Output Queue Length` is
  always 0).
- TCP retransmitted segments, system-wide: not implemented. `net.tcp.retransmits` is in the catalogue as planned; only
  `perfy-probe` calls `GetTcpStatisticsEx2`.
- WLAN (`WlanQueryInterface`): only the `wlan_intf_opcode_rssi` and `wlan_intf_opcode_interface_state` opcodes (and
  `wlan_intf_opcode_channel_number` in `perfy-probe`), which are not location-gated. Never `current_connection`,
  scans, BSS lists or `WLAN_NOTIFICATION_SOURCE_MSM` notifications (they need the wiFiControl capability). The calls
  answer in session 0 as the service account (M0b).
- Not in v1: per-process network data (ETW Microsoft-Windows-Kernel-Network, keywords IPv4 0x10 and IPv6 0x20;
  backlog B2).
- Implementation (M2b.3, `perfy_collect::providers::net`): `factory` (source `iphlp`) describes hardware interfaces that
  are operational (`IfOperStatusUp`) when it describes its series (M2b.6: this machine lists an Ethernet port and five
  Wi-Fi 7 ports; one Wi-Fi port is connected, three are always down and one is not present, and the down rows used to
  write zero traffic). The set is rebuilt on `DeviceChange` and reconciled with `GetIfTable2` every 5 ticks
  (`WATCH_TICKS`): an interface that came up since is described (a Wi-Fi reconnect sends no device notification, and a
  set rebuilt during a disconnect used to stay empty for good: LA-01, BC-460), one that left the table is dropped and a
  new LUID is followed. With nothing described the source is reported absent (`Unavailable{NotPresent}`, "no connected
  hardware network interface") on every tick and the provider keeps running, never Ok without series. A described
  interface that goes down writes invalid samples without a flag, never zeros. It writes per interface `net.rx` and
  `net.tx` (B/s, 1 KiB/s; octet deltas over the tick's QPC interval), `net.{rx,tx}.{errors,discards}` (count per tick,
  Delta, 64-bit counters) and `net.link.{rx,tx}` (B/s, 125 B/s = 1 kbit/s; 0 and `u64::MAX` are "unknown"). A first
  read, a resume or a failed read gives RESET; a counter decrease is a reset of that series (BC-05). `wlan_factory`
  (source `wlan`) writes `net.wifi.rssi` (dBm, 1) for the connected WLAN interfaces (rebuilt on `DeviceChange` and
  reconciled with `WlanEnumInterfaces` every 5 ticks, as above; absent with "no connected WLAN interface" when none is
  described); other states are invalid without a flag. Rates are stored in B/s; the UI shows bit/s.
- Kind (item 419, `providers::net::kind`, written by the inventory as `net.<i>.kind`, §12): from the row's `Type` (the
  IANA `ifType`) and `PhysicalMediumType` (Microsoft Learn, "MIB_IF_ROW2 structure (netioapi.h)", read 2026-11-23):
  `wifi` for an IEEE 802.11 interface (71) or a wireless LAN medium (1, 9), decided first since a wireless LAN
  driver may present its interface as Ethernet; `wired` for an Ethernet interface (6) over an Ethernet (802.3)
  medium (14); `other` for anything else (Bluetooth, mobile broadband, an Ethernet interface over an unspecified
  medium). Measured here (2026-11-23): the Ethernet port is `wired` (6, 14) and the Wi-Fi ports `wifi` (71, 9).

## 8. Frame timing: PresentMon (collector, M8)

- PresentMon 2.6.0 console application (MIT), bundled in the FrameTiming feature (DEC-95); SHA-256 pinned and
  verified through §9 (signer: Intel Corporation; the file has no version resource, so the release is bound by the
  hash). The plan named 2.6.0, which was 13 days old at M8.1; the 14-day cooldown chose 2.5.1, pinned until item
  357 (2026-11-19) moved the pin to 2.6.0 ([../security/dependencies.md](../security/dependencies.md) §11.1). For
  Perfy's arguments 2.6.0 writes the same columns in the same encoding; its consumer and metrics code changed (OS
  flip events, per-display attribution), so its values are checked by a real capture (the staged
  `frame-timing-evidence` step). The collector needs Performance Log Users (559), which only
  the FrameTiming feature grants.
- Started with `CreateProcessW` and `lpApplicationName` = the full path, environment
  `PATH=%SystemRoot%\System32;%SystemRoot%`, the install folder as working folder, a handle list, a job object and
  mitigations.
- Fixed arguments:
  - `--process_id <foreground PID from the agent>`, never `--process_name`: as a non-admin account PresentMon lists
    other accounts' processes as `<unknown>` and cannot target them by name;
  - `--session_name Perfy_PM` (console hosts `Perfy_PM_<pid>`) with `--stop_existing_session`, which stops only a
    session of that name, so a session left by a crash is reclaimed; AMD Software's own PresentMon runs as
    `RSXTraceSession` and is never touched;
  - `--output_stdout`;
  - `--qpc_time`, so that rows carry the QPC time;
  - never `--restart_as_admin`; `--v2_metrics` is not used.
- Output rows are joined to the collector's (PID, CreateTime) snapshot; PresentMon's process names are ignored. Rows
  with the wrong column count or non-numeric fields are dropped and counted. PresentMon filters by PID only, so the
  capture binds its target to (PID, CreateTime) and the agent's session (SG4-F02, `frametiming::check`): a fresh
  class-5 snapshot confirms the key and the session rule (never session 0, never another session, never a system
  process of the session) immediately before each PresentMon start, and a snapshot taken after the rows were read
  confirms them each time the provider takes rows: the process provider's snapshot of the same tick, which records
  the watched PID with the QPC time read before the call, or the check's own when there is none since the previous
  handover (rows read after that time wait for the next handover; one snapshot per tick instead of two,
  docs/dev/overhead.md §5); rows read before a snapshot that no longer holds the key are dropped and counted
  (`frame.capture.rejected`), the child is stopped, and the key is never started again. The sink drops the debounced
  target at once when the second's rows show its PID with another CreateTime.
- Parser (M8.3, `perfy_collect::frametiming::csv`): PresentMon (2.5.1 and 2.6.0, the same `Console.cpp`) writes its
  standard output as UTF-16LE with a byte-order mark when it is a file (captured) and as single bytes when it is a
  pipe, as the collector's is (measured 2026-11-19 with `--help`, whose standard error goes through the same code);
  the parser decodes either, maps every non-ASCII character to `?`,
  bounds lines to 4 096 characters and the header to 64 columns, finds its 12 columns by name (default metrics with
  `--qpc_time`: `ProcessID`, `SyncInterval`, `AllowsTearing`, `PresentMode`, `TimeInQPC`, `MsBetweenPresents`,
  `MsBetweenDisplayChange`, `MsUntilDisplayed`, `MsCPUBusy`, `MsCPUWait`, `MsGPUBusy`, `MsAllInputToPhotonLatency`;
  `--v2_metrics` wrote no row in a 3 s test and is not used), accepts only plain decimal numbers (times 0 to 60 000
  ms, `NA` where PresentMon writes it) and keeps no string. Per-second reduction (`frametiming::reduce`): at most 2
  000 frames per second (more are counted and ignored); median and nearest-rank p99 of the present interval, medians
  of CPU busy, CPU wait, GPU busy, display latency (CPU busy + time from Present() to display) and input-to-photon
  latency, fps = frames / summed intervals (at most 10 000, SG4-F24), dropped = frames never displayed, and the most
  frequent present mode and sync interval. Campaign: 10^5 cases per commit, 10^6 in the `slow` tier (68 s here).
- Perfy reads the 12 columns above; PresentMon's other metrics (GPULatency, GPUTime, GPUWait, VideoBusy,
  AnimationError) are not read. GPUBusy is the time during which at least one GPU engine executes work from the
  target process. With HAGS on (§5.1) GPU busy is about 0.5 ms too large when GPU-bound. Whether AMD AFMF frames are
  visible is *(unverified)*. Per-second reduction and the CAPPED rules: [analytics.md](analytics.md) §7.2.
- ETW allows up to 8 sessions per manifest-based provider; `RSXTraceSession` already uses one. Code running as a
  member of Performance Log Users can stop `Perfy_PM` (denial of service only); a staged step removes the reader's
  account from that group (DD2, DEC-96).
- VR: PresentMon sees DXGI presents, not compositor or headset submission; no VR frame data is read (the M8
  spike, B6, is reported in [N3-vr-spike.md](../dev/runs/N3-vr-spike.md); to build or drop it is open, U28).
- Supervisor (M8.4, `perfy_collect::frametiming`): `child` starts the verified executable (`PinnedLauncher`: `<install
  folder>\PresentMon-2.6.0-x64.exe` (`pin::FILE_NAME`) through `vendor::verify_pinned` and `VerifiedFile::while_held`;
  `HeldFile::while_held` is private, so only a file that passed steps 1 to 5 can be started, R26c-F01; `child::spawn`
  takes a `VerifiedFile`, not a path, and the tests' unverified start `child::spawn_unverified_for_tests` is refused in
  release builds and called only from test files, R2-F04) with the fixed
  arguments `--process_id <pid> --output_stdout --session_name <name> --stop_existing_session --qpc_time`, in its job
  with the mitigation words (security-architecture.md §5); session names are only `Perfy_PM`, `Perfy_PM_<pid>` or
  `perfy-test-...` (SG4-04; `perfy_win::etw::session_allowed`, which `etw::stop_session` applies itself and
  `FrameTiming::start` checks on the launcher, SG4-F06). `supervisor` runs at most one child, for the target's (PID,
  CreateTime) key; rows of another PID are counted and dropped; output above 2 MiB/s for 3 s kills the child; a child
  that exits or floods restarts with a backoff of 1 s doubling to 60 s, `CrashLoop` after 5 failures in a row, then
  the next start of the same target 10 minutes later (#150); a refused or missing executable is retried every 60 s,
  also when the target changes (SG4-F17); a stop terminates the job, joins the readers and stops the session by name
  (`perfy_win::etw::stop_session`). The supervisor's start stops
  its own session once, before any child runs, so a session left by a collector crash does not wait for a target; the
  host logs the result (SG4-F05). Every stop of a child is logged with the child, its target, how long it ran and why
  (the target changed or is no longer named, with the reason its caller gave; the check found it gone; the child
  ended or flooded, as a warning; the capture stops), and a start for the target the previous child had repeats that
  reason (BC-295). The log also gets, per child, its job limits as the kernel holds them, and per
  target, once 60 seconds of `frame.fps` above 0 were written over all of its children, their median, minimum and
  maximum (SG4 C4: the evidence the staged `frame-timing-evidence` step reads, with the start and stop records of
  every child of its window, item 361). `provider` (source `presentmon`) writes the `frame.*` series
  ([metrics.md](metrics.md)) once per second, nothing without a target, `Absent` with the supervisor's reason when a
  target has no child. A second without frames writes no frame value but `frame.pid`, the capture's CPU and the
  rejected rows; its `frame.fps` is 0 only once the capture is known to present nothing (FPS-GAP, BC-2733): the
  first empty second after a second with frames (`HOLD_TICKS`) and the first 3 empty seconds after a child start
  (`START_HOLD_TICKS`, PresentMon's start) have no value, flagged STALE; later empty seconds read 0. A game that
  exits reads no value, then 0.
- Collector (M8.5, `perfy-collector` `frametiming.rs`): the service starts the capture (session `Perfy_PM`, pipes owned
  by its account) when `C:\Program Files\Perfy\PresentMon-2.6.0-x64.exe` is installed (FrameTiming feature), and
  its online classifier names the target every second (`presentmon_target`, analytics.md §4), debounced: a candidate
  starts the capture after 2 s in a row (`frametiming::targeting`). A running capture is held while the same (PID,
  CreateTime) stays the agent's foreground and passes the session check, whatever its 3D use (a loading screen or a
  menu; decision of 2026-10-09, after the upgrade of that day restarted a capture 20 s in), and while Perfy's own
  window is the foreground and the target keeps presenting (GAME-FOCUS, analytics.md §4), unless the app map maps
  it away; it stops 5 s after the last second it was held, at once when the check finds it gone (checked every
  second while the child runs, also without frames), its PID reused, or the session check fails (the reporting
  agent is of another session, or the target's row is outside the agent's session; R17-F02). The stop is logged with the
  reasons of those seconds and their counts (no foreground, another foreground, the session check, a map, another
  candidate; BC-295); `[vendors] presentmon = "off"`
  names no target, at start and from the second after a reload that sets it (SG4-F13; the console host's explicit
  `--frame-target` does not read it). The foreground
  comes from the active session's agent (M8.11, M8.18): the agent reports the foreground process's PID, CreateTime and
  image name (no path, DEC-80); the collector takes the row of that (PID, CreateTime) among the second's process rows
  and refuses the report when the row's image name differs (counted, logged with image names only), when the row is not
  in the agent's own session (the session of its pipe client), is in session 0, or is a system process of the session
  (`dwm.exe`, `csrss.exe`, `winlogon.exe`, `fontdrvhost.exe`, `LogonUI.exe`, `consent.exe`; M8.19; each process row
  carries its session from the class-5 snapshot, not stored, trace format version 5); the sink checks the session
  again on the target candidate before handing it to the capture (TM-81); a withheld candidate is counted and
  logged (the first, then every 1000th; image names only), and both refusal counters appear in the classifier's
  stop line and the host's status line (SG4-F07). Before M8.18 the agent
  reported the image name only, and the busiest instance of that image was taken, which could be another
  instance. Since M8.14 the sink marks that row as the foreground of the process section before it is recorded or
  stored
  (`Online::annotate`; stored since M8.13), so the classifier and the target rule read the stored foreground
  (offline = online). The rule names a target without user configuration for a foreground process using the 3D
  engine of a discrete GPU at least 30 % that is not a browser or media player (per-process GPU use, M8.12) nor in
  the process tree of a rendering program (DEC-172); the agent's Game Mode
  value is the per-user setting, not Game Mode being active (DEC-100 item 8), so it names no target (removed from the
  rule at SG4-F04, DEC-106 D2). The console host captures only a fixed process (`--frame-target <pid>`, session
  `Perfy_PM_<pid>`) with the same installed, verified file.
- Measured non-elevated (M8.4, M8.9, `hw_presentmon_*`, a token in Performance Log Users):
  PresentMon 2.5.1 under the production job and mitigations captures a WPF test window (D3D9, "Composed: Copy with
  GPU GDI") at 60.0 fps with no dropped row; its CPU over a capture of 12 to 15 s, start included, is 0.31 % to
  0.65 % of one core in six runs (budget 1.5 %); the stop leaves no process and no session; a session left by a
  killed child is reclaimed by the next start (`--stop_existing_session`) and ended by the stop; PresentMon starts
  and captures from a process running the collector's mitigations. Output arrives in bursts (rows per second
  0-112 at a steady 60 fps) because PresentMon buffers its redirected output; the per-second reduction uses the
  present intervals, not the arrival count. Rows are grouped by the second they are read in, so a second between
  two bursts reads no row (no value, not 0: FPS-GAP above) and the next one about two seconds of frames: its
  `frame.dropped` counts both, and its nearest-rank p99 over about 120 frames hides a single stutter (open
  follow-up FPSGAP-2, BC-2733).
- Target on this machine (M8.16, M8.17, `hw_a_3d_window_in_the_foreground_is_named_the_frame_target`,
  non-elevated, in the one-at-a-time `etw` test group so that it never covers the PresentMon test window): a
  2560×1440 WPF window with six rotating gradients under a Gaussian blur of radius 400 drives the graphics card's 3D
  engine at 0.37-0.42 every second (process provider rows, M8.12). Three parts: detection (≥ 0.30, the GAME rule's
  threshold), naming (with the window as the stored foreground, the collector's path, foreground row, stored form,
  mapper, target rule without configuration and 2 s debounce, names it, and nothing else, from the second sampled
  second on) and in front (the same with Windows' real foreground window of each second). Windows refuses the
  foreground to a new window while the user is active elsewhere (the foreground lock); the in-front part is then
  skipped with its reason. Measured 2026-10-05 with the user idle for about 21 h and the display off (5 h
  timeout): the window still rendered at 0.37-0.42 but did not get the foreground, so the in-front part was
  skipped; in one of two runs another `powershell.exe` had more CPU time in some seconds, so resolving the image
  name alone (what the agent reported before M8.18) would have named that instance there; since M8.18 the test
  checks that the agent's report (PID, CreateTime, image name) names the window's row in every second.
- Tests: the parser on captured output and against a reference parser (`tests/presentmon_csv.rs`); the supervisor
  against a fake PresentMon (`tests/frametiming_child.rs`); the real PresentMon, non-elevated, on a test window at
  60 Hz with its budget and the reclaimed session (`tests/presentmon_hw.rs`, `hw` tier); the installed service in
  the staged `frame-timing-evidence` step.

## 9. Vendor code loading

Applies to every vendor file loaded or executed by the broker helpers (every PE file of the SDK folder, PawnIOLib.dll
and its modules), the agent (ADLX, ADL) and the collector (PresentMon). Per file, dependencies first (Device.dll before
Platform.dll):

1. `CreateFileW(GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT)` on the absolute
   allow-listed path. The handle is held until the file is loaded or started; sharing allows no writer or deleter.
2. `GetFinalPathNameByHandleW` equals the expected normalized path; FileAttributeTagInfo shows no reparse point; link
   count is 1.
3. The file and every ancestor folder up to the volume root, checked through handles: owner SYSTEM, Administrators or
   TrustedInstaller (`S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`); no other SID with effective
   write, append, delete, delete-child, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE or GENERIC_ALL. Inherit-only ACEs and the
   standard `C:\` folder-creation ACE for Authenticated Users are ignored; unknown ACE types fail closed; no reparse
   point anywhere on the path.
4. The SHA-256, computed through the same handle, is on the per-file allow-list pinned at the gate, AND the version
   matches the allow-list (FileVersion is display only). ADLX and ADL in the agent: catalog signer and version window
   instead of the hash (SG3a D1, [security-architecture.md](security-architecture.md) §3 step 4); NVML in the agent:
   signer and version range, no hash (C-D4, §5.7).
5. `WinVerifyTrust(WINTRUST_ACTION_GENERIC_VERIFY_V2)` on the handle (`WINTRUST_FILE_INFO.hFile`; catalog signatures
   through `CryptCATAdmin*` and `WINTRUST_CATALOG_INFO`) with `WTD_UI_NONE`, `WTD_REVOKE_NONE` and
   `WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE | WTD_DISABLE_MD2_MD4` (no network retrieval), state
   action VERIFY then CLOSE; the leaf signer subject is checked through `WTHelperProvDataFromStateData`: ADLX and ADL =
   Microsoft Windows Hardware Compatibility Publisher (catalog), NVML = NVIDIA Corporation (embedded), Ryzen Master SDK
   = Advanced Micro Devices, PawnIOLib = namazso, PresentMon = Intel. An unsigned vendor file is accepted only by hash,
   with a written acceptance.
6. While the handle is held: `LoadLibraryExW(path, LOAD_LIBRARY_SEARCH_SYSTEM32)` (imports never resolve from the vendor
   folder; SG1-F04), or `CreateProcessW(lpApplicationName = path)` with `PATH=%SystemRoot%\System32;%SystemRoot%`, the
   install folder as working folder and a handle list; then the handle is closed.
7. After loading, `GetModuleFileNameW` equals the verified path, and an `EnumProcessModules` audit finds nothing
   outside System32, WinSxS, the install folder and the verified vendor files (exact paths; `vendor::audit_modules`);
   otherwise fail closed and write an event. The verified files are those the caller names plus every file this process
   verified and still holds loaded, whoever loaded it (R26-F01: the agent's AMD and NVIDIA sources share one process),
   and modules lying directly in the driver-store folder of such a file (a folder of one of its other names, enumerated
   and checked admin-only at verification under the driver-store link rule; no other driver-store folder, R26-F02).

Rules:

- `AddDllDirectory` is never called on vendor folders. `MSVCP140`, `VCRUNTIME140` and `VCRUNTIME140_1` must resolve
  from System32, otherwise `VendorRuntimeMissing`.
- Vendor folders come only from admin-only settings (`RMSDK_DIR`, `PAWNIO_DIR`); ADLX and ADL only from System32;
  NVML from System32, else the NVSMI folder under the Program Files folder that HKLM names (§5.7).
- ADLX and ADL in the agent: driver updates replace these files, so they are checked by path, ancestors, catalog signer
  and version, without a pinned hash (ADV-06). The driver installs each as a hard link to its driver-store copy (2
  names), which step 2 refuses; `vendor::Links::DriverStore` (M0b.6, for the SG3a decision) accepts other names only
  under `System32\DriverStore\FileRepository` and checks their folders in step 3.
  The tests accept the catalog-signed DLL and refuse an unsigned copy, a wrong version and a user-writable folder.
- Failure reasons: `SignatureInvalid`, `HashNotAllowListed`, `VersionNotAllowListed`, `UnsafeDirectoryAcl`,
  `VendorRuntimeMissing` (§16).
- Tests: M0b.3 unit tests for reparse points, hard links, ancestor ACLs and share modes; V9 planted DLL, reparse point,
  hard link, ancestor ACL, share mode and hash / version / signer mismatch; no network endpoint and no DNS lookup by any
  Perfy process during helper start (V6).

## 10. Board, fans and DIMMs: PawnIO (broker helper `pawnio`, M9)

- Prerequisite: the user installs PawnIO 2.2.0, without the "expose the device to non-administrators" option (by
  default only administrators can open the device); without it the `pawnio` source is Unavailable and everything else
  keeps working. PawnIO under HVCI is not verified (R10).
- Licences: driver GPL-2.0-or-later with an exception for programs that use only its IOCTL interface or LGPL code;
  PawnIOLib LGPL-2.1-or-later, loaded at runtime; modules LGPL-2.1. The signed driver runs only modules signed by the
  PawnIO author, so Perfy ships the official signed modules (release 0.2.11) unmodified, as separate files,
  with the LGPL text and a source link (`xtask licence` enforces it). Perfy never ships modified or new modules.
- PawnIOLib exports: `pawnio_version`, `pawnio_open`, `pawnio_load(handle, blob, size)`,
  `pawnio_execute(handle, ioctl_name, in, in_count, out, out_count, returned)`, `pawnio_close` (HRESULT variants). One
  module per handle. The DLL is found through `PAWNIO_DIR` and loaded through §9 (signer namazso). The raw IOCTL
  interface is not re-implemented.
- Modules used:
  - **LpcIO** (Super I/O; mutex `Global\Access_ISABUS.HTP.Method`): Nuvoton NCT6687D-R with MSI firmware (chip ID
    0xD5, revision 0x92; LibreHardwareMonitor layout "NCT6687DR" for MSI B840/B850/B860/X870/Z890 boards).
    Configuration port 0x2E, else 0x4E. Monitor registers through the I/O base: page register
    base+4, index base+5, data base+6. Register map, names and factors: §10.1.
    The detection reads the chip ID word at slot 0x2E, and at slot 0x4E when 0x2E held no NCT6687; since item 429
    (HRS-5) the broker writes both words as one Information event of its own id (4), `pawnio: Super I/O chip IDs
    0x2E=<v> 0x4E=<v>`, at a detection (a helper start, a `Resume`, a detection after a refused image or after an
    abandoned bus mutex; never once per cycle) that reads other words than the last line written, whatever chip
    answered, so that supporting another board starts from its chip ID: `<v>` is `0x` and four upper-case hex digits
    (`0xD592` for the NCT6687D-R above, `0xD802` for another chip), `none` when no chip answered the entry key (0xFFFF
    or 0x0000), `-` for a slot not probed (0x4E after an NCT6687 at 0x2E). The text has at most 42 characters (50 with
    `pawnio: `) and no other fact. It adds no hardware access: the words are those the detection already read, the calls
    and their order are unchanged (the keys, the index writes and the reads of §7 of the security architecture), and
    0x4E is not probed when 0x2E held an NCT6687. The helper carries the text to the broker in a `Running` status after
    its start's (when the supervisor's status bucket is full again, 1 s later; a `Resume` that comes sooner detects up
    to 1 s later, with the same calls), which the supervisor writes as the event, within a budget of 30 an hour that is
    silent when used up, and does not publish; a `Resume` before the line was sent replaces it; the wire is unchanged. A
    start with nothing to read (no NCT6687 and no other device, as on an Intel PC whose board has another chip) sends
    the line as a `Starting` status before its `Unavailable` (`NotSupported`), and the supervisor writes it the same
    way, so the hardware report names that chip (review R476a, R476-A1).
  - **AMDFamily17** (families 17h-1Ah, `AuthenticAMD` only, so not Hygon, and not loaded on another family, N4-BRK-02;
    mutex `Global\Access_PCI` for SMN):
    `ioctl_read_smn` for Tctl and per-CCD temperatures (the Ryzen Master SDK has no per-CCD temperature). The
    module's MSR functions (`ioctl_read_msr`, `ioctl_write_msr`) are never called: the CPU's energy counters come from
    EMI (§3.3).
  - **SmbusPIIX4** (mutex `Global\Access_SMBUS.HTP.Method`; `AuthenticAMD` only: on another vendor the module is
    not loaded and the mutex is never waited for, N3B-F03; Intel DIMMs are CP.4, SmbusI801): AMD SMBus controller
    PCI 1022:790B revision 0x71 (0x51 or
    later is required for memory-mapped access). DDR5 SPD5118 hubs at 0x50-0x57 (0x51 and 0x53 on this machine,
    2026-10-10); device ID MR0:MR1 = 0x51 0x18; temperature MR49:MR50 (0x31): °C = sign_extend(reg >> 2, 11 bits) ×
    0.25; MR26 bit 0 disables the sensor; MR11 selects one of 8 pages of 128 bytes of stored SPD data. Temperatures
    every 5 s; the stored SPD data (EXPO profile) is not read in v1, since it needs MR11 writes (DEC-105 Q3).
  - **IntelMSR** (`GenuineIntel` only; no mutex, cpu-support.md §4.2; not pinned yet, so the helper never loads it
    and its lane stays absent, `msr=none` on the devices line): `ioctl_read_msr` of seven MSRs (0x198 VID, 0x19C core
    thermal status, 0x1A2 temperature target, 0x1B1 package thermal status, 0x606 power units, 0x610 package power
    limits, 0x64F limit reasons; models outside the Alder, Raptor and Arrow Lake list read 0x19C and 0x1B1 only,
    each behind its CPUID bit, and no MSR at all without them, N3B-F04), live status bits only; its write functions
    are never called. Each core's MSRs are read with the helper's
    thread pinned to the core's first logical processor, checked before and after the reads (a read off its
    processor is discarded); a refused read leaves that value absent, and three in a row hold the MSR back (on that
    core for a per-core MSR) for 60 s (N3B-F06), doubled after each failed retry up to 1 h (N3F-F02: 8 reads in the
    first hour, then one an hour); a read that succeeds clears it. The devices line of the start and of each
    `Resume` names the lane's problems as a mask after `!`, in two upper-case hexadecimal digits, and no other
    status is sent for them, so the start stays within the supervisor's status burst (N3F-F01):
    ` msr=<cores>[+<beyond>][!<mask>]`,
    for example `msr=8!40` (0x64F failed). Bits 0 to 6 are the MSRs whose last read failed, in the order of
    `perfy_model::board::intel_msr::ADDRESSES`: 0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610, 0x64F; bit 7 is a restore
    of the thread's affinity that failed (the cycle's samples are kept and the next cycle restores again, N3B-F02);
    no mask means no problem. The collector writes `cpu.throttle` only as an exact integer below 2^24
    (N3B-F09). Package and cores every second, 0x1A2, 0x606 and 0x610 every 10 s; the values of the last slow
    cycle are sent every second, and a slow read that fails or is held back clears its value until a read succeeds
    (item 309, ING-09: no `cpu.temp.limit` or `cpu.temp.package` without a TjMax of the last slow cycle, no
    `cpu.pl1.limit`, `cpu.pl2.limit` or `cpu.pl1.time` without that cycle's 0x606 and 0x610). Series (source `pawnio`):
    `cpu.temp.package`, `cpu.temp.limit`, `cpu.throttle`,
    `cpu.pl1.limit`, `cpu.pl2.limit`, `cpu.pl1.time` on `cpu/pkg0`, `cpu.temp.core` and `cpu.voltage.core` on the core
    entity of each core rank (cpu-support.md §4.3).
  - **RyzenSMU**: not used in v1. Its `send_smu_command` accepts any 8-bit command and is never called.
- Bus mutex rules:
  - Never touch a bus without its `Global\Access_*` mutex. An open or create failure, or a timeout, gives `Contended`
    and the cycle is skipped. The PawnIO helper first tries a timed-out cycle once more, 250 ms after the 100 ms
    wait, when that try's wait ends before the bus's next cycle (the schedule does not move); only a second timeout
    gives `Contended` for the period (BC-350). `WAIT_ABANDONED` means the mutex was acquired: re-initialise the
    device.
  - Any user can create `Global\` mutexes, and `Global\Access_PCI` may not exist (ISABUS, SMBUS and EC can be
    created by a board vendor's utility). At start the broker creates any missing
    `Global\Access_{ISABUS.HTP.Method,SMBUS.HTP.Method,PCI}` with `D:(A;;0x1F0001;;;SY)(A;;0x1F0001;;;BA)` and keeps
    the handles open. Waits are bounded, so a user holding a mutex only causes `Contended`.
  - No SPD5118 page register write in v1 (DEC-105 Q3).
  - Injected mutex names are allowed only with a fake bus in tests, never on real hardware.
- Exposure check: the non-admin collector at its start, `doctor` and the window (Components, in the motherboard's
  details) try to open the PawnIO device. Success gives the warning `PawnIoExposedToNonAdmins`, which asks for PawnIO to
  be reinstalled without that option (gate item SG5-01).
- Hardware safety: no hardware writes beyond those that reading needs (DEC-105 Q3, DEC-107); no SMU commands; no fan
  control; Perfy never installs drivers. Every write is listed per call in
  `crates/perfy-broker/src/broker/pawnio_calls.rs` and in security-architecture.md §7. Contention with board vendor
  utilities, AMD Software and HWiNFO (R6) is handled by the mutexes, timeouts and reads at ≤ 1 Hz.
- Implemented (M9.1-M9.10; read by the broker since 0.1.143, DEC-116; security-architecture.md
  §6.1): the helper detects the NCT6687D
  (chip ID word 0xD5xx, monitor device 0x0B, a stable base address) and reads the registers of the MSI profile
  (`perfy_model::board::nct6687::MSI`, §10.1: 11 temperatures at 0x100-0x114, 15 voltages with the board
  dividers (number 13 is not read), 8 fan speeds at 0x140, 0x142 and 0x154-0x15E, 2 duties at 0x160-0x161; 70
  registers) on an MSI 800-series board, the generic layout's 44 registers on any other board (`nct6687::GENERIC`,
  chosen from the SMBIOS board product, item 309, ING-04, §10.1) and the 32 registers both share when the product
  cannot be read (`nct6687::COMMON`) every 2 s; Tctl from SMN 0x59800 and, on family 1Ah models
  40h-4Fh, the CCD registers at 0x59800 + 0x308 + 4n whose valid bit is set, every second (the Zen 2 and Zen 3
  desktop layout at 0x154 and the Zen 4 desktop layout at 0x308 are listed in `zen_thermal::CCD_LAYOUTS` but not
  checked, so those CPUs read Tctl only until a tester report checks them, cpu-support.md §3.2, T8); the SPD5118 hubs at
  0x50-0x57 on SMBus port 0 whose device type reads 0x51 0x18 and whose sensor is enabled, MR49-MR50 every 5 s.
  Series (source `pawnio`): `cpu.tctl` on `cpu/pkg0`, `cpu.temp.ccd` on `cpu/pkg0/ccdN`, `board.temp`,
  `board.voltage`, `board.fan.speed`, `board.fan.duty` on `chip/nct6687d-r.<input>` (`temp<i>`, `vin<i>`, `fan<i>`),
  `mem.dimm.temp` on `chip/spd5118-5X`; a series exists only once its input reported a value. Values that are not
  readings are not sent (item 309): a temperature or voltage input without a name whose two bytes read 0x00 0x00
  (nothing connected) is absent, not 0 °C or 0 V (ING-01; a named input and a fan header keep a 0); a register image
  in which every ATX rail of the profile (+12 V, +5 V, +3.3 V: vin0, vin1, vin8) was read and reads 0 V is refused
  as an all-0xFF image is (ING-05, `nct6687::rails_at_zero`; one rail at 0 V beside rails that read is kept). A
  refused image is the Super I/O's alone (security review of item 309, M1): its four groups are sent without values
  (not contended; the collector writes SOURCE_ERROR for the Super I/O inputs), with no status and without counting
  as a failed cycle, so the CPU and DIMM groups keep their state and the helper keeps running; at the start the
  devices line shows `io=?` and Running follows. The chip is detected again at the next cycle, and after 15 refusals
  in a row (30 s, `SUPERIO_REFUSAL_LIMIT`, review L1) it is held until the next start or `Resume`, so that a
  monitor that gives no readings is not detected again (configuration mode and the BAR scan) every 2 s: no call and no
  mutex wait, and its groups are still sent without values each period, so its series stay SOURCE_ERROR rather than
  turn STALE (N1). The collector writes that SOURCE_ERROR once per sample without values, and such a sample is not a
  measurement: a contended cycle after it is SOURCE_ERROR, not one more tick without a sample. While the latest
  samples of the four Super I/O groups are without values (not contended, within their carry), the collector reports
  the `pawnio` source Degraded (`Transient`, "Super I/O image refused; board sensors not read",
  `broker_client::superio_refused`), its CPU and DIMM values still written, until a Super I/O sample with values
  comes (re-review of item 309, N1, the collector's half). A Tctl
  register whose bits 31-21 are
  all 0 and an SPD5118 temperature word of 0x0000 are absent (ING-06); at the CPU's detection such a Tctl leaves the
  CPU unknown (`ccd=?`), detected again at the next cycles, and after 30 such detections in a row (30 s,
  `TCTL_UNFILLED_LIMIT`) absent until the next start or `Resume` (security review of item 309, L3). Each two-byte
  input's high byte is read again after its low byte, and an input whose two high-byte reads differ, or whose second
  read was not made, is absent for the cycle (ING-10, `nct6687::untorn`: the EC updates a value between two of the
  helper's reads, so the bytes can come from two values; +12 V read 11.904 V and 12.264 V between readings of 12.096 V
  and 12.072 V on 2026-11-14 and 2026-11-15, one high-byte step of 16 mV x12, and a fan speed can tear by 256 rpm).
  Cost: one EC read per two-byte input, 104 reads a cycle on the MSI layout instead of 70 (about 624 port calls instead
  of 420 when the EC is idle; at the 10.2 µs per call measured for P-F04, about 1.0 ms/s more of the helper's kernel
  time, and the ISA mutex held about 6.4 ms a cycle instead of 4.3 ms, 5.0 ms before item 309), 65 on the generic
  layout. A cycle's reads stop at 1 800 budgeted calls (`SUPERIO_CYCLE_CALLS`), which only a controller busy for more
  than 12 polls before every read reaches; the values read are sent, as when the controller stays busy. A Super I/O
  temperature or voltage input without a name in §10.1, and a fan header's speed, become a series only once they
  read a value other than 0 (item 309, ING-01 and ING-03): the register pair of an unconnected input reads 0x00 0x00
  (0 °C, 0 V) and an empty header 0 rpm, and on the development board temp4 to temp15, vin13 and the headers fan0,
  fan2 and fan6 read 0 every second from 2026-11-08 to 2026-11-16 and were stored as readings. Once a series exists
  its 0 is a reading (a fan that stops); a case fan in zero-rpm mode at start gets its series when it first spins;
  the duties stay series (the controller's output, a reading also on an empty header). Each sample of a group is
  written once, at the first tick that finds it (item 309, ING-12, DEC-223): the provider ticks every second, so
  the tick between two Super I/O readings and the four between two DIMM readings have no sample of the series
  (before, the latest sample was written again at every tick, each Super I/O reading twice and each DIMM reading
  five times, without a flag). A group's latest sample is carried one period of its cycle plus 0.8 s
  (`broker_client::board_carry`: 1.8 s for the CPU and IntelMSR groups, 2.8 s for Super I/O, 5.8 s for the DIMMs;
  it was 2.5 periods), with no sample at those ticks; after it the group's series are STALE. The slack of 0.8 s
  covers a cycle retried after a timed-out mutex wait, which the helper stamps up to about 0.5 s after the period
  (the 100 ms wait, the 250 ms delay, a second wait, the reads and the delivery), with 0.3 s to spare (security
  review of item 309, L5; it was 0.5 s). The classifier holds such a series' last value through the ticks without a
  sample, as when the provider wrote the value again (`perfy_analyze::mapper::CARRY_US`). A contended cycle
  (another holder kept the bus mutex for the whole 100 ms wait) is SOURCE_ERROR, written once, except the first one
  after a measurement within two periods and 0.8 s, which is one more tick without a sample: the window keeps
  showing the measurement (LUI-04: on a development PC with other hardware monitors and vendor services running,
  212 of 1,081 seconds of the CPU group were contended on 2026-10-09, mostly single seconds every 3 s; the Super I/O
  group 10). Before item 309 that cycle wrote the measurement again flagged ESTIMATED. A fan speed reading more
  than 25 % above or 13 % below the last one written is written only once the next reading confirms it (within
  10 %); a step that is not confirmed is pending: nothing is written for its cycle (no SOURCE_ERROR, no STALE), the
  last confirmed reading stays carried, and the next cycle is compared again; at every third pending cycle in a
  row (the third, the sixth, ...) the header is SOURCE_ERROR (item 309, ING-02, DEC-223; `broker_client::FanSteps`,
  `FAN_PENDING_LIMIT`). The check starts again from nothing when the group goes STALE (the helper stopped sending
  it), at a new connection and at a new run of the PawnIO helper (its `Starting` status, counted by the read loop
  even between two ticks: `Shared::pawnio_runs`); an `Unavailable{Transient}` status of a run that goes on, which a
  failed cycle of any bus causes (a DIMM's SMBus read included), keeps it (security review of item 309, N3: a tach
  glitch just after such a status was written). At first an unconfirmed step was SOURCE_ERROR for its
  cycle, which the window showed as "source error" for 2 s about 2,700 times a day on PUMP_SYS1; then the header
  was SOURCE_ERROR once and wrote nothing more until a reading was written, and a reading from before a gap held
  the next ones pending (security review of item 309, L2). The third pending cycle is the first at which the last
  confirmed reading is 6 s old, past the 5 s for which the window shows a 2 s series' last value as current; on
  2026-11-12 and 2026-11-16 PUMP_SYS1 had runs of 1 pending cycle (2,899 and 2,743 a day), 2 (2 and 3) and 3 (4
  and 1, each after a pair of miscounts had confirmed each other), never more. The EC of the development board
  miscounts the PUMP_SYS1 tach pulses: 1,929 to 2,511
  single-cycle jumps a day from 2026-11-08 to 2026-11-16, at about 4/3 and 1.82 times the speed the AIO cooler
  reported for the same pump (at least 1.29 times) and at about 5/6 and 6/7 of it, while the pump's real steps on
  its curve were +13 % (1,380 to 1,560 rpm) and -11.5 %. Simulated on the stored readings of 2026-11-12 and
  2026-11-16 (`perfy export`), the rule refuses 2,893 and 2,739 of the 2,941 and 2,886 readings more than 10 % from
  the cooler's, keeps 48 and 147 (pairs of miscounts in a row, which confirm each other, and 6/7 miscounts after a
  low reading), and refuses 22 and 13 real changes for one cycle; a symmetric 25 % bound refused 2,474 and 2,259
  and kept 467 and 627, nearly all below the true speed. The four system fans had 2 refusals over both days. The
  names and
  dividers of the MSI profile were checked against HWiNFO at the staged batch of 2026-10-06 (§10.1); the DR
  variant's system-fan registers and the inputs added then are checked at the next batch
  (security-architecture.md §6.2). The SPD/EXPO data read (page register writes) is not implemented and not part of v1
  (DEC-105 Q3).
- Not built: an optional read-only bridge to HWiNFO's shared memory (mapping `Global\HWiNFO_SENS_SM2`, mutex
  `Global\HWiNFO_SM2_MUTEX`; header signature `HWiS` when active, `DEAD` when inactive; element sizes from the
  header; key = sensor ID, instance, reading ID). The free version stops shared memory after 12 h and is for
  non-commercial use.

### 10.1 NCT6687D register map (MSI 800-series)

The NCT6687D's embedded controller exposes 32 monitor channels at page 1 registers 0x100 + 2n (two bytes each: the
integer part, then the fraction in the top bits of the next byte), each fed by a source selected in 0x1A0 + n;
channels 0-15 are temperatures (0.5 °C step), 16-31 voltages (12-bit millivolts: 16 mV per unit of the first byte
plus the high nibble of the next), times the board's divider. Fan speeds are big-endian rpm, fan duties one byte
(255 = 100 %). Perfy reads page 1 only and writes nothing but the page and index selections (DEC-107).

Status: checked against HWiNFO 2026-10-06 on one board of the MSI 800-series family; system fans and added inputs
*(unverified until the next staged batch)*

The layout is that of the family, not of one board: the window says that the input names follow the layout of
MSI's 800-series boards, checked against HWiNFO on one of them, on every MSI board (an SMBIOS board product with an
MS code) whose product names one of the chipsets X870E, X870, B850, B840, Z890, B860 or H810 as a whole word, alone
or with the form-factor letter M or I (`perfy_model::board::nct6687::msi_800_board`; Now's board note, the
"Input names" line of Components' Hardware support as a note). Since item 309 (ING-04) the broker's PawnIO helper
reads this table only on those boards: it reads the SMBIOS board product (`GetSystemFirmwareTable('RSMB')`, the
type 2 product string only, after it removed its privileges; neither sent nor logged) and chooses
`nct6687::profile_for`; its first `Starting` status names the layout (`detecting the devices; Super I/O layout
MSI 800-series`, `generic` or `common`), and when the product is not known, why instead (`detecting the devices;
layout common; SMBIOS error 0x00000005`, or `no board product in SMBIOS`; N3). Every other NCT6687D board is read
with the generic layout (`nct6687::GENERIC`, below); a board whose product cannot be read, or whose product names an
800-series chipset without an MS code (N2), is read with the inputs both layouts share (`nct6687::COMMON`: the
temperatures, +12 V, +5 V, CPU_FAN1 and PUMP_SYS1, no system fan; security review of item 309, L2), since the
generic system-fan registers read 0 on an 800-series board while its fans turn. On any board outside the family (an MSI
600-series board, for example) the names stay marked unverified, and Components' Hardware support counts that as a
limitation (BC-287).

Sources (facts only, no code taken): LibreHardwareMonitor `Nct677X.cs`, `SuperIOHardware.cs` and `LpcIO.cs` at
commit 65a16ef5 (MPL-2.0): chip ID 0xD592 on an MSI B840/B850/B860/X870/Z890 board is "NCT6687DR", the chip-level
factors x12 (input 0), x5 (input 1) and x2 (input 4), the per-board corrections, the DR fan registers; the Linux
`nct6683` driver (GPL-2.0, mainline 69f80fef): the monitor channel and source-select registers and the source
codes; the out-of-tree `nct6687d` driver (GPL-2.0, Fred78290/nct6687d 5f12dd1b): the `msi_alt1` fan list, which
names "MPG X870E CARBON WIFI (MS-7E49)". Both drivers and LibreHardwareMonitor write the voltage source selects
0x1BB-0x1BF (0x61-0x65) and set bit 7 of 0x180 at start; Perfy does not (DEC-107), so the voltage channels carry the
sources the firmware (or another tool) selected, which is why several of LibreHardwareMonitor's names do not fit
this board.

Reference reading: the staged PawnIO batch of 2026-10-06 19:48Z (`pawnio-values-20261006T194831Z.csv`) and HWiNFO's
section for the board's sensor chip a few minutes apart, under load. Tolerances:
stable rails 2 %, temperatures 2 °C; CPU temperature, Vcore and the pump only roughly. "Before" is what the batch
reported, "after" the same register image decoded by the corrected table (golden test `perfy-model`
`board::tests::nct::the_msi800_batch_decode_is_golden`).

| Input | Register | Name | Factor | Before | After | HWiNFO (current) |
|---|---|---|---|---|---|---|
| temp0 | 0x100 | CPU | | 95 °C | 95 °C | CPU 89.0 °C (load; Tctl 93.9 °C at Perfy's reading) |
| temp1 | 0x102 | System | | 38.5 °C | 38.5 °C | System 38.5 °C |
| temp2 | 0x104 | VRM MOS | | 46.5 °C | 46.5 °C | MOS 48.0 °C |
| temp3 | 0x106 | Chipset | | 39 °C | 39 °C | Chipset A 39.0 °C |
| temp4-10 | 0x108-0x114 | (none; read 0) | | 0 °C | absent (0x00 0x00, item 309) | not shown |
| temp11-15 | 0x116-0x11E | (none; added, then removed: read 0, item 309) | | not read | not read | T15 48.0 °C: not among them |
| vin0 | 0x120 | +12 V | 12 | 12.096 V | 12.096 V | +12V 12.096 V |
| vin1 | 0x122 | +5 V | 5 | 5.070 V | 5.070 V | +5V 5.070 V |
| vin2 | 0x124 | CPU SoC (was Vcore) | 1 | 1.026 V | 1.026 V | CPU NB/SoC 1.024 V |
| vin3 | 0x126 | CPU VDDIO (was input 3) | 2 (was 1) | 0.560 V | 1.120 V | CPU VDDIO 1.120 V |
| vin4 | 0x128 | Vcore (was DIMM) | 1 (was 2) | 2.596 V | 1.298 V | Vcore 1.318 V (load) |
| vin5 | 0x12A | (none; was CPU I/O) | 1 | 0.354 V | 0.354 V | not shown |
| vin6 | 0x12C | (none; was CPU SA) | 1 | 0.764 V | 0.764 V | not shown |
| vin7 | 0x12E | (none) | 1 | 1.542 V | 1.542 V | not shown |
| vin8 | 0x130 | +3.3 V | 1 (was 2) | 6.664 V | 3.332 V | +3.3V 3.332 V |
| vin9 | 0x13A | VREF (was VTT) | 1 | 1.828 V | 1.828 V | VREF 1.828 V |
| vin10 | 0x13E | (none; was VREF) | 1 | 0.744 V | 0.744 V | not shown |
| vin11 | 0x136 | VTT (was VSB) | 1 (was 2) | 4.088 V | 2.044 V | VTT 2.044 V |
| vin12 | 0x138 | VBAT (was AVSB) | 1 (was 2) | 6.264 V | 3.132 V | VBAT 3.128 V |
| vin13 | 0x13C | (none; was VBAT; not read since item 309) | 1 (was 2) | 0 V | not read | not shown |
| vin14, vin15 | 0x132, 0x134 | (none; added) | 1 | not read | next batch | 3VSB 3.324 V, AVSB 3.328 V: not among the inputs read |
| fan0 | 0x140 (duty 0x160) | CPU_FAN1 | | 0 rpm | 0 rpm | not shown (no fan) |
| fan1 | 0x142 (duty 0x161) | PUMP_SYS1 | | 1558 rpm | 1558 rpm | PUMP SYS1 1678 rpm (min 1261) |
| fan2-7 | 0x15E, 0x15C, 0x15A, 0x158, 0x156, 0x154 (was 0x144-0x14E) | SYS_FAN1-6 | | 0 rpm | next batch | System 2 1583, System 3 1632, System 4 1630, System 6 1339 rpm |

- The system-fan duties of the DR variant are on EC page 0x0E (0xE00-0xE05); Perfy selects pages 0xFF and 0x01
  only (DEC-107), so SYS_FAN1-6 have speeds and no duty. The duty bytes 0x162-0x167 the old table read belong to
  other headers on this chip (0x163 read 100 % with nothing at 0x146).
- Registers 0x144-0x14E read 0 while HWiNFO showed four system fans turning, which matches the DR mapping.
- An input keeps its number when the table is corrected; new inputs are appended (entity names, §15). An input
  removed from the table stays as a gap (`gap()`, a number the profile does not read) when inputs follow it: vin13
  since item 309 (ING-01), whose register 0x13C and the temperatures 11-15 read 0 in the batch of 2026-10-06 and in
  every stored sample from 2026-11-08 to 2026-11-16 (`perfy export`, 85 295 to 86 375 samples a day each, minimum
  and maximum 0); temperatures 11-15 were the last inputs and are simply gone.
- The inputs without a name that read 0 (temp4 to temp15 and vin13 on this board) and the headers without a fan
  get no series (item 309, §10): `broker_client::described_after_nonzero`.
- Generic NCT6687D (non-DR boards; read with `nct6687::GENERIC` since item 309, ING-04: the eleven temperatures,
  +12 V x12 and +5 V x5, and the fans CPU_FAN1 and PUMP_SYS1 with their duties and SYS_FAN1-6 at 0x144-0x14E without
  duties, each under its number and name of the table above, 44 registers; the other voltage channels carry
  board-specific sources and dividers and are not read *(unverified: no such board in Perfy's data)*). Before
  item 309 every NCT6687D board was read with the table above, so such a board's system fans read 0x154-0x15E and
  its voltages took the 800-series dividers and names. LibreHardwareMonitor
  reads the same temperature and voltage registers with the factors x12, x5 and x2 (0x128, "DIMM") and names them
  +12V, +5V, Vcore, Voltage #1, DIMM, CPU I/O, CPU System Agent, Voltage #2, AVCC3, CPU Termination (0x13A), VRef
  (0x13E), VSB (0x136), AVSB (0x138), CMOS Battery (0x13C); fans CPU, Pump, System 1-6 at 0x140-0x14E with duties
  0x160-0x167. Per-board overrides change both names and factors (for example MSI B650M Gaming Plus WiFi: CPU SoC
  at 0x124, CPU VDDIO x2 at 0x126, Vcore x1 at 0x128, as on MS-7E49), so an input without a checked name stays
  unnamed rather than borrowing one.
- Next check: reading the source selects 0x1A0-0x1BF (reads, allowed by DEC-107) would name each channel by its
  source (Linux `nct6683` source codes: 0x60 VCC, 0x61 VSB, 0x62 AVSB, 0x63 VTT, 0x64 VBAT, 0x65 VREF, then VIN0
  onwards) instead of by comparison.

## 11. Cooler: the supported AIO cooler (agent, M9)

- Models (one vendor's USB HID devices, vendor-defined HID interface; the `MODELS` list of the cooler module of
  `perfy_model::board`, with each model's product ID and name): five product IDs of the supported AIO cooler family
  whose status reports share the layout below. The agent opens the first listed one it finds and names it by its
  product ID; it never opens another product of that vendor. One of the listed models was measured (below); the
  other four are *(unverified)*, one of them listed by liquidctl only.

  Sources (facts only, no code taken): liquidctl's driver and guide for these coolers (GPL-3.0), and the Linux
  hwmon driver for them with its documentation (GPL-2.0). They give
  the same status layout for these models (report ID 0x75; coolant at bytes 15-16, pump rpm 17-18 little endian,
  pump duty 19, fan rpm 23-24, fan duty 25; 0xFF 0xFF for a faulty temperature), and say that the coolers send
  the report in answer to the status request `0x74 0x01`, which Perfy never sends. The unverified models may
  therefore send nothing that Perfy can read: the agent then reports the cooler as `Degraded{NotSupported}` with
  the detail "<model>: no status report from the cooler yet; Perfy does not ask the cooler for one", which Now and
  Components show as a passing state naming the model, not as an error. While values arrive, the window
  names the cooler family without a model (the agent's Ok state carries no model).
- Not supported: the family's older models send their status only after an initialisation command
  (same sources), and Perfy sends nothing to a cooler (DEC-105 Q6, DEC-107).
- Read in user mode without a driver, in the agent (placement A); HID access from session 0 was not tried. Measured
  without the cooler vendor's software running *(unverified alongside it)*.
- Protocol (from LibreHardwareMonitor's logic for these coolers, MPL-2.0; no liquidctl code, which is GPL-3.0): other
  tools write `0x10 0x01` (firmware query) and `0x74 0x01` (status request); Perfy sends neither (see below). It
  parses the `0x75 0x01` and `0x75 0x02` reports:
  coolant temperature in bytes 15-16 (°C and tenths), pump rpm 17-18, pump duty 19, fan rpm 23-24, fan duty 25.
- Passive read only in v1 (DEC-105 Q6): nothing is sent to the cooler. The interface is opened with read access
  only, the HID layer has no write path and Perfy has no encoder of cooler commands (SG5-F07, SG5-F21); source
  scans check the agent, the HID layer and the cooler decoder; no setting changes.
- Cadence 1 s. Data are agent hardware series and follow [ipc.md](ipc.md) §7.3.
- Measured on one of the listed models on 2026-10-05 as the user, read only: one vendor-defined collection (usage page
  0xFF00, usage 1; input, output and feature reports of 64 bytes); the cooler sends a status report by itself about
  every 300 ms, with the report ID 0x75 first and 0x02 second (not the 0x75 0x01 answer of the status request); the
  offsets above decode it to 38.2-38.6 °C coolant, pump 1530-1560 rpm at 35 %, fan 671 rpm at 35 %.
- Implemented (M9.9): the agent's cooler source reads those reports passively and writes nothing to the cooler
  (it drains the buffered reports every 100 ms while the interface is open; without a cooler it wakes only to open
  again, 1 s doubling to 60 s, item 255); once a second it sends `Cooler{qpc, values}` (agent protocol 2) and its state
  as `CoolerStatus`; the collector's cooler provider writes `cooler.temp.coolant`, `cooler.pump.speed`,
  `cooler.pump.duty`, `cooler.fan.speed` and `cooler.fan.duty` on the cooler's chip entity.
- A speed of 0xFFFF and a duty of 0xFF decode as absent (the all-ones "no reading" of a header without a fan,
  BC-08; D32, DEC-137, without a confirming capture: the user does not unplug the fan); a coolant whose tenths
  byte is not 0-9 (0xFF 0xFF for a missing probe) is absent too. A report with a coolant of 0.0 °C and a pump at
  0 rpm is refused whole, as a message that is not a status report (item 309, ING-06: a pump that really stopped
  still has coolant above 0 °C; the agent keeps its last report, and a cooler that sends only such reports goes
  silent after 10 s). Other values are kept as read (DEC-125).
- Each report is sent once and each message written once (item 309, ING-12, DEC-223): the agent sends a decoded
  report at the first send after it, never again, and none that waited more than 1.1 s (one send period and one
  drain; `cooler::MAX_AGE`, it was 3 s of the same report re-sent); the cooler provider writes a message at the
  first tick that finds it, nothing at the next ticks while it is within 1.8 s (`agent_cooler::CARRY`), then STALE
  (it wrote the latest message at every tick for 5 s).

## 12. Inventory and change events

- Sources:
  - SMBIOS through `GetSystemFirmwareTable('RSMB')`, types 0, 1, 2, 3, 4 and 17 (BIOS vendor, version and date;
    system; board; chassis type; processor name; DIMMs with part number and speed). SMBIOS shows the JEDEC speed
    (4800 MT/s), not the EXPO rating; the module manufacturer ID at offset 0x2C of type 17 is not read (the
    manufacturer string reads "Unknown" here). The rated speed comes from the part-number decoder
    (`perfy_analyze::advice::part`); the SPD data (§10) is not read in v1 (DEC-105 Q3).
  - PCIe link: not in the inventory. Only `perfy-probe` reads it (`CM_Get_DevNode_PropertyW` with
    `DEVPKEY_PciDevice_CurrentLinkSpeed`, `DEVPKEY_PciDevice_CurrentLinkWidth`, `DEVPKEY_PciDevice_MaxLinkSpeed` and
    `DEVPKEY_PciDevice_MaxLinkWidth` on endpoints; bridges expose none; whether the value is refreshed live is
    *(unverified)*). The live link of an NVIDIA card is a series of the `nvml` source (§5.7).
  - GPU BAR size (Smart Access Memory) from the device's memory ranges, the monitors' EDID (preferred mode, refresh
    rates, VRR range).
  - Power scheme (`PowerGetActiveScheme`). The effective power mode is a series, not a fact (§18).
  - Microcode revision (registry `Update Revision`), pagefile configuration, Windows version, HAGS (§5.1),
    VBS / HVCI state, the AMD 3D V-Cache service and driver, VRAM sizes (§5.1). The graphics driver's version is not
    recorded.
  - PATH hygiene: machine PATH directories writable by non-admins (D8; the staged `fix-path-acl.ps1` corrects one).
  - Agent (A): BitLocker protection per volume from the shell property `System.Volume.BitLockerProtection` through a
    minimal `IPropertyStore` COM vtable (`Win32_EncryptableVolume` needs admin), each volume read on its own: a
    volume whose read fails keeps the value last sent for it, or is sent as not read (protection 255, the wire's
    `Volume::NOT_READ`, which the inventory writes `not known`), and the others keep their states (item 460; one
    failing volume lost every volume's state); the `.wslconfig` hash, which lives in the user profile (item 222);
    Game Mode, the Xbox Game Bar and the connected displays.
- Snapshots are taken at start, at resume, hourly and on device-change events and stored as inventory snapshots.
- Change events (M7a): one per key that changes between two stored snapshots (BIOS, microcode, memory, GPU, disk,
  network and display facts, the amd3dvcache driver, Windows build, power plan, HAGS, VBS/HVCI, pagefile,
  `.wslconfig` hash and the other keys below), except the `platform` and `usb` keys and `net.virtual_count`, whose
  changes are stored with the snapshot only (R430-F04, `perfy_model::inventory::is_untimed`). They appear as Timeline
  markers and in Sessions & events, and feed Compare and the day-0 advice. Change events stay per key; device
  keys are positions in one snapshot (a removed device moves the later ones down one index), so the consumers that
  compare a device at two times pair the devices by a serial-free identity, not by index ([advisor.md](advisor.md)
  §4, #85).
- Privacy: the inventory reads no serial number (SMBIOS, EDID, battery), no SMBIOS UUID, no asset tag and no MAC
  address (`perfy_collect::inventory`, `inventory_platform`, `edid`; `perfy_win::net` never copies the physical
  address out). The device identifiers read at runtime are the disk serial number, the GPU PnP instance id and the
  interface GUID, each kept in its entity key (§15), and the interface GUID also in the inventory
  (`net.N.entity`); they are never written to fixtures (`xtask scrub`, leakcheck). The network adapter's PnP instance
  id (item 419) is read only to find its driver key and is never kept, logged or written into an error; a USB
  or platform PCI device's instance id (item 430) is used only to find its device node, never parsed, kept or written
  (the IDs come from the hardware IDs). Reports and exports are redacted by default and name devices without these
  identifiers.
- Implementation (M2b.11, `perfy_collect::inventory`, `perfy_collect::edid`): one thread (`perfy-inventory`, started
  by the console host and the service with the native source) takes a snapshot at start, every hour and 2 s after the
  last of a burst of resume, device-change or console-agent fact notifications, at most 30 s after the first of the
  burst (SG3A-F03: triggers that keep coming cannot postpone it). The console host learns of a resume from its own
  suspend and resume notification, the service from the SCM power event `PBT_APMRESUMEAUTOMATIC`, which reaches the
  host as its `resume` command; both request the snapshot (item 462: before 2026-12-06 the service's command did
  not, so its next snapshot came from a device notice or the hourly one). A burst with agent facts in it gives a
  snapshot at most once per 10 minutes (SG3AR-F02: an agent that toggles Game Mode stores at most 144 snapshots a day);
  facts that change within the 10 minutes are taken by the next snapshot, at the end of the interval or earlier at a
  resume, device change or hourly snapshot. The thread sends each snapshot to the writer, which stores it only when its
  facts changed, with one `InventoryChange` event per key ([storage.md](storage.md) §4). Every source is read without a
  privilege; a failing source gives a `<prefix>.error` item, except the GPU part during a settle time of the D3DKMT
  calls, which keeps the GPU facts read last, with `gpu.error` "not read since ..." once its bounded retries have ended
  without a read (§5.3). Keys:
  - `display.count`, `display.<i>.{connection,monitor,edid,name,mode,refresh_rates,vertical_range,vrr}`: the
    displays connected now when the signed-in user's agent reports them (item 223, ipc.md §7.2: active display
    paths, primary first, virtual monitors left out; `connection` is `built-in`, `HDMI`, `DisplayPort`, `DVI`,
    `VGA`, `wireless`, `USB` or `other`), kept while the agent is away; before the first report, every monitor the
    system knows (`DISPLAY` enumerator, present or not, which also lists a generic monitor left from Windows setup
    and any monitor connected once). The agent's list is matched against the monitors of the last inventory read
    (no device read on the Advice path); a monitor connected or disconnected for longer than the agent's two
    reads (15 s apart) changes the inventory. A list in which no connected display matches a monitor the system
    lists, or a service list of no display, keeps the last display facts until a display is listed again
    (item 448: a monitor in DisplayPort's deep standby leaves Windows' list, which wrote a `Display ... removed`
    and `added` pair at each standby; a desktop is never without a display, and a laptop's lid closed is the
    same case). EDID from each monitor's `Device Parameters` key: PNP manufacturer and product code, preferred detailed
    timing, the refresh rates of every detailed timing (base block and CTA-861 extensions), the range limits, and a VRR
    range when a "range limits only" descriptor spans more than 10 Hz (the amdgpu DisplayPort rule); HDMI and DisplayID
    VRR blocks are not parsed *(open)*. The EDID serial fields are never read. `edid` is `absent` for a monitor without
    a hardware key or without an `EDID` value, `invalid` when it does not parse; an EDID read that failed otherwise
    gives `display.<i>.error` and no other key for that monitor (BC-2840). These keys describe the monitor: `mode` is
    its preferred timing, not the mode Windows runs. The rate Windows runs the display that shows the foreground window
    at is the per-second series `session.display.refresh` (item 406, read by the agent; §2 and
    [ipc.md](ipc.md) §7.2), not an inventory key (BC-3160); which `display.<i>` shows that window is the per-second
    series `session.display.index` (item 466), `display.0` being only the primary display. The index is a position in
    the list of its second; `display.<i>.monitor` names the monitor at that position in the snapshot of that time, which
    the GAME advice finds in today's list (item 483), and the classifier reads the facts of the snapshot in effect at
    the second (item 482).
  - `gpu.count`, `gpu.<i>.{device,name,vram,bar_max,resizable_bar,kind}`: hardware render adapters (§5.1; compute-only
    adapters such as an NPU are not counted, NPU-EXCLUDE), indexed in the order of their entity keys
    (`inventory::gpu_facts`), dedicated VRAM
    (D3DKMT), the largest memory range of the allocated configuration (`CM_Get_First_Log_Conf`, `ResType_Mem` and
    `ResType_MemLarge`); Resizable BAR is `on` when that range covers the dedicated VRAM. `kind` (M2b.25) is
    `integrated` or `discrete`: from the `HybridIntegrated` / `HybridDiscrete` adapter-type flags on hybrid
    (switchable graphics) systems, otherwise from the segment groups (`KMTQAITYPE_GETSEGMENTGROUPSIZE`): a UMA
    adapter has no non-local budget (the DXGI rule for the non-local segment group). A desktop sets no hybrid flag
    (here 0x230B and 0x2303); the non-local budget is 0 on the integrated GPU and 45.6 GiB on the graphics card.
    `unknown` when neither query answers.
    `name` is the adapter name its driver registers (UIR-23). For the classifier (M6b,
    [analytics.md](analytics.md) §3.1): `gpu.<i>.{kind,dedicated_bytes,hags}`: `kind` as above, the exact dedicated
    segment size and `WDDM_2_7_CAPS` bit 1 (`on`, `off`).
  - `disk.count`, `disk.<i>.{model,class}` (M6b): the model text of each physical disk's entity key (never its
    serial number) and its class: `nvme` on the NVMe bus, else `ssd` or `hdd` from the seek penalty, `unknown`
    when that cannot be read (zero-access handles on `\\.\PhysicalDrive0` to `63`).
  - `disk.<i>.bus` (PG-03): the bus of the same device descriptor, by `perfy_win::storage::bus_name` (`nvme`,
    `sata`, `ata`, `raid`, `scsi`, `sas`, `usb`, `spaces`, `sd`, `mmc`, `virtual`, `file-backed`, `other`); `usb`
    names an external drive. The window does not show it yet.
  - `disk.<i>.{volumes,system}` (UI device names, `perfy/src/ui/device_names.rs`): `volumes` lists the drive
    letters of the volumes on disk `<i>` in letter order, space-separated (`C: E:`), absent when it has none; a
    spanned or striped volume is listed on every disk it spans. `system` is `yes` on the disk holding the Windows
    folder's volume (`GetSystemWindowsDirectoryW`), absent elsewhere. Source (`perfy_win::volume`):
    `GetLogicalDrives`; letters that `GetDriveTypeW` reports as fixed or removable and that are a volume mount point
    (`GetVolumeNameForVolumeMountPointW`, which leaves out `subst` drives; the volume GUID is dropped at once); then
    `\\.\X:` opened with zero access and `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` (0x560000, `FILE_ANY_ACCESS`) for
    the disk numbers, matched to the disk numbers of `disk.<i>`. No call after `GetDriveTypeW` reaches a network
    drive (`DRIVE_REMOTE` is left out first, BC-74); whether `GetDriveTypeW` itself opens the root of an unusual
    mapping (a `subst` of a UNC path) is not documented by Microsoft, and the service does not see per-logon
    mappings (R21-F02). A letter whose extents cannot be read is left out. A hung volume driver stack blocks the
    inventory thread, as the `\\.\PhysicalDriveN` probes on the same thread can (R21-F01, accepted); a service stop
    waits at most 5 s for it (`inventory::STOP_WAIT`), then leaves the thread to end with the process.
    Removable-drive letters enter the local inventory history, as `disk.count` and
    `disk.<i>.model` already do (R21-F03, accepted). Letters only: no volume label,
    serial number, GUID or mounted-folder path. Indexed keys, so their first appearance writes no change event
    ([storage.md](storage.md) §4 new-field rule).
  - `net.count`, `net.<i>.{entity,alias,kind,speed_max,error}` (UIR-23; item 419 for the last three): the present
    hardware interfaces of the `net` provider, one per GUID and per device (the other ports of one card are left out,
    R430-F02), in entity order: `entity` is `net/{guid}` (the join key
    of the `net` series), `alias` the user's name of the interface (escaped, at most 256 bytes), `kind` `wired`,
    `wifi` or `other` (§7), `speed_max` the highest speed the adapter's driver lists in its standardized
    `*SpeedDuplex` keyword, as `<n> Mbit/s` (absent when it lists none, and not read for Wi-Fi), and `error` when
    that list could not be read (`speed list not read: <stage>: <API> failed: <code>`, never a path or an id).
    Source of `speed_max` (Microsoft Learn, "Enumeration keywords", updated 2025-07-23, read 2026-11-23): the device
    INF "should list only the settings that the associated device supports"; the enumerated values 1 to 10 are 10
    Mbps half and full duplex (1, 2), 100 Mbps (3, 4), 1.0 Gbps (5, 6), 10, 20, 40 and 100 Gbps full duplex (7 to
    10), 0 is Auto Negotiation, and other speeds are given "directly in Mbps", at least 1 000. The values are the
    names under `<nnnn>\Ndi\Params\*SpeedDuplex\enum` of the class key
    `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}`; the driver key `<nnnn>` is
    found from the interface's `Control\Network\{4d36e972-...}\{guid}\Connection` value `PnPInstanceId` and that
    device's `Enum\<id>` value `Driver`, each checked before it names a key (the id: 1 to 200 printable characters, no
    empty segment, no backslash at either end; the driver key: the network class and 4 or 5 digits; otherwise `error`).
    Reads use `perfy_win::reg::hklm_strings` (`KEY_QUERY_VALUE`; the class and `Enum` keys grant read to Users and the
    connection key to Everyone, measured non-elevated 2026-11-23; *(not measured as the service)*, which already
    reads `Enum` keys for the EDID). The registry module
    reads named values only, so the values 1 to 10 and the IEEE 802.3 rates from 1 Gbit/s to 800 Gbit/s given
    directly (1 000, 2 500, 5 000, 10 000, 25 000, 40 000, 50 000, 100 000, 200 000, 400 000, 800 000) are looked for
    by name, at most 21 reads per adapter at each snapshot; a driver that lists another number is read without it.
    Not chosen: the miniport's own maximum (`OID_GEN_MAX_LINK_SPEED`), which user mode reaches only through
    `IOCTL_NDIS_QUERY_GLOBAL_STATS` on the adapter's device, documented as to be deprecated, and which would add a
    device control code to `perfy_win::device`'s allow-list. Measured here (2026-11-23, non-elevated): the Ethernet
    adapter's driver lists 0, 1, 2, 3, 4, 6 and 2500 (`2500 Mbit/s`), its link runs at 1 Gbit/s.
  - `net.<i>.{physical,description}` and `net.virtual_count` (item 430, HRS-4, DEC-248; R430-F01, F02, F05):
    `physical` is `yes` for an interface whose driver sets `HardwareInterface`
    (`MIB_IF_ROW2.InterfaceAndOperStatusFlags`) and whose device sits on a hardware bus, and `no` otherwise (the flag
    is the driver's own declaration, so it is not enough). The device is found as the speed list's is: the
    connection key's `PnPInstanceId` gives its instance id, of which only the enumerator is kept, and `PCI` and
    `USB` are the hardware buses (`ROOT`, `SWD` and `BTH` are software devices); an adapter whose device cannot be
    placed stays listed with `physical` = `no`. `description` is the driver's text (`MIB_IF_ROW2.Description`, at
    most 256 characters), written for a physical adapter only, with control characters removed, white space
    collapsed, escaped and cut to 96 bytes. One entry per device: a Wi-Fi card's extra NDIS ports carry the flag, have
    interface GUIDs of their own and share the card's driver key, whose `NetCfgInstanceId` is the primary port's
    GUID; the other ports are left out, so `net.count` counts adapters (measured here, 2026-11-24: five hardware
    rows, four of them the one Wi-Fi card, now two entries: the Ethernet adapter and the Wi-Fi card). The virtual
    interfaces are counted, never named, in `net.virtual_count`: the rows without the flag that are not a filter
    driver's binding (`FilterInterface`), whose device is present, one per GUID, without the loopback interface and
    without the software devices Windows creates (enumerator `SWD`: the WAN miniports, found by their enumerator,
    never by their text; 5 here, against 13 with them and 54 rows without the flag). A virtual adapter's
    description can name the software it belongs to (a VPN, for example). Measured (2026-11-24,
    `Get-NetAdapter -IncludeHidden` and the registry): the Ethernet and Wi-Fi adapters have the flag and sit on
    `PCI`; the Hyper-V, kernel-debug and host-only adapters sit on `ROOT`, the Bluetooth PAN on `BTH` and the WAN
    miniports on `SWD`, and none of them has the flag. `kind` stays `wired`, `wifi` or `other` (§7).
  - `platform.count` (at most 8), `platform.<i>.{role,id,rev,name}` (item 430, HRS-6): the present PCI devices of
    class `0x0600` (`host`, host bridge), `0x0601` (`isa`, ISA or LPC bridge) and `0x0C05` (`smbus`, SMBus
    controller), from the `PCI\VEN_vvvv&DEV_dddd&...&REV_rr` hardware IDs and the `CC_bbss` compatible IDs
    (`DEVPKEY_Device_HardwareIds`, `DEVPKEY_Device_CompatibleIds`, through `CM_Get_DevNode_PropertyW`, as the PCIe
    link properties are read; no privilege, no session, no access to the hardware itself). `id` is `VVVV:DDDD` and
    `rev` `0xRR` (upper-case hexadecimal; `rev` is left out when no ID has one), `name` the device description
    (`DEVPKEY_Device_DeviceDesc`, cleaned and cut to 96 bytes). Order: host, ISA, SMBus, then PCI location; a repeated
    role, ID and revision is listed once; the places are four host bridges, two ISA bridges and two SMBus
    controllers, so that the many host-bridge functions of a chipset do not push out the other two;
    `platform.more` is the number of distinct devices beyond the places, written only when it is not zero (R430-F08).
    `platform.error` when the device tree cannot be listed (no `count` then) or a device cannot be read (the others
    are listed). Read
    on a worker under a 5 s wait with a place of its own (`PLATFORM_READS`), as the battery reads are. Measured here
    (2026-11-24, non-elevated): four host bridges, one ISA bridge and one SMBus controller.
  - `usb.count` (at most 16), `usb.<i>.{id,name}` (item 430, HRS-7): the present USB devices of the makers of the
    checked list in `perfy_collect::inventory::devices::MAKERS`, as `VVVV:PPPP` (upper-case hexadecimal), once per ID,
    in ID order, only for devices that have a HID interface (R430-F03): `USB\Class_03` among the compatible IDs of the
    device's node or of one of its functions (`&MI_xx` nodes of a composite device share the ID; the entry takes the
    flag of any of them). Coolers and RGB controllers are HID devices; a phone (class 06 or vendor-specific), a flash
    drive (08) or a wireless adapter (E0, FF) of the same maker is not listed, and `usb.ids` names such products
    under ASUSTek (15 phones and tablets among 83 products) and Corsair (flash drives among 40). `usb.more` is the
    number of such devices beyond the first 16, written only when it is not zero (R430-F08). The IDs are parsed
    from the hardware IDs (`USB\VID_xxxx&PID_yyyy`), never from the instance ID
    (whose last part can be a serial number: such an ID does not parse), and no serial number string is read. `name`
    is `DEVPKEY_Device_BusReportedDeviceDesc` (the product string the device reports), else
    `DEVPKEY_Device_DeviceDesc`, cleaned and cut to 96 bytes; the name of a device of another maker is not read (only
    its hardware IDs are, to apply the list), and the name of a listed maker's device without a HID interface is
    read and dropped (R430-F09). The
    list holds the vendors confirmed in the public `usb.ids` file (<http://www.linux-usb.org/usb.ids>, "Version:
    2026.06.26", dated 2026-06-26 20:34:02, fetched 2026-11-24 with a generic User-Agent): Giga-Byte Technology
    (0414), ASUSTek Computer (0B05), Micro Star International (1462), Corsair (1B1C), NZXT (1E71), ASETEK (2433, the
    file names an NZXT liquid cooler under it), Cooler Master (2516) and Thermaltake (264A), and the RGB
    controllers of Integrated Technology Express (048D, products 5702 and 8297 only, the ones the file names board RGB
    controllers; the vendor also makes card readers and keyboard controllers, and 6008, "8291 RGB keyboard backlight
    controller", is a keyboard part). Lian Li, DeepCool, ARCTIC and EK are not
    named in the file and are not listed until it names them. `usb.error` when the device tree cannot be listed or a
    device cannot be read; `usb.count` is then written only for a listing that completed. Read on a worker under a 5 s
    wait with a place of its own (`USB_READS`). Measured here (2026-11-24, non-elevated): one cooler, listed by
    its reported product name.
  - `pagefile.{mode,config,files}`: `PagingFiles` (`automatic` for `?:\pagefile.sys`, `system managed` for zero
    sizes, `custom`, `none`) and `ExistingPageFiles`.
  - `wsl.config`: `sha256:<hex>` of `%USERPROFILE%\.wslconfig` (at most 1 MiB), `absent`, `too large`,
    `unreadable` (something is there but was not read), `not checked` (the bounded read did not happen: not done
    within 5 s, an earlier read still waiting, no read thread, or an open error that does not show a file there;
    BC-2840), or `no user profile` for a profile under the Windows folder (the service account). The signed-in user's
    agent reads the file every 10 min and its state replaces the service's (item 222, ipc.md §7.2). The service reads
    it at each snapshot only: the Advice refresh (LC-06) does not read it again (N3L-F07), and the Inputs paragraph
    says so.
  - `path.entries`, `path.writable`, `path.service_writable`, `path.missing`, `path.<nnn>.{dir,acl}`: each machine
    `Path` directory (expanded) checked with the vendor loader's admin-only policy (owner and every write entry SYSTEM,
    Administrators or TrustedInstaller): `admin-only`, `writable by non-admins: <trustee> (<mask>)`,
    `writable by service accounts only: <service SIDs>` (owner trusted and every other writer an administrator:
    informational, not advice D8), `missing` or `unreadable`; SIDs of local, domain or Entra ID accounts are written as
    "a local or domain account", other SIDs that may identify someone as "an account Perfy does not name" (item 447),
    user-profile folders as `X:\Users\<user>`. A `missing` entry also gets `path.<nnn>.parent`, its nearest existing
    parent folder (absent when no ancestor exists), and `path.<nnn>.parent_acl`, who may create a subfolder there
    (`secdesc::subfolders_only_by_admins`: add-subfolder, WRITE_DAC, WRITE_OWNER, GENERIC_ALL or GENERIC_WRITE on the
    folder itself, or an untrusted owner; no volume-root exception): `admin-only`, `creatable by non-admins: <trustee>
    (<mask>)`, `creatable by service accounts only: <service SIDs>`, `unreadable: <reason>` or `no existing parent
    folder` (M7a.13, DEC-85). On Windows 11 the `C:\` root grants Authenticated Users "create folders" (`(A;;LC;;;AU)`),
    so a missing folder directly or deeper under it is `creatable by non-admins: Authenticated Users (0x00000004)`; on
    Windows Server the same right goes to Users (`(A;CI;LC;;;BU)`). The admin-only check of an existing volume root
    counts only the rights that can replace an existing entry (delete child, WRITE_DAC, WRITE_OWNER, GENERIC_WRITE,
    GENERIC_ALL; DEC-188), so it passes both.
    An entry that may reach the network is never opened, nor are its parents (BC-74, `perfy_win::netpath`): a UNC
    path (`\\server\share`, `\\?\UNC\...`, `\\.\UNC\...`) or a drive that `GetDriveTypeW` reports as
    `DRIVE_REMOTE` gives `network path: not checked`; another DOS device path gives `device path: not checked`; a
    path without a drive (relative, rooted or drive-relative) gives `relative path: not checked`. The same check
    keeps a profile folder on the network from being read for `wsl.config` (`network path: not checked`).
  - Platform facts for the day-0 advice (M2b.20+, `perfy_collect::inventory::platform`; formats are the ones
    `perfy_analyze::advice` parses):
    - SMBIOS (`GetSystemFirmwareTable('RSMB')`, fields read by their DSP0134 offsets with bounded accessors; serial
      numbers, asset tags and the system UUID are never read): `bios.{vendor,version,date}` (type 0; the
      `mm/dd/yyyy` release date written as `yyyy-mm-dd`, any other form kept as is),
      `system.{manufacturer,product,sku}` (type 1 Manufacturer, Product Name and SKU Number, the SKU from SMBIOS
      2.4 and on a Dell system only, whose catalogue key it is, R14-F03; the OEM system keys of the platform facts,
      [advisor.md](advisor.md) §6.4; version, serial, UUID and family are not read),
      `board.{manufacturer,product}` (type 2), `cpu.name` (type 4 Processor Version of the first populated socket),
      `memory.slots` (type 17 count), `memory.count` (populated devices) and, per populated device in table order,
      `memory.<i>.{locator,bank,type,size,speed,configured_speed,configured_voltage,manufacturer,part_number}`
      (`DIMMA2`, `P0 CHANNEL A`, `DDR5`, `32 GiB`, `4800 MT/s`, `1100 mV`; extended size and speed fields
      honoured; unknown values (0, 0xFFFF) give no key), and per device, populated or not,
      `memory.slot.<j>.{locator,bank,populated}` (`yes` or `no`; advice D9 needs the channels of the empty
      sockets). `bank` is the Bank Locator string (offset 0x11), absent when the structure is shorter, its string
      number is 0 or beyond the string set, or the string is blank (M7a.14). A failing table read gives
      `smbios.error`.
    - `cpu.microcode`: `Update Revision` (REG_BINARY) of `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\0` as
      `0x` and eight upper-case hex digits. 4 bytes are the little-endian AMD patch level (`27 40 40 0B` here =
      `0x0B404027`); of 8 bytes the non-zero 32-bit half is used (Intel keeps it in the high half); any other
      length, two non-zero halves or 0 give `microcode.error`.
    - `cpu.pkgP.ccdC.l3_bytes` (X3D-PLACEMENT): the size in bytes of the largest unified level-3 cache that a
      logical processor of CCD `cpu/pkgP/ccdC` shares (`GetLogicalProcessorInformationEx` cache records, the CCD
      tree of §3.1); `100663296` (96 MiB) for CCD0 and `33554432` (32 MiB) for CCD1 here. The analysis takes
      the CCD with the strictly largest L3 as the V-Cache CCD, none on a part with one CCD or symmetric L3s. A
      failing topology read gives `l3.error`.
    - CPU identity and core groups (cpu-support.md §5.2, CS-A2; the contract read by the classifier, the advice and
      the window): `cpu.vendor` (CPUID vendor string as read, without NULs or surrounding blanks: `AuthenticAMD`,
      `GenuineIntel`), `cpu.family`, `cpu.model`, `cpu.stepping` (display values as `0x` and upper-case hex digits
      without padding: `0x1A`, `0x44`, `0x0` here; `0x6`, `0xB7`, `0x1` on an i9-13900K); per core group
      `cpu/pkgP/ccdC` of §3.2: `cpu.pkgP.ccdC.kind` (`ccd`: one die of several; `cores`: the only group of the
      package; `p_cores`: the highest EfficiencyClass of a hybrid partition; `e_cluster`: lower-class cores sharing
      one L2), `.efficiency_class`, `.cores`, `.lps` (decimal), `.l2_bytes` (decimal bytes: the shared L2 of an E-core
      cluster, else the L2 of the group's first core; absent when unknown or 0) and `.l3_bytes` (above); then
      `cpu.hybrid` and `cpu.smt` (`yes` or `no`: more than one EfficiencyClass; a core with two or more logical
      processors). Here: two groups of kind `ccd`, class 0, 8 cores and 16 logical processors each, L2 1048576,
      `cpu.hybrid` `no`, `cpu.smt` `yes`. Missing group facts (snapshots before CS-A2, a failed topology read) are a
      normal state; a missing `kind` reads as `ccd` on AMD and `cores` otherwise. The identity items are written
      even when the topology read fails.
    - `emi.unknown_channels` (CS-A3): the energy-meter channel names the power provider stores nothing for (§3.3),
      sorted and comma-separated, from the read-only metadata of every meter that opens; written only when there
      is one (none here).
    - `power.plan`, `power.plan_guid`: the active scheme (`PowerGetActiveScheme`) named `Balanced`, `High
      performance`, `Power saver`, `Ultimate Performance` or `AMD Ryzen Balanced` (GUID
      `9897998c-92de-4669-853f-b7cd3ecb2790` *(from community sources)*) with its GUID; any other scheme is
      `custom` without its GUID (a scheme created on the machine, such as a `powercfg -duplicatescheme` copy, has a
      random per-machine GUID). A failing call gives `power.error`.
    - Windows version (PG-02 item 1, `platform::os_version`): `os.build` = `<CurrentBuildNumber>.<UBR>` from
      `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`, with `RtlGetVersion`'s build when the registry's is
      missing, not a number or different (then without the UBR); `os.version` = `DisplayVersion`; `os.edition` =
      `EditionID`; never `ProductName`, which reads "Windows 10" on Windows 11. Escaped, at most 64 bytes; a value
      that cannot be read gives no fact. For example `26200.7462`, `25H2`, `Professional`. Each cumulative
      update changes the UBR, so `os.build` records one change event per update (an important change, the Windows
      build of the change events above).
    - Batteries, chassis and sleep (LAP-05, §18; `inventory::battery`, `platform::smbios_items`): `battery.count` (the
      system batteries with a tag, `BATTERY_SYSTEM_BATTERY`; `0` on a desktop; absent when the interfaces cannot be
      listed, or when an interface cannot be read and no system battery is, N4-W2C-04) and, per system battery in
      enumeration order, `battery.<i>.name` and `.maker` (the driver's `BatteryDeviceName` and
      `BatteryManufactureName`, escaped and cut to 64 bytes; never the unique ID, the serial number or the manufacture
      date), `.chemistry` (the four letters, trimmed: `LION`, `LiP`), `.kind` (`system` or `ups` for a short-term
      battery, `unreported` when the driver refused the battery's information, item 225), `.refused` (the driver's
      answer then), `.units` (`mWh` or `relative`) and `.design` (`56.0 Wh`; the number in relative units);
      `battery.source` while the power manager reports a system battery (`driver` when the battery driver gave a
      battery's information, `power manager` when it gave none: the window then still shows the battery); the battery
      reads run under the inventory's bounded wait (5 s) with one waiting place of their own, apart from the file
      reads' places (N4-W2C-02), and `battery.error` names a listing or interface that could not be read, `timed out`,
      or, while an earlier read that never returned holds the place, `an earlier battery read is still waiting` (no
      read is started then). Full-charge capacity and cycles are series of the
      `battery` source, not facts. `system.chassis`: the SMBIOS type 3 chassis type (byte 0x05 without the lock bit)
      by its DSP0134 name (`desktop`, `laptop`, `notebook`, `all_in_one`, `tablet`, `convertible`, `detachable`,
      `mini_pc`, else `type 0xNN`); no string of the type 3 structure is read (serial, asset tag). Components reads
      the common coded forms in words (`type 0x04` low-profile desktop, `0x06` mini-tower desktop, `0x07` tower
      desktop, `0x08` portable, `0x0B` hand-held, `0x0E` sub-notebook; item 456), and the shared laptop test
      counts the three portable codes as laptops; the stored values are unchanged, so no upgrade writes a chassis
      change. `system.lid` and
      `sleep.modern_standby` (`yes`, `no`): `SYSTEM_POWER_CAPABILITIES.LidPresent` and `AoAc` (PG-11; under `sleep`,
      not the volatile `power` family); `sleep.error` when the capabilities cannot be read. Here: `battery.count` 0,
      `system.chassis` `desktop`, `system.lid` `no`, `sleep.modern_standby` `no` (the machine profile's `[power]`).
      The first snapshot after the upgrade sets the baseline of `battery.count` without a change event: a key that
      no stored snapshot had is a fact a release starts to record, device counts included (perfy-store `new_key`,
      DEC-171, LV-02); 0.1.798 still wrote one (`absent` to `0`), which stays in the store.
    - AMD 3D V-Cache Performance Optimizer, through read-only SCM queries of the two names only (`perfy_win::scm`,
      `SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS`): `x3d.service` (state of the Win32 service `amd3dvcacheSvc`:
      `running`, `stopped`, ... or `absent`) with `x3d.service_start` (`automatic`, `manual`, `disabled`, ...), and
      `x3d.driver` (file version of the `amd3dvcache` driver image, read from the image's version resource with
      a bounded read of at most 16 MiB; `present` when it cannot be read; `absent`) with `x3d.driver_state`. For
      example `running`, `automatic`, `1.0.0.12`, `running`. A failing SCM query gives `x3d.error`.
    - OEM update tools (DEC-113, advice D10 in [advisor.md](advisor.md) §3), only on a Dell, HP or Lenovo system
      (`system.manufacturer` as `perfy_model::inventory::OemVendor` reads it; any other maker gets no key and
      nothing is looked for). Installed applications are never enumerated: each tool is looked for at the fixed
      path its vendor documents, under the two Program Files folders the registry names
      (`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion` `ProgramFilesDir` and `ProgramFilesDir (x86)`, local drive
      paths only, BC-74), and the value is the main executable's file version (bounded read of at most 64 MiB),
      `present` when the file has no readable version resource or is there but not read (a reparse point, a second
      link, another final path, too large, an open denied; R14-F01), or `absent`: `oemtool.dell.dcu`
      (`Dell\CommandUpdate\dcu-cli.exe`), `oemtool.hp.hpsa` (`HP\HP Support Framework\HPSF.exe` or the older
      `Hewlett-Packard\HP Support Framework\HPSF.exe`), `oemtool.lenovo.su` (`Lenovo\System Update\tvsu.exe`).
      A tool whose read did not happen (not done within 5 s, an earlier read still waiting, no read thread, or an
      open error that does not show a file there) gets no key, and `oemtool.error` names it with the reason
      (BC-2840).
      Lenovo Vantage is a Store application whose package queries are per user (they do not answer for
      `NT SERVICE\Perfy`), so one read-only SCM query of the service `VantageService` (Lenovo Vantage Service)
      gives `oemtool.lenovo.vantage`: the file version of the service image, `present`, or `absent`. HP Image
      Assistant runs from the folder it is extracted to and is not looked for. Failures give `oemtool.error`
      (Program Files folders unreadable, or a tool not checked) and `oemtool.service_error` (SCM query). Path sources,
      read 2026-10-06: the Dell Command | Update 5.x Reference Guide (`%Program Files (x86)%\Dell\CommandUpdate`,
      `dcu-cli.exe`); the Lenovo CDRT System Update FAQ (`C:\Program Files (x86)\Lenovo\System Update\tvsu.exe`) and
      Commercial Vantage FAQ (`Restart-Service -Name VantageService`); for HP Support Assistant only HP Support
      Community posts *(unverified: HP's support pages did not load)*. The other Program Files folder is checked as
      well.
    - `vbs.state`, `hvci.state`: the running state from the kernel's code-integrity options
      (`NtQuerySystemInformation` class 103 `SystemCodeIntegrityInformation`; no WMI in the collector, BC-28):
      `running` when Isolated User Mode, the VBS secure kernel, runs (`CODEINTEGRITY_OPTION_HVCI_IUM_ENABLED`) and
      when HVCI enforces kernel-mode code integrity (`HVCI_KMCI_ENABLED`), `audit` for HVCI in audit mode; otherwise
      `configured, not running` when the registry enables it (`DeviceGuard\EnableVirtualizationBasedSecurity`,
      `DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity\Enabled`; HVCI enables VBS too), `off`, or `not
      running` when the configuration is unreadable. Here options `0x0000F401`, both `running`, as
      `Win32_DeviceGuard` reports. A failing query gives `vbs.error`.
    - Facts of the agent (M4a): Game Mode is a per-user setting and BitLocker a shell property of the user
      session, so the collector writes `not_available.game_mode` and `not_available.bitlocker` (the reason as
      value), never a placeholder under `game_mode` or `bitlocker.` (advice D5 would read it as "off", D1 as a
      BitLocker state). The agent writes `game_mode` (`on`, `off`), `bitlocker.<drive letter>` and, since item 395,
      `game_bar` (`present`, `absent`, `unknown`: a package query of the user's, `GetPackagesByPackageFamily`, so the
      collector writes no key for it) ([advisor.md](advisor.md) §11). Its `.wslconfig` state replaces `wsl.config`
      and its connected displays the `display.*` family (above).
    - Measured here 2026-10-04 after M2b.26 (hw test): 99 items in 3.5 ms; BIOS 1.A50 dated 2025-02-14, microcode
      `0x0B404027`, 2 of 4 slots with 32 GiB DDR5 modules at 4800 MT/s and 1100 mV, the V-Cache
      service running (automatic) and driver 1.0.0.12 running, the graphics card
      `discrete` and the integrated GPU `integrated`.
  - Measured here 2026-10-04 (hw test): 61 items in 1.8-2.3 ms; two known monitors (the same model, 60 Hz, range
    limits 30-75 Hz without the "range limits only" flag, so no VRR range); the graphics card's BAR 16 GiB for 15.8 GiB
    of dedicated VRAM (Resizable BAR on) next to the integrated GPU (256 MiB); 2 of 15 PATH directories writable by
    non-admins (Authenticated Users, and a service SID with full control).

## 13. M0b probe protocol

Goal: a provider placement table based on evidence, before M2 hard-codes it (R7). Done on 2026-10-03 and 2026-10-04;
the runs and results are in [capabilities.md](../hardware/capabilities.md) §1-§3.

1. **Native probe as the user** (M0b.2): Claude runs the probe executable non-elevated. Every C-placed source of §2 is
   called once: PDH sets (`Processor Information`, `Memory`, `Paging File`, `GPU Engine`, `GPU Adapter Memory`,
   `GPU Process Memory`, `Energy Meter`, `PhysicalDisk`); EMI IOCTLs; D3DKMT enumeration, PnP key, performance data and
   statistics; NtQSI classes 2, 5, 80 and 88; `GetIfTable2` / `GetIfEntry2`; the WLAN opcodes; storage temperature, NVMe
   log, ATA statistics and `IOCTL_STORAGE_PREDICT_FAILURE`; SMBIOS; PCIe properties;
   `PowerRegisterForEffectivePowerModeNotifications`; the collector's mitigation policies. Output: one JSON result per
   probe (ok, error code, duration in ms), with no serial numbers.
2. **Probe as the real virtual account** (staged elevated batch M0b.5, after SG1): a temporary demand-start service
   `Perfy` (`NT SERVICE\Perfy`, SID type unrestricted, required privileges SeChangeNotifyPrivilege) runs the same probe
   from `C:\Program Files\Perfy\probe\` and writes JSON to `C:\ProgramData\Perfy\probe\` with a restricted ACL. Three
   runs: no extra group; + Performance Monitor Users (S-1-5-32-558); + Performance Log Users (S-1-5-32-559). Each run
   dumps the token's groups and privileges. The script then removes the service, the memberships and the folder.
   LOCAL SERVICE is not a valid stand-in: the Perflib ACL and `StartTrace` grant LocalService explicitly but not
   service SIDs.
3. **`rm_probe`** (same batch, as SYSTEM from the staging folder): SDK and DLL versions, export name, which
   `CPUParameters` fields return -1, the real PPT / TDC / EDC / cHTC limits, 60 s idle and 60 s under a 32-thread load
   at 1 Hz with `\Energy Meter(RAPL_Package0_PKG)\Power` logged to an invariant-culture CSV (RAPL / PPT ratio), driver
   pre-flight, service diff, COM security preset, mitigation compatibility (PROHIBIT_DYNAMIC_CODE, Win32k disable),
   write-restricted token.
4. **ADLX and ADL dump as the user** (M0b.6): per GPU, the ADLX `IsSupported` map and sampling-interval range, one
   sample, the supported ADL PMLog sensors, ADLX VRAM next to the D3DKMT segment size (MB vs MiB), catalog signatures.
5. **Results** (M0b.7): `docs/hardware/capabilities.md` (no serial numbers) with the Session 0 vs user matrix, the
   provider placement table that M2-M4 follow, the Ryzen Master fields, limits and RAPL / PPT ratio, ADLX / ADL support
   per GPU, and the allow-list entries (SDK files, driver); plus the scrubbed machine profile
   `%LOCALAPPDATA%\Perfy-dev\machine.toml` (format: `tests/machines/example-desktop.toml`) used by the `hw` test tier.

After M0b: a source that fails as the virtual account moves to the agent; any added service privilege needs an M0b
result and a gate note. Done when (V3): result JSONs for the user and for the virtual account in the three group
states, SDK side-effect records, capabilities.md, machine profile, SG1 report.

## 14. Collector runtime and threading

- Provider trait (`perfy-collect`): `describe()` (series descriptions), `cadence()` (period and lane),
  `sample(&mut self, &TickCtx, &mut FrameWriter)`, `on_event(&RuntimeEvent)`. Factories return `Unavailable{reason}`
  when a prerequisite is missing; the host then registers `perfy_collect::provider::Unstarted` for the source (no
  series, the factory's reason and detail at every call), so the source is listed in the `Status` reply as
  Unavailable with its reason instead of being missing (SIDE-01): `wlan` without a WLAN interface, `nvme` or `ata`
  without such a drive, `emi` without an energy meter, `presentmon` without the FrameTiming feature. `rmsdk` and
  `pawnio` are not listed when the service manager says that the broker service is not installed (BrokerNotRunning
  is a failure in the window's Sources table while the Broker feature is optional); when that query fails, both are
  listed (item 619). Errors are hand-written enums implementing `std::error::Error`.
- Replay (`--source replay:<trace>`, [../dev/testing.md](../dev/testing.md) §5): `perfy-replay::replay::ReplaySource`
  (M2a.R2) yields the frames of a trace in tick order and keeps a `ManualClock` at the replayed time, for tests
  that step through a trace without the runtime. The collector plays a trace through the production path with
  `perfy_collect::providers::replay` (M2a.41): `Replay::open` builds one provider per trace group whose period is
  in the group table (fast lane, source `replay-<group name>`, for example `replay-1s`); `describe()` returns the
  group's trace series that pass the metric catalogue check (`metrics::check`), the others are left out with a
  note; `sample()` takes the frame of its group at the context's tick from a shared `ReplayFeed` and writes its
  values, flags and process rows. Trace series ids are local to the trace: registration maps each series key to
  the store's id. Trace group ids are local too: a trace group plays in the collector group of its period, and
  `Replay::last_played` names the last frame played in a collector group across its trace groups (item 332: the
  console host ends the online classifier's input there). The feed reads only as far as the latest tick asked for
  and keeps at most 256 frames per group; a tick without a frame emits no frame; frames the lane skipped are
  dropped and counted. `drive_at_max_speed`
  moves a `ManualTicker` from one trace tick to the next once the lanes are idle, so a replay is deterministic:
  the same frames and process rows as the trace, no LATE flag, no skipped tick (test
  `replay_through_the_runtime_gives_back_the_trace`). During such a replay the writer thread runs its maintenance
  at start only (BC-2890): a pass on its 60 s wall-clock interval, as of the replay clock, sealed blocks and ran the
  daily job ahead of the label frames still queued, so a replay slowed by load stored fewer labels. A corrupt record
  ends the replay after the frames before it. The console host's side (clocks, data directory rule, stop at the end) is
  in [architecture.md](architecture.md) §5 (M2a.42); recording a run to a trace (`--record`, M2a.44), scrubbing it
  (M2a.45) and the committed end-to-end fixture (M2a.46) are in [../dev/testing.md](../dev/testing.md) §5.
- Threads (std only, no async runtime):

  | Thread | Role |
  |---|---|
  | SCM handler | only forwards control codes as runtime events; never blocks |
  | fast lane (1 Hz) | PDH, NtQSI 2 and 5, D3DKMT, `GetIfEntry2`, WLAN, CPU sets, self-cost, and the providers that write the agent's, the broker's and PresentMon's values |
  | slow lanes (one thread each) | NVMe and ATA health; disk fill level; EMI at 1 s (§3.3); the power state at 1 s and the battery at 5 s (§18); the thermal zones at 5 s (§19); the System log every 5 min (§20) |
  | inventory | the snapshots of §12, on a thread of its own (`perfy-inventory`), not a lane |
  | external sources | broker records, agent samples and PresentMon rows arrive QPC-stamped |
  | assembler | joins each tick with a 300 ms grace, sets LATE and STALE, feeds the live ring, analytics and the writer |
  | writer | owns the only SQLite write connection ([storage.md](storage.md) §6) |
  | maintenance | seal, compaction, rollups, retention in small transactions, on the writer thread between frames |
  | pipe servers | one accept thread per pipe, one thread per connection, at above-normal priority, bounded counts, overlapped I/O with timeouts |
  | query pool | 4 threads at above-normal priority (below normal starved under full load, STRESS-Q); a job whose caller timed out is dropped unrun; SQLite interrupt on timeout |

- Ticks are aligned to whole UTC seconds; missed ticks are skipped, never replayed.
- Budgets: fast-lane soft budget 20 ms (logged), hard limit 2 s; a slow lane's hard limit is twice its period, from 2 s
  to 60 s. On a hard timeout the watchdog marks the provider `Unavailable{Hung}`, abandons its thread and restarts the
  fast lane without it (3 restarts with backoff, then one per 10 min, BC-682).
  With more than 4 abandoned threads the collector exits, and the SCM failure actions restart it.
- `catch_unwind` wraps every provider call (`sample()`, `on_event()`, `describe()`; `Unavailable{Panicked}`, the
  provider is called again after a backoff of 1 s doubling to 30 s with a `Resume` and a new `describe()`, after 5
  restarts without a quiet 10 min once per 10 min, never given up for good (BC-682); AGENTS.md §15), every call into the
  host's frame sink (a panic there is a refused frame; after 10 in a row the sink is given up and the host exits, or
  stays up degraded after repeated exits, while the runtime offers it one frame per 10 min and takes it back when one is
  taken) and every Windows callback (a panic unwinding through an `extern "system"` callback aborts the process). The
  watchdog's hard limit applies to every provider call: `sample()` gets the lane's limit, `on_event()`, `describe()`
  and the restart call at least 10 s (device re-enumeration). A provider marked Hung comes back once its call
  returns: its old thread exits and it is restarted on a lane of its own after the restart backoff, at most 5 times
  (R28-F03); the host's exit counts only the threads still in their call.
- Late and stale data: a sample arriving after the grace is flagged LATE; a source silent for twice its cadence is
  flagged STALE. Design review A4 also flags samples read more than 250 ms off-tick as LATE.
- Plausibility (DEC-125): the assembler checks every value of every provider against its metric's plausible range
  ([metrics.md](metrics.md) §1, `metrics::plausibility`): a finite value outside it is kept and flagged IMPLAUSIBLE,
  a NaN or an infinity has no value and is flagged IMPLAUSIBLE. A failed read stays SOURCE_ERROR. Providers keep
  their sentinels absent ("0 = not reported") and clamp only the counter drift they know (CPU busy from timer-tick
  idle accounting, thread shares; GPU and disk utilisation inside the plausible range are clamped to 0-1, flagged
  CLAMPED beyond their 2 % and 1 % drift, R27-F02); everything else is passed as read.
  The trust boundaries follow the same rule (IMPL-BOUNDARY): the board, CPU and DIMM decoders of the broker's
  PawnIO helper, the Ryzen Master sample and the agent's NVML, ADL and cooler values pass every finite value as
  read; only bytes that carry no reading stay absent (an open Super I/O temperature input, -128 °C; an all-ones
  register or word; a cooler coolant byte pair that is not a temperature). Device detection still requires a
  first reading inside `perfy_model::board::range` (`board::plausible`). The collector's agent hub does the same
  since T5-F07: it keeps every finite agent value (NaN and infinities are counted as rejected), and the assembler
  flags those outside the catalogue's plausible range; `AgentMetric::range` and `CoolerMetric::range` are not
  applied. The agent's two derived GPU limits are the exception on the agent side: it sends them only within their
  bounds (#79, [ipc.md](ipc.md)).
- Live ring: 15 min, bounded per-subscriber queues ([ipc.md](ipc.md) §6.3).
- Lifecycle events `RuntimeEvent {Suspend, Resume, TimeStep, DeviceChange, ConfigChanged, Hold, Release}`:
  - Suspend: writer flush with acknowledgement.
  - Resume: gap event, RESET on the first deltas, provider re-initialisation (Ryzen Master, ADLX).
  - Hold and Release: the user's "stop recording" (#88, DEC-184); runtime commands, never delivered to a provider.
  - Sources: under the SCM, SERVICE_CONTROL_POWEREVENT, SESSIONCHANGE and PARAMCHANGE (`service::ACCEPTED`); in the
    console host, `PowerRegisterSuspendResumeNotification` and stdin test commands; in both, the lanes detect a clock
    step themselves (§15).
  - Sleep tests use Start → Power → Sleep, never `rundll32` (it hibernates
    when hibernation is enabled).
- Implementation (M2a.2-M2a.5, `perfy-collect` modules `groups`, `register`, `schedule`, `assembler`, `runtime`):
  - One sample group per cadence period, from an append-only table: 1 = 1 s, 2 = 30 s, 3 = 10 s, 4 = 1 min,
    5 = 5 min, 6 = 10 min, 7 = 1 h, 8 = 2 s, 9 = 5 s. A provider with another period is `Unavailable{NotSupported}`.
    The host registers groups and series through a `SeriesRegistrar` and receives frames through a `FrameSink`.
  - A frame closes when every live provider of its group reported this tick or a later one, or one period after
    the tick; later reports for that tick are dropped and counted. LATE = the call ended more than 300 ms after the
    tick, or started more than 250 ms after it (A4, M2a.11: a provider called after slow ones on the fast lane
    reads off-tick); a provider missing one tick leaves its series out, STALE is written from the second silent
    period on.
  - The slow-lane hard limit is twice the provider's period, between the 2 s fast limit and 60 s (twice the 30 s
    budget); the slow-lane soft budget is the period, at most 30 s and at least 20 ms. A 1 s provider on a slow
    lane (EMI) therefore shares group 1 with the fast lane, is LATE after 300 ms and hung after 2 s. The
    supervisor thread runs the assembler and the
    watchdog; lanes wait on the monotonic clock (`SystemTicker`) or a `ManualTicker` in tests.
  - Queue to the supervisor (BC-2944): the lanes' messages wait in a queue of at most 4 096
    (`RuntimeConfig::lane_queue`), more than 5 minutes of reports. The supervisor takes none while it is in
    the sink, which a store with a stalled disk holds it in; a lane that finds the queue full then waits for
    room, outside any provider call, so no hang is judged and the process does not grow. When the sink takes
    frames again, the queued reports become frames, the lanes sample their next tick, and the ticks in between
    are counted as skipped (`skipped_ticks`). The queue was unbounded before. Between two visits to the sink
    the supervisor takes one message and at most a queue's worth after it (`Supervisor::drain`), so what it
    holds outside the queue is bounded too, whatever the pace of the lanes: at most twice the queue and one
    report per lane are in flight while the sink takes nothing.
  - Waits (item 255): no thread of the runtime wakes up on a fixed time-out. A lane sleeps until its next tick
    is due (one sleep per tick; it woke every 100 ms before), and reads the clock again after at most 5 s
    (`SystemTicker::RECHECK`), which bounds how late a tick runs when time passed that the sleep did not count
    (a low-power state without a resume notification). The supervisor sleeps until a lane message, a wake-up (a
    lifecycle event queued, the stop requested: `EventLog::wake_supervisor`) or the first deadline of its own
    work: a frame to close one period after its tick, a call that reaches its hang limit, a lane restart whose
    backoff ends, and every 250 ms while it counts awake time for an assumed Resume; at most `idle_wait` (2 s).
    A lane that is in no call is looked at again one hang limit later, since a call started meanwhile cannot be
    a hang earlier. It looked every 20 ms before, and still does while it stops and with a clock that is moved
    from outside (`Ticker::real_time` false: tests, a replay at full speed). The tick instants, the hang limits
    and the stop bound are unchanged. Measured with 18 scripted providers on 8 lanes over 10 s: the supervisor
    1.1 wake-ups per second against 32.8, the lanes 5.6 sleeps per second together against 108.6
    (`RuntimeStats::supervisor_wakeups`, `SystemTicker::sleeps`).
  - Clock (M2a.10): `perfy_collect::schedule::QpcClock` reads the raw QPC and `GetSystemTimePreciseAsFileTime`
    (`perfy_win::clock`); the console host uses it.
  - Restart backoff (M2a.12, no design value): the fast lane restarts 1 s, 2 s, then 4 s (doubling, capped at
    30 s) after each abandonment, on the monotonic clock, and once per 10 min after 3 restarts; meanwhile its other
    providers turn STALE.
  - Stop (M2a.13): lanes still in a call 2 s after the stop request are abandoned (`abandoned_at_stop`, also
    counted in `abandoned_threads`), so a slow provider stuck below its 60 s hard limit does not hold the stop.
  - Failed start (BC-2917): when a lane or the supervisor thread cannot be spawned, `start_with` stops and joins
    the lanes it had already started (same stop flag, wake and 2 s limit as `stop()`) and returns the spawn's
    error; nothing is left sampling, and a lane abandoned after the limit is logged to the sink. A `RuntimeHandle`
    dropped without `stop()` stops and joins the same way, except while the thread panics (it only raises the stop flag,
    so a stalled store cannot keep the process from exiting).
  - Suspend and resume (M2a.14): `RuntimeEvents` (from `RuntimeHandle::events()`) sends events from any
    thread and wakes the lanes; `send_and_wait(Suspend, timeout)` returns once the pending frames are in the
    sink, `LifecycleRecord::Suspended` is recorded and `FrameSink::flush` returned (the acknowledgement). No tick
    runs from the Suspend to the Resume; on Resume the sink gets `LifecycleRecord::Resumed` (the gap), providers
    get `Resume` before their next tick, the lanes re-align to the next tick without counting the ticks of the
    sleep as skipped, and the hang count of calls in progress restarts. Without a Resume, one is assumed after
    60 s of awake time (counted in steps of at most 1 s, so the sleep does not count even if QPC runs through
    it). The writer's flush command and the store's event kinds for these records are the host's part: the
    console host's sink (M2a.31) stores `Suspended` and `Resumed` as `Suspend` and `Resume` events
    ([storage.md](storage.md) §5), committed with the flush that follows the Suspend and with the next stage
    row after the Resume.
  - Hold and release (#88 "stop recording", plan step S3 of
    [history-and-recording-plan-2026-11-08.md](review-notes/history-and-recording-plan-2026-11-08.md)):
    `send_and_wait(Hold, timeout)` returns once the pending frames are in the sink, `HoldRecord::Held{at}` is
    reported through `FrameSink::hold` and `FrameSink::flush` returned, as for a Suspend. While held, no provider
    is called (no `sample()`, `on_event()`, `description_changed()` or `describe()`; a lane in the middle of a
    tick calls no further provider once a Hold is queued), no frame reaches the sink (frames closed meanwhile are
    dropped and counted in `RuntimeStats::held_frames`), and there is no timeout. `Release`:
    `HoldRecord::Released{at, held_at}`, then every provider gets `Resume` before its next tick (deltas restart:
    no spike from a counter delta over the held time), the lanes re-align without counting the held ticks as
    skipped, and a `DeviceChange` or `ConfigChanged` seen while held is delivered after that `Resume` (once
    each). Hold and sleep are two switches, documented as a state table on `runtime::Gate`: a lane ticks only
    when neither is on; a Suspend or Resume while held keeps the lanes stopped and reaches no provider; a Release
    while suspended takes effect at the Resume (or the assumed one, which does not end a hold). The watchdog
    keeps running while held: a call hung across the Hold is abandoned as usual, and the fast lane's restart and
    the provider's revival start held, so they call nothing before the Release. `start_with(...,
    RuntimeOptions { held: true })` starts held (`Held` reported at start), so no provider is polled before the
    first Release. `RuntimeHandle::is_held` (and `RuntimeStats::held`, `holds`, `releases`) tell the host; the
    provider statuses keep their last value, and the host (plan step S6, `host.rs` `published`) reports every
    source as `Disabled{RecordingStopped}` meanwhile, in `Status` and on its status line. The host's sink only logs
    the hold records; the store event of a stop or start, with the caller's SID, comes from the settings control
    (`settings_control.rs`, [storage.md](storage.md) §4), which sends `Hold` and `Release` for the pipe's
    `SetRecording` ([ipc.md](ipc.md) §6.2-§6.3), and a host whose settings file says stopped starts held
    (`StartOptions.held`). The host's inventory thread (`perfy-collector` `runtime.rs` `gated_read`) reads
    nothing while recording is stopped (an empty stand-in snapshot, marked skipped, is not stored) and takes a
    snapshot at once when it restarts (S6-INFO I5). `HoldRecord` is a separate type
    from `LifecycleRecord` so that the hosts' exhaustive matches on the latter keep compiling.
  - Console-host power source (M2a.15): `perfy_win::suspend::SuspendResumeNotification` (no window,
    `DEVICE_NOTIFY_CALLBACK`, non-elevated; `PBT_APMSUSPEND` and `PBT_APMRESUMEAUTOMATIC` only) calls
    `send_and_wait(Suspend, 1.5 s)` and `send(Resume)`; the registration lives in the runtime handle
    (`keep_alive`) and is dropped first at stop.
  - Device and configuration changes (M2a.16): after delivering `DeviceChange` or `ConfigChanged`, a lane calls
    `describe()` again (a panic makes the provider `Unavailable{Panicked}` until its restart) and sends the result to
    the supervisor ahead of its next report. Series whose description is unchanged keep their id; new ones are
    registered through `FrameSink::register_series` (default: refused, the series is left out and logged), so
    registration stays on the host's single write owner and precedes the first frame holding the series;
    removed series are no longer written; a series id already written by another provider is not taken.
    Providers that became `Unavailable` are not re-created on a device change yet. Console-host source
    (M2a.17): `perfy_win::devnotify::DeviceInterfaceNotification` (`CM_Register_Notification`, no window,
    non-elevated) for the display-adapter, disk and network interface classes sends `DeviceChange` on every
    arrival and removal; the lanes re-describe once per wake-up however many changes are queued.
    One event per burst (item 265, S-F08): Windows notifies once per device interface, several times for one
    device and many times for a dock or a driver update, and each `DeviceChange` made every provider enumerate
    its devices again and read a disk that arrived, at once. `RuntimeEvents::send(DeviceChange)` now notes the
    notification in a burst (its first and last time on the monotonic clock), and the supervisor queues one
    `DeviceChange` for the lanes 2 s after the burst's last notification and at most 10 s after its first
    (`RuntimeConfig::device_settle_us`, `device_settle_max_us`; 0 queues each at once). It sleeps until the burst
    is due. A burst that ends while the runtime is held or suspended is queued like any other event and handled
    by the lanes' gate. `send_and_wait(DeviceChange)` waits for the events queued before it only.
  - Live ring (M3a.4): the console host's sink feeds it after the writer's queue when `--pipe` is given
    ([ipc.md](ipc.md) §6.5).
  - The service's SCM controls send the host the same commands as the console's (`perfy-collector` `service.rs`): a
    suspend waits for the sink's flush within 1.8 s (`SUSPEND_HOLD`).
- Self-cost series: CPU and memory of the collector. Its children (except PresentMon's CPU, `frame.capture.cpu`), the
  agent, the broker and the helpers have no self-cost series.
  - Implementation (M2b.12, `perfy_collect::providers::self_cost`, fast lane, 1 s): entity `sys`, source
    `collector` (the other processes get their own source names): `self.cpu.time` (delta, s, 1 µs: the increase of
    `QueryProcessCycleTime` over the TSC frequency, calibrated against QPC over the awake time since the provider
    started or last resumed, `perfy_collect::tsc`; RESET on the first tick, after resume, and at a tick whose
    interval spans a sleep without a Resume event, which also starts the calibration again: QPC counts a sleep, the
    TSC does not, LE-01), `self.mem.working_set` and `self.mem.private` (1 MiB), `self.handles`,
    `self.threads` (the thread count of the collector's own row in the process provider's class-5 snapshot of the
    same tick, §4.2, which runs before it on the fast lane; without that row for this tick, for example when the
    process provider is absent or its snapshot failed, `PssCaptureSnapshot` with `PSS_CAPTURE_THREADS`, this process
    only; item 259, P-F16: a reading costs a median 0.011 to 0.012 ms instead of 0.075 to 0.084 ms, three release
    runs of `slow_bench_self_cost_reading` on the development PC), and `self.relabel.busy`
    (delta, s, 1 µs: the busy time of the background relabel after a classifier upgrade, analytics.md §11.3, part of
    the CPU time; the wall time of its steps, an upper bound of its CPU time, at most 10 s per step so that a step
    that spans a sleep does not count the sleep; 0 when it does not run; N3R-F09), with the relabel's progress
    `self.relabel.done`, `self.relabel.pending`, `self.relabel.pause` and `self.relabel.time_left` (analytics.md
    §11.3, DEC-170). The frame-capture child's
    `frame.capture.cpu` uses the same calibration. One
    sample costs 0.07 ms (median of 50, debug build, measured 2026-10-04). I/O is not covered *(open)*.
- Logging: no per-tick logging; status-transition logs are rate-limited.

## 15. Time base and entity identity

- Stored time: i64 microseconds UTC of the scheduled tick, aligned to the group period. Rates come from PDH, QPC or the
  source's own clock (for example EMI AbsoluteTime), never from wall-clock deltas.
- Cross-process samples carry raw QPC values, which are consistent machine-wide; vendor timestamps (ADLX ms) are mapped
  to QPC at read time.
- Clock steps: a per-tick check |ΔUTC − ΔQPC| > 1 s raises `TimeStep` and re-aligns the grid. Timestamps stay strictly
  increasing per group: after a backward step, ticks are dropped until UTC passes
  the last stored timestamp; a forward step leaves a gap. M2a.33: a step detected by a lane is reported once to the
  sink as `LifecycleRecord::TimeStep { at, delta_us }`, from the first lane that sees it. Item 464 (2026-12-06):
  every lane that wakes after a step detects it, a revived provider's lane of its own included (it was a second
  fast lane, and the step was reported twice); another lane's report is the same step when the wall clock and QPC
  moved together since the step reported last (|ΔUTC − ΔQPC| ≤ 0.5 s, within the hour after it), and a new step,
  of any size, moves them apart (comparing step sizes would drop a second step of the same size). The console host
  stores it as a `TimeStep` event without a group, so `history` labels a gap it explains as a clock step
  ([storage.md](storage.md) §5). The service does not accept SERVICE_CONTROL_TIMECHANGE: the per-tick check covers it.
- Session = (boot time, service start).
- Time and locale are injected (`Clock`, `FormatProfile`); tests use a manual clock and never sleep. A change to or
  from daylight saving time does not affect the stored UTC times.
- Entity keys:

  | Kind | Key | Notes |
  |---|---|---|
  | System, memory | `sys`, `mem` | one each |
  | CPU | `cpu/pkgP[/ccdN[/coreN[/lpN]]]` | from topology |
  | GPU | `gpu/<PnP instance id>` | LUID only as a per-boot join key |
  | Disk | `disk/<model>/<serial>` | PDH disk numbers remapped when the instance set changes; without serial: `no-serial-<12 hex>` from the device instance key (§6.1) |
  | Network | `net/<InterfaceGuid>` | never ifIndex or PDH names |
  | Chips | `chip/<chip>[.<input>]` | one part: the chip, and for a chip with several inputs a dot and the input (`chip/nct6687d-r.temp3`, `chip/nct6687d-r.vin0`, `chip/nct6687d-r.fan1`, `chip/spd5118-51` and the AIO cooler's; fixed at M9.7) |

  Processes are not series: they are keyed by (PID, CreateTime) in the process tables.
- Series = UNIQUE(metric, entity, source), with unit, kind, value type, resolution and counter bits. The unit
  and the resolution of a stored series do not change: the store refuses a series that comes back with others
  (`CatalogueError::Conflict`). Metric names are append-only; the catalogue has an epoch that increases on
  additions ([storage.md](storage.md) §4). The names, their units and resolutions are listed in
  [metrics.md](metrics.md).

## 16. Status and reason codes

- `SourceStatus {Ok, Degraded, Unavailable, Disabled}` with a stable `u16` `ReasonCode` and a detail string. Status
  transitions are stored as events and served by `Status` and `doctor`, never per sample.
- `doctor` (M2b.13, `perfy-collector doctor --data-dir <dir>`, offline: reads the database read-only, no pipe):
  runs every native factory once without elevation and lists its status and series count; the store's schema check
  (read-only open), `PRAGMA quick_check`, file and WAL sizes and efficiency ([storage.md](storage.md) §9); the last
  inventory snapshot (displays, GPUs with Resizable BAR, pagefile, `.wslconfig`, PATH with the directories that are
  not admin-only); the collector's self-cost over the last hour (mean and p95 CPU ms/s against the V5 budget,
  latest working set, private bytes, handles, threads; item 530: the samples of a stored block that does not decode are
  left out and named in a "not read" line, and a latest value that such a block may hold reads "-"); the gaps of the 1 s
  timeline with their cause and the store events of the last 24 h. Item 557 (BC-977): a stored row of that timeline's
  series that does not decode (a rollup row, or a sealed block of a day without one), whose data the query returns as
  a gap, is not listed as a gap ("no data"): its time leaves the gaps no record explains, and a line "not read in the 1
  s timeline (stored data that does not decode): N" lists the spans, each with the row and its reason; the gaps a
  record explains (a sleep, a stop of recording) keep their time, and a piece of a gap left beside such a span that is
  no longer than the gap limit (1.5 sampling periods: on the 1 s tier, the last tick read before the block) is no gap
  either. Rows that the store's reads refuse (a blob over its
  kind's cap, one that does not decode; items 330 and 519, [storage.md](storage.md) §4): under the inventory, the newer
  rows the latest read refused and the rows of the whole table refused; under the events, those of the last 24 h (left
  out of the counts), apart from them the disk-full rows before the 24 h that the read looks up for an episode reaching
  into them, and those of the whole table; each with the newest one's reason and what is read without them. Problems
  (exit code 1): a source unavailable for a reason other than `NotPresent`, `NotSupported`, `DisabledByConfig`,
  `BuiltWithoutFeature` or `NeedsUserSession`; a store that does not open or fails `quick_check`; refused inventory or
  event rows (one line per table, counted by the read of every row); stored rows of the 1 s timeline in the last 24 h
  that do not decode (item 557); inventory `*.error` items; PATH directories
  writable by non-administrators (D8); mean CPU above 15 ms/s or private bytes of 100 MB or more; disk-full or
  quarantine events. Goldens: `crates/perfy-collector/tests/golden/doctor-report.txt` (fixture database, sizes and
  efficiency redacted) and `doctor-report-refused.txt` (the same with refused rows in both tables). The UI exe has no
  `doctor` command: its About page shows the live status over the pipe.
- Reason codes (numeric values assigned in `perfy-model` at M1a; append-only):

  | Code | Meaning |
  |---|---|
  | `NotPresent` | hardware or interface absent |
  | `NotSupported` | present but the metric is not supported |
  | `NeedsElevation` | requires admin rights |
  | `NeedsUserSession` | only readable in a user session (agent) |
  | `NoUserLoggedOn` | no interactive session |
  | `NoAgentInSession` | the active console session has no agent; only the collector derives it (its own count of the session's agents), so the same code received from a peer reads as `Transient` (item 648) |
  | `VendorRuntimeMissing` | vendor DLL or VC runtime not found in the expected place |
  | `VersionNotAllowListed` | vendor file version not on the allow-list |
  | `SignatureInvalid` | signature missing, invalid or wrong signer |
  | `HashNotAllowListed` | SHA-256 not on the allow-list |
  | `UnsafeDirectoryAcl` | a folder or file fails the owner, DACL or reparse checks |
  | `DriverNotRunning` | the Ryzen Master SDK driver is not running (DD1) |
  | `UnexpectedSideEffect` | vendor code created or changed a service |
  | `BrokerNotRunning` | broker absent or stopped; only the collector derives it (its own link, its own query of the service manager), so the same code received from a peer reads as `Transient` (item 648) |
  | `DisabledByConfig` | switched off in the configuration |
  | `BuiltWithoutFeature` | binary built without the feature (for example `rmsdk`) |
  | `OsBuildNotAllowed` | Windows build not on the allow-list for undocumented layouts |
  | `Hung` | provider exceeded its hard timeout |
  | `Panicked` | provider panicked |
  | `CrashLoop` | helper or agent failed repeatedly |
  | `Contended` | bus mutex unavailable or timed out |
  | `Transient` | temporary failure; retried |
  | `ExposedToNonAdmins` | the hardware driver (PawnIO, §10) opens for non-administrators |
  | `PartRestarting` | a part of the collector host (its runtime or its store) keeps failing; the host runs without it and retries it once the oldest of its recorded exits is an hour old (D30, DEC-136); only the collector derives it, so the same code received from a peer reads as `Transient` (item 648) |
  | `StopNotRecorded` (25) | the broker's safety stop (`UnexpectedSideEffect`) whose mark (`RmsdkDisabled`, `PawnioDisabled`) it could not write: held in the broker's memory and written again at every recheck; set by the collector from the broker's status code `CODE_MARK_NOT_WRITTEN` (OFF-EDGE, DEC-173; [ipc.md](ipc.md) §8) |
  | `RecordingStopped` (26) | the user stopped recording in Settings (#88, DEC-184): the collector holds its sources; only the collector derives it, so the same code received from a peer reads as `Transient` |

- Related signals that are not source reason codes: `ConfigError` (service status: invalid `config.toml`, defaults in
  use), `PawnIoExposedToNonAdmins` (the collector's warning text for the same condition as the reason code
  `ExposedToNonAdmins`, §10), `UnsafeDirectoryAcl` as a start-refusal event
  ([architecture.md](architecture.md) §4). The analytics label reasons are a separate `u8` set
  ([analytics.md](analytics.md) §11.1).

## 17. Derived: estimated whole-PC power (DEC-144, DEC-146)

Item 220 (DEC-199): without a power supply chosen in Settings, every estimate (the Now tile, Measurements, the
sessions' energy) assumes one and says so: a 750 W 80 PLUS Gold supply on a desktop; on a laptop (`system.lid` yes or
`battery.count` above 0) a 65 W laptop power adapter (`LAPTOP_ADAPTER_CURVE`, about 88 % from a quarter of its rating,
an assumption from the 87-88 % average external adapters must reach) with the laptop rest-of-PC allowance (4 W idle to
10 W under load, `power::LAPTOP`) instead of the desktop's 40-60 W. A chosen supply is a desktop's.

Perfy reads no wall power: the reference machine's power supply has no digital interface, and neither have most. The
window derives an estimate from series it already has; nothing new is collected, stored or sent over the pipe. Code:
`perfy_model::power` (the arithmetic) and `power_curves` (the data).

- **Inputs**: CPU power is `cpu.ppt` (Ryzen Master SDK) while it has a value, else `cpu.power.package` (energy
  meter), chosen per tick on Now (PPT is held for 2.5 periods, as every live value is; the live value and the
  15-minute ring use the same rule) and per column on History and Sessions; graphics cards are the `gpu.power.board`
  series (ADLX, NVML), one per card, leaving out a GPU the inventory lists as integrated (its power is part of the CPU
  package). A graphics card that has GPU series but no board power value (no agent, a vendor library missing) is a
  missing input. Several processor packages (#185, cpu-support.md §1.1): the CPU power is the first package's (by the
  rule above) plus every other package's `cpu.power.package`, per tick and per column; a package without a finite value
  is left out and the window names it ("the CPU power of processor 2 has no value"), and with no package's value the CPU
  power is missing as before. The CPU load of the allowance is the machine's: each package's `cpu.busy` weighted by its
  logical processors (DEC-190).
- **DC load** = CPU + every graphics card + the rest of the PC (board, memory, drives, fans and USB): an allowance
  of 40 W up to a load of 5 %, 60 W from 25 %, on the straight line between them, where the load is the higher of
  the CPU load and the busiest card's load; 60 W when a load is unknown [P] (DEC-145, `power::allowance_w`: no step,
  so a steady PC gives a steady estimate, and the same column means give the same allowance on Now, History and
  Sessions; to be calibrated once against a wall meter, DEC-144).
- **Wall power** = DC load / efficiency(DC load / rated power), linearly interpolated between the points of the
  power supply's curve; below the lowest point the lowest point's efficiency is used (a real unit is less efficient
  there, so the estimate is low, and the window says so when that held for most of the last 15 minutes); above the
  rated power the last point's.
- **Curves** (DEC-146): one generic 230 V EU curve per certification, 11 in all, and nothing per model (no model
  list, no measured points). The power supply is a user setting of the window (Settings, Power supply: rated power
  200 to 3 000 W and certification), never detected; not set, the estimate assumes the supply above (item 220).
  - 80 PLUS Bronze to Titanium: the 230 V EU internal requirement points (20, 50 and 100 % of the rated power; 10 %
    too for Titanium) *(unverified: written from memory of the programme's table)*. A real unit is usually above
    them, so the estimate is slightly high.
  - Cybenetics ETA Bronze to Diamond: the levels are defined by one average efficiency, not by points. Sourced
    (HWBusters, "The story behind Cybenetics", 230 V ETA requirements): Bronze 84 to under 87 %, Silver 87 to under 89
    %, Gold 89 to under 91 %, Platinum 91 to under 93 %, Titanium 93 to under 95 %, Diamond 95 % and over. The points
    are derived, not published, *unverified* and generic: (1) the shape is the 80 PLUS 230 V curve of the same name
    (Diamond: Titanium) with a 10 % point added where there is none, 4 points below the 20 % point as on the
    Titanium curve; (2) one offset moves the mean of the four points (10, 20, 50, 100 %, equal weights) to the middle
    of the band (Diamond: 95.5 %), giving 85.5, 88, 90, 92, 94 and 95.5 %; (3) the points are kept to a quarter of a
    point. The Cybenetics average weighs many load combinations, so the four-point mean is an approximation. A test
    pins the mean of each curve to its band.
  - The migration of the PWR-2 setting: an 80 PLUS tier choice keeps its tier and rated power; the model entry of
    PWR-2 is no longer read (#198) and opens as "Not set" with a note.
- **No guess**: a missing CPU or graphics card value, a negative or non-finite value, or one above 2 000 W gives no
  estimate, and the window names the input.
- **Energy** integrates wall power over the time it covers: per-second values on Now, column means of the stored
  inputs (`QuerySeriesCoverage`, protocol 6) on History and Sessions; a gap in an input the value came from adds
  nothing (a gap of the CPU series not used, PPT or the package power, does not count), a column covers at most
  the time its samples cover (sample count x period, so a partly filled minute or hour bucket counts its samples
  only, POWER-COVERAGE), and the covered time is shown beside the energy. A column at the edge of the range covers only
  its part inside it. The mean wall power of a range or a session is that energy over the covered time. Cost = energy
  (kWh) x the price per kWh the user set, in the user's own unit label.
- **Shown value on Now**: the mean of the per-second estimates of the last 5 s (DEC-145), with this second's
  estimate in the hover text.

## 18. Power source and battery (collector, LAP-01 to LAP-05)

Two read-only collector sources on documented Windows calls that need no privilege, and battery, chassis and sleep
facts in the inventory (laptop support at layer L0, compatibility.md CP.7; DEC-164 records the decisions taken).
This desktop has no battery: the battery paths are tested on fakes of Perfy's OS boundary (`ModeOs`, `BatteryOs`)
and on fixtures. On a tester's Intel laptop (2026-11-13, a script in the user's session, not the service) the power
manager's battery state and the driver's `BatteryInformation` answered as expected (item 225); whether the service
reads the capacities there is not confirmed (compatibility.md §3.5).

| Source | Module | Lane, period, group | Reads | Series (entity `sys`) |
|---|---|---|---|---|
| `power` | `perfy_collect::providers::power_mode` | its own slow lane, 1 s, group 1 (the EMI pattern) | the latest mode of one effective-power-mode registration kept for the provider's life (`perfy_win::power::ModeWatch`, version 2), `GetSystemPowerStatus` | `power.effective_mode`, `power.saver` |
| `battery` | `perfy_collect::providers::battery` | its own slow lane, 5 s, group 9 | each tick `GetSystemPowerStatus` and `CallNtPowerInformation(SystemBatteryState)`; the batteries' static information by IOCTL when due | `power.ac`, `battery.charge`, `battery.energy`, `battery.rate`, `battery.capacity.full`, `battery.capacity.design`, `battery.cycles` |

- Two sources (AGENTS.md §15, one failure, one source): a battery query blocks inside the battery driver at worst,
  which hangs only `battery` (its lane's watchdog gives the call up after 10 s, twice the period); the power mode
  keeps sampling. The power registration's first call reaches the power service (1.9 ms here), so it runs in the
  first `sample()` on its own lane under its watchdog (2 s), never in the factory; after a failure it is tried
  again every 60 ticks. The one-shot `effective_power_mode` (the probe's) is never called per tick: it leaks a
  slot per call by design.
- Both factories return `Ok` on every PC. Without a system battery, `battery` describes nothing and reports itself
  absent (`NotPresent`) at every tick, as `wi-fi` does without Wi-Fi; a desktop stores `power.effective_mode` and
  `power.saver` only.
- `power`: a mode is written as read (codes 0 to 6, `EFFECTIVE_POWER_MODE`; DEC-125 passes codes); before Windows'
  first callback the sample has no value and no flag; while the registration fails it is a source error, and the
  source status stays Ok as long as Energy saver reads (the `GpuTemperature` pattern: the registration's reason
  reaches the status only in a tick whose saver read fails too, N4-W2C-03). `power.saver` is `SystemStatusFlag` as
  read (1 while Energy saver is on; another value is flagged by the 0-1 range). Both reads failing make the tick
  `Transient` (Degraded).
- `battery`, presence: `BatteryPresent`, or a battery flag other than 128 (no system battery) and 255 (unknown).
  The series exist only while a system battery is present: `power.ac` and `battery.charge` always; `battery.energy`
  and `battery.rate` unless a system battery reports relative units (`BATTERY_CAPACITY_RELATIVE`); the two
  capacities (sums over the system batteries) when their static information was read in mWh; `battery.cycles` with
  exactly one system battery. A change of that set is described again before the next tick; the tick that sees it
  writes nothing.
- Static information (`IOCTL_BATTERY_QUERY_TAG`, wait 0 ms, and `IOCTL_BATTERY_QUERY_INFORMATION` for
  `BatteryInformation` only) is read in `sample()`, so every battery query runs under the lane's watchdog
  (N4-WIN-09): at the first tick with a battery, after `Resume` and `DeviceChange`, when the battery set changes
  (presence, or the composite `MaxCapacity`), every 120 ticks (10 min) and 12 ticks (1 min) after a read with an
  error, which keeps the information read before. Each read opens the interfaces again, so it reads each slot's
  tag again; a query that fails after the open is tried once on a new open (`read_reopening`: a battery swapped
  since the open has a new tag, and a query with the old one fails). A battery is counted when its interface gives
  a tag and `BATTERY_SYSTEM_BATTERY` is set; `BATTERY_IS_SHORT_TERM` makes it a UPS (same series: `power.ac` 0 then
  means the PC runs on its UPS; the window does not take a PC whose only battery is a UPS for a laptop, item 225).
  A battery without `BATTERY_SYSTEM_BATTERY` (a peripheral's HID battery) is neither counted nor listed.
- Per-field degradation (item 225, BC-2940): a `BatteryInformation` query the driver refuses (invalid function, not
  supported, invalid parameter, buffer too small or of an invalid size, or a reply of another layout:
  `perfy_win::battery::refused`) is not a read error. The battery is counted as unreported, no capacity and no
  cycle count is described while one is (a sum without it would be wrong), the static read is accepted and read
  again after 10 minutes, and every series of the power manager keeps its values; the inventory lists the battery
  with its names, `.kind` = `unreported` and the driver's answer. A refused string query costs only that name. A
  stale tag (ERROR_NO_SUCH_DEVICE), a missing file and the other errors are not refusals: the read opens the
  interface again once, then reports the error. Every battery query asks for its structure's exact size (BC-2939:
  the tag 4 bytes, `BATTERY_INFORMATION` 36, a string 256). The temperature, the estimated time, the granularity
  and `IOCTL_BATTERY_QUERY_STATUS` are not asked of the driver (LAP-T9: the dynamic values come from the power
  manager).
- Paths: the power manager (`SystemBatteryState`, `GetSystemPowerStatus`) gives the charge, energy, rate and AC
  line on every PC; the battery driver adds only the capacities and the cycle count. When no interface can be
  listed, opened or read, the series keep the power manager's values and the inventory's `battery.source` says
  `power manager`; the `battery` source's status has no detail for a tick that succeeds, so the path is named
  there, not in the status. The driver behaviours behind these rules (a Li-ion laptop, refused strings, a refused
  information with each refusal code, every sentinel, two batteries, a UPS beside a peripheral battery, a swapped
  and a removed battery, an interface that cannot be opened) are fixtures of driver replies in bytes
  (`providers/battery_fixtures.rs`), read through the real decoders, reads, provider and facts
  (`battery_behaviour_tests.rs`, golden `tests/golden/battery-behaviours.txt`), written by hand, not captured from
  a driver. When no static information can be read (the open refused, possibly for the
  service account), no capacity is described and the power manager's values are taken in mWh and mW: the
  composite state's `Rate` is documented in mW, its `RemainingCapacity` has no documented unit (mWh assumed; a
  battery in relative units would give relative numbers there, *unverified*, N4-W2C-05).
- Values (DEC-125): sentinels are absent without a flag: a charge of 255 %, an AC line status of 255, the remaining
  energy `BATTERY_UNKNOWN_CAPACITY`, the rate `BATTERY_UNKNOWN_RATE`, a design or full-charge capacity of 0
  (*inferred*: drivers report 0 when the firmware gives none) or `BATTERY_UNKNOWN_CAPACITY`, a cycle count of 0
  (documented: "If the battery does not support a cycle counter, this member is zero", `BATTERY_INFORMATION`,
  N4-W2C-11). A remaining energy of 0 while a battery is present is a drained battery, written as 0 J (N4-WIN-07).
  The rate is read as a signed LONG and signed by the flags (charging +, discharging without charging -, neither as
  read), because some batteries report only discharge rates (documented). Every other value is written as read;
  the catalogue's ranges flag the rest (charge 0-1, energy and capacities 0-10 kWh, rate ±10 kW, cycles 0-10^6).
  Units: mWh × 3.6 = J (the static capacities are documented in mWh, the composite's `RemainingCapacity` is assumed
  mWh), mW / 1000 = W (`Rate`, documented in mW).
- One failure, one value: a composite state that fails (its decoder refuses a BOOLEAN byte other than 0 or 1,
  conventions.md §2.4, N4-WIN-06) leaves the energy and the rate as source errors and keeps the AC line and the
  charge; a power status that fails keeps the composite's values and takes the AC line from it; both failing make
  the tick `Transient`.
- Inventory (LAP-05, §12): `battery.count`, `battery.<i>.{name,maker,chemistry,kind,units,design,refused}`,
  `battery.source`, `battery.error`,
  `system.chassis`, `system.lid`, `sleep.modern_standby`. The battery reads of a snapshot run on a worker under the
  inventory's bounded wait (5 s; `battery.error` = `timed out` beyond, and the snapshot completes) with one waiting
  place of their own: a read that never returns stops the later battery reads (`an earlier battery read is still
  waiting`), never the file reads, which keep their own places (N4-W2C-02, BC-2701). With an interface that cannot
  be read and no system battery read, `battery.count` is absent, not `0` (N4-W2C-04). Full-charge capacity and
  cycles are series, not facts: they change every few charges, and a fact would add a change event each time
  (LAP-T13).
- Read-only access and privacy: battery handles are opened `GENERIC_READ`; the two control codes are in the
  `device::ControlCode` allow-list and `IOCTL_BATTERY_SET_INFORMATION` (write access) is refused by test; a request
  names only `BatteryInformation`, `BatteryDeviceName` and `BatteryManufactureName`, never the unique ID, the serial
  number or the manufacture date; the driver's names are escaped and cut to 64 bytes. Perfy writes nothing to the
  battery or the embedded controller (DEC-107 unchanged): the queries are the battery driver's own read path (ACPI
  `_BIF`/`_BIX` through cmbatt, HID UPS through hidbatt, *inferred*).
- Not measured as the service account (`NT SERVICE\Perfy`): the battery device DACL (whether the service opens a
  battery, LAP-D10) and whether session 0 receives Game Mode as effective mode 5 (LAP-T16). The
  probe's power entries (LAP-07) measure both in the next staged virtual-account probe.
- Not done here (pending decisions): a battery card on Now (LAP-D2), the power-mode setting fact `power.mode`
  (LAP-D4), sampling during Modern Standby (LAP-D5), the classifier context (LAP-D6). Components has a Battery row
  (DEC-168), and the Advice reads these series and the shared laptop test ([advisor.md](advisor.md)).

## 19. ACPI thermal zones (collector, item 241)

The `pdh-tz` source (`providers::thermal_zone`) reads `\Thermal Zone Information(*)\High Precision Temperature`
(tenths of a kelvin, English counter path) every 5 s on a slow lane of its own, and writes one `board.temp.zone` series
per zone on `chip/acpitz:<zone path>` (lower case; the window names it `Thermal zone THM0`).

- What a zone measures is the firmware's choice and is not named: on a tester's Intel laptop (2026-11-13) `\_TZ.THM0`
  read 81.1 then 55.1 degrees C 10 s apart, so it follows a heat source near the CPU; other firmware reports the board
  or a constant. The series is never a CPU temperature (DEC-202).
- Values (DEC-125): 0 K or below is a zone without a temperature (absent, no flag); an item PDH marks invalid is a
  source error; other values are written as read, so the catalogue's range flags the implausible ones. A name met
  twice keeps its first item; at most 32 zones.
- A PC without a zone (the development PC: the collection answers `PDH_NO_DATA`) describes nothing and reports the
  source absent (`NotPresent`), as `battery` does on a desktop. A zone set that changes is described again.
- Window (DEC-202): Now shows the zones as rows of the Board card and History adds a "Thermal zones" default chart,
  only while no CPU temperature (`cpu.tctl`, `cpu.temp.ccd`, `cpu.temp.package`) is read; the picker lists them
  always. Components adds a note to the board's Hardware support while zones are read.
- `Thermal Zone Information` is a kernel-mode Perflib v2 counterset: reading it loads no provider DLL into the
  service (measured without instances, 2026-11-13). A refused read makes the source Unavailable (`NeedsElevation`).
- Known limits: two zones whose paths end in the same name (`\_TZ.THM0`, `\_SB.PCI0.THM0`) share their label;
  names that cannot be a key are left out without a status detail; the hang test blocks above PDH, so a
  `PdhCollectQueryData` that blocks inside pdh.dll is covered only by the lane watchdog, as for every PDH source.
- Not measured yet: the read as the service account (`NT SERVICE\Perfy`) on a laptop; the next release on the
  tester's laptop confirms it.

## 20. System log events (collector, G-01, item 409)

The `eventlog` source (`perfy-collector` `system_log.rs`, reader `perfy_win::systemlog`) reads seven events of the
Windows System log, identified by provider and event ID only (`perfy_model::syslog::SystemEvent`, stored codes 1-7):

| Code | Event | Provider name in the log | ID | Source checked (read 2026-11-22) |
|---|---|---|---|---|
| 1 | fatal hardware error | `Microsoft-Windows-WHEA-Logger` | 18 | WHEA-Logger manifest of Windows 11 (`wevtutil gp Microsoft-Windows-WHEA-Logger /ge /gm`): "A fatal hardware error has occurred. Reported by component: Processor Core"; provider name: Microsoft Learn, "Querying the System Event Log for Hardware Error Events" (2024-12-17) |
| 2 | corrected hardware error | `Microsoft-Windows-WHEA-Logger` | 19 | the same manifest: "A corrected hardware error has occurred. Reported by component: Processor Core" |
| 3 | corrected memory error | `Microsoft-Windows-WHEA-Logger` | 47 | the same manifest: "A corrected hardware error has occurred. Component: Memory" |
| 4 | unexpected restart | `Microsoft-Windows-Kernel-Power` | 41 | Microsoft Learn, "Event ID 41 The system has rebooted without cleanly shutting down first" (2026-02-12) |
| 5 | stop error | `Microsoft-Windows-WER-SystemErrorReporting` or `BugCheck` | 1001 | Microsoft Learn, "Troubleshoot stop errors: Best practices and dump configuration recommendations" (2026-02-12): "event ID 1001, Level: Error, and Source: BugCheck"; Windows 11 writes the provider name `Microsoft-Windows-WER-SystemErrorReporting`, whose display name is BugCheck (the publisher `BugCheck` has the same GUID; a filter on `BugCheck` found none of the development PC's 1001 events) |
| 6 | graphics driver reset | `Display` | 4101 | Microsoft Learn (archived TechNet), "Event ID 4101 — Display Driver Timeout Detection and Recovery" (updated 2007-12-11); the classic source `Display` is registered on Windows 11 (`wevtutil gp Display`) |
| 7 | low virtual memory warning | `Microsoft-Windows-Resource-Exhaustion-Detector` | 2004 | Microsoft Learn (archived), "Event ID 2004 — Resource Exhaustion Detector" (2010-02-02) |

The same IDs of other providers are other events (the development PC's System log holds IDs 18 and 19 of the
Windows Update client, Kernel-Boot, Wininit and TPM, and 2004 of the Setup provider), so a provider and an ID always
go together. WHEA-Logger 17 (a corrected error, usually of a PCI Express link) is not read (D-09).

- Read: `EvtQuery` on the System channel with an XPath filter on the seven provider and ID pairs, and for each event
  only four System properties rendered through a values context (provider name, event ID, record ID, time created);
  never the message text, the user SID, the computer name or the event data. Each rendered buffer is checked (four
  values of the expected types, a NUL-terminated provider name inside the buffer, at most 256 UTF-16 units); an event
  that does not render so is counted as malformed and left out.
- Position: a read resumes after the record ID it stopped at, by an `EvtSeek` past a bookmark built for that ID, so
  the event log service evaluates the filter only on the records written since. Measured on the development PC
  (System log of 48 MB, 89 716 records, debug build, 2026-11-22): a read after the newest record 0.7 ms, after a record
  9 000 records back 18 ms, the whole log 164 ms; the filtered first read of 30 days about 220 ms. The position (record
  ID and its time created) is kept in the store (`job_state` `system_log/record`, `system_log/record_time`), so a
  restart resumes there. Each poll reads the record at the position again: missing or with another time, the log was
  cleared or wrapped past it, and the read starts from the oldest record with a time condition, from the end of the
  covered time less 10 min. The first read ever covers the last 30 days, or the log's oldest record when it is younger.
- Period: 5 min (sample group 5) on a slow lane of its own; the source describes no series. The Advice reads these
  events per UTC day, and the stability watch and D15 over 14 and 30 days, so minutes of delay change no conclusion;
  after an unexpected restart the events are stored within 5 minutes of the collector's start. A poll costs the
  event log service about 1 to 20 ms; a shorter period would add nothing the Advice uses.
- Bounds: at most 2 048 events per poll and a 20 s budget per call (under the lane's 30 s soft budget and 60 s hard
  limit); a flood is read 2 048 events a poll from the position, the coverage ending at the last event read. The store
  keeps at most 100 events of one kind per UTC day (`MAX_PER_KIND_DAY`; a day at the cap reads "at least"). An event
  whose time is before 2000 or more than a day after the tick is refused as absurd.
- Store: each event once in `system_event` (time created, kind, record ID; storage-format.md §3), sent to the writer
  thread with `FrameSender::try_system_events` (never waiting for room in the queue; a batch the store does not take is
  kept and sent again at the next poll before any read), with the coverage `system_log/from` and `system_log/until`.
  The Advice reads the last 30 days per day and kind within the coverage (`StoreView::system_log`).
- Recording stopped (DEC-184, R412-F04): while recording is stopped the runtime calls no provider, so the log is not
  read; once recording is on again the next poll resumes after the stored position and stores the events written
  meanwhile, with their times. D15 and the stability watch count them, while the Timeline shows that time as not
  recorded (ui.md, "Recording stopped"). They are Windows' own records, which it kept during the stop, as the first
  read stores the 30 days before installation. A log cleared or overwritten during the stop keeps the coverage as it
  was, so D15 and the watch can count that unread time as read (R412-F01, open: how they should count the events read
  before a restarted coverage is undecided, R423-F01).
- Failures (AGENTS.md §15): access denied makes the source `Unavailable{NeedsElevation}`, an absent channel
  `Unavailable{NotPresent}`, a filter the service refuses `Unavailable{NotSupported}`; an unreachable event log service
  (RPC errors), a time-out or a store that does not take the batch is `Transient`. A hung call is the lane watchdog's
  (`Unavailable{Hung}` after 60 s). None stops the collector's start. Fault tests: `system_log_tests.rs` (each error,
  absurd and unrelated records, a flood, a cleared log, a store that refuses, a hang in the runtime next to a 1 s source
  whose samples reach the store meanwhile) and the reader's own (`perfy_win::systemlog`: malformed buffers, 20 000
  seeded cases, an absent channel, a refused query).
- Access as the service (`NT SERVICE\Perfy`): the System channel's access list (`wevtutil gl System`, `channelAccess`,
  development PC, 2026-11-22) is `O:BAG:SYD:(A;;0xf0007;;;SY)(A;;0x7;;;BA)(A;;0x3;;;BO)(A;;0x5;;;SO)(A;;0x1;;;IU)`
  `(A;;0x3;;;SU)(A;;0x1;;;S-1-5-3)(A;;0x2;;;S-1-5-33)(A;;0x1;;;S-1-5-32-573)`: SU, the SERVICE group (S-1-5-6) that
  every service's token holds, may read (0x1) and write (0x2). The service account therefore reads the log through
  that entry; run as a service, the source reads Ok (0.2.1039, item 409).
- Window: the Sources table names the source "Windows System log" (`perfy` `ui::source_names::EVENT_SOURCES`).
