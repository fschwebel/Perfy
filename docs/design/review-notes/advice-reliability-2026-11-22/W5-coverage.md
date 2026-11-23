# W5 Exhaustiveness: causes of poor or unstable performance, mapped to Perfy

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W5: the catalogue of causes of poor performance and Perfy's coverage. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

Summary: 123 causes in 14 areas, collected from Microsoft, CPU, GPU, storage, board and game vendors' documents
without starting from Perfy's rules. By its design documents Perfy detects 38 (D), covers 42 in part (P), could
detect 26 from readings it already stores (M) and cannot measure 17 today (N). The most valuable gaps: no System log
reader (WHEA, unexpected restarts, GPU driver timeouts), drive health series that no rule reads, no rule for a game
rendered by the wrong GPU, and GPU and CPU limit items that read only AMD and PawnIO sources while the Steam survey
cited by Perfy lists NVIDIA for all 15 most common GPUs and Intel for 52.6 % of CPUs.

As of: 2026-11-22. Repository read at main 7bfc3a5f, read-only. Web sources retrieved 2026-11-22.

## Scope and method

- The catalogue was written first, from the sources in the last section; only then was each entry mapped to Perfy.
- The mapping reads the design documents, not the rule code: A = docs/design/advisor.md, AN = analytics.md,
  SE = sensors.md, ME = metrics.md, CO = compatibility.md (line numbers at 7bfc3a5f). Where the code differs from its
  design, the mapping can be wrong.
- Most web sources were read through search-result excerpts, not full pages (marked "excerpt" in the source list).
  The Microsoft gaming article (S1) did not render for an automated client; its content comes from excerpts and press.
- Commonness: Common, Occasional or Rare, with the reason typed: [doc] documented by the cited source, [inf] inferred
  (my reasoning, not measured), [unv] not checked.
- Coverage: **D** detected (rule ID); **P** partly (what is missing; also used when a main vendor class such as Intel
  CPUs, NVIDIA GPUs or laptops lacks the reading); **M** not detected, measurable with readings Perfy already stores;
  **N** not measurable today (what reading it would need).

## 1. Firmware and BIOS settings

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| FW1 | BIOS older than releases with stability, security or performance fixes | Common [inf]: boards keep their factory BIOS until the user flashes | BIOS version and date against the vendor's list; microcode | **P** D1 (A:49-64, A:66-152); no facts for Gigabyte, ASRock or Biostar boards (A §6.4, board sources table) | S17, S21 |
| FW2 | Memory profile (XMP, EXPO, DOCP) not enabled: memory at JEDEC speed | Common [inf]: boards start at the JEDEC speed until the profile is enabled | configured speed below the kit's rating | **D** D2 (A:52, A:154-208); ratings decoded for 5 brands plus Samsung and Lexar DDR4 (A:40-41) | S19, S22 |
| FW3 | Resizable BAR off, Above 4G decoding off, or CSM on | Common on boards and installs from before 2021 [inf]; Arc A770 loses up to about 24 % without it [doc S18] | BAR size against VRAM | **D** D3 (A:53, A:210-233); VBIOS support of RTX 3060 Ti to 3090 not read [doc S28] | S18, S28 |
| FW4 | Board defaults above the CPU vendor's power limits (PL1/PL2 4095 W, multi-core enhancement) | Common on Intel K boards before 2024 [doc S17: board settings above Intel guidance are one of four root-cause scenarios] | PL1, PL2, Tau from MSRs against Intel's figures | **P** D14 needs PawnIO data, absent on most Intel PCs (A:736); the collector does not pass `power_limits` yet (A:761) | S17 |
| FW5 | Intel 13th/14th gen desktop Vmin shift: microcode below 0x12B, 0x12F | Common in that population [doc S17] | microcode revision; crashes in games [doc S34] | **P** D1 compares the microcode (revision and models unverified, A:128-135); D14; crash signals **N** (STB1-STB3) | S17, S34 |
| FW6 | AMD fTPM transactions in SPI flash pause the whole system (AGESA before 1.2.0.7) | Occasional, AM4 era [doc S21] | periodic system-wide frame spikes; AGESA version | **P** D1 compares release age only, no AGESA fact; `stutter` tag (AN:381) not linked to it | S21 |
| FW7 | AM5 SoC voltage above 1.30 V with EXPO | Rare since AGESA 1.0.0.7b caps it [doc S22, press] | SoC voltage | **D** D2 SoC note, needs the Ryzen Master SDK (A:173-191) | S22 |
| FW8 | Unstable manual tuning: PBO, Curve Optimizer, undervolt, CPU or memory overclock | Occasional [inf] | WHEA 18/19, crashes, stress-test failures | **N** no WHEA source (AN:138), System log not read (A:809) | S6, S7 |
| FW9 | Integrated graphics reserve RAM (UMA) next to an unused discrete card | Occasional [inf]: iGPUs are on by default on AM5 and Intel desktops | UMA size, iGPU engine use | **D** D12 (A:663-697) | - |
| FW10 | GPU or NVMe link below its capability (wrong slot, Gen 3 riser, lanes shared with M.2) | Occasional [inf]; on an RTX 5090, PCIe 3.0 x16 cost about 2-3.5 % in games, and content work lost about 10 % at 3.0 x16 or 4.0 x8 and about 25 % at 4.0 x4 or 3.0 x8 [doc S42, secondary] | current against maximum speed and width under load (idle downshift is normal, ME:189) | **M** inventory reads both (SE:1653); NVML gen and width (ME:189-190); no rule | S42 |
| FW11 | Defaults loaded by a flash: profile, ReBAR, fan curves lost | Common after a flash [inf] | inventory before and after | **D** post-BIOS check, 14 days (A:115-127) | S41 |
| FW12 | CPU limited by firmware: Eco mode, low PPT, cores or SMT off | Rare [inf] | PPT limit against stock; threads against the CPU table | **P** X.power names the PPT limit as information (A:1200-1224), no comparison with stock; `cpu.smt` read, not compared | - |

