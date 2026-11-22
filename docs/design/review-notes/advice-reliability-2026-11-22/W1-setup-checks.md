# Workshop W1: setup checks D1-D14, post-BIOS check, stability watch, SoC voltage alert

> Supporting record of the [Advice reliability report](../advice-reliability-2026-11-22.md), part W1: the setup checks D1-D14 and their watches. Written on 2026-11-22 against commit 7bfc3a5f, read-only. Where the report's rulings correct this file, the report prevails.
>
> Status: workshop input, not maintained.

One card per setup check (17 cards), then a summary table and the five weakest points of the setup checks as a group.
Code read at 7bfc3a5f (main, 2026-11-22), read-only; nothing was built or run. Claims about the code cite file and
line (paths under `crates/perfy-analyze/src/advice/` unless stated); arithmetic is shown where a finding rests on it.

Status: workshop input, 2026-11-22. Tool capabilities named under "Ground truth" and "Cheapest validation" (HWiNFO,
GPU-Z, CPU-Z, CrystalDiskInfo, diskspd, iperf3, Resource Monitor) are general knowledge, *(unverified)* here.

Findings not recorded in the two reviews: D4's advised size leaves the typical peak above its own 90 % trigger (D4);
D7's Internet-limit guard can never act, as no WAN speed is configured (D7); D14 compares PL1 with base power on
models whose Intel default is PL1 = maximum turbo power, and a unit test asserts it (D14); D13's power-mode branch and
D11's QLC threshold read keys no crate writes; a D4 test asserts the absence of words no text contains any more.

---

### D1 BIOS update
- Reads: `bios.version`, `bios.date`, `board.{manufacturer,product}`, `system.{manufacturer,product,sku}`,
  `cpu.microcode`, `cpu.{name,vendor,model}`, agent `bitlocker.*`; facts `data/boards.tsv`, `data/oem.tsv`, one AMD
  microcode fix, the CPU table's Intel group (rules.rs:404-754, 804-886).
- Fires when: the BIOS date is older than the listed release's date and the installed version is not that release
  (rules.rs:462), or the microcode is below a fix of the same family, model and stepping (upper 24 bits,
  facts.rs:151-153; Intel 13th/14th gen K/KF rows: 0x12F). Microcode below a fix: Warning; BIOS only: Info
  (rules.rs:615-619). "Current" needs a fact at most 120 days old (facts.rs:21); a BIOS newer than the listed one is a
  stale fact, insufficient evidence (rules.rs:465-468, 717-723).
- Advises: confirm the newest BIOS at the vendor, read the release notes, suspend BitLocker for one reboot when a
  volume reads on, flash, then restore memory profile, Re-Size BAR, SVM Mode or VT-x and fan curves. No gain stated.
- Ground truth: the vendor's support page (newest non-beta release and its date) for the board or OEM model; the
  BIOS screen for the installed version; AMD-SB-7033 and Intel's microcode guidance for the fixed revisions.
