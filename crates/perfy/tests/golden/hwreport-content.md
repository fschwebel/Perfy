# Perfy hardware report

Summary: 5 of the 9 components of this PC supported; partial: CPU, GPU, Memory, Battery. 18 sources listed, all ok except 1 with no device on this computer: nvml. With series but not in the status: analytics, wlan.

As of: 2026-10-31 (status read 2026-10-31T12:00:00Z; inventory taken 2026-10-31T11:00:00Z)

- Generated: 2026-10-31T12:00:00Z
- Perfy version: 0.1.0-test; service build 0.1.0+test, protocol 6, running for 2 h 0 min
- Windows: 10.0.26100
- Report: hardware, format 2
- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses, interface aliases)
- Not included: register snapshots of the board sensor chips (they need the hardware sensors service)

## Hardware support

Summary: 5 of the 9 components of this PC supported; partial: CPU, GPU, Memory, Battery.
- CPU: Partial (AMD Ryzen 9 9950X3D 16-Core Processor)
  - PPT, TDC, EDC, the HTC limit and core voltages: not read. Ryzen Master SDK delivers no reading.
- GPU: Partial (AMD Radeon RX 9070)
  - Memory controller load: not read. AMD GPU \(ADL\) delivers no reading.
- Memory: Partial (1 module, DDR5)
  - Memory use, commit and cache: not read. Memory counters delivers no reading.
- Board sensors: Supported (Micro-Star International Co., Ltd. MPG X870E CARBON WIFI \(MS-7E49\))
  - Input names: they follow the layout of MSI's 800-series boards, checked against HWiNFO on one of them.
  - Super I/O chip IDs the hardware sensors service read: at 0x2E 0xD802; at 0x4E no chip answered \(from the Application log\)
- Cooler: Supported (NZXT Kraken)
- Storage: Supported (WD\_BLACK SN850X 4000GB)
  - SATA health \(temperature and errors\): not known. This version of the service does not report SATA health \(SMART\).
- Network: Supported (Wired: Realtek PCIe 2.5GbE Family Controller; Wi-Fi: Intel\(R\) Wi-Fi 6E AX211 160MHz; 13 virtual adapters)
  - Wi-Fi signal: not known. This version of the service does not report Wi-Fi.
- Battery: Partial (DELL 7FDGH \(SMP\))
  - Design and full-charge capacity: not read. Battery delivers no reading.
  - Battery readings: not checked on a laptop yet; values may be wrong.
- Frame timing: Supported (PresentMon)

## Sources

- Service: running

| Source | Name | Status | Reads | Metrics |
|---|---|---|---|---|
| pdh-cpu | CPU counters | ok | 100 | cpu.busy (1), cpu.freq.actual (2) |
| pdh-mem | Memory counters | ok | 101 | none |
| emi | CPU energy meter | ok | 102 | cpu.power.package (1) |
| nt-proc | Process and scheduler counters | ok | 103 | proc.count (1), proc.threads (1) |
| pdh | GPU and disk counters | ok | 104 | disk.read.bytes (1), disk.write.bytes (1), gpu.util.3d (1) |
| d3dkmt | GPU kernel interface | ok | 105 | gpu.proc.first.local (1) |
| nvme | NVMe health | ok | 106 | disk.temp (1) |
| iphlp | Network adapters | ok | 107 | net.rx (1), net.tx (1) |
| agent | Perfy agent | ok | 109 | session.game\_mode (1) |
| kraken | AIO cooler | ok | 110 | cooler.temp.coolant (1) |
| adlx | AMD GPU \(ADLX\) | ok | 111 | gpu.power.board (1), gpu.temp (1) |
| adl | AMD GPU \(ADL\) | ok | 112 | none |
| nvml | NVIDIA GPU \(NVML\) | not used: no NVIDIA GPU | 113 | none |
| rmsdk | Ryzen Master SDK | ok | 114 | cpu.tctl (1) |
| pawnio | Board sensors \(PawnIO\) | ok | 115 | board.fan.speed (1), board.temp (1), board.voltage (1), cpu.tctl (1), cpu.temp.ccd (1), mem.dimm.temp (1) |
| presentmon | Frame timing \(PresentMon\) | ok | 116 | frame.fps (1) |
| battery | Battery | ok | 117 | battery.charge (1), power.ac (1) |
| wlan | Wi-Fi | not in the status | 0 | net.wifi.rssi (1) |

Reads: the number of samples the source has given since the service started. Metrics: the series the service's store holds for the source, devices seen earlier included; the number counts the devices or inputs.

Other sources, left out of the table because they read no hardware: collector (Perfy collector): ok, 108 reads, 1 metric; analytics (Workload classifier): not in the status, 0 reads, 2 metrics.

## Readings

The hardware sensors' readings over the last 10 minutes, as the window shows them: the last value, the lowest and the highest, and the number of samples. Only sensors are listed: no program, frame, load or traffic series.

