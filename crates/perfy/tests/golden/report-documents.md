# Perfy report

Summary: 5 items to act on (0 alerts): D1, D8, X.commit, GAME.vram, GAME.display. First: D1 BIOS update. Workloads with data: GAME (evidence minimum met), BUILD (early signals).

As of: 2026-10-04 (data window 2026-09-04T12:00:00Z to 2026-10-04T12:00:00Z UTC)

- Generated: 2026-10-04T12:01:00Z
- Perfy version: 0.1.0-test; classifier version: 1
- Inventory: taken 2026-10-04T11:00:00Z
- Coverage: labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes
- Redaction: on (user name, computer name, user-profile paths, e-mail addresses, SIDs, UUIDs, MAC addresses, interface aliases); program names are kept, so read the report before you share it
- Order: alerts, then advice, the cheapest first, then by score; then information, early signals, passed checks, checks waiting for data and declined items; checks that do not apply to this PC are left out

## To act on

### D1 BIOS update (Setup)

- State: advised \(Warning, free, confidence medium\)
- Finding: Update the BIOS: the BIOS is older than 1.B60 dated 2026-09-03, the newest release for this board in the facts file \(recorded on 2026-10-03\), and the processor runs microcode 0xB404027, older than 0xB404035, the first revision with AMD's security fixes AMD-SB-7055 \(RDSEED\) and AMD-SB-7033 \(EntrySign\). Confidence medium: the BIOS date is read from the firmware and the microcode from Windows, and both are compared with the releases in the facts file; a fact used comes with a caveat \(see its evidence line\).
- Free fixes:
  1. Confirm the newest BIOS for this board on the board vendor's support page \(Perfy has no network access; the facts file can be outdated\).
  2. Read the release notes before flashing: BIOS updates are often one-way \(many boards refuse to go back to an older version\), and a release can reset or remove settings.
  3. If BitLocker protects a drive, before flashing keep the BitLocker recovery key at hand and suspend BitLocker for one reboot \(Suspend-BitLocker -MountPoint C: -RebootCount 1 in an administrator PowerShell\).
  4. Flash the BIOS. The flash may reset the firmware TPM \(AMD fTPM\): the Windows Hello PIN may need to be set up again.
- Evidence:
  - inventory bios.version: 1.A50
  - inventory bios.date: 2025-02-14
  - fact BIOS release known for this board: at least 1.B60 dated 2026-09-03 existed on 2026-10-03; a newer one may exist \(BIOS aggregator listing\)

### D8 PATH folder permissions (Setup)

- State: advised \(Warning, free, confidence high\)
- Finding: 1 machine PATH folder is writable by non-administrators, so any signed-in user can place DLLs there that a SYSTEM or service process may load. Confidence high: the folder permissions are read from Windows.
- Free fixes:
  1. Remove the write permission for non-administrators with icacls.
- Evidence:
  - inventory path.001.dir: C:\\Tools\\u\{202e\}nib

### X.commit Commit limit nearly reached while RAM was free (Across workloads)

