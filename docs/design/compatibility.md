# Hardware compatibility without owning the hardware

How Perfy grows from the development PC (an all-AMD desktop) to NVIDIA and Intel GPUs, Intel
CPUs, other AMD generations and other boards, when the developer cannot buy test hardware. Coverage comes in layers
(vendor-neutral first), and each layer has a way to be tested here: fakes at Perfy's own boundaries, fixtures from
public register dumps and user reports, short paid cloud sessions, and testers.

Status: plan of 2026-10-10 with what is built since; decisions C-D1 to C-D8 taken (section 8, DEC-122); phases CP.6
(NPUs) and CP.7 (laptops) added 2026-11-01, decision C-D9 open. Facts marked *(unverified)* below were not confirmed
at the source; checked against the code 2026-12-31 (0.3.485)

## 1. Constraints

- No hardware purchase. Tests that need a device run on rented machines, on testers' machines, or against fakes.
- The rules stay: read-only hardware access through allow-lists (DEC-107), vendor DLLs only through the verified
  loader (sensors.md §9), no network, no personal identifiers in captures, a licence-clean repository (AGENTS.md §7),
  a security gate before any new privileged code runs.
- A source Perfy cannot verify on real hardware ships as "untested": Components (Hardware support) shows the component
  as Partial with a line that says its readings are not checked, never as silently trusted.
- Every executable runs on any CPU that runs a supported Windows 11: the build targets x86-64-v2, never a higher
  level (DEC-195).

## 2. Priorities

Steam Hardware Survey, September 2026 (Windows): Intel CPUs 52.6 %, AMD 47.4 %; all 15 most common GPUs are NVIDIA
GeForce (RTX 5070, 5060, 5060 Ti, 4060, 3060, laptop RTX 4060/5060, GTX 1650). Order:

1. NVIDIA GeForce GPUs.
2. Intel CPUs (temperature, power, hybrid P/E cores) and the boards that carry them.
3. Board sensor chips of the four brands (Nuvoton NCT67xx/NCT668x, ITE IT86xx/IT879x), DIMM temperatures on Intel.
4. Other AMD generations (Zen 1-4), older Radeon.
5. Intel integrated and Arc GPUs.

## 3. Layers

| Layer | What | Works on | Needs |
|---|---|---|---|
| L0 Vendor-neutral | PDH GPU engines and memory, D3DKMT temperature (WDDM 2.4+), Windows energy meter (EMI: AMD and Intel RAPL, within about 0.1 % of the MSR *(likely)*), CPU sets with EfficiencyClass (P/E cores), SMBIOS, storage IOCTLs, the power state (effective power mode, Energy saver, AC line) and the battery class (charge, energy, rate, capacities, cycles; §3.5) | every vendor | nothing new |
| L1 Capability-driven | every source probes, then reports ok, degraded, unavailable or disabled with a reason; the Hardware support card shows each component as Supported, Partial or Not supported (ui.md §3.8.1); "not supported" is a normal state | every source | design rule, already the pattern |
| L2 Vendor libraries (agent, user level) | NVML for NVIDIA; Intel IGCL or Level Zero Sysman | NVIDIA, Intel GPUs | loader extension, licence decisions |
| L3 PawnIO modules (broker, SYSTEM) | IntelMSR (read_msr only), SmbusI801 (SPD5118 reads), AMDFamily17 for Zen 1-4, LpcIO for more Super I/O chips | Intel CPUs, Intel boards, other chips | DEC-107 allow-list entries, security gate |

Measured here: through D3DKMT, the AMD card gives a usable temperature, but fan, power, memory clock and PCIe read 0
or implausible values. Temperature is the only cross-vendor value worth showing; the rest comes from L2.

Built (0.3.485): L0 and L1; in L2, NVML (§3.1); in L3, the NCT6687D board chip, the SPD5118 DIMM sensors through
SmbusPIIX4, Tctl of AMD families 17h-1Ah and the CCD temperatures of family 1Ah models 40h-4Fh. The IntelMSR lane is
implemented, but its module is not shipped (§3.2). Not built: an Intel GPU library, SmbusI801, the other board chips.