- Failure modes:
  - False negative, likely: no fact for Gigabyte, ASRock or Biostar boards (`boards.tsv` holds ASUS 661, MSI 348,
    Colorful 280, Maxsun 231, Supermicro 38, EVGA 12, NZXT 11 rows) gives insufficient evidence on those boards.
  - False negative, likely: the microcode is compared only on Ryzen 9000 (one AMD fact, facts.rs:282-290), while
    AMD-SB-7033 also covers earlier Zen generations (AMD bulletin; Tom's Hardware 2025; the bulletin did not load here).
  - False negative, certain from 2027-02-03: retail BIOS facts (as of 2026-10-06) stop confirming "current".
  - False positive, possible: an OEM catalog date later than the ROM date; handled by matching the version text, but
    the SMBIOS key and version forms are unverified on real Dell, HP and Lenovo PCs (advisor.md:1442-1444).
  - Wrong advice, possible: an Info "update the BIOS" for a BIOS that is only older than a release, with no fix
    behind it, invites a one-way flash for no measured gain (the release-notes step mitigates). The EntrySign Warning
    concerns a flaw that needs administrator privilege (AMD-SB-7033 summary); its severity is a product choice.
- Evidence today: 25 unit tests (rules_tests.rs), 13 OEM (rules_oem_tests.rs), 5 Intel (rules_cpu_tests.rs), 3 facts,
  1 laptop test; goldens advised (this-machine, edge-*, cpu-i9-13900k*), stale (after-bios-igpu-off), insufficient
  (others); the "current" branch is in no golden. Real: the reference PC (MSI X870E, Ryzen 9 9950X3D) was advised and
  flashed on 2026-10-10 (live audit 0.1.448, LE-03); review AR-10 found D1 calling a BIOS newer than the facts'
  newest "current" (fixed by item 250). Never observed: another board vendor, an OEM system, an Intel processor.
- Depends on: `boards.tsv` (as of 2026-10-06, never refreshed: git log shows only 2026-10-06 commits),
  `oem.tsv` (Dell and HP 2026-10-06, Lenovo 2026-11-12), microcode fact (2026-10-03, "revision number from secondary
  sources"), CPU table (offline knowledge, advisor.md:1562-1567), agent BitLocker facts, the laptop test.
- Confidence: detection Medium: exact where a fact exists, but the facts reach 7 board vendors, 3 OEMs and one AMD
  microcode family; advice Medium: the step sequence is the usual safe one, the need for an Info update is not shown.
- Cheapest validation: check 30 random `boards.tsv` rows and the reference board against the vendor pages for the
  as-of date (about 2 h, no hardware); read AMD-SB-7033's Granite Ridge row for the fixed revision.

### D1 post-BIOS check
- Reads: the latest `bios.version` or `bios.date` change; before and now values of `cpu.microcode`, `vbs.state`,
  `hvci.state`, `gpu.<i>.{resizable_bar,kind,device,name}`, `memory.<i>.configured_speed`, devices paired by identity
  (watch.rs:147-403, devices.rs).
- Fires when: within 14 days of the change (watch.rs:145): VBS or HVCI running before and not now; a GPU's Resizable
  BAR `on` before and `off` now; a module's configured speed lower now: Alert (Warning). Integrated graphics listed
  before and not now, with no other regression: information with a step (D-03, watch.rs:371-391).
- Advises: turn SVM Mode or VT-x on and check Secure Boot; Above 4G Decoding and Re-Size BAR on, CSM off; re-enable
  the memory profile; turn the integrated graphics on again if not deliberate.
- Ground truth: BIOS screens before and after the flash; msinfo32 for VBS; GPU-Z for the BAR; CPU-Z for the speed.
- Failure modes:
  - False positive, possible: a setting changed on purpose after the flash, within the 14 days, is read as a reset:
    the check compares the value before the flash with the value now (watch.rs:166-168, 248-249, 301), so a memory
    profile turned off for instability gives "the flash reset the memory profile; re-enable it", a risky step.
  - False positive, fixed: index pairing raised "Resizable BAR is off again" on the reference PC (LE-03,
    2026-11-01); #85 pairs by identity, and the 0.1.798 audit read "No regression".
  - False negative, likely: firmware TPM reset, Secure Boot, fan curves, PBO and memory timings are not compared.
- Evidence today: 26 unit tests (watch_tests.rs: pairing, iGPU, expiry); goldens after-bios-flash (alert) and
  after-bios-igpu-off (ok); real: one flash on the reference PC (a false alert, then a correct "no regression").
- Depends on: stored snapshots and change events; identity pairing (#85); the 14-day window.
- Confidence: detection Medium: values are compared exactly, the cause of a change is not read; advice High: each
  step restores a setting that was on before the flash.
- Cheapest validation: at the next release for the reference board, photograph the BIOS pages before and after the
  flash and compare them with the item.

### D2 Memory profile
- Reads: `memory.<i>.{part_number,size,speed,configured_speed,configured_voltage,locator,bank,type}`, `cpu.name`,
  `cpu.vendor`; the part-number decoder (part.rs: Corsair, G.Skill, Kingston, Crucial, TeamGroup, Samsung and Lexar
  DDR4); the official-speed fact; AI seconds of the labels; whether the System log is read (rules.rs:977-1313).
- Fires when: every module decodes (size agrees) and the lowest configured speed is below the target: the lowest
  rated speed, or, with two modules on a channel, the CPU's official two-per-channel speed, which needs a fact
  (insufficient evidence without it, rules.rs:1098-1111). A JEDEC kit never fires (rules.rs:1137). Info, confidence
  High (Medium for an undecoded profile kind or a laptop).
- Advises: enable EXPO, XMP or "XMP (DOCP on some boards)", or set the slower kit's speed by hand for mixed kits;
  check UCLK = MEMCLK up to 6000 MT/s (AM5) or 3600 MT/s (AM4); stress test; check Event Viewer for 14 days. Ceiling:
  the bandwidth ratio (+25 % from 4800 to 6000 MT/s on two channels).
- Ground truth: the modules' SPD profiles (HWiNFO SPD page) and the BIOS memory speed; a memory-bound benchmark
  before and after for the gain.
- Failure modes:
  - False negative, likely: modules outside the 7 decoded vendors (SK hynix, Micron, Samsung DDR5 in prebuilt PCs)
    give insufficient evidence; mostly harmless, as such modules rarely carry a profile.
  - False negative, likely: four modules on any CPU but the 9950X3D (the only memory fact, facts.rs:291-301, matched
    as a substring, so the 9950X3D2 too) give insufficient evidence.
  - Wrong advice, possible: a profile far above what the platform runs (a DDR5-8000 XMP kit on a four-slot AM5
    board) is advised; the overclock note exists only with the memory fact (rules.rs:1112-1125).
  - Wrong advice, certain today: the steps imply a watch, but the stability watch does not run (next card); the
    user is told to read Event Viewer by hand (rules.rs:1297-1303).
- Evidence today: 17 unit tests, 2 config tests (laptop, two kits), decoder table, refusal, property and 10^6-case
  tests; goldens advised (this-machine, after-bios-flash, two unknown-profile fixtures), ok (clean, four-dimms,
  single-channel, ssd-fill). Real: advised, then followed (advisor.md:797-798).
  Never observed: XMP or DOCP, four modules, a decoder result against an SPD read.
- Depends on: the decoder; one memory fact (fixed); D9's channel parse (`value::channel_population`); CPU table
  socket for the profile name.
- Confidence: detection Medium: the speed reading is exact, the rating comes from a part-number table never checked
  against SPD; advice Medium: enabling the rated profile is common practice, with a stress test and a rollback.
- Cheapest validation: a table test of 50 real part numbers against the vendors' product pages, plus HWiNFO SPD
  readings from the reference PC and 3 to 5 testers.

### D2 stability watch
- Reads: memory change events that raise a configured speed or voltage or replace a part number (watch.rs:409-432);
  System-log events WHEA-Logger 18, 19, 47, Kernel-Power 41, BugCheck 1001 (inputs.rs:316-320).
- Fires when: any of these events in the 14 days after the change: Alert (Warning); none: Watching until day 14,
  then not shown. Without a System-log source the item is not shown (watch.rs:567).
- Advises: roll back to the official speed or JEDEC (keep a speed already lowered), stress test again.
- Ground truth: the Event Viewer System log over the 14 days; a memory stress test (TestMem5, Karhu).
- Failure modes:
  - False negative, certain today: the collector passes `system_log: None` (perfy-collector
    src/advice_cmd.rs:1822), so the watch never runs in the product.
  - False positive, likely once a reader exists: Kernel-Power 41 after a power cut or a forced power-off, BugCheck
    1001 after a graphics-driver crash, WHEA-Logger 19 from a processor or PCI Express error: the filter reads the
    provider and event ID only (watch.rs:570), not the component or the bug-check code.
  - False negative, certain: non-ECC memory errors are not reported to Windows (the item says so).
- Evidence today: 11 unit tests (watch_tests.rs); golden after-bios-flash (alert); never ran on real data.
- Depends on: a System-log reader (not implemented); change events.
- Confidence: detection Low: its input does not exist; advice Medium: rollback is the standard remedy, but the
  trigger has causes other than memory.
- Cheapest validation: filter the reference PC's System log in Event Viewer for these events from 2026-10-10 to
  2026-10-24 (the EXPO change): 5 minutes, and the first real case.

### D2 SoC voltage alert
- Reads: `cpu.voltage.soc` (source rmsdk, Ryzen Master SDK) over 30 days: peak, peak of the last 24 h, separate
  minutes with a sustained excess (inputs.rs:354-380); the CPU row's socket or the memory type (rules.rs:1582-1590).
- Fires when: AM5; 30-day peak above 1.301 V; the last 24 h not all at or below 1.30 V; at least 2 [P] separate
  minutes each holding 10 [P] consecutive 1 s samples above 1.301 V: Alert (Warning, High) (rules.rs:1467-1481).
  Shorter runs: information, Medium; back within the limit over the last 24 h: information, "Nothing to do".
- Advises: the BIOS update first when D1 advises one; then lower the SoC voltage in the BIOS, or run the memory at
  JEDEC or the official speed.
- Ground truth: the BIOS VSOC value; HWiNFO's SoC voltage on the same seconds; AMD's AM5 limit of 1.30 V (AMD
  statement to the press, April 2023; secondary sources, unverified as the evidence line says).
- Failure modes:
  - False positive or negative, possible: whether the SDK value is the measured VRM output or a requested voltage is
    not documented here *(unverified)*; it was never compared with HWiNFO (the V7 cross-check does not exist).
  - False negative, possible: an excess outside sampled time (boot, memory training before the service starts).
  - False positive, rare: without a CPU row, any AMD processor with DDR5 counts as AM5 (rules.rs:1584-1589), a
    Threadripper or an AMD laptop included.
- Evidence today: 3 rules tests and 1 facts test; goldens soc-voltage-alert and soc-voltage-back; no excess seen on
  the reference PC (the golden's 1.03 V peak is scrubbed fixture data, not a measurement).
- Depends on: the optional Ryzen Master SDK; the CPU table socket; [P] 10 s and 2 minutes.
- Confidence: detection Medium: the run logic is sound, the reading is unvalidated; advice Medium: BIOS first, then a
  manual change, follows AMD's stated fix path (secondary sources).
- Cheapest validation: 15 minutes of HWiNFO logging next to Perfy on the reference PC with EXPO on, idle and under a
  memory stress test, comparing the two SoC voltage series.

### D3 Resizable BAR
- Reads: `gpu.<i>.{kind,vram,bar_max,resizable_bar,device,name}`, `bitlocker.c` (rules.rs:1633-1865). The collector
  writes `resizable_bar` `on` when the largest BAR is at least the dedicated VRAM, else `off` (perfy-collect
  src/inventory.rs:277-282); `kind` from the D3DKMT hybrid flags, else a non-local segment of 0 means integrated
  (perfy-collect src/inventory_platform.rs:752-761).
- Fires when: a discrete GPU (by kind, else the largest VRAM of at least 4 GiB [P]) reads `off`, or unknown with a
  256 MiB BAR: Advised (Info, Medium).
- Advises: check the card's support, check UEFI boot (MBR2GPT if Legacy, with BitLocker suspended), enable Above 4G
  Decoding and Re-Size BAR with CSM off after the BIOS update; turn it off again if a game runs worse. No ceiling.
- Ground truth: GPU-Z's Resizable BAR field and the BIOS settings; the boot mode from GetFirmwareType (Microsoft
  Learn, winbase.h, Windows 8 and later).
- Failure modes:
  - False positive (not actionable), likely: cards without Resizable BAR support (models before 2020) always show a
    256 MiB BAR and are advised; Perfy reads neither the card's PCI Express capability nor the boot mode, although
    Windows reports the boot mode (GetFirmwareType), contrary to advisor.md:215 and rules.rs:1834-1837.
  - False positive, possible *(unverified)*: firmware that resizes the BAR to less than the VRAM reads `off`.
  - Wrong advice, mitigated: CSM off stops a Legacy install from booting; the step names MBR2GPT and its backup.
- Evidence today: 9 unit tests, 2 config tests; goldens advised (edge-rebar-off, after-bios-flash), ok (this-machine
  and others), not applicable (8600G without card); real: ok on the reference PC's Radeon (live audit 0.1.448).
  Never observed: an NVIDIA or Intel card, a card without support, a Legacy install.
- Depends on: inventory GPU keys; D1's order; [P] 4 GiB.
- Confidence: detection High for "BAR smaller than VRAM", Medium for "the user can turn it on"; advice Medium: the
  steps and warnings are right, the gain is game-dependent and not stated.
- Cheapest validation: turn Re-Size BAR off and on in the reference PC's BIOS and compare D3 with GPU-Z; one tester
  inventory from a GeForce GTX 10-series PC.

### D4 Commit pressure
- Reads: 7 days of `mem.commit`, `mem.commit.limit`, `mem.available`, `mem.total`, `mem.pagefile.usage`; process
  rows of the high hours (at most 48 h) for stress tools and the cause; labels; `pagefile.{mode,config,files}`,
  `wsl.config`, `disk.<i>.{class,volumes,system}` (rules.rs:2040-2589).
- Fires when: the typical peak (second-highest daily peak) is at least 90 % of the limit; at least 60 s [P] at 90 %
  outside stress-tool seconds; recurrence on 3 days [P] with 60 s, or one 30 s [P] episode; 1.25 × (peak − RAM) at
  most the RAM; and a page file that is off, custom, or managed by Windows but at 98 % [P] of an unchanged limit for
  10 s [P] (rules.rs:2282-2293). Advised (Warning, Medium); otherwise information.
- Advises: a custom page file, initial at least 1.25 × (typical peak − RAM) and at least 4 GiB [P], maximum twice
  that (at most the RAM); a WSL cap; unload models when the cause names a runtime; with short RAM and a page file on
  a hard disk, the memory steps first and a move to an SSD.
- Ground truth: Resource-Exhaustion-Detector events in the System log (a program refused memory; event ID 2004
  *(unverified)*); the commit limit in Task Manager; an induced allocation test.
- Failure modes:
  - Wrong advice, likely (code reading and arithmetic, not run): the advised size does not bring the typical peak
    below the 90 % trigger. With the design's numbers (RAM 66.09 GB, typical peak 81.94 GB) the step gives 19 GiB
    (20.4 GB), a limit of about 86.5 GB and a ratio of about 95 %. A custom page file is always "advisable"
    (rules.rs:2291-2293), and one already that large removes the page-file step (rules.rs:2479-2490): after the user
    follows the step, D4 stays a Warning with only the WSL or model steps, or with no step. In general, with an
    initial size of exactly 1.25 × (P − R), P / (R + 1.25 (P − R)) ≥ 0.9 holds whenever P ≤ 1.8 R, which is the same
    bound as the cap at rules.rs:2247; only the 4 GiB floor and the rounding up to whole GiB can clear a small overshoot.
  - False negative, possible: weeks whose high seconds fall in hours beyond the 48-hour process-row bound give
    insufficient evidence (rules.rs:2125-2171).
  - Missing input, certain: whether a program was refused memory is not read (the item says so).
- Evidence today: 35 unit tests; no golden reaches the advised branch. The test d4_keeps_a_large_enough_custom_pagefile
  asserts that no action contains "fixed pagefile" (rules_tests.rs:1408-1412), words no text has held since item
  245, so it passes whatever the branch does. Real: three GAME episodes on the reference PC (2026-11-08 to 11-12)
  with a page file Windows enlarged: information (review 2026-11-14, section 3a).
- Depends on: memory telemetry, process rows, labels, page-file inventory; the [P] values; MEMORY_DAYS 7.
- Confidence: detection Medium: the readings are measured, the thresholds provisional; advice Low: the size it gives
  does not clear its own trigger, and the custom-page-file branch can end with no step.
- Cheapest validation: on the reference PC, a 4 GiB custom page file and a program that commits memory in steps to
  95 % of the limit for 60 s; apply D4's size and repeat: the item should clear; read the System log for event 2004.

### D5 X3D configuration
- Reads: `cpu.name`, `cpu.pkg0.ccdC.l3_bytes` or the CPU table's V-Cache layout; `power.plan`, `x3d.service`,
  `x3d.service_start`, `x3d.driver`, agent `game_mode`, `game_bar` (never written); change events of 7 days [P]
  (rules.rs:2700-2910; watch.rs:660-785).
- Fires when: an X3D name with V-Cache on one CCD of two (one CCD of at least 64 MiB L3, else the table) and any of:
  plan not Balanced (name or GUID), service absent or not running, driver absent, Game Mode not on: Advised (Info,
  Medium). V-Cache on every CCD, or no X3D in the name: not applicable.
- Advises: select Balanced; install the chipset package, or set the service to Automatic and start it; install the
  driver; turn Game Mode on.
- Ground truth: the effect claimed, CCD1 cores parked while a game runs (Resource Monitor's Parked column, or
  Perfy's per-core load); AMD documentation (none found; reviewers name the chipset driver, Game Mode and the Xbox
  Game Bar as needed: PCWorld and HotHardware, secondary).
- Failure modes:
  - False negative, possible: an absent or old Xbox Game Bar, which reviewers say the driver uses to detect games,
    still gives "in place" (`game_bar` is not read; D-04 not implemented, item 395).
  - False negative, possible *(unverified)*: the BIOS preferred-cores setting (CPPC) is not read.
  - False positive, possible: a custom copy of Balanced reads as "not Balanced" (rules.rs:2804-2818); whether the
    driver parks cores under such a copy is unverified.
  - False positive, observed: an inventory up to 1 h old advised starting a service that was running (LC-06,
    live audit 0.1.352, 2026-10-15).
- Evidence today: 7 + 5 + 1 unit tests, 5 history tests; goldens ok (this-machine, ssd-fill), advised
  (after-bios-flash, four-dimms), not applicable (CPU fixtures); real: ok on the reference 9950X3D, LC-06 once. The
  parking effect has never been measured.
- Depends on: CPU table (offline knowledge), agent Game Mode, community guidance.
- Confidence: detection Medium: the four settings are read exactly, the Game Bar and the BIOS are not; advice
  Medium: consistent with reviewers' guidance, no AMD document.
- Cheapest validation: on the reference PC, one game for 5 minutes each with Balanced, with High performance and
  with the service stopped, recording CCD1 parking (30 minutes).

### D6 SMR hard disk and SATA link
- Reads: per disk `disk.crc_errors` (SMART 199 raw, ATA only, perfy-model src/metrics.rs:640): oldest and latest kept
  readings, rises of the last 30 days, last rise; disk models and protocol; `disk.<i>.{model,class}`; SMR facts
  (rules.rs:2939-3182).
- Fires when: a count rose on at least 2 separate occasions in the last 30 days: Advised (Warning, High); one rise,
  older rises, a stable non-zero count or a listed SMR model: Watching.
- Advises: shut down, switch the power supply off, reseat or replace the SATA data cable, check both connectors;
  another port and cable if it rises again.
- Ground truth: the history of SMART attribute 199 (CrystalDiskInfo); the vendors' SMR lists.
- Failure modes:
  - False negative (SMR), likely: the list holds 9 models (facts.rs:362-372) and none of Toshiba's SMR drives (P300 4
    and 6 TB, DT02, L200, MQ04: Toshiba, "Use of SMR technology in Toshiba consumer hard drives", April 2020) nor
    the 2.5-inch WD and Seagate SMR models *(unverified list)*.
  - False positive, possible *(unverified)*: a count that rises with link power management or hot-plug rather than
    a bad cable; the 2-rise rule damps it.
  - Document inconsistency: advisor.md:56 and :1545 call the WD80EAAZ an SMR disk; facts.rs:478 treats it as CMR.
- Evidence today: 8 unit tests; goldens watching (this-machine, after-bios-*, ssd-fill), advised (edge-rebar-off);
  real: the reference HDD's count unchanged since 2026-10-04 (live audits 0.1.448, 0.1.798): watching. No rise seen.
- Depends on: ATA SMART reads; SMR facts (fixed, as of 2026-10-03); raw history kept 30 days.
- Confidence: detection High for CRC rises, Low for SMR membership; advice Medium: a cable check is the standard
  remedy for CRC errors; the SMR text only informs.
- Cheapest validation: compare the SMR list with the WD, Seagate and Toshiba published lists (1 h, no hardware).

### D7 Network link
- Reads: the interface with the most traffic in 24 h, its median RSSI, `wifi_degraded` and `wan_bound` episodes of
  the 30-day labels (rules.rs:3194-3326). Tags: weak = RSSI below −67 dBm [P] or PHY rate below 50 % [P] of its
  7-day median during a NET episode; Internet-limited = throughput at 90 % [P] of the user's WAN speed
  (perfy-analyze src/tags.rs:1163-1191).
- Fires when: Wi-Fi primary and at least 3 [P] weak-link episodes that recur (3 days [P] with 60 s [P], or one 10 min
  [P] episode; inputs.rs:146-150, 197-201): Advised (Info, High).
- Advises: a wired link; else less distance and fewer walls, or an access point or mesh node near the PC.
- Ground truth: iperf3 to a LAN host (the Wi-Fi link's capacity) against an Internet speed test at the same place.
- Failure modes:
  - False positive, likely: the guard "an Internet limit never leads to Ethernet advice" cannot act. `wan_bound`
    needs a WAN speed (tags.rs:1189); the collector builds the classifier configuration without one (perfy-collector
    src/analytics.rs:147-167; `ClassifierConfig::wan_bps`, perfy-analyze src/inventory.rs:383-384, is never set). NET
    capacity falls back to the learned P99.9 throughput (perfy-analyze src/score.rs:987-1003), so an Internet-limited
    download is NET ON, and with an
    RSSI below −67 dBm it is tagged weak: "transfers waited for the radio link" on a PC whose Wi-Fi rate exceeds its
    Internet rate.
  - False positive, likely contributor: −67 dBm is a voice and roaming design value, not a throughput limit (review
    2026-11-14, X.network row) *(unverified)*.
  - False negative, possible: interference with a good RSSI and a stable PHY rate.
- Evidence today: 7 unit tests; goldens ok (this-machine), advised (edge-rebar-off); real: no D7 advice recorded in
  the audits; `wan_bound` has never been produced by the product.
- Depends on: the classifier's NET score and tags (all [P], not in calibration run A); the missing WAN speed setting.
- Confidence: detection Low; advice Medium: a cable is right when the radio link is the limit.
- Cheapest validation: one evening on a Wi-Fi PC: a large download at about −60 and −72 dBm with an Internet rate
  below the Wi-Fi PHY rate, plus iperf3 to a LAN host; check which seconds get `wifi_degraded`.

### D8 PATH folder permissions
- Reads: `path.<nnn>.{dir,acl,parent,parent_acl}`, `path.entries`, `path.error`; the collector parses each folder's
  security descriptor (owner, allow entries with write rights, NULL DACL; service SIDs apart) (rules.rs:3638-4001;
  perfy-collect src/inventory.rs:967-1156).
- Fires when: a machine PATH folder writable by a non-administrator (or an untrusted owner, a NULL DACL), or a missing
  folder whose nearest parent lets a non-administrator create it: Advised (Warning, High); network, device or relative
  entries, or an unreadable parent: Advised (Info, Medium); a missing folder only administrators can create: ok.
- Advises: icacls backup, remove inheritance, grant SYSTEM and Administrators full control and Users read and run
  (well-known SIDs), remove the trustee or set the owner, undo with /restore; or remove the PATH entry.
- Ground truth: `icacls` or Get-Acl on each folder; the DLL search order includes the PATH folders (Microsoft Learn,
  "Dynamic-link library search order").
- Failure modes:
  - False positive, rare: a folder owned by the user's own administrator account is writable without elevation, so
    the finding holds (a non-elevated program can place a DLL there).
  - False negative, certain for those: the user PATH, loaded vulnerable drivers and Windows Installer policies are
    not checked (the note says so).
  - Wrong advice, low risk: programs that update themselves in the folder need administrator rights afterwards
    (stated); the commands are parsed by a test (rules_config_tests.rs).
- Evidence today: 14 rules tests, 3 config tests (icacls argument parsing), collector descriptor tests; goldens
  advised (this-machine, after-bios-*), ok (clean); real: seen with a folder writable by Authenticated
  Users and with one writable by a service SID (live audit 0.1.228; goldens scrubbed).
- Depends on: the collector's descriptor parse only; no facts.
- Confidence: detection High: deterministic read of the descriptor; advice High: standard commands with a backup and
  an undo.
- Cheapest validation: create C:\PerfyTest\bin with Authenticated Users Modify, add it to the machine PATH, refresh,
  apply the steps, refresh again (15 minutes, one administrator prompt).

### D9 Memory slot population
- Reads: `memory.<i>.{locator,bank,configured_speed}`, `memory.slot.<j>.{locator,bank,populated}`, `memory.slots`,
  `board.product`; slot-preference facts (slots.rs:224-615).
- Fires when: every module on one channel of a board with slots on another: Advised (Warning; Medium when a locator
  form is unverified or the preference fact is caveated); two modules in dual channel outside the preferred slots
  (5 MSI AM5 boards): Advised (Info); a module's channel unknown: insufficient evidence (never a guess).
- Advises: confirm in the manual; move modules to the other channel's empty slots or the preferred slots; with one
  module, buy a second; static precaution. Ceiling: one against two channels, up to twice the bandwidth.
- Ground truth: the board manual's slot table and the slots themselves; CPU-Z or HWiNFO channel count.
- Failure modes:
  - False negative, likely: locator strings outside the recognised forms give insufficient evidence; only the MSI
    AM5 forms were measured (slots.rs:68-131); the ASUS-style, ASRock-style and Intel forms are unverified.
  - False positive, possible: firmware that lists absent slots, or soldered memory as one module; D9 has no laptop
    or soldered-memory handling (no `is_laptop` in slots.rs), although review AR-07 named D9.
- Evidence today: 17 unit tests, 1 facts test; goldens ok (this-machine, four-dimms), Warning (edge-single-channel);
  real: the reference board's "P0 CHANNEL A/B" and DIMMA2/DIMMB2, measured 2026-10-04: ok.
- Depends on: SMBIOS type 17 strings; slot facts (fixed, "partially verified", facts.rs:376-402).
- Confidence: detection Medium (High on MSI AM5); advice High for the single-channel step, Medium for the preferred
  slots.
- Cheapest validation: ask 5 testers (ASUS, Gigabyte, ASRock, an Intel board, a laptop) for
  `Get-CimInstance Win32_PhysicalMemory` DeviceLocator and BankLabel with a photo of the populated slots.

### D10 OEM update tool
- Reads: `system.{manufacturer,product,sku}`, `board.product`, `oemtool.{dell.dcu,hp.hpsa,lenovo.su,lenovo.vantage}`,
  `oemtool.error`, `oemtool.service_error`, `bios.{date,version}`; tool minimums; `oem.tsv` (oemtool.rs:393-622).
- Fires when: a Dell, HP or Lenovo system with no tool at the documented install paths: Advised (Info, Medium; High
  when the catalog lists a newer BIOS), except a line whose tool Perfy cannot see (Dell consumer or unknown, HP
  business or unknown: ok with a note, oemtool.rs:241-247); a tool below its minimum (Dell Command | Update 5.7.1,
  HP Support Assistant 9.11): Advised (Warning).
- Advises: install or update the vendor's tool, named by model line.
- Ground truth: the PC's installed programs and versions; the advisories DSA-2026-309 and HPSBHF03809.
- Failure modes:
  - False positive, possible: Lenovo Vantage is found through the service `VantageService` of the Commercial Vantage
    FAQ; whether the consumer app installs that service is unverified (advisor.md:554).
  - False positive, possible: the HPSF.exe file version is taken as the HP Support Assistant version (caveat).
  - False negative, certain: Lenovo tools have no minimum version (advisory pages unreadable).
- Evidence today: 25 unit tests, 1 facts test; every golden gives insufficient evidence or not applicable (no OEM
  fixture); real: never (no OEM PC); the SMBIOS key forms are unverified on real machines (advisor.md:1442-1444).
- Depends on: `oem.tsv` (Dell and HP 2026-10-06, Lenovo 2026-11-12), minimums (2026-10-06), install paths.
- Confidence: detection Low: never run on its target hardware; advice Medium: installing the vendor's tool is the
  vendors' own recommendation.
- Cheapest validation: an inventory and the list of installed tools from one Dell, one HP and one Lenovo PC.

### D11 SSD fill level
- Reads: per SSD (class `nvme` or `ssd`), 90 days of daily highest `disk.fill`, the latest fill (15-minute median),
  minute rates of long writes (every second at 50 MB/s [P], runs of 2 min [P]) (ssd.rs:265-618;
  inputs.rs:545-550).
- Fires when: latest fill at least 75 % [P] (65 % [P] on QLC, never applied: no crate writes `disk.<i>.nand`), full on
  3 [P] days, 10 min [P] of long writes on each side, and the full side's median at least 30 % [P] below the emptier
  side's (fill at least 10 points [P] below): Advised (Info, Medium). Full side measured, emptier side short:
  Advised (Info, Low).
- Advises: free space down to the fill at which long writes were fast; keep large copies on another drive.
- Ground truth: a sequential write larger than the drive's cache at the current fill and after freeing space; the
  drive's measured post-cache speed in reviews.
- Failure modes:
  - False positive, likely: the two sides' long writes come from different sources (download, hard-disk copy,
    decompression against an SSD-to-SSD copy); the source is not recorded (ssd.rs:26-27).
  - False positive, likely on PCs installed on a full drive: the Low branch advises on the fill level alone.
  - False negative, harmless: writes shorter than the remaining cache never show the slowdown.
- Evidence today: 20 unit tests, 4 facts tests; golden ssd-fill (advised, Medium); real: the reference SSD at 91 %
  (live audit 0.1.448, D11 "91 % full"); never compared with a controlled write test.
- Depends on: `disk.fill` (DEC-147), minute envelopes, disk class; the [P] thresholds.
- Confidence: detection Low: the measured speed mixes source and drive; advice Medium: freeing space is harmless,
  the gain is unproven.
- Cheapest validation: on the reference SSD (91 % full), a 60 GB sequential write now and after freeing it below
  65 % (about 1 h).

### D12 Integrated graphics memory
- Reads: `gpu.<i>.{kind,vram}`, `memory.<i>.size`, `mem.total`; 7 days of the integrated GPU's 3D, video and compute
  use in seconds not labelled IDLE, and its busy days (cpu_rules.rs:37-278; inputs.rs:629-650).
- Fires when: a reservation of at least 1 GiB [P], a discrete card, at least 1 h [P] of active time, every engine
  below 1 % [P] on average and use on fewer than 2 [P] days (5 % [P] for 60 s [P]): Advised (Info, Medium).
- Advises: the UMA frame buffer (DVMT on Intel) at its minimum, or the integrated graphics off when no screen uses the
  board's outputs (never on a laptop, cpu_rules.rs:256-266). Ceiling: the reservation size.
- Ground truth: the BIOS UMA value; Task Manager's engine graphs over a week; msinfo32 installed against usable RAM.
- Failure modes:
  - False positive, possible: rare use (a monthly encode, a spare screen) falls under the thresholds; the item says
    that later needs are not known.
  - Low value, likely: the reclaimed RAM matters only when RAM runs short; D12 does not read memory pressure.
  - Wrong advice, mitigated: with the integrated graphics off there is no fallback output; the note gives the way
    back (cpu_rules.rs:283-286).
- Evidence today: 9 unit tests, 1 config test; goldens advised (8600g-with-card), ok and not applicable (others);
  real: advised (live audit 0.1.352), then followed
  (LE-03 inventory change); LC-07 noted a 0.2 GiB RAM mismatch with the Now page.
- Depends on: the GPU-kind heuristic; workload labels (IDLE); the [P] thresholds.
- Confidence: detection Medium (High for the reservation, Medium for "unused"); advice High: a reversible BIOS
  setting with its way back.
- Cheapest validation: with the integrated GPU on, compare `gpu.<i>.vram` with the BIOS UMA value and the msinfo32
  difference on the reference PC (one reboot).

### D13 Hybrid processor setup
- Reads: `cpu.hybrid`, else the group kinds, else the CPU table; `power.plan`, `power.plan_guid`, agent `game_mode`,
  `power.mode` (read at cpu_rules.rs:446, written by no crate); game seconds of the 30-day labels; AC and battery time
  over 7 days (cpu_rules.rs:344-619).
- Fires when: a hybrid processor with Game Mode off, the Power saver plan, or the Best power efficiency mode; games
  ran or labels are missing; not a laptop mostly on battery for the plan or mode: Advised (Info, High; Medium on an
  AMD hybrid).
- Advises: Game Mode on; the Balanced plan; another power mode.
- Ground truth: Settings and `powercfg /getactivescheme`; for the claimed effect, the share of a game's threads on
  E-cores with each setting (Perfy's GAME.ecores tag).
- Failure modes:
  - False negative, certain: the Best power efficiency mode is never found (`power.mode` is not written); the
    time series `power.effective_mode` exists (perfy-model src/metrics.rs:716) but D13 reads the inventory key.
  - Wrong advice, possible: Microsoft documents a steadier frame rate with Game Mode; placement on P-cores is not
    documented (the text says unverified), so the gain may be nil; the step is harmless.
- Evidence today: 8 unit tests; goldens advised (i9-13900k fixtures), ok (285k), not applicable (AMD); real: never
  (no hybrid processor).
- Depends on: agent Game Mode; workload labels; CPU table.
- Confidence: detection Medium: settings read exactly, one branch dead; advice Low: the benefit is unverified.
- Cheapest validation: one Intel hybrid tester: one game with Game Mode on and off, comparing GAME.ecores shares.

### D14 Power limits
- Reads: `cpu.vendor` or `cpu.name`; PawnIO series `cpu.pl1.limit`, `cpu.pl2.limit`, `cpu.pl1.time`, `cpu.throttle`;
  CPU table figures; the laptop test (cpu_rules.rs:654-899).
- Fires when: an Intel desktop with PawnIO readings and PL1 or PL2 above Intel's figure by more than 0.5 W, or at
  4000 W or more; the figure is the 2024 default profile on the 13th/14th gen K rows, else base power for PL1 and
  maximum turbo power for PL2 (cpu_rules.rs:799-806): Advised (Info, Medium).
- Advises: select Intel Default Settings, or the board's Intel default limits (Multi-Core Enhancement off on older
  boards).
- Ground truth: Intel's published default profiles; the BIOS; HWiNFO's power-limit fields.
- Failure modes:
  - Wrong advice, likely on those models: 12th gen K and Core Ultra 200S K processors run PL1 = PL2 = maximum turbo
    power at Intel's own default (i9-12900K 241 W: TechPowerUp, Igor's Lab; Core Ultra 9 285K Performance profile
    250/250 W: Tom's Hardware review), but their rows have no default profile (cpus.rs:750, 757-759), so D14 compares
    PL1 with the 125 W base power and advises the defaults the board already runs. The unit test
    d14_compares_pl1_with_the_base_power (cpu_rules_tests.rs:806-821) asserts this outcome for the 12900K.
  - False negative, possible: KS models and Intel processors outside the table below 4000 W: insufficient evidence.
- Evidence today: 7 unit tests, 1 config test; golden cpu-i9-13900k-pawnio (advised); real: never (no Intel
  processor; the PawnIO Intel register path has never run).
- Depends on: optional PawnIO; the CPU table (offline knowledge, `INTEL_FACTS_CONFIRMED` false, cpus.rs:90).
- Confidence: detection Low: never run on its hardware; advice Low: the comparison figure is wrong for two of the
  three Intel generations in the table.
- Cheapest validation: check the table's Intel figures against Intel's default-settings documents and product pages
  (about 2 h, no hardware), then one tester with an Intel PC and PawnIO.

---

## Summary table

| ID | Detection | Advice | Cheapest validation |
|---|---|---|---|
| D1 | Medium | Medium | 30 board rows and the reference board against vendor pages; AMD-SB-7033 Granite Ridge row |
| D1 post-BIOS | Medium | High | BIOS screens before and after the next flash of the reference board |
| D2 | Medium | Medium | 50 part numbers against vendor pages; HWiNFO SPD on the reference PC and testers |
| D2 stability watch | Low (no input) | Medium | Event Viewer on the reference PC, 2026-10-10 to 10-24 |
| D2 SoC voltage | Medium | Medium | 15 min HWiNFO SoC voltage next to Perfy, EXPO on |
| D3 | High (BAR) / Medium (actionable) | Medium | Re-Size BAR off and on in the BIOS against GPU-Z; one GTX 10-series inventory |
| D4 | Medium | Low | Induced commit test with a small custom page file, then D4's size: does it clear? |
| D5 | Medium | Medium | Game with Balanced, High performance, service stopped: CCD1 parking |
| D6 | High (CRC) / Low (SMR) | Medium | SMR list against WD, Seagate, Toshiba lists |
| D7 | Low | Medium | Downloads at −60 and −72 dBm plus iperf3 to a LAN host |
| D8 | High | High | Test folder writable by Authenticated Users in the machine PATH |
| D9 | Medium (High on MSI AM5) | High / Medium | Locator strings and slot photos from 5 testers |
| D10 | Low | Medium | Inventories from one Dell, one HP, one Lenovo PC |
| D11 | Low | Medium | 60 GB sequential write at 91 % and below 65 % on the reference SSD |
| D12 | Medium | High | `gpu.vram` against the BIOS UMA value and msinfo32 |
| D13 | Medium | Low | One Intel hybrid tester, Game Mode on and off |
| D14 | Low | Low | Table figures against Intel's default-settings documents |

## Five weakest points of the setup checks as a group

1. **Facts that age and reach few PCs.** `boards.tsv` is as of 2026-10-06 and has not been refreshed; from 2027-02-03
   no retail BIOS can be called current. It has no Gigabyte, ASRock or Biostar row. The AMD microcode fix covers one
   family (Ryzen 9000), its revision "from secondary sources"; the official memory speed covers one CPU (9950X3D);
   the SMR list holds 9 models; the slot preference 5 MSI boards ("partially verified"); the CPU table and Intel
   figures are offline knowledge; HP's minimum comes from search excerpts, Lenovo has none. D1, D2 with four modules,
   D6, D9, D10 and D14 conclude only inside this coverage: outside it they report insufficient evidence (safe) or, for
   D14, compare with a wrong figure.
2. **Inputs the product never produces.** The System log (`system_log: None`, perfy-collector src/advice_cmd.rs:1822: the stability watch
   never runs, D4 cannot read refused allocations), the WAN speed (D7's Internet-limit guard cannot act), `power.mode`
   (D13), `game_bar` (D5), `disk.<i>.nand` (D11's QLC threshold). The card's Resizable BAR capability and the boot
   mode are not read (D3), although Windows reports the boot mode (GetFirmwareType). Unit tests and goldens feed
   these keys synthetically, so the branches pass their tests while the product cannot reach them.
3. **One PC, one board vendor's naming.** Every real observation comes from one AMD AM5 desktop on an MSI board: D1
   advised then followed, a false post-BIOS alert (fixed by #85), D2 followed, D3 ok, D4 information, D5 ok with one
   stale-snapshot step (LC-06), D6 watching, D8 advised, D9 ok, D11 at 91 %, D12 advised then followed. Never
   observed: Intel (D1's Intel group, D13, D14), OEM systems (D10, OEM D1), the SMBIOS strings of other board vendors
   (D9's unverified forms), NVIDIA or Intel graphics (D3), laptops, AM4 and DDR4 (D2's DOCP texts).
4. **Thresholds and comparisons never checked against the condition they stand for.** The [P] values of D3, D4, D7,
   D11, D12 and the SoC alert were not part of calibration run A, which covered classifier thresholds only. This
   reading found comparisons that contradict their own remedy or measure something else: D4's advised page file
   leaves the typical peak above its 90 % trigger, so the Warning does not clear after the user follows it; D14
   compares PL1 with base power where Intel's default sets it to the maximum turbo power; D11 compares long-write
   speeds whose source differs; D7 calls a link weak at an RSSI that still carries the Internet rate.
5. **Tests prove agreement with the design, not with the PC.** Goldens are generated from the code's output; no
   setup-check reading has been compared with an external reference (HWiNFO V7, GPU-Z, vendor pages, SPD). Some tests
   enshrine or miss defects: d4_keeps_a_large_enough_custom_pagefile asserts the absence of words no text contains;
   d14_compares_pl1_with_the_base_power asserts the 12900K false positive; no golden reaches D4's advised branch, D1's
   "current" verdict or any D10 verdict beyond insufficient evidence. The property tests check structure (evidence
   cited, no firing without inputs), not correctness.

Sources outside the repository: AMD-SB-7033 (amd.com; did not load, summary via search), Tom's Hardware "AMD Zen 5
CPUs also affected by microcode vulnerability" (2025); Toshiba "Use of Shingled Magnetic Recording (SMR) technology in
Toshiba Consumer Hard Drives" (April 2020); TechPowerUp "Intel Core i9-12900K Alder Lake Tested at Various Power
Limits" and Igor's Lab (12900K PL1 = PL2 = 241 W); Tom's Hardware Core Ultra 9 285K review (Performance profile
250/250 W); Microsoft Learn "GetFirmwareType function (winbase.h)" and "Dynamic-link library search order"; PCWorld
"How to use AMD's Ryzen 7000 V-Cache on Windows" and HotHardware (X3D requirements, secondary). No instruction-like
text was found in the repository files or fetched pages read for this part.