## 2. Memory configuration

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| MEM1 | Single channel: one module, or two on one channel | Common in budget prebuilts and one-SO-DIMM laptops [inf] | module channels from SMBIOS locators | **D** D9 (A:500-538); slot preference for one board, several locator forms unverified (A:505-511) | - |
| MEM2 | Four modules or two kits run above the CPU's official speed | Occasional [inf]; AMD's official speed with 4 dual-rank DDR5 modules is 3600 MT/s (A:1149) | modules per channel, part numbers | **D** D2 (A:195-205) | S22 |
| MEM3 | Not enough RAM: hard page faults, compression, low available memory | Common [inf] | available < 10 %, pages input/s, compression growth | **D** X.memory (A:1146-1170) | S2 |
| MEM4 | Commit limit reached: page file off or too small | Occasional [doc S14] | commit against limit; page file settings | **D** D4, X.commit; Resource-Exhaustion-Detector events not read (A:267) | S14 |
| MEM5 | Application memory or handle leak growing with uptime | Occasional [inf] | per-process private bytes and handles over days | **P** rows stored (ME:140, SE §4.2); D4 names a leak only above the RAM cap (A:315-318); no trend rule | - |
| MEM6 | Driver kernel-pool leak (nonpaged pool growth) | Occasional [inf] | pool counters | **N** no pool series in ME | - |
| MEM7 | Memory unstable after a profile or speed change | Common after EXPO/XMP at high speeds or 4 modules [inf] | WHEA 19/47, Kernel-Power 41, BugCheck 1001 | **P** watch designed, hidden while the System log is not read (A:809); D2's step lists the events (A:162-168); non-ECC errors are never logged (A:829) | S6, S7 |
| MEM8 | DDR5 modules hot | Rare [inf] | SPD5118 hub temperature | **M** `mem.dimm.temp` with PawnIO (ME:104); no rule | - |

## 3. CPU power, thermal limits and scheduling

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| CPU1 | CPU at its temperature limit: cooler mount, dried paste, fan curve | Common [doc S40 for laptops; inf for desktops] | package temperature at limit; clock deficit | **P** X.cooling (A:1192-1199) on AMD and on Intel with PawnIO; `clock_deficit` (AN:368) is measured everywhere but `thermal_limit` needs a temperature (AN:367) | S24, S40 |
| CPU2 | Sustained power limit (PL1, PPT) sets the all-core clock | Common, designed behaviour [doc S17, S24] | limit tags, power plateau | **D** X.power, information (A:1200-1224) | S17 |
| CPU3 | Voltage regulators hot or at a current limit (PROCHOT) | Occasional on boards with small VRMs [inf] | PROCHOT throttle bit | **P** X.vrm, Intel with PawnIO only (A:1225-1235) | - |
| CPU4 | Processor power settings: maximum state below 100 %, boost mode off | Occasional [inf]: tweak guides, OEM plans | clock never above base under load | **P** `cpu.freq.actual` (ME:79); plan settings not read (**N** for the setting) | S13 |
| CPU5 | Game threads on the CCD without V-Cache (dual-CCD X3D) | Occasional [doc S23] | per-CCD busy, parked flags | **D** D5, GAME.cpu1t (A:341-375, A:943-959) | S23 |
| CPU6 | Game threads on E-cores (Intel hybrid) | Occasional [inf] | P- and E-class busy | **D** D13, GAME.ecores (A:699-725, A:960-978) | S20 |
| CPU7 | Game bound by its main thread | Common [inf] | frame CPU busy against frame time | **D** GAME.cpu1t | - |
| CPU8 | CPU too slow for parallel work (builds, renders) | Common [inf] | CPU_ALL share | **D** BUILD.cpu, RENDER.cpu | - |
| CPU9 | Windows build without a CPU-specific update (AMD branch prediction, KB5041587 and 24H2: about 10 % at 1080p in one test) | Occasional [doc S27, secondary] | Windows build against facts | **M** `os.build` with change events (SE §12); no build facts | S27 |

## 4. Cooling and dust

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| COOL1 | Dust in the CPU cooler, fans and filters | Common [doc S40] | temperature at equal load rising over months | **P** X.cooling's step (A:1192-1194), only where a CPU temperature is read (CPU1) | S40 |
| COOL2 | GPU cooler: dust, dried paste or pads, failed fan, defective vapor chamber | Common [inf]; AMD calls a 110 °C junction "within spec" [doc S25], so hotspot alone is no fault | hotspot at limit with a low edge temperature; fan at 0 rpm under load; NVML thermal clock reasons | **M** AMD temperatures and fan (ME:166-173), `thermal` tag (AN:380); NVML temperature, fan, clock reasons (ME:181-186); the tag only gates GAME.gpupower (A:929); no item | S25 |
| COOL3 | Case airflow: no intake, reversed fans | Common [inf] | CPU and GPU temperatures rising together; board temperatures | **P** X.cooling and X.vrm steps name airflow; board temperatures on the NCT6687D only (SE §10.1) | - |
| COOL4 | Pump or fan stopped, unplugged, or pump on a fan-mode header | Occasional [inf] | 0 rpm while the CPU heats | **M** board fans and the AIO cooler's pump (ME:101-102, SE §11) on supported hardware; no rule | - |
| COOL5 | NVMe drive without heatsink throttles | Occasional [inf]; limits in the drive's WCTEMP [doc S36] | thermal-management counters | **D** X.nvme (A:1236-1249) | S36 |
| COOL6 | Laptop vents blocked, laptop on a soft surface | Common [doc S40] | clock deficit; CPU temperature | **P** X.cooling needs a CPU temperature; Intel laptops without PawnIO have ACPI zones only, never a CPU temperature (SE:2394) | S40 |
| COOL7 | High room temperature | Occasional, seasonal [inf] | ambient temperature | **N** no ambient sensor | - |

