# Perfy report

Summary: 0 items to act on (0 alerts). Workloads with data: BUILD (evidence minimum met), AI (early signals).

As of: 2026-10-11 (data window 2026-09-11T12:00:00Z to 2026-10-11T12:00:00Z UTC)

- Generated: 2026-10-11T12:05:00Z
- Perfy version: <version>; classifier version: 20
- Inventory: no snapshot
- Coverage: labels over the last 30 days: 3310 labelled active seconds on 6 days, 13 sessions, 16 episodes
- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses, interface aliases); program names are kept, so read the report before you share it
- Order: alerts, then advice, the cheapest first, then by score; then information, early signals, passed checks, checks waiting for data and declined items; checks that do not apply to this PC are left out

## To act on

Nothing to act on.

## For information

### D11 SSD fill level (Setup)

- State: insufficient evidence \(Info, free\)
- Finding: No fill level of the SSDs is stored, so their write speed cannot be compared with an emptier state.
- Evidence:
  - telemetry NVMe health series of A Fixture NVMe: present \(an SSD\)
- Missing inputs:
  - telemetry disk.fill \(the fill level of each drive, recorded every minute\)
- Notes:
  - Whether B Fixture HDD is an SSD or a hard disk is not known: it is not judged.

## Early signals

### BUILD.cpu All-core CPU-bound builds (Compiling)

- State: early signal \(free, confidence low, score 0.490\)
- Finding: All CPU cores were busy and limited compiling in 100 % of 49 min of compiling over 5 days: the build used the whole processor, as a parallel build is designed to. Perfy is not sure yet: this has not come back on enough days for advice so far.
- Free fixes:
  1. Use a compiler cache for repeated builds \(sccache, ccache or buildcache\): none was among the programs with 5 % or more of the builds' CPU time, so Perfy cannot tell whether one is in use; skip this step if it is.
- Evidence:
  - cause: cl.exe 19 % of CPU time, MsMpEng.exe 7.8 %, other 73 %; Compiling 100 %
  - when: 10 times on 5 days, 49 min in all; longest 5 min on 2026-10-04 10:00 UTC, 5 min on 2026-10-04 12:00, 5 min on 2026-10-05 10:00
  - telemetry label.role.cpu\_all: all cores limited 100 % of compiling time
  - telemetry workload\_session.top: compilers among the busiest programs, no compiler cache among them: cl.exe
  - telemetry recurrence: every core limited compiling for 10 min or more on 0 days; advice needs 3 days
  - telemetry data period: 49 min of compiling in 10 builds on 5 days, 2026-10-04 to 2026-10-08
- Missing inputs:
  - fact: CPU line-up for this CPU
- Notes:
  - Not advised yet: every core limited compiling for 10 min or more on 0 days; advice needs 3 days. A single evening or burst is not a pattern.
  - Early signal: shown as information until it recurs.

### AI.membw Part of the model runs from system memory (Local AI)

- State: early signal \(free, confidence low, score 0.490\)
- Finding: Part of the local AI model ran from system memory in 100 % of 6 min of local AI use over 3 days: system memory is several times slower than graphics memory, so each token waits for it. Perfy is not sure yet: there is too little data for advice so far.
- Free fixes:
  1. Raise the runtime's GPU layers setting \(llama-server: -ngl all; Ollama: the num\_gpu parameter; LM Studio: GPU Offload at its maximum\); if the model does not fit in VRAM, use a smaller quantisation or a shorter context \(Perfy did not compare the model's size with the VRAM: one of them was not read\).
- Evidence:
  - cause: llama-server.exe 98 % of CPU time, other 2.1 %; Local AI 100 %
  - when: 3 times on 3 days, 6 min in all; longest 2 min on 2026-10-05 14:00 UTC, 2 min on 2026-10-07 14:00, 2 min on 2026-10-09 14:00
  - telemetry label.role.mem\_bw: memory speed limited 100 % of local AI time \(inferred\)
  - telemetry recurrence: part of the model ran from system memory for 5 min or more on 0 days; advice needs 3 days
  - telemetry data period: 6 min of local AI use in 3 sessions on 3 days, 2026-10-05 to 2026-10-09
- Notes:
  - The Memory profile check has no conclusion yet \(see Memory profile for what it is missing\), so no gain from the memory profile is given.
  - Early signal: shown as information at least until Perfy has 3 sessions and 1 h of local AI use.

## All good

- D4 Commit pressure (Setup): The commit charge \(the memory programs reserved\) stayed below 90 % of the commit limit \(the RAM plus the page file\) over 1.1 h of memory data.
- D6 SMR hard disk and SATA link (Setup): No known SMR hard disk and no SATA link error.

## Not enough data