### 3.1 NVIDIA (L2)

- NVML (`nvml.dll`, shipped with the driver in System32 for DCH drivers): temperature, power and energy, clocks, fan
  %, VRAM, utilisation including the memory controller, P-state, throttle reasons, PCIe generation, width and
  throughput. GeForce has "limited support": every call may return NOT_SUPPORTED. No read needs administrator rights
  per the documentation; use from Session 0 is not needed (the agent runs as the user).
- Hand-written declarations for 24 functions (`ffi::SYMBOLS`), resolved with GetProcAddress (versioned `_vN` symbols
  vary with the driver), loaded by full path through the verified loader. The `nvml-wrapper` crate is not usable (a
  proc-macro dependency, loading by bare name).
- NVAPI is skipped: no power reading, and hotspot/memory temperatures only through undocumented calls.
- The AI design (ai-inference.md) gains memory-controller use and PCIe traffic directly.
- Implemented (CP.1, 2026-10-10, [sensors.md](sensors.md) §5.7): crate `perfy-gpu-nvidia` (agent only, DEC-123),
  declarations written from the public documentation (C-D1), trust by signer and version range (C-D4), the agent's
  NVIDIA source merged with the AMD one, series of source `nvml`, a fake `nvml.dll` for the tests (M1) and
  `perfy-agent --probe-nvml <file>`. The M4 session of 2026-11-09 (a rented Tesla T4, driver 616.92,
  [sensors.md](sensors.md) §5.7) ran the probe as a standard user: every NVML field was read (fan: not supported, a
  passive card), and the version scheme, the signer and the link rule of the System32 file held. No GeForce card has
  been read yet, and Components still shows NVIDIA readings as not checked (`support::NVIDIA_READINGS_CHECKED`).
- For testers (HR-5, [sensors.md](sensors.md) §5.7): the "Vendor runtimes and drivers" lines of Components (under the GPU and BIOS and board, DEC-212) and
  the hardware report give the version of System32 `nvml.dll` as the window reads it, without loading it, so that an
  issue from an NVIDIA PC says which driver's runtime was there; "not installed" without an NVIDIA driver.

### 3.2 Intel CPUs (L0, L3)

- Power: EMI channels, parsed generically; a tester's Intel laptop (2026-11-11) confirmed the channels `_PKG`, `_PP0`,
  `_PP1` and `_DRAM` (cpu-support.md §4.1).
- Temperature: only through PawnIO IntelMSR. Perfy's allow-list (`pawnio_calls::IntelMsr`) permits `read_msr` on
  seven addresses only: `IA32_THERM_STATUS` 0x19C, `IA32_PACKAGE_THERM_STATUS` 0x1B1, `MSR_TEMPERATURE_TARGET` 0x1A2
  (TjMax), `IA32_PERF_STATUS` 0x198, and `MSR_RAPL_POWER_UNIT` 0x606, `MSR_PKG_POWER_LIMIT` 0x610 and
  `MSR_CORE_PERF_LIMIT_REASONS` 0x64F for the power limits and the throttle reasons. The module can also write six
  MSRs (power limits, OC mailbox); Perfy never calls that function. The call has no CPU argument: for the per-core
  registers the helper pins its thread to each core (`broker/intel_msr.rs`). The module has no pin and is not in the
  package before the CP.2 gate, so no Intel temperature is read yet.
- Hybrid cores: EfficiencyClass 1 for P-cores and 0 for E-cores; per-class frequency from PDH needs checking against a
  tester's report *(unverified)*.
- No route without a driver: ACPI thermal zones report board or static values, and which sensor a zone reads is the
  firmware's choice (on a tester's Intel laptop, 2026-11-13, `\_TZ.THM0` read 81.1 then 55.1 degrees C 10 s apart:
  it follows a heat source, not named; Perfy shows the zones under their own name while no CPU temperature is
  read, DEC-202); Intel Power Gadget is discontinued and Intel PCM needs its own driver.

