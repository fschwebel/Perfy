# Perfy report

Summary: 2 items to act on (0 alerts): BUILD.cpu, AI.membw. First: BUILD.cpu All-core CPU-bound builds. Workloads with data: BUILD (evidence minimum met), AI (early signals).

As of: 2026-10-11 (data window 2026-09-11T12:00:00Z to 2026-10-11T12:00:00Z UTC)

- Generated: 2026-10-11T12:05:00Z
- Perfy version: <version>; classifier version: 12
- Inventory: no snapshot
- Coverage: labels over the last 30 days: 3360 labelled active seconds on 6 days, 13 sessions, 16 episodes
- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses, interface aliases)
- Order: alerts, advice (free fixes first), watches, passed checks; per workload by cost class, then score

## Day-0 checks

### D4 Commit pressure

- State: ok \(Info, cost free, confidence high\)
- Finding: Commit was at 90 % of its limit or more for 0 s; the rule needs 60 s. Confidence high: the commit charge and the available memory are read from Windows every second.
- Evidence:
  - telemetry mem.commit: typical peak \(second-highest of 6 daily peaks\) 59.8 GiB of a 88.0 GiB limit \(68.0 %\); 0 s at 90 % or more, 2026-10-04T12:00:00Z to 2026-10-09T14:01:59Z
  - telemetry mem.available: minimum 35.8 GiB of 64.0 GiB RAM; 0 s below 10 % of RAM

### D6 SMR hard disk and SATA link

- State: ok \(Info, cost free, confidence high\)
- Finding: No known SMR hard disk and no SATA link CRC error. Confidence high: the link error counts are read from the drives, and the recording technology of each model from the facts file.

### D1 BIOS update

- State: insufficient evidence \(Info, cost free\)
- Finding: The BIOS and microcode cannot be compared with known releases.
- Missing inputs:
  - inventory bios.date
  - inventory board.product
  - inventory cpu.microcode

### D2 Memory profile

- State: insufficient evidence \(Info, cost free\)
- Finding: No memory module is in the inventory.
- Missing inputs:
  - inventory memory.\<i\>.part\_number
  - inventory memory.\<i\>.configured\_speed

### D3 Resizable BAR

- State: insufficient evidence \(Info, cost free\)
- Finding: No GPU is in the inventory.
- Missing inputs:
  - inventory gpu.\<i\>.bar\_max
  - inventory gpu.\<i\>.resizable\_bar

### D7 Network link

- State: insufficient evidence \(Info, cost free\)
- Finding: No network telemetry is stored.
- Missing inputs:
  - telemetry network \(net.rx, net.tx, net.wifi.rssi, NET episodes\)

### D8 Machine security hygiene

- State: insufficient evidence \(Info, cost free\)
- Finding: The machine PATH hygiene is not in the inventory.
- Missing inputs:
  - inventory path.\<nnn\>.acl

### D9 Memory slot population

- State: insufficient evidence \(Info, cost free\)
- Finding: No memory module is in the inventory.
- Missing inputs:
  - inventory memory.\<i\>.bank or memory.\<i\>.locator

### D10 OEM update tool

- State: insufficient evidence \(Info, cost free\)
- Finding: The system manufacturer is not in the inventory: Perfy cannot tell whether an OEM update tool applies.
- Missing inputs:
  - inventory system.manufacturer

### D11 SSD fill level

- State: insufficient evidence \(Info, cost free\)
- Finding: No fill level of the SSDs is stored, so their write speed cannot be compared with an emptier state.
- Evidence:
  - telemetry NVMe health series of A Fixture NVMe: present \(an SSD\)
- Missing inputs:
  - telemetry disk.fill \(the fill level of each drive, recorded every minute\)
- Notes:
  - Whether B Fixture HDD is an SSD or a hard disk is not known: it is not judged.

### D12 Integrated graphics memory

- State: insufficient evidence \(Info, cost free\)
- Finding: No GPU is in the inventory.
- Missing inputs:
  - inventory gpu.\<i\>.kind
  - inventory gpu.\<i\>.vram

