# Perfy report

Summary: 5 items to act on (0 alerts): D1, D8, X.commit, GAME.vram, GAME.display. First: D1 BIOS update. Workloads with data: GAME (evidence minimum met), BUILD (early signals).

As of: 2026-10-04 (data window 2026-09-04T12:00:00Z to 2026-10-04T12:00:00Z UTC)

- Generated: 2026-10-04T12:01:00Z
- Perfy version: 0.1.0-test; classifier version: 1
- Inventory: taken 2026-10-04T11:00:00Z
- Coverage: labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes
- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses, interface aliases)
- Order: alerts, then advice, the cheapest first, then by score; then information, early signals, passed checks, checks waiting for data and declined items; checks that do not apply to this PC are left out

## To act on

### D1 BIOS update (Setup)

- State: advised \(Warning, free, confidence medium\)
- Finding: The BIOS dated 2025-02-14 is older than the newest known release 1.B60 \(2026-09-03\).
- Free fixes:
  1. Keep the BitLocker recovery key and suspend BitLocker for one reboot.
  2. Update the BIOS from the board vendor's support page.
- Evidence:
  - inventory bios.version: 1.A50
  - inventory bios.date: 2025-02-14
  - fact newest BIOS: 1.B60 \(AGESA 1.3.0.1d\), BIOS aggregator listing, as of 2026-10-03

### D8 PATH folder permissions (Setup)

- State: advised \(Warning, free, confidence high\)
- Finding: 1 machine PATH folder is writable by non-administrators.
- Free fixes:
  1. Remove the write permission for non-administrators with icacls.
- Evidence:
  - inventory path.001.dir: C:\\Tools\\u\{202e\}nib

### X.commit Commit pressure without physical pressure (Across workloads)

- State: advised \(free, confidence high, score 0.098\)
- Finding: Windows' commit limit \(RAM plus the pagefile\) was nearly reached in 20 % of 1.2 h of local AI use over 3 days while memory itself never ran short: programs can fail to get memory or close, although the RAM is not full. Perfy is confident: the readings behind this were clear.
- After: Commit pressure
- Free fixes:
  1. Apply the pagefile fix of the Commit pressure check: it sizes the pagefile from the last 7 days.
- Evidence:
  - cause: model-runner.exe 64 % of the commit charge, unattributed 9 %; Local AI 100 %
  - when: 12 times on 3 days; longest 41 s on 2026-10-02 21:12 UTC
  - telemetry label.role.commit: commit near its limit 20 % of local AI use time
  - telemetry label.role.mem: memory short 0 % of local AI use time
- Notes:
  - No RAM purchase: a full commit limit with free RAM is fixed by the pagefile, not by more RAM.

### GAME.vram VRAM spill (Gaming)

- State: advised \(free, confidence high, score 0.031\)
- Finding: Graphics memory \(VRAM\) was full in 6.2 % of 16 h of gaming over 4 days, and the game's data spilled to system memory in 2.1 %: the GPU then waits for the slower system memory, which shows as stutter. Perfy is confident: the readings behind this were clear.
- Free fixes:
  1. Close programs that hold graphics memory before playing \(a browser with many tabs, a second game or launcher overlay, a local AI model\).
  2. Lower the texture quality or the resolution.
- Purchase: high cost, only if the limit remains after the free fixes: a GPU of the 24 GB VRAM class: game.exe needs about 17.4 GiB, its typical session peak of 15.1 GiB plus 15 % \(now 15.8 GiB\)
- Evidence:
  - telemetry label.role.vram: graphics memory full 6.2 % of gaming time
  - telemetry label.tags: spilled to system memory 2.1 % of gaming time
  - telemetry data period: 16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04

### GAME.display Frame rate is capped (Gaming)

- State: advised \(medium cost, confidence high, score 0.102\)
- Finding: The frame rate was capped in 40 % of 16 h of gaming over 4 days, while the GPU was idle about 45 % of each frame: the display refresh or a frame cap set the pace, not the GPU. Perfy is confident: the readings behind this were clear.
- Purchase: medium cost: a display of ≥ 120 Hz with VRR at 3840x2160; the GPU has time to spare, so a GPU purchase is not advised while this holds
- Ceiling: With a faster display: at most about 82 % more frames per second \(1.82 ×\), the most the GPU's idle time allows; the processor may limit sooner.
- Evidence:
  - telemetry label.state: frame rate capped 40 % of gaming time
  - telemetry label.headroom: GPU idle about 45 % of each frame \(median of the capped time\)
  - telemetry workload\_session.fps\_p50: median 60 frames per second over 4 sessions
  - inventory display.0.mode: 3840x2160 60.00 Hz
  - telemetry data period: 16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04
- Notes:
  - No GPU purchase is advised: the GPU is not what limits the frame rate.

## Early signals

### BUILD.cpu All-core CPU-bound builds (Compiling)

- State: early signal \(free, confidence low, score 0.505\)
- Finding: All CPU cores were busy and limited compiling in 70 % of 1.0 h of compiling over 2 days: the build used the whole processor. Perfy is not sure yet: there is too little data for advice so far.
- Free fixes:
  1. Use a compiler cache \(sccache\) for repeated builds.
- Evidence:
  - telemetry label.role.cpu\_all: all cores limited 70 % of compiling time
  - telemetry data period: 1.0 h of compiling in 4 sessions on 2 days, 2026-10-03 to 2026-10-04
- Sources:
  - fact cpu line-up: AMD product pages; AMD \(Computex 2026\); press, as of 2026-10-03, valid until 2027-01-01
- Notes:
  - Purchase advice waits until Perfy has enough data on this workload.

## All good

- D3 Smart Access Memory \(Resizable BAR\) (Setup): Resizable BAR is on: the discrete GPU maps 16 GiB.

## Not enough data

- D2 stability watch Memory profile \(EXPO\), stability watch (Setup): The System log is not read yet. Decided once Perfy reads System-log source \(WHEA-Logger, Kernel-Power, BugCheck\).

## Workloads

### GAME

- Evidence: 4 sessions, 16.0 h on 4 days
- Evidence minimum ≥ 3 sessions and ≥ 3 h: met
- States: Limited 40.6 %, Capped 40.0 %
- Limiters (share of the workload's seconds as dominant): GPU 30.0 %
- Frame rate: median session p50 60.0 fps, lowest p1 41.0 fps

### BUILD

- Evidence: 4 sessions, 1.0 h on 2 days
- Early signals (Low, 4 sessions): evidence minimum ≥ 10 builds or ≥ 2 h not met; no purchase is advised yet
- Limiters (share of the workload's seconds as dominant): CPU \(all cores\) 70.0 %

## Changes, annotations and runs

| Time (UTC) | Kind | Event |
|---|---|---|
| 2026-10-02T12:00:00Z | change | memory.0.configured\_speed: 4800 MT/s -\> 6000 MT/s |
| 2026-10-03T12:00:00Z | run | cargo build -r: wall 93.5 s, CPU 2400.0 s, exit code 0 |

## Appendix: inputs and sensor coverage

- Inputs read by the collector:
  - inventory snapshot of 2026-10-04T11:00:00Z \(212 items\)
  - labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes
- Sources: not read