### 3.3 Board sensor chips and DIMMs (L3)

- Detection is generic (ports 0x2E/0x4E, chip ID in 0x20/0x21, logical device 0x07, base in 0x60/0x61): already within
  DEC-107. The chip IDs found are logged and enter the hardware report (section 5). Registers are read only from the
  NCT6687D (chip ID 0xD5xx): one layout for MSI's 800-series boards and a generic one for the others (sensors.md
  §10.1). Each new chip family needs its register map and per-board scaling (voltage dividers, fan header names).
- Brands since 2020: ASUS NCT6798D, NCT6799D, NCT6701D plus the ASUS EC; MSI NCT6686D, NCT6687D(-R); Gigabyte IT8688E,
  IT8689E, IT8696E plus a second ITE chip at 0x4E (IT8792E, IT87952E); ASRock NCT6796D, NCT6799D, NCT6686D.
- No datasheet is public for these chips. Facts (chip IDs, register addresses, scaling ratios, header names) are
  restated in Perfy's own format with attribution; translating LibreHardwareMonitor's MPL-2.0 tables or the GPL Linux
  drivers is not allowed (DEC-04, licence-clean repository).
- Some boards need a write DEC-107 forbids: clearing the Nuvoton I/O-space lock (register 0x28 bit 4, NCT6791D to
  NCT6701D) or enabling a disabled monitor (register 0x30). Decision C-D3.
- DIMMs on Intel (CP.4, not built): SmbusI801 allows any address; Perfy's allow-list admits only SPD5118 temperature
  reads at 0x50-0x57. The firmware's SPD write protection blocks writes, not reads *(likely)*. DDR4 thermal sensors
  (0x18-0x1F, register 0x05) exist on few desktop modules.
- AMD Zen 1-4: AMDFamily17 covers families 17h-1Ah, and Perfy reads Tctl on all of them. The CCD temperatures are read
  only where their register offset was checked (family 1Ah models 40h-4Fh; cpu-support.md §3.2): a tester's report
  checks a layout (T8), then its offset goes into the allow-list.
- Board vendor utilities read the same chips and buses, and Perfy must coexist with each of them (bus mutexes,
  timeouts, reads at 1 Hz at most; sensors.md §10): MSI Center (tested: some contended
  cycles, no stall; capabilities.md), Gigabyte Control Center (untested), ASUS Armoury Crate (untested), ASRock
  Motherboard Utility (untested). Whether the untested ones take the same `Global\Access_*` mutexes is
  *(unverified)*. HWiNFO and AMD Software share the buses too (both tested).

### 3.4 Intel GPUs (L2, last)

- IGCL (`ControlLib.dll`, ships with the driver): temperature, energy, clocks, fans, throttle flags, each with a
  supported flag; Intel's own issues show B580 counters reading 0. Proprietary licence ("solely for use on Intel
  platforms"); bindings derived from its headers conflict with AGENTS.md §7. Decision C-D2.
- Level Zero Sysman (MIT): needs administrator rights for temperature and energy on Arc B580; counters often broken.
  Not suitable for a user-level agent.
- Today, by C-D2 (b): Intel GPUs on L0 only (PDH, D3DKMT temperature).

### 3.5 Laptops (L0)

- Implemented (LAP-01 to LAP-05, 2026-11-01, [sensors.md](sensors.md) §18): the `power` source (effective power mode,
  Energy saver) on every PC; the `battery` source (AC line, charge, remaining energy, charge or discharge rate,
  design and full-charge capacity, cycles) while a system battery or UPS is present; the inventory's battery,
  chassis, lid and Modern Standby facts. Documented calls without privilege, read-only (battery handles
  `GENERIC_READ`, two read-only control codes), no wire or store-format change (DEC-164).