## 5. GPU settings and drivers

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| GPU1 | Settings too high for the GPU; upscaling unused | Common [inf] | GPU-bound frames | **D** GAME.gpu (A:923-928) | - |
| GPU2 | VRAM full: textures, or other programs hold VRAM | Common on 8 GiB cards [inf] | VRAM use, spill, eviction | **D** GAME.vram (A:913-922) | - |
| GPU3 | GPU held at its board power limit | Common, designed [inf] | board power at limit | **P** GAME.gpupower: limit from ADLX only (ME:170) and one AMD prior (AN:379), so not on NVIDIA [inf]; NVML clock reasons (ME:186) unused | - |
| GPU4 | Game rendered by the integrated GPU (hybrid laptop, per-app preference "Power saving"), or desktop monitor on the board's output | Common for new users [inf]; Windows lets each app choose a GPU [doc S5] | iGPU 3D high, dGPU idle while a game presents | **P** `wrong_gpu` exists for AI only (AN:397); per-process engine use is summed over adapters (AN:190); the GAME fallback needs dGPU 3D ≥ 30 % (AN:195); display-to-adapter path **N** | S5 |
| GPU5 | Driver outdated, a release with a known issue, or a damaged install | Common [inf] | driver version against vendor lists; TDRs | **P** driver change events (A:766); no driver facts, Perfy has no network (A:24); events **N** | S6 |
| GPU6 | Driver frame limiter or battery profile (Radeon Chill, FRTC, Max Frame Rate, Battery Boost) | Occasional [inf]; Battery Boost on by default on battery on ROG laptops [doc S32] | CAPPED at a fixed rate | **P** CAPPED (AN §7.2) and GAME.display's cap step (A:876-905); the limiter is not identified | S32 |
| GPU7 | HAGS off where frame generation needs it | Rare on Windows 11, where it is on by default [doc S31] | HAGS state | **M** read (AN:72); no rule | S31 |
| GPU8 | Shader compilation stutter (first run, after a driver update) | Common in DX12 and Unreal titles [doc S33] | frame-time spikes; driver change | **M** `stutter` tag (AN:381), `frame.dropped` (ME:270), driver change events; no item | S33 |
| GPU9 | Overlay and capture features (NVIDIA App Game Filters, instant replay, Game Bar recording) | Common [doc S30: 2-16 % in press tests, NVIDIA acknowledged] | overlay processes; Video Codec use beside the game | **M** process rows, per-process engine use (AN:68); no item | S30 |
| GPU10 | GPU overclock, undervolt or driver unstable: TDR, bugcheck 0x116 | Occasional [doc S6]; one 0x116 seen (performance-stability-audit-0.2.4-2026-11-15.md:356) | Display 4101, LiveKernelEvent, BugCheck | **N** no System log reader | S6 |
| GPU11 | Multi-plane overlay flicker or stutter | Occasional [doc S29] | DWM overlay state | **N** | S29 |

## 6. Display and frame pacing

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| DSP1 | Monitor left below its maximum refresh | Common [inf] | EDID maximum against the current mode | **D** GAME.display (A §6.2 designed behaviour) | S3 |
| DSP2 | VRR off in the driver or the monitor menu | Common [inf] | VRR range advertised, quantised frames | **P** GAME.vsync's VRR step (A:906-912); driver VRR state not read; HDMI and DisplayID VRR blocks not parsed (SE:1701) | - |
| DSP3 | V-Sync on a fixed-refresh display halves the frame rate | Common [inf] | quantised frame times | **D** GAME.vsync | - |
| DSP4 | Frame cap below what the PC delivers | Occasional [inf] | CAPPED with headroom | **D** GAME.display (A:876-905) | - |
| DSP5 | Cable or port limits the refresh (HDMI 1.4, old DisplayPort cable, adapter) | Occasional [inf] | modes offered against EDID | **P** the refresh step is conditional; `display.<i>.connection` read (SE §12); offered modes not read | - |
| DSP6 | Windows dynamic refresh rate caps some non-VRR games | Rare [doc S3] | DRR state | **N** not read | S3 |
| DSP7 | Windowed DX10/11 game on the legacy blt model | Occasional [doc S4] | present mode | **M** `frame.present_mode` (ME:271); no rule | S4 |
| DSP8 | Frame-time spikes with an acceptable average (streaming, CPU spikes, background) | Common [doc S33] | p99/p50, dropped frames | **M** as GPU8 | S33 |
| DSP9 | High input-to-photon latency (GPU-bound queueing) | Occasional [inf] | display and input latency | **M** `frame.latency.display`, `frame.latency.input` (ME:268-269); no rule | - |
| DSP10 | Laptop panel wired through the iGPU (no MUX or direct mode) | Common on lower-priced gaming laptops [inf] | adapter of the internal panel | **N** needs the display-to-adapter path | - |
| DSP11 | Second monitor at another refresh or playing video during a game | Occasional [unv] | displays, MEDIA beside GAME | **M** display list (SE §12) and labels; effect unverified | - |