- D1 BIOS update (Setup): The BIOS and microcode cannot be compared with known releases. Missing inputs: inventory bios.date; inventory board.product; inventory cpu.microcode.
- D2 Memory profile (Setup): No memory module is in the inventory. Missing inputs: inventory memory.\<i\>.part\_number; inventory memory.\<i\>.configured\_speed.
- D3 Resizable BAR (Setup): No GPU is in the inventory. Missing inputs: inventory gpu.\<i\>.bar\_max; inventory gpu.\<i\>.resizable\_bar.
- D7 Network link (Setup): No network telemetry is stored. Missing inputs: telemetry network \(net.rx, net.tx, net.wifi.rssi, NET episodes\).
- D8 PATH folder permissions (Setup): The permissions of the machine PATH folders are not in the inventory. Missing inputs: inventory path.\<nnn\>.acl.
- D9 Memory slot population (Setup): No memory module is in the inventory. Missing inputs: inventory memory.\<i\>.bank or memory.\<i\>.locator.
- D10 OEM update tool (Setup): The system manufacturer is not in the inventory: Perfy cannot tell whether an OEM update tool applies. Missing inputs: inventory system.manufacturer.
- D12 Integrated graphics memory (Setup): No GPU is in the inventory. Missing inputs: inventory gpu.\<i\>.kind; inventory gpu.\<i\>.vram.
- D13 Hybrid processor setup (Setup): Whether the processor has two types of core is not in the inventory. Missing inputs: inventory cpu.hybrid.
- D15 Crashes and restarts (Setup): The System log has not been read yet, so crashes and restarts are not known. Missing inputs: System log: BugCheck 1001, WHEA-Logger 18, Kernel-Power 41 and Display 4101 events \(not read yet\).
- D16 Drive health (Setup): No drive health readings of the last 30 days are stored. Missing inputs: telemetry disk health \(disk.reallocated, disk.pending, disk.uncorrectable, disk.media\_errors, disk.critical\_warning, disk.spare, disk.wear\).
- D17 Free space on the Windows drive (Setup): Which disk holds Windows is not in the inventory. Missing inputs: inventory disk.\<i\>.system \(the disk that holds Windows\).
- D18 Power settings (Setup): The power plan, the power mode and Energy saver are not recorded. Missing inputs: inventory power.plan; telemetry power.effective\_mode and power.saver of the last 24 h.
- D19 Wired network speed (Setup): No link speed of a network adapter other than Wi-Fi was recorded in the last 24 h. Missing inputs: telemetry net.link.rx of the network adapters other than Wi-Fi in the last 24 h.
- D5 X3D configuration (Setup): The processor model is not in the inventory. Missing inputs: inventory cpu.name.
- D14 Power limits (Setup): The processor's vendor is not in the inventory. Missing inputs: inventory cpu.vendor.

## Workloads

### BUILD

- Evidence: 10 builds, 0.8 h on 5 days
- Evidence minimum ≥ 10 builds or ≥ 2 h: met
- Time by state: Limited 100.0 %
- Time by limiting part: CPU \(all cores\) 100.0 %

### AI

- Evidence: 3 sessions, 0.1 h on 3 days
- Early signals (Low, 3 sessions): evidence minimum ≥ 3 sessions and ≥ 1 h not met; no purchase is advised yet
- Time by state: Limited 100.0 %
- Time by limiting part: Memory bandwidth 100.0 %

## Changes, annotations and runs

None in the data window.

## Appendix: inputs and sensor coverage

- Inputs read by the collector:
  - no inventory snapshot
  - 0 inventory change events since 2025-09-06T12:00:00Z
  - memory over the last 7 days: 3960 s
  - disks with health series: 1
  - drives with a stored write rate: 2; fill level on 0 drive-days of the last 90 days, long writes read on 0 of them \(at most 180\)
  - primary network interface over the last 24 h: no data; network episodes from the stored labels
  - labels over the last 30 days: 3310 labelled active seconds on 6 days, 13 sessions, 16 episodes
  - cool-start clock of the CPU: first 10 s of 13 of 13 all-core runs since 2026-09-11 \(at most 100\), 3 started at least 15 °C below the temperature limit: none \(fewer than 5\)
  - peak VRAM per main process \(gaming sessions\) and per AI process \(local AI sessions\): no data
  - System log: not read in the last 30 days \(no reader, or nothing stored yet\)
  - platform facts: built in, as of 2026-10-03
  - Drive health over the last 30 days: 0 drives with readings; Power settings \(power mode and Energy saver over the last 24 h\): no data; Wired network speed \(link speed of the network adapters other than Wi-Fi over the last 24 h\): 0 adapters; Free space on the Windows drive \(free space of the disks over the last 24 h\): 0 drives
- Sources: none reported
- No Perfy agent is connected to this console host: the GPU's power, clocks and fan, the cooler, the foreground application, Game Mode and BitLocker are not read. To start one, run perfy-agent --supervise --pipe followed by the console host's pipe (About, Connection, Pipe) in a terminal, from the folder of this build; the console host will list the agent once it connects.