- Tested here: this desktop has no battery (the `battery` source reports `NotPresent`; no lid, S3 without Modern
  Standby, chassis `desktop`, the machine profile's `[power]`); laptop behaviour runs on fakes of Perfy's OS
  boundary (`ModeOs`, `BatteryOs`) and fixtures, M1. A tester's Intel laptop (2026-11-11 and 2026-11-13, PROGRESS.md
  items 221 and 225): from the interactive session the power manager's battery state and the battery driver's
  information were read; the service's read of the capacities failed with 0.1.982 (error 0x6F8), and no later release
  was checked there. Not measured: the battery device's DACL for the service account, Game Mode as effective mode 5
  in session 0, the cost of battery queries on a laptop's embedded
  controller, and the collector during Modern Standby; also what the composite battery state reports for a battery
  in relative units (its capacities have no documented unit, N4-W2C-05) and whether `GetSystemPowerStatus`, which
  both sources call at every tick, can wait on a stuck battery driver (N4-W2C-12). Both are questions for the
  tester's laptop below: the time of that call, and the composite state next to each battery's units.
- Ships as untested until a tester's laptop (M7, C-D7): `perfy-probe`'s power entries (LAP-07), the console host for
  10 minutes on battery and 10 on AC, then the installed service; on a Modern Standby laptop also a `powercfg
  /sleepstudy` report before and after.
- The window and Advice on a laptop: Components has a Battery row (ui.md §3.8.1), the estimated power assumes a laptop
  power adapter (DEC-199), and the advice rules share one laptop test (cpu-support.md §1.2).
- Not done (pending decisions, DEC-164): laptops as a covered class (C-D9), a card of the power source and the battery
  on Now, the power-mode setting, sampling during Modern Standby, classifier context, and advice of its own for laptops.

## 4. Testing without the hardware

| Method | Tests | Where | Cost |
|---|---|---|---|
| M1 Fake at Perfy's boundary | a test-only fake DLL exporting the NVML symbols Perfy calls (or IGCL), with scripted values, NOT_SUPPORTED, versioned symbols missing; the existing fake PawnIO executor (`Exec`, `Locks` seams) with register-map fixtures per chip | this machine, every gate | none |
| M2 Register-map fixtures | per chip family: a register snapshot plus expected decoded values, from public dumps (LibreHardwareMonitor reports in its issues, coreboot `superiotool` dumps, `groeck/module-tests` as a format reference), scrubbed, facts restated | this machine | none |
| M3 Error paths of L0 | the Microsoft Basic Render Driver (always present, also on GPU-less VMs) exercises the D3DKMT filter and failures | this machine, any VM | none |
| M4 Cloud GPU session | AWS g4dn.xlarge, a whole Tesla T4, Windows Server, GRID or Gaming driver (WDDM): NVML temperature and power on real hardware, fan N/A (passive card); about USD 0.71/h *(likely)*; one scripted session of 1-2 h per milestone. Run 2026-11-09 on a rented desktop with a T4 instead, because AWS refused the GPU quota ([nvidia-t4.md](../dev/runs/nvidia-t4.md) §8): the NVML probe's report, the hardware report and an export of the GPU series | rented | about USD 2 per session |
| M5 vGPU session | Azure NVadsA10 v5 (partial A10): NVML returns NOT_SUPPORTED for sensors, utilisation only: tests the "not supported" paths | rented | about USD 0.73/h *(likely)* |
| M6 Intel bare metal | a rented Intel desktop-class server (for example Hetzner EX44, i5-13500, monthly, no minimum term *(unverified)*): IntelMSR, EMI, hybrid cores; its board likely has a server management chip, not a consumer Super I/O chip (ask for the board model first) | rented | about EUR 39 for one month *(unverified)* |
| M7 Testers | a hardware report command (section 5) run by friends or colleagues; each report becomes a fixture and a capability record | testers | none |

No virtual machine exposes CPU temperature, MSRs, Super I/O or SMBus: CPU and board sensors are tested through M1,
M2, M6 and M7 only. Intel Arc cannot be rented anywhere: M1 and M7 only.