## 7. Storage health, fill and placement

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| STO1 | Games or Windows on a hard disk | Common in older and lower-priced PCs [inf] | HDD dominant during GAME; read latency | **D** GAME.disk, D6 (A:979-999, A:377-414) | - |
| STO2 | SMR hard disk write slowdown | Occasional [inf] | write cliff | **D** X.hdd with the SMR fact (A:1250-1261) | - |
| STO3 | SSD nearly full: long writes slower | Common [inf] | fill level, write speed | **D** D11 (A:600-661); thresholds [P]; NAND type never written (A:660) | - |
| STO4 | System drive nearly full: updates, page file growth, hibernation fail | Common [doc S2: low disk space reduces performance] | free space of the Windows volume | **P** `disk.fill` stored (SE §6.3); "< 10 % free [PAL]" named in X.nvme's text (A:1242) with no item in the recurrence table [unv] | S2 |
| STO5 | Hard disk failing: reallocated, pending, uncorrectable sectors rising | Occasional [doc S35: about 42 % of drives had SMART 5 > 0 one day before failure, 1.1 % of working drives] | SMART 5, 187, 188, 197, 198 | **M** 5, 197, 198 stored (SE:998); 187, 188 not read; no rule | S35 |
| STO6 | SSD health: critical warning, spare below threshold, media errors, wear ≥ 100 % | Occasional [doc S36] | NVMe health log | **M** `disk.critical_warning`, `disk.spare`, `disk.media_errors`, `disk.wear` (SE:1010-1014); no rule | S36 |
| STO7 | SATA cable or connector errors | Occasional [inf] | SMART 199 rises | **D** D6 | - |
| STO8 | NVMe thermal throttling | Occasional [inf] | thermal counters | **D** X.nvme | S36 |
| STO9 | NVMe in a slot with fewer or slower lanes | Occasional [inf] | PCIe link of the drive | **M** as FW10 | - |
| STO10 | Page file on a hard disk while RAM is short | Occasional [doc S14] | page file location, paging | **D** D4 note D-10 (A:273-285) | S14 |
| STO11 | Software BitLocker on a fast NVMe drive costs CPU and throughput | Occasional [unv magnitude] | BitLocker state; CPU during I/O | **M** BitLocker state (SE §12); no rule; any step is a security trade-off | - |
| STO12 | Game library on an external USB drive | Rare [inf] | `disk.<i>.bus` usb | **M** (SE §12); no rule | - |
| STO13 | Scheduled drive optimisation (TRIM, HDD defragmentation) off | Rare [unv] | Optimize Drives schedule | **N** not read | - |

## 8. Background software

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| BG1 | Startup programs and resident launchers, updaters, suites | Common [doc S2] | process CPU and memory at idle and during workloads | **P** X.memory's step names Startup apps (A:1152); rows stored; no item for CPU or GPU use by background programs | S2 |
| BG2 | Windows Update downloading or installing during use | Common [doc S11: Delivery Optimization targets up to 45 % of bandwidth in the background, 90 % in the foreground] | update processes, throughput | **M** process rows, `net.rx/tx`; per-process network not in v1 (SE:1111) | S11 |
| BG3 | Search indexing (Enhanced mode, more than 1 million items) | Occasional [doc S12] | indexer CPU and disk | **M** process rows; no item | S12 |
| BG4 | Antivirus real-time or scheduled scans during work | Common for builds [doc S10]; Defender's scheduled scan waits for idle by default [doc S15] | antivirus process CPU | **P** BUILD.defender, builds and MsMpEng only (A:1013-1021); games, renders, third-party antivirus not covered | S10, S15 |
| BG5 | Board and RGB utilities polling sensors; their drivers | Occasional [inf] | DPC/interrupt time; utility processes | **P** D8 lists drivers for security (A:58); `cpu.dpc`, `cpu.interrupt` stored (ME:76-77), Explain only (AN:295) | S8 |
| BG6 | Browser, video or chat app using CPU or GPU beside the game | Common [inf] | top processes besides the game | **P** GAME.vram names VRAM holders ≥ 2 GiB (A:913-917); CPU and 3D consumers not named | - |
| BG7 | Cloud sync (initial sync, large folders) | Occasional [inf] | process I/O bytes, network | **M** process rows; no item | - |
| BG8 | Unknown process with sustained GPU compute or CPU while idle (miner, malware) | Rare to occasional [inf] | GPU compute during IDLE | **M** per-process engine use; a security matter more than performance | - |
| BG9 | Driver DPC or interrupt time (network, audio, storage, ACPI): audio drop-outs, frame spikes | Occasional [doc S8: DPC ≤ 100 µs, ISR ≤ 25 µs per call] | % DPC and % interrupt time; per-driver duration | **P** per-package shares in Explain only (AN:295); per-driver attribution **N** (ETW) | S8 |

## 9. Windows settings

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| WIN1 | Power saver plan or Best power efficiency mode on a desktop or a laptop on AC | Common on laptops [inf] | `power.plan`, effective power mode | **P** D13 (hybrid CPUs) and D5 (X3D) only; both values read on every PC (SE §12, §18) | S13 |
| WIN2 | Energy saver left on | Occasional [doc S13: also on desktops; limits background apps, brightness -30 %] | `power.saver` | **M** (SE §18); no rule | S13 |
| WIN3 | Game Mode off | Occasional: on by default (AN:228); Microsoft says it stops driver installs and restart notices during games [doc S47, copy] | `game_mode` | **P** D13, D5 only | S47 |
| WIN4 | Memory integrity (HVCI) and Virtual Machine Platform on | Common, on by default [doc S1] | `vbs.state`, `hvci.state` | **M** excluded from advice by design (A:26); state read (SE §12) and only compared after a BIOS change (A:115) | S1 |
| WIN5 | Page file off or fixed too small | Occasional [doc S14] | page file settings | **D** D4 | S14 |
| WIN6 | Visual effects and transparency | Rare as a cost on current GPUs [inf] | setting | **N** not read; low value | S2 |
| WIN7 | Long uptime or pending restart with leaking processes | Occasional [doc S2 lists a restart] | uptime, pending-restart state | **N** not read [unv] | S2 |
| WIN8 | High or Ultimate Performance plan on a dual-CCD X3D (parking stops) | Occasional [doc S23] | plan GUID | **D** D5 alert (A:353) | S23 |