| Series | Metric | Source | Last | Min | Max | Samples |
|---|---|---|---|---|---|---|
| CPU package 0: Package power | cpu.power.package | emi | 31.4 W | 31.4 W | 31.4 W | 1 |
| CPU package 0: Tctl, Board sensors \(PawnIO\) | cpu.tctl | pawnio | 52.5 °C | 40.0 °C | 61.0 °C | 3 |
| CPU package 0: Tctl, Ryzen Master SDK | cpu.tctl | rmsdk | 52.0 °C | 52.0 °C | 52.0 °C | 1 |
| CPU CCD 0: Temperature | cpu.temp.ccd | pawnio | 48.0 °C | 48.0 °C | 48.0 °C | 1 |
| AMD Radeon RX 9070: Board power | gpu.power.board | adlx | 18.0 W | 18.0 W | 18.0 W | 1 |
| AMD Radeon RX 9070: Edge temperature | gpu.temp | adlx | 44.0 °C | 44.0 °C | 44.0 °C | 1 |
| Board fan1 \(PUMP\_SYS1\): Speed | board.fan.speed | pawnio | 1180 rpm | 1180 rpm | 1180 rpm | 1 |
| Board temp4: Temperature | board.temp | pawnio | 35.0 °C | 35.0 °C | 35.0 °C | 1 |
| Board vin0 \(+12 V\): Voltage | board.voltage | pawnio | 1.104 V | 1.104 V | 1.104 V | 1 |
| DIMM 0x50: Temperature | mem.dimm.temp | pawnio | 41.5 °C | 41.5 °C | 41.5 °C | 1 |
| Kraken: Coolant | cooler.temp.coolant | kraken | 31.0 °C | 31.0 °C | 31.0 °C | 1 |
| WD\_BLACK SN850X 4000GB: Temperature | disk.temp | nvme | no sample | - | - | 0 |
| System: Battery charge | battery.charge | battery | 80 % | 80 % | 80 % | 1 |
| System: Power source | power.ac | battery | no sample | - | - | 0 |
| Network adapter 1: Wi-Fi signal | net.wifi.rssi | wlan | \-58 dBm | \-58 dBm | \-58 dBm | 1 |
| CPU core 0 thread 0: Clock | cpu.freq.actual | pdh-cpu | no sample | - | - | 0 |
| CPU core 0 thread 1: Clock | cpu.freq.actual | pdh-cpu | no sample | - | - | 0 |

## Vendor runtimes and drivers

The AMD runtimes, nvml.dll, PawnIO, the Ryzen Master SDK and PresentMon are checked by Perfy as the signed-in user, from their files, without loading them; the other lines come from the inventory.

- amdadlx64.dll: 2025.1022.1532.2001, an audited build
- nvml.dll: not installed \(no NVIDIA display driver\)
- PawnIO: PawnIOLib.dll 2.2.0.0, PawnIOUtil.exe 2.2.0.0
- PawnIO modules \(file, first 12 digits of the SHA-256\): AMDFamily17.bin 0a1b2c3d4e5f, LpcIO.bin 1a2b3c4d5e6f, SmbusPIIX4.bin 2a3b4c5d6e7f
- Ryzen Master SDK: Device.dll 3.1.1.5478, Platform.dll 3.1.1.5478, AMDRyzenMasterDriver.sys 3.2.0.0
- PresentMon: PresentMon-2.6.0-x64.exe no version resource
- BIOS: American Megatrends International, LLC. 1.A60 (2025-06-03)

## Inventory

Taken 2026-10-31T11:00:00Z; 50 facts listed. Left out, not hardware: battery (2), game (1), os (2), path (1), usb (1). Left out, the network adapters' interface identifiers: 1. Left out, descriptions of network adapters that are not hardware: 2.

### battery

- battery.count: 1
- battery.source: driver
- battery.0.name: DELL 7FDGH
- battery.0.maker: SMP
- battery.0.chemistry: Li-ion
- battery.0.kind: system
- battery.0.units: mWh
- battery.0.design: 52.0 Wh

### bios

- bios.date: 2025-06-03
- bios.vendor: American Megatrends International, LLC.
- bios.version: 1.A60

### board

- board.manufacturer: Micro-Star International Co., Ltd.
- board.product: MPG X870E CARBON WIFI \(MS-7E49\)

### cpu

- cpu.family: 0x1A
- cpu.model: 0x44
- cpu.name: AMD Ryzen 9 9950X3D 16-Core Processor
- cpu.vendor: AuthenticAMD

### disk

- disk.0.model: WD\_BLACK SN850X 4000GB
- disk.count: 1

### gpu

- gpu.0.device: 1002:7550
- gpu.0.kind: discrete
- gpu.0.name: AMD Radeon RX 9070

### memory

- memory.0.type: DDR5
- memory.count: 1

### net

- net.count: 5
- net.0.alias: \<interface-alias\>
- net.0.kind: wired
- net.0.physical: yes
- net.0.description: Realtek PCIe 2.5GbE Family Controller
- net.1.alias: \<interface-alias\>
- net.1.kind: wifi
- net.1.physical: yes
- net.1.description: Intel\(R\) Wi-Fi 6E AX211 160MHz
- net.2.kind: other
- net.2.physical: no
- net.virtual\_count: 13

### os

- os.build: 26100.4061
- os.edition: Professional
- os.version: 25H2

### platform

- platform.count: 2
- platform.0.role: host
- platform.0.id: 1022:14D8
- platform.0.rev: 0x00
- platform.0.name: AMD PCI Root Complex
- platform.1.role: smbus
- platform.1.id: 1022:790B

### sleep

- sleep.modern\_standby: no

### usb

- usb.count: 1
- usb.0.id: 1E71:2007
- usb.0.name: NZXT Kraken X73