### D13 Hybrid processor setup

- State: insufficient evidence \(Info, cost free\)
- Finding: Whether the processor has two types of core is not in the inventory.
- Missing inputs:
  - inventory cpu.hybrid

### D5 X3D configuration

- State: insufficient evidence \(Info\)
- Finding: The processor model is not in the inventory.
- Missing inputs:
  - inventory cpu.name

### D14 Power limits

- State: insufficient evidence \(Info\)
- Finding: The processor's vendor is not in the inventory.
- Missing inputs:
  - inventory cpu.vendor

## BUILD

- Evidence: 10 sessions, 0.8 h on 5 days
- Evidence minimum ≥ 10 builds or ≥ 2 h: met
- States: Limited 98.7 %, Not limited 1.3 %
- Limiters (share of the workload's seconds as dominant): CPU \(all cores\) 98.7 %

### BUILD.cpu All-core CPU-bound builds

- State: advised \(cost free, confidence high, score 0.972\)
- Finding: All CPU cores were busy and limited compiling in 99 % of 50 min of compiling over 5 days: the build used the whole processor. Perfy is confident: the readings behind this were clear.
- Free fixes:
  1. Use a compiler cache \(sccache\) for repeated builds.
- Evidence:
  - telemetry label.role.cpu\_all: all cores limited 99 % of compiling time
  - telemetry data period: 50 min of compiling in 10 sessions on 5 days, 2026-10-04 to 2026-10-08
- Missing inputs:
  - fact: CPU line-up for this CPU

## AI

- Evidence: 3 sessions, 0.1 h on 3 days
- Early signals (Low, 3 sessions): evidence minimum ≥ 3 sessions and ≥ 1 h not met; no purchase is advised yet
- States: Limited 100.0 %
- Limiters (share of the workload's seconds as dominant): Memory bandwidth 100.0 %

### AI.membw Memory bandwidth-bound inference \(inferred\)

- State: early signal \(cost free, confidence low, score 0.740\)
- Finding: System memory speed limited the local AI model in 100 % of 6 min of local AI use over 3 days: part of the model runs from system memory, which is several times slower than graphics memory, so each token waits for it. Perfy is not sure yet: there is too little data for advice so far.
- Free fixes:
  1. Use a smaller quantisation or a shorter context so that the model fits in VRAM.
- Evidence:
  - telemetry label.role.mem\_bw: memory speed limited 100 % of local AI time \(inferred\)
  - telemetry data period: 6 min of local AI use in 3 sessions on 3 days, 2026-10-05 to 2026-10-09
- Notes:
  - The Memory profile check has no conclusion yet; check it first.
  - Purchase advice waits for the evidence minimum.

## Cross-workload

No rule fired.

## Changes, annotations and runs

None in the data window.

## Appendix: inputs and sensor coverage

- Inputs read by the collector:
  - no inventory snapshot
  - 0 inventory change events since 2025-09-06T12:00:00Z
  - memory over the last 7 days: 3960 s
  - SoC voltage over the last 30 days: no data
  - disks with health series: 1
  - drives with a stored write rate: 2; fill level on 0 drive-days of the last 90 days, long writes read on 0 of them \(at most 180\)
  - primary network interface over the last 24 h: no data; NET episodes from the stored labels
  - labels over the last 30 days: 3360 labelled active seconds on 6 days, 13 sessions, 16 episodes
  - cool-start clock of the CPU: first 10 s of 13 of 13 all-core runs since 2026-09-11 \(at most 100\), 3 started at least 15 °C below the temperature limit: none \(fewer than 5\)
  - peak VRAM per main process \(gaming sessions\) and per AI process \(local AI sessions\): no data
  - parked flags of the CCD without V-Cache during gaming sessions: no V-Cache CCD in the inventory, or no data
  - Windows game list for the misplaced games, while each had the foreground: no data
  - System log: not read \(no source yet\)
  - platform facts: built in, as of 2026-10-03
- Sources: none reported
- No agent in the session: Game Mode, foreground, BitLocker and ADLX inputs are missing