## 10. Network for online games and streaming

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| NET1 | Weak Wi-Fi link | Common [inf] | RSSI, PHY rate | **D** X.network, D7 (A:1262-1268) | - |
| NET2 | Internet link saturated by other transfers during a game or stream | Common [inf] | throughput at the WAN rate; per-process network | **P** `wan_bound` gives no item (A:1262); no per-process network (SE:1111) | S11 |
| NET3 | Latency under load (bufferbloat) | Common on routers without queue management [doc S43 describes it; prevalence inf] | RTT rising with throughput | **N** no RTT reading; Perfy opens no connection (A:24) | S43 |
| NET4 | Packet loss and retransmissions | Common on Wi-Fi [inf] | TCP retransmits, interface errors | **P** `retrans` tag defined (AN:390), TCP retransmits not implemented (SE:1127); errors and discards stored; UDP game loss not visible | - |
| NET5 | Ethernet negotiated at 100 Mbit/s (damaged or two-pair cable) | Occasional [doc S44: 1000BASE-T needs four pairs] | link speed | **M** `net.link.rx/tx` (ME:219-220); no rule | S44 |
| NET6 | Wi-Fi on 2.4 GHz or a crowded channel | Common [inf] | channel number | **P** the channel opcode is allowed (SE:1107); only `net.wifi.rssi` is written (SE:1124) | S37 |
| NET7 | Streaming: encoder overloaded, or upload below the bitrate | Occasional among streamers [doc S38] | Video Codec at full use, GPU at 100 %, tx at the WAN rate | **P** `encoder_bound` (AN:382) advised for VR only; MEDIA has no rules (A:846) | S38 |
| NET8 | VR stream sent over the PC's own Wi-Fi | Occasional, VR [doc S37] | Wi-Fi tx during VR | **D** VR.airlink (A:1002-1009) | S37 |

## 11. Virtual machines and WSL

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| VM1 | WSL or a VM holds about half the RAM (WSL default cap 50 %) | Common for WSL users [doc S16] | vmmem working set | **D** BUILD.vmcap, D4's WSL step, X.memory cause line (A:1037-1045, A:324-338) | S16 |
| VM2 | Linux tools working on /mnt/c (9P) | Common among WSL developers [doc S9: "severe I/O performance degradation"] | build time; 9P server activity | **N** needs per-path file I/O attribution (ETW) | S9 |
| VM3 | VM cores oversubscribed: host starved while a VM computes | Occasional [inf] | VM label, CPU_ALL | **P** VM label (AN:199); VM has no rules (A:846) | - |
| VM4 | WSL keeps its page cache (autoMemoryReclaim off) | Common for WSL users [doc S16] | vmmem working set at idle | **P** `vm_at_cap`; `.wslconfig` content not read (AN:141); no reclaim step | S16 |
| VM5 | Background VMs (Docker Desktop, Sandbox) | Occasional [inf] | vmmem rows | **P** named in X.memory and D4 cause lines | - |

## 12. Local AI runtimes

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| AI1 | Model larger than VRAM: layers run from system memory | Common [inf] | offload, MEM_BW | **D** AI.vram, AI.membw (A:1063-1093) | - |
| AI2 | Runtime on the integrated GPU while a discrete one exists | Occasional [inf] | `wrong_gpu` | **D** AI.wronggpu (A:1094-1100) | - |
| AI3 | Other programs hold VRAM | Common [inf] | `vram_taken` | **D** AI.vramtaken | - |
| AI4 | Context or KV cache too large | Common [inf] | `kv_growth` | **D** AI.kvgrowth | - |
| AI5 | Too many CPU threads for the CPU-resident part | Occasional [inf] | `cpu_split` | **D** AI.cpusplit, information | - |
| AI6 | Token rate bound by VRAM bandwidth (designed) | Common [inf] | `vram_bw` | **D** AI.bandwidth, information | - |
| AI7 | Idle model kept loaded (Ollama: 5 min by default) | Common [doc S46] | resident VRAM and commit | **D** D4 and GAME.vram unload steps (A:325-330) | S46 |
| AI8 | Runtime without a GPU backend for the card (CPU-only build, unsupported ROCm or CUDA) | Occasional [inf] | AI process on the CPU, discrete GPU idle | **P** AI.membw advises more GPU layers (A:1068-1080); the missing backend is not named | - |
| AI9 | APU dedicated memory (AMD Variable Graphics Memory, UMA) too small for the model | Occasional on Ryzen AI APUs [doc S26] | iGPU dedicated size, shared use | **P** D12 covers only an unused iGPU beside a card | S26 |