Laptops (CP.7): M1, fakes of Perfy's OS boundary (`ModeOs`, `BatteryOs`) for a desktop, laptops discharging,
charging and full, batteries that appear and disappear, two batteries, a UPS, relative units, sentinels and garbage;
M7, a tester's laptop (the probe's JSON, the console host on battery and on AC, then the installed service), and on a
Modern Standby laptop a sleep study (`powercfg /sleepstudy`) before and after the collector runs. A rented machine
has no battery *(inferred)*; Hyper-V and Windows Sandbox pass a battery through only from a host that has one
*(unverified)*; the WDK's simulated battery needs test signing and a driver install, which Perfy's rules exclude.

## 5. Hardware report (for testers)

- `perfy report --hardware`: the inventory, every source's status, the sensors' readings of the last 10 minutes and
  the vendor library versions; redacted by default (no serial numbers, UUIDs, MAC addresses, user or computer names;
  LibreHardwareMonitor's report includes board serial numbers, Perfy's must not).
- Format 2 (HR-1, DEC-248; `crates/perfy/src/cli/hwreport.rs`): the title `# Perfy hardware report` and the header
  line `- Report: hardware, format 2`; a header with a summary, the times of the status and the inventory, the
  generation time (UTC), the Perfy version, the service's build, protocol and uptime, the Windows version, the
  redaction state and what is not included; then these sections, each written even when it
  could not be read, with a sentence that says so (item 451: also when the service cannot be reached, each part
  that needs it reading "Not read: the service is not reachable (...)", exit code 0; the window's Save writes
  the same text as Copy, connected or not):
  - Hardware support: the card's rows (ui.md §3.8.1). The Network row names the physical adapters by kind and
    description and counts the virtual ones (`Wired: <description>; Wi-Fi: <description>; 13 virtual adapters`),
    never an alias; it reads the aliases only for an inventory of a service that predates these facts. The "BIOS and
    board" row holds the Super I/O chip IDs the broker read (below).
  - Sources: a table of the sources that read hardware (status with its reason code, each of the agent's GPU sources
    with its own state and its own part of the agent's merged GPU status as the window shows them, ui.md §3.8.1; the
    reads since the service started, explained under the table; the metrics the store holds for the source with
    their count of devices or inputs; entity keys are not printed). A GPU library of a vendor that this computer has
    no GPU of reads `not used: no AMD GPU` or `not used: no NVIDIA GPU` (decided from the inventory's PCI vendor IDs,
    as the card asks a library only for a GPU of its vendor) and counts as a source with no device. The workload
    classifier (`analytics`) and the collector's own series (`collector`) are named in one line after the table,
    not as rows.
  - Readings (HRS-2): for each hardware sensor series, the label as the window shows it, the metric, the source, the
    last value with its unit as the window writes it (a decimal point, no digit grouping, ASCII spaces), the lowest
    and highest value and the number of samples over the last 10 minutes; a value that is not a number reads
    `invalid`, a series without a sample `no sample`. The series are chosen by an allow-list of metric names
    (`hwreadings::allowed`): CPU temperatures, Tctl, clocks, power, voltages and PPT, TDC and EDC with their limits;
    the graphics card's temperatures, clocks, power, voltage and fan; the board's temperatures, voltages and fans;
    DIMM and disk temperatures; the cooler's series; the battery's charge, energy, rate and capacities and the power
    source; the Wi-Fi signal. Nothing else is listed, and the renderer applies the list again: no per-program series
    (`proc.*`, `gpu.proc.*`), no frame, classifier, session or collector series, no load, and no disk or network
    traffic. A network adapter is `Network adapter N`, never its alias. The sensors of single cores and threads come
    last and the section stops at 380 rows with a sentence naming how many series it left out. The command reads
    the values over the UI pipe (`QuerySeries`, one column per second, as `perfy export`); the window's report reads
    its own 15-minute ring, with no request.
  - Vendor runtimes and drivers: the AMD runtimes and `nvml.dll`; the versions of PawnIO's library and utility (the
    `PawnioDir` value of `HKLM\SOFTWARE\Perfy`), the first 12 digits of the SHA-256 of each PawnIO module in the
    `pawnio` folder of Perfy's install folder, the Ryzen Master SDK's DLLs and driver (`RmsdkDir`), and PresentMon
    (HRS-8), all read from the files' bytes as the signed-in user without loading anything (`hwfiles.rs`: at most
    16 MiB per file); the V-Cache driver, the BIOS and the microcode.
  - Inventory: the facts of the hardware families and of the named keys of `net`, `battery`, `os`, `sleep`,
    `platform` and `usb` (below).

  The broker's chip IDs line (HRS-5, `hwchip.rs`): the newest Application-log event of the provider `PerfyBroker`
  with event ID 4 whose text is `pawnio: Super I/O chip IDs 0x2E=<v> 0x4E=<v>`, written by the broker service's
  process (the log service stamps each event with its writer's process ID, which the XPath filter and the service's
  own process ID from the service manager compare: the events carry no user SID, and any user may write to the
  Application log), and created since that process was created (the creation time comes from the process snapshot,
  which a user reads without opening the process; the filter bounds the log service's scan and the reader checks the
  event's time again), because Windows reuses process IDs and the log keeps the events of ended processes. The read
  has a 2 s budget (a spent budget reads nothing) and the whole read ends after 3 s even when the event log service
  stalls, as `not read`. The text is parsed strictly. The report prints the parsed IDs only, no time (the event's
  time is that of the broker's start or of a wake of the computer): `at 0x2E 0xD802; at 0x4E no chip answered (from
  the Application log)`, `not logged` when the running broker wrote none, and `not read (<why>)` when the service,
  the log or the text could not be read. An event of an earlier broker process is not read. Residual (TM-67, AR8):
  a writer that calls the event log service's RPC directly may choose the time of its event and pass the time check.
- Inventory scope (D-HR1, pending a decision; the recommended default is implemented behind one constant,
  `HARDWARE_ONLY`): the families `bios`, `board`, `cpu`, `disk`, `display`, `emi`, `gpu`, `memory`, `system` and
  `x3d`, `smbios.error`, `l3.error` and `microcode.error`, and the named keys of six families
  (`hwreport::KEYED_FAMILIES`; a key not named there is left out and counted, so a key that a later version adds
  never enters a report by being missing from a list of exclusions):
  - `net`: `count`, `error`, `virtual_count`, and per adapter `alias` (as `<interface-alias>`), `kind`, `speed_max`,
    `physical` and `description`; the description only of an adapter whose `physical` fact is `yes`, because the
    description of a virtual adapter can name the software it belongs to; never `entity`, the interface identifier;
  - `battery`: `count`, `source`, `error`, and per battery `name`, `maker`, `chemistry`, `kind`, `units`, `design`
    and `refused` (never a serial number, a unique ID or a manufacture date, which the collector does not read);
  - `os`: `build`, `version`, `edition` (never an owner, an organisation or a product key);
  - `sleep`: `modern_standby`, `error`;
  - `platform`: `count`, `more`, `error`, and per device `role`, `id`, `rev`, `name`;
  - `usb`: `count`, `more`, `error`, and per device `id` and `name` (never an instance ID, which can hold a serial
    number).
  The other families (`path.*`, `wsl.*`, `bitlocker.*`, the power plan, the page file, VBS and others) are counted
  per family and not listed.
- Not included in format 2: register snapshots (they need the broker). Format 1 (the first release of the report)
  held no readings, no versions of PawnIO, the Ryzen Master SDK or PresentMon, no chip IDs, and the `battery`, `os`,
  `sleep`, `platform` and `usb` families were left out; `perfy` writes only the format that `FORMAT` names.
- A received report becomes a fixture in four steps ([conventions.md](../dev/conventions.md#4-fixtures-captures-and-redaction)
  §4): `cargo xtask scrub --report <file>` refuses a file that is not a hardware report of format 1 or 2, that was
  written with `--no-redact`, or that holds a part its writer did not write (UTF-16 text, raw control or invisible
  characters, a second report), and replaces this machine's identifiers and, by their shape, the tester's; then
  `cargo xtask scrub --report --check <file>` writes nothing and names each line and class left; then the file is
  read for names typed as free text, which no pattern finds; then it is committed as a fixture (the folder is
  chosen with the first report that is committed).
- The tester sends the report by hand; Perfy sends nothing (no network). The Hardware support card of the window
  (ui.md §3.8.1, DEC-248) gives the same report without a terminal: "Copy the report" puts it on the clipboard
  (not above 60,000 characters, the issue text being limited to 65,536) and "Save the report" writes it to a new file in
  Documents, `perfy-hardware-report-<local date>-<hhmmss>.md`, both built by the same renderer from the answers the
  window holds, redaction on. The card never copies or saves the advice report (`perfy report`): it names the PC's
  programs, and its redaction does not cover them. "Open the issue form" (item 439) asks Windows to open the
  "Hardware support" form in the default browser: the window shows no link and Perfy itself makes no connection (the
  browser does), and `perfy report --hardware --out` prints the form's address after its "written to" line. The issue
  form `.github/ISSUE_TEMPLATE/hardware-support.yml` asks for the pasted report and for what is missing or wrong.
- Before installing on a machine nobody tested (a rented server, a tester's PC): `perfy-agent --preflight <new file>`
  from the extracted package (`msiexec /a`) writes, without changing anything, the Windows build and product type,
  the token's vendor-loader rule, Perfy's admin-only verdict on each folder the service and the vendor loader walk,
  and which GPU runtimes exist ([architecture.md](architecture.md) §6, item 166). A failing folder names the
  check that will refuse: the service's start, the data tree or a vendor library.
- Graphics and compute adapters (ADAPTER-DOCTOR, CP.6): the hardware report does not list them, so a tester also sends
  the output of `perfy-collector doctor --data-dir <dir>` (shipped in the MSI, run as the user). Its section
  "Graphics and compute adapters" has one line per D3DKMT adapter: the PCI vendor and device ids, the
  `D3DKMT_ADAPTERTYPE` bits with their names, Perfy's class and placement, the PCI base class, the device power state
  and the PDH engine type names of the adapter, with no LUID, no PnP instance part and no serial number. What to
  capture: on an NPU laptop (Intel Core Ultra or Ryzen AI), once idle and once with a model running on the NPU; on
  a hybrid laptop, once after 10 minutes idle on battery and once under a GPU load. It answers what this machine
  cannot: whether `D3DKMTEnumAdapters2` lists an NPU, which bits it sets, its PCI class and engine names, and
  whether the power state of a sleeping discrete GPU reads D3 (sensors.md §5.1).

## 6. Security and licences

- NVML loads in the agent (user level, not elevated) through the verified loader: full path, signer (NVIDIA), file
  version range; no hash pin, because the driver updates it (DEC-101 keeps hash pins for SYSTEM-side code only).
  Decision C-D4; it would apply to an Intel library too.
- Every new PawnIO module or call: an allow-list entry, a diff review and a gate (as SG5). New writes beyond DEC-107
  only by an explicit decision (C-D3).
- NVML's header carries an NVIDIA royalty-free licence that requires its disclaimer in documentation and code comments;
  hand-written declarations from the public documentation avoid copying the header. Decision C-D1.

## 7. Phases

| ID | Phase | Tested by | Ships as |
|---|---|---|---|
| CP.0 | L1 everywhere: the lines of unchecked readings, the hardware report (format 2: HR-1, DEC-248) and its scrubbing (HR-4); all done | M1, M3 | supported |
| CP.1 | NVIDIA through NVML: loader, 24 functions, mapping to the existing GPU series, AI memory-controller and PCIe (done) | M1 (every gate), M4 once (2026-11-09), M5 once (not run) | the T4 path read on real hardware (M4, 2026-11-09); GeForce untested until a tester's report (M7) |
| CP.2 | Intel CPU: EMI channel parsing, hybrid cores, IntelMSR read allow-list with per-core pinning (implemented; the IntelMSR module ships after its gate, [gate-checklists.md](../security/gate-checklists.md) §13) | M1, M2, M6 | untested until M6 or a tester |
| CP.3 | Board chips: Nuvoton NCT6798D/NCT6799D/NCT6701D/NCT6686D, ITE IT8688E/IT8689E/IT8696E and the second ITE chip, per-board tables for the most common boards per brand (not started; only the NCT6687D is read, §3.3) | M1, M2, M7 | per chip: untested until one tester report matches |
| CP.4 | DIMMs on Intel (SmbusI801 SPD5118) and Zen 1-4 SMN tables (Tctl is read; the rest is not started) | M1, M2, M7 | untested until a tester |
| CP.5 | Intel GPUs: L0 (done); IGCL only if C-D2 is revisited | M1, M7 | untested |
| CP.6 | NPUs and hybrid graphics (L0): compute-only (MCDM) adapters are never GPUs, except a PCI display controller with RenderSupported (NPU-EXCLUDE, sensors.md §5.1); NPU series and discrete-GPU sleep wait for decisions | M1 (fixture adapter lists, every gate), M7 | untested until a tester's capture from an NPU laptop and a hybrid laptop |
| CP.7 | Laptops (L0, §3.5): the power state and the battery class, the battery, chassis, lid and Modern Standby facts (sensors.md §18), the Battery row of Components; Now on a laptop, Modern Standby pacing, classifier context and advice of its own wait for decisions (DEC-164) | M1 (every gate), M7 | untested until a tester's laptop |

Each phase also updates the threat model, dependencies.md (if any crate is added: none expected), and sensors.md.

## 8. Decisions

| ID | Question | Options | Decision (DEC-122) |
|---|---|---|---|
| C-D1 | NVML declarations | (a) hand-written from the public documentation, the NVIDIA disclaimer in the docs; (b) generate from `nvml.h` (licence text in the repository) | (a) |
| C-D2 | Intel GPU library | (a) IGCL with independently written declarations, after a licence check; (b) L0 only (PDH, D3DKMT temperature); (c) Level Zero (needs admin on Arc) | (b) now, revisit (a) |
| C-D3 | Boards whose sensor chip is locked (ASUS NCT6791D-NCT6701D) | (a) show "locked by the board" and read nothing more; (b) allow the one unlock write per chip, as a DEC-107 amendment with a gate | (a) |
| C-D4 | Vendor DLL trust for user-level libraries | (a) signer + version range; (b) hash pins updated per driver release | (a) |
| C-D5 | Paid cloud sessions | (a) AWS g4dn about USD 2 per milestone; (b) none, testers only | (a), and no cost is incurred without the user's explicit approval of each session |
| C-D6 | Intel bare metal | (a) one month of a rented Intel server for CP.2; (b) testers only | (b) first; rented servers are planned where they test something testers cannot, each with its cost approved first |
| C-D7 | Testers | (a) a few known people with the hardware report; (b) public beta later | (a) |
| C-D8 | Order | as section 2; or Intel CPUs first (52.6 % of CPUs) | as section 2: NVIDIA first (the GPU carries most limiter decisions in games and AI) |
| C-D9 | Laptops as a covered platform class (LAP-D1; section 2 has no laptop priority, cpu-support.md §1 covers common Intel laptop processors only) | (a) L0 power and battery sources now (read-only, no privilege, no wire change), as CP.7; (b) after v1 and SG6; (c) not supported | open (recommended (a)); the sources of (a) are in the package since 0.1.798 (CP.7, DEC-164) |
