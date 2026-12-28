# Perfy hardware report

Summary: 7 of the 8 components of this PC supported; off: BIOS and board; not on this computer: Battery. 20 sources listed, 1 not ok: pawnio; 2 with no device on this computer: nvml, battery. With series but not in the status: only-in-catalogue.

As of: 2026-10-31 (status read 2026-10-31T12:00:00Z; inventory taken 2026-10-31T10:53:20Z)

- Generated: 2026-10-31T12:00:00Z
- Perfy version: 0.1.0-test; service build 0.1.0+test, protocol 6, running for 3 h 25 min
- Windows: 10.0.26100
- Report: hardware, format 2
- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses, interface aliases)
- Not included: register snapshots of the board sensor chips (they need the hardware sensors service)

## Hardware support

Summary: 7 of the 8 components of this PC supported; off: BIOS and board; not on this computer: Battery.
- CPU: Supported (AMD Ryzen 9 9950X3D 16-Core Processor)
  - CCD temperatures: not read while PawnIO is off.
- GPU: Supported (AMD Radeon RX 9070)
- Memory: Supported (2 modules, DDR5)
  - DIMM temperatures: not read while PawnIO is off.
- BIOS and board: Off (Micro-Star International Co., Ltd. MPG X870E CARBON WIFI \(MS-7E49\))
  - Temperatures, voltages and fans: off. Perfy turned PawnIO off as a precaution; About, Sources says why and how to turn it back on.
  - Super I/O chip IDs the hardware sensors service read: not checked
- Cooling: Supported (NZXT Kraken)
- Storage: Supported (WD\_BLACK SN850X 4000GB, WDC WD80EAAZ-00BXBB0)
- Network: Supported (\<interface-alias\>)
  - Wi-Fi signal: not known. This version of the service does not report Wi-Fi.
- Battery: None
  - This computer has no battery.
- Frame timing: Supported (PresentMon)

## Sources

- Service: running

| Source | Name | Status | Reads | Metrics |
|---|---|---|---|---|
| pdh-cpu | CPU counters | ok | 12000 | cpu.busy (2) |
| pdh-mem | Memory counters | ok | 12001 | mem.used (1) |
| emi | CPU energy meter | ok | 12002 | cpu.power.package (1) |
| nt-proc | Process and scheduler counters | ok | 12003 | proc.count (1) |
| pdh | GPU and disk counters | ok | 12004 | disk.read.bytes (2), gpu.util.3d (1) |
| d3dkmt | GPU kernel interface | ok | 12005 | gpu.vram.dedicated (1) |
| nvme | NVMe health | ok | 12006 | disk.temp (1) |
| ata | SATA health \(SMART\) | ok | 12007 | disk.temp (1) |
| volume | Drive space | ok | 12008 | disk.free (1) |
| iphlp | Network adapters | ok | 12009 | net.rx (1) |
| agent | Perfy agent | ok | 12011 | agent.cpu.time (1) |
| kraken | AIO cooler | ok | 12012 | cooler.temp.coolant (1) |
| adlx | AMD GPU \(ADLX\) | ok | 12013 | gpu.temp (1) |
| adl | AMD GPU \(ADL\) | ok | 12014 | gpu.util.memory (1) |
| rmsdk | Ryzen Master SDK | ok | 12015 | cpu.ppt (1), cpu.tctl (1) |
| pawnio | Board sensors \(PawnIO\) | off: drivers or services changed while it started; turned off as a precaution \(UnexpectedSideEffect: 1 side effect\(s\): service P9RdrService\_x changed type\) (code 13) | 12016 | board.fan.speed (1), board.temp (1), cpu.tctl (1), cpu.temp.ccd (1), mem.dimm.temp (1) |
| presentmon | Frame timing \(PresentMon\) | ok | 12017 | frame.fps (1) |
| nvml | NVIDIA GPU \(NVML\) | not used: no NVIDIA GPU | 0 | none |
| battery | Battery | unavailable: the device or data source is not present (code 1) | 0 | none |
| only-in-catalogue | only-in-catalogue | not in the status | 0 | cpu.c\_state.residency (1) |

Reads: the number of samples the source has given since the service started. Metrics: the series the service's store holds for the source, devices seen earlier included; the number counts the devices or inputs.

Other sources, left out of the table because they read no hardware: collector (Perfy collector): ok, 12010 reads, 1 metric.

## Readings

Not read: they were not collected.

## Vendor runtimes and drivers

The AMD runtimes, nvml.dll, PawnIO, the Ryzen Master SDK and PresentMon are checked by Perfy as the signed-in user, from their files, without loading them; the other lines come from the inventory.

- amdadlx64.dll: 2025.1022.1532.2001, an audited build
- atiadlxx.dll: 32.0.22029.1019, an audited build
- nvml.dll: not installed \(no NVIDIA display driver\)
- PawnIO, its modules, the Ryzen Master SDK and PresentMon: not checked
- AMD 3D V-Cache driver: 1.0.0.12 (running)
- BIOS: American Megatrends International, LLC. 1.A60 (2025-06-03)
- CPU microcode: 0xB404027

## Inventory

Taken 2026-10-31T10:53:20Z; 28 facts listed. Left out, not hardware: bitlocker (1), path (2), wsl (1). Left out, the network adapters' interface identifiers: 1.

### bios

- bios.date: 2025-06-03
- bios.vendor: American Megatrends International, LLC.
- bios.version: 1.A60

### board

- board.manufacturer: Micro-Star International Co., Ltd.
- board.product: MPG X870E CARBON WIFI \(MS-7E49\)

### cpu

- cpu.family: 0x1A
- cpu.microcode: 0xB404027
- cpu.model: 0x44
- cpu.name: AMD Ryzen 9 9950X3D 16-Core Processor
- cpu.vendor: AuthenticAMD

### disk

- disk.0.model: WD\_BLACK SN850X 4000GB
- disk.1.model: WDC WD80EAAZ-00BXBB0
- disk.count: 2

### display

- display.0.name: Monitor of \<email\>

### gpu

- gpu.0.device: 1002:7550
- gpu.0.kind: discrete
- gpu.0.name: AMD Radeon RX 9070
- gpu.1.device: 1002:13C0
- gpu.1.kind: integrated
- gpu.1.name: AMD Radeon\(TM\) Graphics

### memory

- memory.0.type: DDR5
- memory.1.type: DDR5
- memory.count: 2

### net

- net.0.alias: \<interface-alias\>
- net.1.alias: \<interface-alias\>
- net.count: 2

### x3d

- x3d.driver: 1.0.0.12
- x3d.driver\_state: running