- State: advised \(free, confidence high, score 0.098\)
- Finding: Windows' commit limit \(RAM plus the page file\) was nearly reached in 36 min of 3.0 h of use over 3 days from 2026-10-02 to 2026-10-04 \(by workload: local AI use 100 %\); during that time the RAM itself did not run short. When the limit is reached, programs can fail to get memory although the RAM is not full. Confidence high: 3 days with at least 10 min near the limit.
- Do first: Commit pressure
- Free fixes:
  1. Apply the page file fix of the Commit pressure check: it sizes the page file from the last 7 days.
  2. When commit nears the limit, close or restart the programs that hold the most of it \(the item's Cause line names them\); for a local AI runtime, unload the models you are not using.
- Evidence:
  - cause: model-runner.exe 64 % of the commit charge, unattributed 9 %; Local AI 100 %
  - when: 3 times on 3 days, 36 min in all; longest 14 min on 2026-10-02 21:12 UTC
  - telemetry label.role.commit: commit near its limit 20 % of local AI use time
  - telemetry label.role.mem: memory short 0 % of local AI use time
- Notes:
  - No RAM purchase: more RAM would also raise the commit limit, but a larger page file raises it for free while the RAM is not full.

### GAME.vram VRAM spill (Gaming)

- State: advised \(free, confidence high, score 0.031\)
- Finding: Graphics memory \(VRAM\) was under pressure in 6.2 % of 16 h of gaming over 4 days, and the game's data spilled to system memory in 2.1 %: the GPU then waits for the slower system memory, which shows as stutter. Perfy is confident: the readings behind this were clear.
- Free fixes:
  1. Close programs that hold graphics memory before playing \(a browser with many tabs, a second game or launcher overlay, a local AI model\).
  2. Lower the texture quality or the resolution.
- Purchase: high cost, only if the limit remains after the free fixes: a GPU of the 24 GB VRAM class: game.exe needs about 17.4 GiB, its typical session peak of 15.1 GiB plus 15 % \(now 15.8 GiB\)
- Evidence:
  - telemetry label.role.vram: graphics memory under pressure 6.2 % of gaming time
  - telemetry label.tags: spilled to system memory 2.1 % of gaming time
  - telemetry data period: 16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04

### GAME.display Frame rate is capped (Gaming)

- State: advised \(medium cost, confidence high, score 0.102\)
- Finding: The frame rate was capped in 40 % of 16 h of gaming over 4 days, while the busier of the graphics card and the processor was idle about 45 % of each frame: the game is held at about 60 frames per second by a frame cap or vsync and the 60 Hz display; without them the PC could deliver at most about 109 frames per second. Perfy is confident: the readings behind this were clear.
- Purchase: medium cost: a display of 120 Hz or more with variable refresh at 3840x2160; the GPU has time to spare, so a GPU purchase is not advised while this holds
- Possible gain: With a faster display: at most about 82 % more frames per second \(1.82 ×\), the most the idle time in each frame allows; the processor may limit sooner.
- Evidence:
  - telemetry label.state: frame rate capped 40 % of gaming time
  - telemetry label.headroom: the busier of the GPU and the processor idle about 45 % of each frame \(median of the capped time\)
  - telemetry workload\_session.fps\_p50: median 60 frames per second over 4 sessions
  - inventory display.0.mode: 3840x2160 60.00 Hz
  - telemetry data period: 16 h of gaming in 4 sessions on 4 days, 2026-09-30 to 2026-10-04
- Notes:
  - No GPU purchase is advised: the GPU is not what limits the frame rate.

## Early signals

### BUILD.cpu All-core CPU-bound builds (Compiling)

- State: early signal \(free, confidence low, score 0.505\)
- Finding: All CPU cores were busy and limited compiling in 70 % of 1.0 h of compiling over 2 days: the build used the whole processor, as a parallel build is designed to. Perfy is not sure yet: there is too little data for advice so far.
- Free fixes:
  1. Use a compiler cache for repeated builds \(sccache, ccache or buildcache\): none was among the programs with 5 % or more of the builds' CPU time, so Perfy cannot tell whether one is in use; skip this step if it is.
- Evidence:
  - telemetry label.role.cpu\_all: all cores limited 70 % of compiling time
  - telemetry data period: 1.0 h of compiling in 4 builds on 2 days, 2026-10-03 to 2026-10-04
- Sources:
  - fact cpu line-up: AMD product pages; AMD \(Computex 2026\); press, as of 2026-12-31, valid until 2027-03-31
- Notes:
  - Purchase advice waits until Perfy has enough data on this workload.

## All good

- D3 Smart Access Memory \(Resizable BAR\) (Setup): Resizable BAR is on: the BAR of the discrete GPU maps its whole VRAM.

## Not enough data

- D2 stability watch Memory profile \(EXPO\), stability watch (Setup): The System log is not read yet. Missing inputs: System-log source \(WHEA-Logger, Kernel-Power, BugCheck\).

## Workloads

### GAME

- Evidence: 4 sessions, 16.0 h on 4 days
- Evidence minimum ≥ 3 sessions and ≥ 3 h: met
- Time by state: Limited 40.6 %, Capped 40.0 %
- Time by limiting part: GPU 30.0 %
- Frame rate: typical session median 60.0 fps; lowest 1 % low of a session 41.0 fps

### BUILD

- Evidence: 4 builds, 1.0 h on 2 days
- Early signals (Low, 4 builds): evidence minimum ≥ 10 builds or ≥ 2 h not met; no purchase is advised yet
- Time by limiting part: CPU \(all cores\) 70.0 %

## Changes, annotations and runs

| Time (UTC) | Kind | Event |
|---|---|---|
| 2026-10-02T12:00:00Z | change | memory.0.configured\_speed: 4800 MT/s -\> 6000 MT/s |
| 2026-10-03T12:00:00Z | run | cargo build -r: took 93.5 s, CPU time 2400.0 s, exit code 0 |

## Appendix: inputs and sensor coverage

- Inputs read by the collector:
  - inventory snapshot of 2026-10-04T11:00:00Z \(212 items\)
  - labels over the last 30 days: 75600 labelled active seconds on 6 days, 20 sessions, 9 episodes
- Sources: not read