## 13. Laptops on battery

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| LAP1 | On battery: lower limits by design; NVIDIA Battery Boost cap (30 fps in ASUS's test) | Common for laptop gamers [doc S32] | `power.ac` 0 during GAME; CAPPED at 30 fps | **P** `power.ac` read (SE §18); D13's battery note; GAME rules do not separate battery seconds | S32 |
| LAP2 | Charger too weak or not recognised: CPU throttled, battery drains on AC | Occasional [doc S39] | `power.ac` 1 with negative `battery.rate` | **M** (SE §18); no rule | S39 |
| LAP3 | Maker's performance profile set to quiet | Common [inf] | lower PL1 or PPT plateau | **P** X.power, Intel with PawnIO; the profile itself **N** (vendor interfaces) | - |
| LAP4 | Best power efficiency mode or Energy saver left on while plugged in | Common [inf] | effective mode, `power.saver`, `power.ac` | **P** D13, hybrid only (A:713-722) | S13 |
| LAP5 | Battery worn: full-charge capacity well below design | Common on older laptops [inf] | capacities, cycles | **M** (SE §18); no rule; affects run time more than speed [inf] | - |

## 14. Stability problems that look like performance problems

| ID | Problem | Commonness (reason) | Signals | Perfy coverage | Src |
|---|---|---|---|---|---|
| STB1 | Corrected hardware errors (WHEA-Logger 17, 18, 19, 47): stalls, then crashes | Occasional [inf] | System log | **N** no WHEA source (AN:138) | - |
| STB2 | Unexpected restarts (Kernel-Power 41; bugcheck code 0 can mean the power supply) and bugchecks (1001) | Occasional [doc S7] | System log | **N** (A:809) | S7 |
| STB3 | GPU driver timeouts (Display 4101, bugcheck 0x116, 0x117): freezes, black screens | Common [inf]; one seen (GPU10) | System log, LiveKernelEvent reports | **N** | S6 |
| STB4 | Application crashes (Application Error 1000) | Occasional [inf] | Application log | **N**; advisory only by design (A:826-828) | - |
| STB5 | Storage resets and timeouts: freezes of seconds | Occasional [unv event IDs] | System log; latency spikes | **P** disk latency measured (AN §5.5); events **N** | - |
| STB6 | Degraded Intel 13th/14th gen CPU: decompression errors, "out of video memory" crashes | Common in that population [doc S34, S17] | crashes in games; WHEA | **P** D1 microcode, D14; crash signals **N** | S17, S34 |
| STB7 | Memory errors that are never reported (non-ECC) | Common for unstable memory [doc A:829] | stress-test result | **N** by nature; D2 keeps the stress-test step (A:830) | - |
| STB8 | Thermal shutdown | Rare [inf] | temperatures; Kernel-Power 41 | **P** temperatures where read; the event **N** | - |

## 15. Counts

| Area | Entries | D | P | M | N |
|---|---|---|---|---|---|
| Firmware and BIOS | 12 | 5 | 5 | 1 | 1 |
| Memory | 8 | 4 | 2 | 1 | 1 |
| CPU limits and scheduling | 9 | 5 | 3 | 1 | 0 |
| Cooling | 7 | 1 | 3 | 2 | 1 |
| GPU settings and drivers | 11 | 2 | 4 | 3 | 2 |
| Display and frame pacing | 11 | 3 | 2 | 4 | 2 |
| Storage | 13 | 6 | 1 | 5 | 1 |
| Background software | 9 | 0 | 5 | 4 | 0 |
| Windows settings | 8 | 2 | 2 | 2 | 2 |
| Network | 8 | 2 | 4 | 1 | 1 |
| VMs and WSL | 5 | 1 | 3 | 0 | 1 |
| Local AI | 9 | 7 | 2 | 0 | 0 |
| Laptops | 5 | 0 | 3 | 2 | 0 |
| Stability | 8 | 0 | 3 | 0 | 5 |
| Total | 123 | 38 | 42 | 26 | 17 |

Reading: coverage follows the development PC (AMD X3D, Radeon, desktop, local AI, builds). Background software,
laptops and stability have no detected entry; local AI has 7 of 9.

## 16. Gaps ranked by commonness and cost to the user

Value = how common the cause is times what it costs the user (lost performance, crashes, data loss), both inferred
from the tables above. Measurability is given separately: M gaps need a rule only; N gaps need a new reading.

| Rank | Gap | Entries | Why it ranks here | Needs |
|---|---|---|---|---|
| G-01 | No System log reader: WHEA, Kernel-Power 41, BugCheck 1001, Display 4101, disk resets | STB1-STB5, FW8, MEM7, GPU10 | crashes and data loss; the stability watch (A §5) and D2's rollback depend on it; Perfy may advise EXPO or purchases on a PC that logs errors | **N** an event-log reader; the watch's design exists (A:821-823) |
| G-02 | Drive health series read by no rule | STO5, STO6 | data loss and I/O retries; Backblaze: SMART 5 > 0 on about 42 % of drives one day before failure (S35) | **M** rules on rises of 5, 197, 198, media errors, critical-warning bits, spare below threshold, wear ≥ 100 %; 187, 188 not read |
| G-03 | Game rendered by the wrong GPU | GPU4, DSP10 | large frame-rate loss on hybrid laptops [inf]; may also mislabel the session (AN:195) | **P/M** adapter-level 3D use while a game presents; per-process use per adapter is not stored (AN:190); display path **N** |
| G-04 | GPU and CPU limit items read AMD-only or PawnIO-only sources | GPU3, COOL2, CPU1, CPU3, FW4 | Steam, September 2026: NVIDIA for all 15 most common GPUs, Intel 52.6 % of CPUs (CO:25); GAME.gpupower, X.cooling, X.vrm and D14 stay silent there, which reads as "no problem" | **M** NVML clock reasons, temperature, power (ME:181-186); RAPL plateau and `clock_deficit` on Intel |
| G-05 | No GPU cooling item | COOL2 | thermal clock loss and fan failures are common [inf]; readings exist on AMD and NVIDIA | **M** hotspot at limit with edge-hotspot gap, fan 0 rpm under load, NVML thermal reasons; must not call 110 °C junction a fault (S25) |
| G-06 | Background load during workloads not named | BG1-BG3, BG6, BG7, GPU9 | common; Microsoft's own list starts with startup apps (S2); costs frames and stutter | **M** per-second top processes besides the workload's tree, with steps per class (update hours, indexer scope, overlay settings) |
| G-07 | Power settings checked only on hybrid and X3D CPUs | WIN1, WIN2, LAP4, CPU4 | common on laptops and OEM desktops [inf] | **M** `power.plan`, effective mode, `power.saver` on every PC; processor-state settings **N** |
| G-08 | Laptop power source not used by the rules | LAP1, LAP2, GPU6 | common for laptop gamers [inf]; Battery Boost caps on battery (S32); Dell throttles with an unrecognised adapter (S39) | **M** split GAME items by `power.ac`; discharging while on AC |
| G-09 | Frame-time spikes without a disk cause give no item | GPU8, DSP8 | common in DX12 and Unreal titles (S33); users perceive spikes more than averages [inf] | **M** `stutter` tag, `frame.dropped`, driver change events; mostly an information item (the cause is often in the game) |
| G-10 | No latency or loss reading for online games | NET3, NET4 | common for online players [inf]; throughput rules miss both | **N** RTT or loss source; TCP retransmits planned but not implemented (SE:1127) |
| G-11 | No driver or Windows build facts | GPU5, CPU9 | common [inf]; versions are read but never compared | **P** a facts file of driver and build versions, like the BIOS facts (A §6.4) |
| G-12 | Degraded PCIe links not checked | FW10, STO9 | occasional [inf]; about 25 % in content work at PCIe 3.0 x8 on an RTX 5090 (S42) | **M** inventory and NVML link values read under load |
| G-13 | Low free space on the Windows volume not advised | STO4 | common (S2); blocks page file growth, which D4 relies on | **M** `disk.fill` of the system disk |
| G-14 | Driver DPC and interrupt time not advised | BG5, BG9 | occasional; audio drop-outs and frame spikes [inf] | **M** coarse (`cpu.dpc`, `cpu.interrupt`); per-driver **N** (ETW) |
| G-15 | Wired link speed and Wi-Fi band not checked | NET5, NET6 | occasional [inf]; one rule each | **M** link speed; channel needs one more series |

Remaining gaps, in decreasing value: VM2 (/mnt/c I/O; high cost for WSL builds, **N**), MEM5 and MEM6 (leaks),
DSP7 (blt present mode), DSP9 (latency), GPU7 (HAGS), COOL4 (pump or fan stopped), AI9 (APU memory setting), AI8
(missing GPU backend), NET7 (streaming encoder), VM3 and VM4, LAP5, STO11, MEM8, STO12, DSP6, FW6, FW12, GPU11,
WIN6, WIN7, STO13, COOL7, DSP11.

Wrong-advice risks found while mapping (all [inf], from the design text):

- R1 A game on a hybrid laptop's iGPU fails the GAME fallback (dGPU 3D ≥ 30 %, AN:195) unless Game Mode or a mapping
  labels it; labelled, its GPU seconds can lead GAME.gpu to a faster card while the installed card is idle.
- R2 A Battery Boost cap at 30 fps is CAPPED; GAME.display then advises raising the cap or a display, not plugging in.
- R3 On an APU, AI.vram can name a graphics card where AMD documents a memory setting (S26).
- R4 With no System log, D2 can advise enabling EXPO on a PC that already logs WHEA 19 or TDRs.
- R5 Background CPU use during a game raises CPU_1T and CPU_ALL seconds; GAME.cpu1t and BUILD.cpu then point to
  settings or a CPU purchase instead of the background program.

## 17. Entries where Perfy's advice could conflict with vendor guidance

| ID | Perfy | Vendor guidance | Assessment |
|---|---|---|---|
| C1 | Never advises turning off HVCI, VBS or Defender (A:26); "may show their measured cost", but no item reads `vbs.state` except the post-BIOS check (A:115) | Microsoft's gaming article offers turning off Memory integrity and Virtual Machine Platform while gaming, with a security warning (S1) | Perfy is stricter than Microsoft. Keep the rule; showing the measured cost (Compare across a change) is the promised and missing part |
| C2 | D2 enables EXPO or XMP as a free fix with a stress test; no warranty sentence. X.power's PBO note does state the warranty (A:1382-1384) | AMD: memory overclocking including EXPO voids AMD's product warranty (S22); Intel: altering frequency or voltage outside specification may void the warranty (S19) | Conflict in disclosure. D2 should carry the same warranty sentence as X.power |
| C3 | D1: update the BIOS before EXPO and Re-Size BAR (A:75); an outdated BIOS alone is Info (A:90-92) | Gigabyte: if the current BIOS has no problem, do not flash (S41) | Partial conflict: the order rule makes a flash a precondition of D2 and D3 on a PC with no BIOS problem |
| C4 | D5: "no AMD document was found" for the X3D configuration (A:345); Game Bar not read (A:346-352) | AMD's install guide for 7000X3D, as reported: Game Mode on, Game Bar 5.823.1271.0 or newer, current chipset driver (S23, secondary) | Same direction; Perfy understates its source and does not check the Game Bar version |
| C5 | D3: "most cards since 2020 support it" (A:216); last step turns ReBAR off again if a game runs worse (A:221-222) | Intel: ReBAR must be on for Arc B-series in all applications (S18); NVIDIA RTX 3060 Ti to 3090 need a VBIOS update and enable it per game (S28) | Conflict on Intel Arc for the last step; the NVIDIA VBIOS precondition is not named |
| C6 | D5 alerts when the plan leaves Balanced (A:353) | Microsoft's tips suggest the Best performance power mode when battery life is not a concern (S2); AnandTech reported in 2021 that Intel described the High Performance plan changing hybrid scheduling (S20) | Not a direct conflict (mode against plan), but users who follow generic advice and pick a High Performance plan trigger D5; texts should separate plan and mode |
| C7 | D5 and D13 advise Game Mode on | Puget Systems (Windows 10 era) saw background video stutter with Game Mode on and disabled it on workstations (S47) | Low weight (old, workstation context); no change |

Checked and consistent: BUILD.defender states Dev Drive's lower protection (A:1013-1021; S10); X.cooling treats
95 °C on Zen 4 as designed (S24); VR.airlink matches Meta's wired-PC advice (S37); D14 follows Intel Default Settings
(S17); GAME.ecores advises against turning E-cores off (A:978). A future GPU cooling item must follow AMD's
110 °C junction statement (S25).

## Sources (retrieved 2026-11-22; "excerpt" = read through search-result excerpts, page not opened)

- S1 Microsoft, "Options to optimize gaming performance in Windows 11", support article a255f612-2949-4373-a566-ff6f3f474613 (2022-10); excerpt, ghacks 2022-10-07, Tom's Hardware; the page did not render for an automated client.
- S2 Microsoft, "Tips to improve PC performance in Windows", https://support.microsoft.com/help/4002019 ; excerpt.
- S3 Microsoft, "Change the refresh rate on your monitor in Windows" (dynamic refresh rate), https://support.microsoft.com/help/4583945 ; excerpt.
- S4 Microsoft, "Optimizations for windowed games in Windows 11", support 3f006843-2c7e-4ed0-9a5e-f9389e535952; DirectX blog 2022-02-16; excerpt.
- S5 Microsoft DirectX blog, "Navigating the redesigned graphics settings page", 2023-01-19; excerpt.
- S6 Microsoft Learn, "Timeout detection and recovery (TDR)", https://learn.microsoft.com/windows-hardware/drivers/display/timeout-detection-and-recovery ; Bug Check 0x116; Event ID 4101 (archived TechNet); excerpt.
- S7 Microsoft Learn, "Advanced troubleshooting for Event ID 41", https://docs.microsoft.com/windows/client-management/troubleshoot-event-id-41-restart ; excerpt.
- S8 Microsoft Learn, "Guidelines for writing DPC routines" (100 µs) and "Example 15: Measuring DPC/ISR time" (25 µs); excerpt.
- S9 Microsoft Learn, "Working across Windows and Linux file systems", https://learn.microsoft.com/windows/wsl/filesystems , and the WSL interop page; excerpt.
- S10 Microsoft Learn, "Protect Dev Drive using performance mode", https://learn.microsoft.com/defender-endpoint/microsoft-defender-endpoint-antivirus-performance-mode ; Windows blog 2023-06-01; excerpt.
- S11 Microsoft Learn, "Delivery Optimization reference", https://learn.microsoft.com/windows/deployment/do/waas-delivery-optimization-reference ; excerpt.
- S12 Microsoft Learn, "Troubleshoot Windows Search performance", https://learn.microsoft.com/troubleshoot/windows-client/shell-experience/windows-search-performance-issues ; excerpt.
- S13 Microsoft Learn, "Energy saver", https://learn.microsoft.com/windows-hardware/design/component-guidelines/energy-saver ; "Power settings in Windows 11" (support); excerpt.
- S14 Microsoft Learn, "How to determine the appropriate page file size for 64-bit versions of Windows" (as cited in A:279-280, 2026-02-12).
- S15 Microsoft Learn, "Schedule antivirus scans using PowerShell" (ScanOnlyIfIdleEnabled default true); excerpt.
- S16 Microsoft Learn, WSL settings (.wslconfig memory default 50 %, as cited in A:324) and WSL blog 2023-09-18 (autoMemoryReclaim); excerpt.
- S17 Intel Community, "Intel Core 13th and 14th Gen Desktop Instability Root Cause" posts (0x125, 0x129, 0x12B, 0x12F; Intel Default Settings); excerpt.
- S18 Intel support 000091128 and 000092416 (Resizable BAR on Arc A and B series); Tom's Hardware (A770 up to 24 %); excerpt.
- S19 Intel, XMP page and warranty statements, https://www.intel.com/content/www/us/en/gaming/extreme-memory-profile-xmp.html ; excerpt.
- S20 Intel support 000088749 (hybrid architecture with Windows 10 and 11); AnandTech 2021 Alder Lake launch article; excerpt.
- S21 AMD, PA-410, intermittent stutter with fTPM, https://www.amd.com/en/resources/support-articles/faqs/PA-410.html ; excerpt.
- S22 AMD, EXPO page warranty disclaimer, https://www.amd.com/en/products/processors/technologies/expo.html ; excerpt (fetch timed out); AnandTech on the 1.3 V SoC limit.
- S23 Tom's Hardware, "AMD's Ryzen 7000X3D Install Guide Pinpoints Performance Pitfalls" (2023), reporting AMD's guide; secondary.
- S24 PC Gamer (AMD: up to 95 °C typical on Ryzen 5000) and AnandTech Ryzen 7000 review (TjMax 95 °C); secondary.
- S25 Tom's Hardware and PC Gamer, AMD on 110 °C junction "expected and within spec" (RX 5700); RX 7900 reports; secondary.
- S26 AMD blogs 2025 on Variable Graphics Memory and Ryzen AI Max LLMs; excerpt.
- S27 Tom's Hardware and PC Gamer on AMD branch prediction in 24H2 and KB5041587; secondary.
- S28 NVIDIA, "GeForce RTX 30 Series Performance Accelerates With Resizable BAR Support" (2021); excerpt.
- S29 NVIDIA support article with mpo_disable.reg; excerpt.
- S30 Tom's Hardware and PC Gamer on NVIDIA App Game Filters (2-16 %); MSI FAQ 11019; secondary.
- S31 CD PROJEKT RED support: DLSS Frame Generation needs HAGS, on by default in Windows 11; excerpt.
- S32 ASUS ROG, "How to improve your gaming laptop's performance on battery power"; excerpt.
- S33 Epic Games, "Game engines and shader stuttering: Unreal Engine's solution"; "PSO precaching for Unreal Engine"; excerpt.
- S34 RAD Game Tools, Oodle and Intel 13900K/14900K instability, https://www.radgametools.com/oodleintel.htm ; excerpt.
- S35 Backblaze, "Hard Drive SMART Stats" and SNIA SDC 2016 presentation; excerpt.
- S36 Intel support 000056596 (NVMe SMART fields) and the libnvme nvme_smart_log manual; excerpt.
- S37 Meta, "Troubleshoot issues with Meta Horizon Link", https://www.meta.com/help/quest/975178886590868/ ; excerpt.
- S38 OBS Studio knowledge base, "Encoding Performance Troubleshooting", https://obsproject.com/kb/encoding-performance-troubleshooting ; excerpt.
- S39 Dell KB 000125337, "How to Identify AC Adapter Damage on Dell Systems"; excerpt.
- S40 HP Tech Takes, "How to fix overheating issues in HP laptops", 2024-09-25; excerpt.
- S41 Gigabyte motherboard support pages (BIOS flashing caution); excerpt.
- S42 TechPowerUp, "NVIDIA GeForce RTX 5090 PCI-Express Scaling"; Puget data via Tom's Hardware; secondary.
- S43 IETF RFC 7567, "IETF Recommendations Regarding Active Queue Management" (2015); not re-read.
- S44 IEEE 802.3 Clause 40 (1000BASE-T over four pairs); not re-read.
- S45 Steam Hardware Survey, September 2026, as cited in CO:25.
- S46 Ollama FAQ (keep_alive default 5 min); not re-read.
- S47 Copy of Microsoft's Game Mode text (Freshdesk help page) and Puget Systems "Game Mode – How to Kill It and Why"; excerpt.

No instruction-like text was found in the repository files or fetched pages read for this part.
