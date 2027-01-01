# Upgrade advisor and reports

The advisor turns inventory facts and the per-workload limiter labels of [analytics.md](analytics.md) into ranked
advice: free fixes first, purchases only after enough evidence per workload, each item with its evidence, an as-of
date and a ceiling rather than a promise. This document specifies the day-0 rules D1-D19, the per-workload telemetry
rules, scoring, the stability watch, Compare statistics and the Markdown report.

Status: implemented in M7a and M7b and extended since; checked against the code 2026-12-31 (0.3.485)

Sources: approved plan §4.6 and §8; detailed plan §3.6; design review PA-1 and PA-5 to PA-13 (`wf_e72bb429-52a`);
analytics research track §7 (`wf_79bd1fb9-077`); security review ADV-01 and ADV-10 (`wf_e7219b8e-765`). Milestones:
M7a (inventory facts, change events, day-0 rules, stability watch), M7b (telemetry rules,
Advice page, report, Annotate/Mark, Compare statistics).

## 1. Principles

- **Free fixes first.** Purchase advice for a resource stays queued until that resource's free fixes are done or do
  not apply.
- **Evidence for every item**: the facts or episodes behind it, the confidence, and an as-of date. Rules that rest on
  secondary sources say so.
- **Ceilings, not promises.** Gains are shown as upper bounds (Amdahl form, §6.3), with their inputs.
- **Category and spec level.** Advice names a category and specification (capacity, rank, speed, refresh rate, VRAM
  class), not products. Product names appear only from the platform-facts file while its entries are valid (§6.4).
- **No online checks.** Perfy has no network access; BIOS, driver and product facts come from the local facts file
  with as-of dates.
- **Never recommends disabling HVCI, VBS or Defender** for performance. It may show their measured cost.
- **The user decides.** BIOS, EXPO, Re-Size BAR and pagefile changes stay the user's decisions; Perfy records them as
  change events and measures before and after (Compare).
- **Scope** includes the display and the network, not only parts inside the PC.
- Report text follows [../dev/report-style.md](../dev/report-style.md): factual, SI units, evidence and an as-of date
  for each claim, no idioms.

## 2. Inputs

- Inventory snapshots and change events (§4): BIOS version and date, board, processor and microcode, memory modules
  (SMBIOS), GPUs (PCI ids, VRAM, BAR size, HAGS), displays (EDID: preferred mode, refresh rates, VRR), disks, network
  adapters, Windows build, power plan, V-Cache driver and service, VBS/HVCI state, pagefile configuration,
  `.wslconfig` hash, PATH-directory ACLs, and the facts of the agent: Game Mode, the Xbox Game Bar and the BitLocker
  state (shell property `System.Volume.BitLockerProtection`).
- Label rollups, episodes and sessions from the classifier.
- System-log events (G-01, REL-F10, item 409): the events the collector's `eventlog` source stored
  ([sensors.md](sensors.md) §20), per UTC day and kind with the first and last time, over the last 30 days within what
  it covered (`inputs::SystemLog`): WHEA-Logger 18, 19 and 47, Kernel-Power 41, BugCheck 1001, Display 4101 and
  Resource-Exhaustion-Detector 2004. Read by the stability watch (§5), D4 and D15. A day of one kind holds at most 100
  stored events and then reads "at least"; an entry that cannot be a reading (no event, times outside its day, a day
  given twice) is left out, and a window that runs backwards is no reading (`LogDay::usable`, `SystemLog::usable`).
- Part-number decoder (Corsair, G.Skill, Kingston, Crucial, TeamGroup; Samsung and Lexar DDR4, JEDEC only): SMBIOS
  reports only the JEDEC speed, so the rated EXPO profile comes from the part number.
- Platform-facts file (§6.4).

## 3. Day-0 rules

Day-0 rules run from the first inventory snapshot. D1, D2, D3, D5, D8, D9, D10 and D13 conclude from the inventory and
the facts file; the others also need stored readings or the System log and say what they wait for. Evidence below is
the reference desktop's state (dummy values, as of 2026-10-03); at runtime each rule re-reads it.

| ID | Trigger | Evidence here | Advice | Cost |
|---|---|---|---|---|
| D1 | BIOS older than the facts file's newest version, or microcode below the fixed revision | BIOS 1.A50 dated 2025-02-14 (596 days); microcode 0x0B404027 | Update the BIOS first, after the BitLocker steps below | free |
| D2 | memory runs below its rated EXPO profile | a 2×32 GB kit whose part number decodes to DDR5-6000 30-36-36-76, 1.40 V, EXPO, at 4800 MT/s, 1.1 V | Enable EXPO after D1, with a stress test and the 14-day stability watch | free |
| D3 | Smart Access Memory (Resizable BAR) inactive | dGPU BAR 256 MiB; no ≥ 16 GiB range in `Win32_DeviceMemoryAddress`; Above-4G decoding on | Enable Re-Size BAR in the BIOS after D1 | free |
| D4 | commit-only pressure | commit peaked at 99.6 % of its limit (81.94 of 82.25 GB); available stayed 18.9-35.1 GB; pagefile peak use 3 % of 5 091 MB (system-managed) | A system-managed page file that Windows enlarged is information (245); otherwise a custom page file size, WSL memory cap, unloading models only when the cause names them; no RAM purchase | free |
| D5 | X3D configuration check | Balanced plan; `amd3dvcacheSvc` running (Automatic); V-Cache Optimizer driver 1.0.0.12; Game Mode on by default; Xbox Game Bar present | Configuration is correct; a change away from it is shown for 7 days (D-05) | - |
| D6 | games on an SMR HDD; SATA CRC count | D: = an 8 TB SMR hard disk of the facts file's list; UDMA CRC count (SMART C7) 12 | Watch D: during GAME; advise a cable check if the CRC count rises twice within 30 days | free |
| D7 | Wi-Fi primary, Ethernet unused | Wi-Fi 6E adapter at 1.20 Gbit/s; Ethernet disconnected | Suggest a wired link only after `wifi_degraded` episodes | free |
| D8 | PATH folder permissions | A folder in the machine PATH that Authenticated Users can modify | Fix the folder's permissions with icacls, with a backup and an undo; a note names what is not checked (utility drivers, Windows Installer policies) | free |
| D9 | memory slot population (DEC-87) | 2 modules in DIMMA2 (P0 CHANNEL A) and DIMMB2 (P0 CHANNEL B) of 4 slots: dual channel in the slots the board's manual prefers *(preference partially verified)* | None (ok) | free |
| D10 | OEM update tool missing, or older than the minimum of the vendor's security advisories (DEC-113) | not applicable here (MSI desktop board, no OEM system) | Install the vendor's tool, or update it | free |
| D11 | an SSD above its fill threshold whose long writes became slower than when it was emptier (next step 47, SSD-FILL), or that does long writes with no emptier period to compare (confidence Low, item 363) | insufficient evidence until `disk.fill` (DEC-147) has recorded emptier and full days | Free space on the drive, or move large files to another drive | free |
| D12 | integrated graphics that reserve at least 1 GiB of RAM and did no work next to a discrete card (CS-C3) | insufficient evidence: 2.0 GiB reserved by the integrated graphics, their use not in the fixture summary | Set the UMA frame buffer to its minimum, or turn the integrated graphics off | free |
| D13 | a processor with P-cores and E-cores with Game Mode off, the Power saver plan or the Best power efficiency mode (CS-C3) | not applicable (one core type) | Turn Game Mode on; Balanced plan; another power mode | free |
| D14 | Intel PL1 or PL2 above Intel's figure for the model, or no effective limit (CS-C3) | not applicable (AMD) | Information: the limits are BIOS settings the user decides | - |
| D15 | stop errors, fatal hardware errors, unexpected restarts or graphics driver resets in the System log over 30 days (G-01) | read from the System log once the `eventlog` source has stored it | Microsoft's steps for a stop error or a fatal hardware error; information with the counts otherwise | free |
| D16 | a drive's SMART 5, 197 or 198 count or NVMe media errors rose in the last 30 days, an NVMe critical warning, or 100 % of its rated endurance used (item 410) | no health reading in the fixture summary | Back up the drive's data first, then run its maker's diagnostic tool | free |
| D17 | less free space on the Windows drive than Microsoft gives for updates: below 3 GB (a monthly quality update, Warning) or 11 GB (a feature update, Info) (item 410; item 419) | the capture predates `disk.<i>.system` and `disk.free` | Free at least the missing amount with Cleanup recommendations, and turn on Storage Sense; information with several drive letters and enough space, or with the fill level alone | free |
| D18 | the Power saver plan, the Best power efficiency mode or Energy saver while plugged in, on every PC (item 410) | Balanced plan; the power readings not in the fixture summary | Select Balanced, another power mode, or turn Energy saver off, unless X3D configuration or Hybrid processor setup gives the step | free |
| D19 | a wired link at 10 or 100 Mbit/s of an adapter that supports 1 Gbit/s (item 410; its type and highest speed in the inventory since item 419) | Wi-Fi only | Check the cable (Cat 5e or better) and the port; information while the adapter's type or highest speed is not in the inventory | free |

### D1 BIOS update

- Evidence: BIOS 1.A50 is dated 2025-02-14. The running microcode 0x0B404027 is below 0x0B404035, the first Granite
  Ridge revision with the fixes of AMD-SB-7055 (RDSEED) and AMD-SB-7033 (EntrySign, whose exploitation needs local
  admin). The board facts (§6.4) list 1.A80 (ROM built 2026-01-08) as the
  newest non-beta BIOS of the MPG X870E CARBON WIFI on MSI's download server as of 2026-10-06; the advice still tells
  the user to confirm on MSI's support page.
- First step, where to confirm (item 441): on a retail board, "Confirm the newest BIOS for this board on ASUS's support
  page (Perfy has no network access; the facts file can be outdated)." names the board maker when `board.manufacturer`
  is one of the board vendors of §6.4 (`boards::Vendor::of_manufacturer`: ASUS, MSI, Gigabyte, ASRock, Colorful, EVGA,
  Maxsun, NZXT, Supermicro; the name is Perfy's own, never the SMBIOS text). Any other, empty or absent manufacturer
  keeps "the board vendor's support page". The step that checks for a newer BIOS reads "Check MSI's support page for
  a newer BIOS". A Dell, HP or Lenovo system keeps its vendor's tools and support page (item 425).
- Facts as lower bounds (DEC-113): a BIOS fact of any age still proves an older installed BIOS outdated; it confirms
  "current" only while at most 120 days old (§6.4). The same applies to the fixed-microcode fact.
- AMD microcode (724): the fact is a lower bound only, because a later fix is known without its revision. A microcode
  at or above 0x0B404035 therefore gets a note, never "current": it "includes AMD's security fixes AMD-SB-7055
  (RDSEED) and AMD-SB-7033 (EntrySign)", AMD has since published AMD-SB-7073 (August 2026), Perfy does not know which
  revision contains it, and a BIOS contains it when its release notes name AMD AGESA ComboAM5PI 1.2.0.3l, 1.3.0.1d or
  a later version. A BIOS that is the newest known release stays ok with that note.
- Order: update the BIOS before enabling EXPO (D2) and Re-Size BAR (D3), because flashing loads BIOS defaults.
- Safety, BitLocker (when it protects a drive): before flashing, keep the recovery key (Microsoft account) and suspend
  BitLocker for one reboot (`Suspend-BitLocker -MountPoint C: -RebootCount 1` in an administrator PowerShell; the
  action names the command). Perfy runs no BitLocker command: the staged helper `prepare-bios-update.ps1` and a
  doctor check of BitLocker left suspended were dropped from V1 (DEC-148 item 1; SG6-04), and the advice text is the
  only step (BC-2400).
- Safety, fTPM: the flash may reset the firmware TPM (AMD fTPM); the Windows Hello PIN may need to be set up again.
- Post-flash checklist for the user: turn EXPO, Re-Size BAR and SVM Mode back on if they were on (382: the memory
  profile or Re-Size BAR may itself be advised, so never "re-enable"); restore fan curves. WSL2,
  virtualization-based security (VBS) and Memory integrity (HVCI) need SVM Mode (Intel VT-x on Intel; both names, with
  both firmware TPM names, when the processor's vendor is not known, `rules::virtualization_setting`, BC-3080).
- Laptops (249, AR-07): on a PC the shared laptop test names (`rules::is_laptop`: a lid, a system battery that is
  not a UPS, a portable chassis form (DSP0134's Portable, Hand Held and Sub Notebook included, stored as `type
  0x08`, `0x0B`, `0x0E`, item 456), or a laptop row of the CPU table; [cpu-support.md](cpu-support.md) §1.2), the
  steps leave out the desktop settings (memory profile, Re-Size BAR, fan curves), add "keep the laptop on AC power
  for the whole update" before the flash, and the defaults step names VT-x or SVM Mode only.
- Severity (250): one rule for both vendors: a running microcode below a fix (a security fix such as EntrySign, or a
  stability fix for processors that can be damaged such as Intel's 2024 fix) is a Warning; an unverified fact
  lowers the confidence, not the severity; a BIOS that is only older than a release is Info. The Intel note for a
  13th or 14th generation desktop processor outside the table (`cpus::raptor_lake_desktop_name`: an i5, i7 or i9
  model number 13xxx or 14xxx with no suffix or F, K, KF or KS) says which models Intel's fix covers (K, KF, KS and
  65 W non-K models) and that the table compares the K and KF models only; any other Intel processor without a
  microcode fact (12th generation, Core Ultra, laptop, 35 W and i3 models) reads "Intel's 2024 fix concerns only
  13th and 14th generation Core desktop processors with a base power of 65 W or more, and this processor is not one
  of them" (382).
- Steps (250): "Read the release notes before flashing: BIOS updates are often one-way ..." after the confirm step;
  the BitLocker step only when a `bitlocker.<letter>` value is `on`, none when every volume is off, and a
  conditional step ("If BitLocker protects a drive, ...") when the state is not read. The summary of an outdated
  BIOS names the release, its date and when the fact was recorded, in the BIOS clause ("the BIOS is older than 1.A90
  dated 2026-08-01, the newest release for this board in the facts file (recorded on 2026-09-20, 14 days ago)"), as
  do the current and the stale verdicts; a fact not older than the day of the advice gets no age (382, BC-3081: it
  read "-2 days old"). An AMD microcode below its fix names both revisions and the fix ("the processor runs
  microcode 0xB404027, older than 0xB404035, the first revision with AMD's security fixes AMD-SB-7055 (RDSEED) and
  AMD-SB-7033 (EntrySign)").
- Newest BIOS, old microcode (382): when the installed BIOS is not older than the newest release of the facts file
  (or newer than it) and the running microcode is below the fix, the item stays advised (Warning) and the summary
  says so: "The installed BIOS is not older than <release>, ..., but the processor runs microcode ...: update the
  BIOS once a newer release is published." The steps are unchanged; the first one confirms the newest release at the
  vendor. With a microcode that includes the fix and no BIOS fact, the insufficient-evidence summary says that the
  microcode includes the fix and that the BIOS cannot be compared with a known release, and when a later fix may be
  missing, that Perfy cannot say whether it has every later fix (724). The certainty reason names
  what was compared: both, the BIOS alone ("no microcode fact covers this processor" or "the microcode was not
  read"), or the microcode alone.
- After the reboot Perfy checks: BIOS and microcode changed; VBS and HVCI still running; the Resizable BAR state;
  configured memory speed; the integrated graphics. Any regressed setting raises an alert. 250 (AR-11): the summary
  names what was compared ("Compared: the microcode, VBS, HVCI, the Resizable BAR state, the memory speed, the
  integrated graphics", the last only when integrated graphics were listed before the change, 382) and a note what was
  not; integrated graphics listed before the change and not now are a candidate regression (the BIOS defaults can turn
  them off), at medium confidence with the step to turn them on again if that was not deliberate; the summary tells
  them apart from a regressed setting ("The integrated graphics are no longer listed after the BIOS change on <date>:
  they were turned off on purpose, as Integrated graphics memory advises when no screen uses them, or by the flash.";
  382; REL-F23, 2026-11-22, BC-3139: D12 advises turning them off when no screen is connected to the board's video
  outputs, and the step's condition names that advice: "if you did not turn them off on purpose, as Integrated
  graphics memory advises when no screen is connected to the board's video outputs, turn them on again"). The same
  class: Resizable BAR off again has the condition "unless you turned it off because a game ran worse with it" (D3's
  own last step), and a lower memory speed reads "the flash may have reset the memory profile. Unless you lowered the
  speed on purpose, re-enable <profile>" (the SoC voltage item, the stability watch and D2's rollback lower it on
  purpose). D-03 (2026-11-22): with no regressed setting they are information (ok,
  Info) with that step, not an alert, since Perfy cannot tell a reset from a choice and an alert would show for 14
  days; with a regressed setting the check is an alert with both steps. The check expires 14 days after the BIOS change
  (`watch::POST_BIOS_DAYS`). 382: VBS and HVCI that stopped get one step, which names the virtualization setting of
  the processor's vendor and Secure Boot; the Resizable BAR step names Above 4G Decoding, Re-Size BAR and CSM, as
  D3's step does.
- Intel (CS-C2, decision CS-D6 option a, [cpu-support.md](cpu-support.md) §7.2): a processor whose CPU facts row
  (§6.4) is in the 13th and 14th generation desktop group (i5-13600K to i9-14900K), with `cpu.model` 0xB7 or 0xBF
  when written, is compared with Intel's 2024 fix of the voltage increase, in its latest revision, 0x12F of May 2025, a
  lower bound like the AMD fix. Below it: "Update the BIOS: the processor runs microcode 0x12B, older than 0x12F, the
  revision Intel released for 13th and 14th generation desktop processors to stop a voltage increase that can make
  them unstable over time." Intel's announcement of 0x12F was read again on 2027-01-01 and names nothing later. The
  list of models is *unverified* (offline knowledge) until a facts review: the evidence says so and the confidence is
  medium (since 250 the severity is a Warning as for AMD's fix; it was Info until a facts review,
  `cpus::INTEL_FACTS_CONFIRMED`, which D14 still reads). A model of the table on another CPUID model, a 12th
  generation or Core Ultra part, and an Intel part outside the table get a note instead. On an Intel processor
  (`cpu.vendor` `GenuineIntel`, else the name) the flash steps say "firmware TPM (Intel PTT)", "XMP" and "Intel VT-x"
  instead of "firmware TPM (AMD fTPM)", "EXPO" and "SVM Mode", and Re-Size BAR points to "Resizable BAR"; AMD texts
  are unchanged.
- Family titles and names (CS-C6, next step 60): an item may carry a title for the processor's family
  (`Item::family_title`; the window, the wire and the report use `Item::title`). On Intel: D2 "Memory profile (XMP)",
  a kit with both profiles enabled as XMP, no UCLK step and no SoC-voltage note (both AMD); D3 "Resizable BAR" with
  no "Smart Access Memory" in its summary; the post-BIOS check, the stability watch, D9's slot note and AI.membw's
  step say XMP instead of EXPO. The memory profile follows the memory generation as well (#113 D2-DOCP,
  `rules::memory_profile`): EXPO on AMD with DDR5 (AM5), "XMP or DOCP" on AMD with DDR4 (AM4, where some boards
  call XMP DOCP; D2's step reads "the XMP profile (DOCP on some boards)"), from `memory.<i>.type`, else the socket
  of the CPU facts row; when neither tells it, the title is "Memory profile" and the texts say "the memory
  profile". One function gives these titles (`advice::family_title`), for the cards and for the
  texts that name a card: AI.membw's purchase is "after Memory profile (XMP)" on Intel (N3A-F05). X.power's
  evidence names only the vendor's limits that held (PL1 and PL2 on Intel, PPT on AMD). The never-say tests read
  the evidence lines and the titles a purchase is queued behind as well (`TelemetryItem::user_texts` includes the
  latter).

### D2 EXPO

- Expected effect: +25 % theoretical bandwidth (DRAM bandwidth = 8 B × channels × MT/s: 76.8 GB/s → 96 GB/s on two
  channels). Per workload: CPU-side LLM tokens/s up to ≈ +25 %; small gain for X3D gaming; modest for builds. T1-06
  (BC-3110): the ceiling reads the channels the modules use as D9 does (`value::memory_channels`: bank locator, else
  device locator; one module is one channel) and says "two channels assumed" only when the locators do not tell.
  Item 410 (BC-3148): the ceiling names its kind, "up to 25 % more, an upper bound from the memory's theoretical
  speed", as the workload ceilings do since item 405 (REL-F04); D9, D11 and D12 do the same.
- Two dual-rank DIMMs: AMD's official speed is DDR5-5600, so 6000 MT/s is an overclock.
- Safety: the first boot may train memory for several minutes; do not power off. Run a dedicated memory stress test
  for several hours, then the 14-day stability watch (§5) runs automatically. While the System log is not read (the
  `eventlog` source covered nothing of the last 30 days, G-01), the step instead tells the user which events to
  look for in Event Viewer over 14 days (H1-08,
  BC-1013): WHEA-Logger 18, 19 or 47, Kernel-Power 41 or BugCheck 1001 that appear after the change (382: WHEA-Logger
  17 is a corrected PCI Express error, not a memory error, and is not named). D-09 (2026-11-22): while the System log
  is read, the step names the same events ("Perfy then watches the System log for 14 days for WHEA-Logger events 18,
  19 or 47, Kernel-Power 41 or BugCheck 1001; on any of them, roll back to ..."); both steps take them from the list
  the watch counts (`inputs::WATCHED_EVENTS`, §5).
- The user checks UCLK = MEMCLK (1:1) in the BIOS up to 6000 MT/s on AM5 (with the setting to change, UCLK DIV1 MODE,
  when it shows 2:1) and up to 3600 MT/s on AM4; above these speeds the step says to leave the memory controller clock
  on Auto, since the BIOS runs it at half the memory clock (2:1) on purpose and a forced 1:1 may not start (382). The
  public SDK exposes FCLK only.
- SoC voltage (250, DEC-209, superseding DEC-181's option A for the trigger; its sane-hour rule stays): the Warning
  needs a sustained excess, a run of `SOC_SUSTAINED_SECONDS` (10 [P]) consecutive 1 s samples above 1.30 V plus the
  series' 1 mV resolution (`SOC_SUSTAINED_ABOVE_MV`), in at least `SOC_SUSTAINED_MINUTES` (2) separate minutes (a
  minute counts for the run that starts in it; `SocFold` counts them per kept hour, so a left-out hour gives none);
  10 s rules out a sampling spike while catching a load phase. A peak above the limit without that is information
  at medium confidence ("a brief reading"). The item applies to AM5 only (the CPU row's socket; without a row, any
  processor the inventory does not show as another platform, since the readings come from AMD's SDK), cites AMD's
  AM5 guidance (1.30 V at most, April 2023, AGESA 1.0.0.7b; secondary sources, unverified) and puts the BIOS update
  first, a manual SoC voltage change only after it. The collector summarises the stored `cpu.voltage.soc` series (the
  SDK's `dSocVoltage`) of the `rmsdk` source over the last 30 days, with the time of the peak and the peak of the last
  24 h: usable samples only (an IMPLAUSIBLE sample is left out, and an hour with an impossible reading is left out
  whole, DEC-181). When the last 24 h has samples and all stayed at or below 1.30 V, the item "D2 SoC voltage" is
  information ("... Nothing to do.", state ok), not a standing Warning (BC-590); with no sample in the last 24 h the
  Warning stays. A summary that cannot be a reading (not finite, zero or negative, above 5 V) is no data.
  On AM5 the D2 card says what was measured ("SoC voltage peak 1.03 V over 30 days, below the 1.30 V limit."; over
  less than a day the span itself, "over 1 min", not a day that was not sampled, 432, BC-3236) or
  "SoC voltage not recorded yet (Ryzen Master SDK)."; elsewhere it has no SoC voltage note, since the limit is AM5
  guidance and the SoC voltage item is AM5 only (382, BC-3080). The alert summary says why the limit matters (AMD set
  it in 2023 after processors were damaged at higher SoC voltages), the brief reading says that the 10 s are in a row,
  and the first step updates the BIOS only when BIOS update advises it (382).
- Rollback: 5600 MT/s or JEDEC.
- Laptops (249, AR-07): the first step says that the laptop's firmware may not offer a memory profile or speed
  setting and to check the maker's manual; confidence medium.
- Two kits (249, AR-09): when the modules' part numbers differ, the first step sets the speed by hand to the slower
  kit's rated speed, timings and voltage on Auto, instead of enabling one kit's profile, and a note names the kits;
  the step ends with the way back (memory speed on Auto) when training or the stress test fails (382).
- Passed above the official speed (382): with two modules per channel, a speed above the CPU's official one and below
  the rating reads "above the CPU's official 3600 MT/s with 4 modules (two per channel) and below their rated 6000
  MT/s", never "the CPU's official speed"; the item stays ok. The texts say "modules", never "DIMMs".
- Modules per channel (item 387, BC-3110): counted from the channels the modules use, as Memory slot population
  reads them (`value::channel_population`), so two modules on channel A are two per channel ("2 modules (both on
  one channel)", with the official speed for two per channel, and a note giving the official speed with one module on
  each of two channels); more than two modules count as two per channel only when the locators do not name the
  channels.
- After a stability-watch alert (item 387): the first step no longer enables the profile that logged the errors; it
  says to set the memory speed by hand below the speed that logged them, timings and voltage on Auto, or to keep
  JEDEC (it was a note beside an "Enable the EXPO profile" step).
- After the SoC voltage alert (REL-F14, 2026-11-22, BC-3138): D2 reads the alert's history in the SoC voltage
  summary of the window. When the alert fired (a sustained excess above 1.30 V on AM5, also when the last 24 h are
  back within the limit and the item is information), the first step, which raises the speed again after the alert's
  "set the memory to JEDEC or the CPU's official speed" step, ends with the limit: "Keep the SoC voltage at or below
  1.30 V, the limit of AMD's AM5 guidance: it reached 1.35 V on 2026-09-24 (see the SoC voltage item), so after this
  change check it in the BIOS and lower it by hand if it is higher." The stability-watch replacement of the step
  keeps that sentence. A brief reading, or a peak never above the limit, leaves the step as it is.
- SoC voltage readings that could not be read (item 530, review 530-correctness-1, 2026-12-21; BC-977, BC-3443): a
  stored block of `cpu.voltage.soc` that does not decode is left out of the summary and named in
  `Telemetry::not_read` (one in the last 24 h leaves the recent peak not known). The readings read decide what they
  show: a sustained excess stays the Warning and "back within the limit" over a last day read in full stays
  information, each with the note "The SoC voltage readings of 4.0 h could not be read: the peak and the minutes above
  the limit are those of the other readings." Otherwise the item is insufficient evidence, never "a brief reading" and
  never no item: "The SoC voltage read 1.35 V on 2026-10-03 (highest over 3 days), above the 1.30 V limit, never for
  10 s or more in a row in the readings Perfy read, but the readings of 4.0 h could not be read, so whether it stayed
  above the limit that long in 2 separate minutes is not known.", "The SoC voltage peaked at 1.10 V ... in the
  readings Perfy read, within the 1.30 V limit, but the readings of 24 h could not be read, so whether it went above
  the limit is not known." D2's note says "SoC voltage peak 1.03 V over 30 days in the readings Perfy read, but the
  readings of 4.0 h could not be read, so whether it stayed within the 1.30 V limit is not known (see the SoC voltage
  item)." instead of "below the limit", and adds "so the peak may be higher" to a peak above it. Whether the alert
  fired is then not known either, so D2's first step ends with the limit without a reading: "Keep the SoC voltage at
  or below 1.30 V, the limit of AMD's AM5 guidance: some of its readings could not be read (see the SoC voltage
  item), so after this change check it in the BIOS and lower it by hand if it is higher." Before, a block holding the
  sustained excess read as seconds without a sample: the Warning became "a brief reading", or no item at all.
- Warranty (REL-F27, 2026-11-22, BC-3140): a first step that runs the memory beyond the processor's specification
  ends with the processor maker's statement, as X.power's PBO note does: with a memory profile on AMD "AMD's warranty
  does not cover a processor run beyond its specifications, which a memory profile can do, even through AMD's own
  settings." (AMD's EXPO page, footnote GD-106: running AMD processors and memory outside AMD's published
  specifications, memory timing and voltage included, voids the warranty, even when enabled through AMD's hardware
  or software); on Intel "Intel's processor warranty may not cover a frequency or voltage set beyond Intel's
  specifications, which a memory profile can do." (Intel's XMP page: "Altering the frequency and/or voltage outside of
  Intel specifications may void the processor warranty"); both pages read 2026-11-22; an unknown vendor gets the
  maker's statement in general words. The hand-set speed of two kits gets it when its speed is above the CPU's
  official one ("which this speed does") or that speed is not known; the step to the CPU's official speed has none.
  The text names no vendor page, so an AM4 card never names EXPO (#113).
- EXPO-only kit on Intel (item 450, 2026-12-06): a kit whose part number gives EXPO as its only profile, on an Intel
  processor, gets the hand-set speed step of two kits with "the kit's rated speed" ("Set the memory speed by hand
  to 6000 MT/s in the BIOS (the kit's rated speed), with the timings and voltage on Auto, rather than enabling a
  profile."), and the note "The kit's rated profile is EXPO, AMD's format, which most Intel boards do not offer
  (they offer XMP), so the step sets its rated speed by hand. A board that lists the EXPO profile can enable it
  instead." It said "Enable the EXPO profile" under the title "Memory profile (XMP)".

### D3 Smart Access Memory

- Enable Re-Size BAR in the BIOS after the update. Perfy verifies through the BAR size after the reboot (change event).
- Laptops (249, AR-07): the first step says that the laptop's firmware may not offer a Re-Size BAR setting and to
  check the maker's manual; confidence medium.
- Preconditions (249, AR-06, AR-09): Windows reports neither the card's Resizable BAR support nor the boot mode, so the
  steps check both before the BIOS setting: the card's specification (most cards since 2020 support it); BIOS Mode
  UEFI in System Information, since Re-Size BAR needs CSM off and a Windows installed in Legacy mode on an MBR disk no
  longer starts then (convert first with MBR2GPT, `/validate` then `/convert` with `/allowFullOS`, after a backup).
  MBR2GPT converts a disk with BitLocker only while protection is suspended, and BitLocker's protectors are made again
  after the switch to UEFI (Microsoft's MBR2GPT documentation): the step says so when `bitlocker.c` reads on, as a
  condition when it is not read, and not when it reads off (382). The last step says to turn it off again if a game
  runs worse, except with an Intel Arc card (REL-F13, 2026-11-22, BC-3137: a discrete GPU of PCI vendor `8086` among
  the cards D3 evaluates; the BIOS setting is one for every card): Intel states that Resizable BAR "must be enabled
  for optimal performance in all applications" with its Arc A-Series and B-Series cards (Intel support 000091128,
  reviewed 2025-12-02, and 000092416, reviewed 2024-12-03, read 2026-11-22), so the last step there reads "Perfy
  checks the BAR size after the reboot. Leave Re-Size BAR on: Intel states that it must be on for optimal performance
  in all applications with its Arc graphics cards." Confidence medium; an evidence line names the preconditions not
  read.
- Names and sizes (382): the summary names the card by `gpu.<i>.name` (else "GPU <i>" with its PCI id) and, for one
  card, the BAR and graphics memory sizes ("the processor reaches only 256 MiB of its 16.0 GiB of graphics memory at
  a time, through a window called the BAR"); the note on an adapter not evaluated names it the same way and says
  why ("Windows reports it as integrated graphics").
- Names (PG-10): "Smart Access Memory" is AMD's name for Resizable BAR with an AMD processor and an AMD graphics
  card. The card's title is "Smart Access Memory (Resizable BAR)", the summary says "Resizable BAR (Smart Access
  Memory) is off" and D1's flash step points to "see Smart Access Memory" only when the processor (`cpu.vendor`,
  else the name) and the primary GPU (the window's order over every GPU: discrete first, then the most VRAM; PCI
  vendor `1002`) are both AMD (`rules::smart_access_memory`); the summary tests every GPU it names, not the primary one.
  Any other pair (an NVIDIA or Intel card, a primary GPU without a device id, no GPU, an unknown processor) reads
  "Resizable BAR"; a primary GPU without a device id is not replaced by the next GPU that has one (N4-ANL-02).

### D4 Commit-only pressure

- Custom page file size on C: (never "fixed", 245) with initial size I ≥ P / 0.85 − R (REL-F01, 2026-11-22; P the
  typical peak commit, R the RAM; `rules::PAGEFILE_TARGET_RATIO`), so that once the size is in use the typical peak
  is at most 85 % of the commit limit R + I, under the 90 % that triggers D4: 29 GiB here (81.94 GB / 0.85 − 66.09 GB
  = 28.2 GiB, rounded up). Rounded up to whole GiB, or to whole MiB where whole GiB would exceed the RAM; at least 4
  GiB and at most the size of RAM, assuming the peaks of the 7 days recur (DEC-204: the size is a bound from the
  measured peaks, with its assumption); maximum ≥ 2 × that (at most the RAM), and never below the largest page file
  Windows used in the window (the highest limit of the high seconds less the RAM, a lower bound of what Windows
  allows). Free and reversible. Before REL-F01 the size was 1.25 × (P − R), which left P / (R + I) at 90 % or more
  whenever P ≤ 1.8 R (19 GiB and 94.7 % here): D4 stayed advised after its step was followed.
- No size that would not clear the trigger (REL-F01, BC-3134): when the size needed exceeds the RAM (P above about
  1.7 R, below the unusual peak of DEC-142), D4 stays advised without a size step and says "No page file up to the
  size of the RAM keeps the typical peak at or below 85 % of the commit limit: with a page file of <the RAM>, the
  typical peak would still be at <share>, so no size is given."; when the custom page file already has the size D4
  would advise while the trigger holds (the limit at the typical peak was below the RAM plus that size), D4 gives no
  size step and says that the peak came before the page file had this size, or Windows could not create it at this
  size, and that a larger page file would not clear this. The page file off stays a Warning with its step (with the
  page file off the limit is the RAM, so the size needed is always below it). The optional size of a page file
  Windows manages follows the same rule: none when no size up to the RAM clears the trigger (a custom size is always
  advisable, so a size that did not clear it would turn the information into advice). Follow-the-advice tests set
  the size in the inventory and the limit it gives in the telemetry, evaluate again and check that D4 clears
  (`rules_tests.rs` `d4_clears_once_its_size_is_set_whenever_the_peak_is_at_most_1_7_times_the_ram`).
- No step that applies (item 410, BC-3171): when neither case above leaves a step (no size step, and neither a WSL cap
  nor unloading models applies, nor a move to an SSD), D4 is information written for the case (ok, Info), not an
  advised item without a step shown by the generic fallback (`NO_STEP_NOTE`): the summary keeps the reading and ends
  with "Perfy gives no step for this: no page file up to the size of the RAM would clear it (see the notes)." or "...:
  the custom page file already has the size that would clear it (see the notes).", the recurrence note reads
  "Recurrence: ..." instead of "Advised: ...", and the RAM note has no free fixes to wait for. Why information and not
  a larger page file: DEC-142 keeps the advised page file at most the size of the RAM, and no other documented step
  applies; with a WSL or model step D4 stays advised with it.
- Wording (item 373, 2026-11-21): each summary names its subject in plain words once, "the commit charge (the
  memory programs reserved)" and "the commit limit" (the RAM plus the page file); the advised summary opens with
  what happened and what it means ("Programs reserved almost all the memory Windows can promise them: ... At the
  limit, a program that asks for more memory is refused and may close or crash."), then the page file, then the
  RAM; a page file Windows manages that was enlarged and also stayed flat at the charge reads "enlarged it N times;
  at other times the limit stayed the same" (the rises and the flat run are not ordered in time), one never
  enlarged "did not enlarge it". The WSL step names the 30 days
  of the workload labels its VM seconds come from. The page-file action gives the sizes in GiB, the dialog's path
  (Win+R, SystemPropertiesPerformance,
  Advanced, Virtual memory, Change) and the MB numbers to type; the reason for the sizes is a note. Durations
  are written as durations ("longest episode 26 min"), and the RAM is named once in the summary and once in
  the closing "More RAM:" note.
- When it advises (245; DEC-204, DEC-205): the state needs (a) recurrence, at least 3 UTC days with 60 s or more at
  90 % of the limit, or one episode of 30 s or more (the high seconds merged when 15 s apart or less); and (b) a page
  file that is off, custom (a custom page file of the size above with the trigger met gets the note of the previous
  bullet, REL-F01) or a mode not read, or managed by Windows
  (`pagefile.mode` `automatic` or `system managed`) with commit at 98 % or more of an unchanged limit for 10
  consecutive seconds (Windows did not, or could not, enlarge it). Otherwise D4 is information (state ok, severity
  Info): with a page file Windows manages whose limit rose, "Windows enlarged the page file N times when the commit
  charge (the memory programs reserved) reached the commit limit (the limit rose to X GiB), as it is designed to;
  Perfy does not read whether a program was refused memory" (with the System log read, the clause after the semicolon
  is what the log shows instead, G-01 below), with one optional step (a
  custom initial size to avoid the waits while Windows enlarges it, its maximum never below the largest page file
  Windows used, which the step gives, and the dialog's path); without a rise, "Windows manages the page file and
  could still enlarge it: the charge never stayed at 98 % of an unchanged limit for 10 s" (382: no "nothing
  failed"); without recurrence, the days and the longest
  episode against the thresholds. A rise counts once per run of consecutive rising seconds after a second at 90 %.
- Windows' low virtual memory warnings (G-01, REL-F10, item 409; `rules::d4_low_memory`): Resource-Exhaustion-Detector
  2004, "Windows successfully diagnosed a low virtual memory condition", which Windows logs when "the system commit
  charge reaches a critical level" (Microsoft Learn, archived, "Event ID 2004 — Resource Exhaustion Detector",
  2010-02-02, read 2026-11-22). The same page calls it "a normal condition" that needs no action, so D4 takes the
  warnings as evidence that Windows ran short of virtual memory, never as a trigger: they change no state, step or
  figure. With the System log read, D4 cites their count over the window read (an evidence line
  "Resource-Exhaustion-Detector 2004: N from <day> to <day>") and says it in plain words, "Windows logged a low virtual
  memory warning 3 times from 2026-10-23 to 2026-11-22, the last on 2026-11-20" or "Windows logged no low virtual
  memory warning from ... to ...": in the summary of a page file Windows enlarged, in place of "Perfy does not read
  whether a program was refused memory", and as a note of every other concluded item. While the log is not read, the
  missing input "System log: Resource-Exhaustion-Detector events (a program refused memory) are not read, so whether
  anything failed is not known" stays (in the branches past the cap check, as before).
- Confidence (245): the readings are measured (the ok verdicts on the readings alone stay high), what they mean for
  the page file is inferred, so advice, the growth information and "a stress test or a leak" are at most medium.
- The RAM (245): "the RAM was short too" needs 60 s or more below 10 % available on 2 days or more; less is a
  measured note ("Available memory fell below 10 % of the RAM for 7 s in all, 3 times, longest 4 s"), the low
  seconds in runs of consecutive seconds (a missed sample does not split a run).
- Page file on a hard disk (D-10, 2026-11-22): when D4 advises and the RAM was short too, the drive letters of
  `pagefile.files` are mapped to the disk whose `disk.<i>.volumes` lists them; a page file on a disk whose
  `disk.<i>.class` is `hdd` changes the steps. The steps that free memory (the WSL cap and unloading models, when they
  apply) come before the page file steps; a note says why: "The page file is on D:, a hard disk: while the RAM is
  short, Windows moves memory to the page file and reads it back 4 KB at a time when a program needs it, and a
  7,200-rpm hard disk handles about 800 KB per second of such transfers (Microsoft's page file guidance), so programs
  wait for the disk." (the rate is Microsoft's figure for 4 KB transfers, "How to determine the appropriate page file
  size for 64-bit versions of Windows", 2026-02-12). When a disk of class `ssd` or `nvme` has a drive letter (the
  Windows disk first, `disk.<i>.system`), the size step names that drive instead of C:, and a free step moves the page
  file there: it turns off the page file on the hard disk's drives in the same dialog ("select D:, No paging file,
  Set"), or, when no size step is given for a page file Windows does not manage (the custom sizes are already large
  enough, or no size up to the RAM clears the pressure), first gives the SSD's drive the sizes the hard disk's drive has
  now; with a page file Windows manages and no size step (no size up to the RAM clears the pressure, REL-F01), it gives
  the SSD's drive a page file Windows manages ("select C:, System managed size, Set"). A drive whose disk or class is
  not in the inventory, or a `pagefile.files` not read, gives no note and no move step; with the RAM not short, the
  steps are unchanged.
- Cause and episodes (DEC-206, 245): the cause line of §7 from the process rows D4 already reads for its stress-tool
  check (`advice_cmd::StressHours`, no extra read): before its first read, D4 names its high seconds
  (`advice_cmd::SecondSet`, one bit per second of the window), and each block read keeps, per hour, for the wanted
  seconds without a stress tool, the 3 images with the most private bytes (processes of one image summed) with their
  share of the second's private bytes (rows and "other" bucket); seconds whose hour was not read are unattributed.
  The labels come from `label.workload` of the same seconds (an optional read; a read error is named in the Inputs
  paragraph and as a missing input of D4). Without any row read, the cause comes from the stored COMMIT episodes of
  the window, each cut to it; without either, "not attributed" and why. The when line
  lists the high-second episodes (count, days, total, the 3 longest).
- The typical peak (DEC-142, D4-ROBUST) is the second-highest of the daily (UTC) commit peaks of the 7-day
  window, the highest when one day only has data; a day needs 1 h of data to count unless no day has. Seconds in
  which a known stress tool runs (`workload::is_stress_tool`: OCCT, Prime95, AIDA64, y-cruncher, FurMark,
  Cinebench, Linpack, LinX, HCI MemTest, TestMem5, Karhu; prefix rules refuse installers and updaters, BC-314) are
  left out of the daily peaks and of the 90 % seconds. They are found in the process rows of the same second; a
  second without process rows is not a stress second. The rows of at most 48 hours are read (BC-975), within the
  evaluation's bound of 48 four-hour block reads shared with H1-04 and H1-01 (`advice_cmd::STRESS_BLOCKS_MAX`,
  BOUND-FOLLOW, next step 45; the Inputs paragraph names it when it left hours not checked; a block that the
  worker's memo answers counts as a read, item 503, §12.5a). D4 reads first (its 7
  days span at most 43 blocks), then H1-01, then H1-04 (N4-COL-01). The hours of the daily peak candidates come
  first: a peak candidate in another hour is not checked and the day gives no peak (N4-COL-01, BC-2686:
  `MemorySummary::peak_days_not_checked`; a lower second of that day would understate it), a high second in
  another hour counts as high, apart (`MemorySummary::commit_high_not_checked`, with the high seconds whose rows did
  not read), and the Inputs paragraph gives the count; when the 60 s rest on such seconds, D4 gives insufficient
  evidence (N4-DSR-F-01, BC-2730). With a day not checked, D4 does not say
  that the pressure does not recur (insufficient evidence, the missing process rows named), and a size from the
  other days carries a note that it may be too small. The other days give a typical peak only when two or more were
  checked: one checked day's peak may be the one extreme day, so with one, D4 gives insufficient evidence too
  (N4-DSR-F-02). An hour whose rows do not read is unknown (L3, BC-977): its
  seconds are not peak candidates, the day's peak falls to the next second of a readable hour, and the Inputs
  paragraph names the error. D4 also states the seconds so skipped in its own evidence, next to its typical peak
  (`MemorySummary::peak_seconds_unreadable`; item 611, review 611-robustness-1, BC-820): "daily commit peaks: 240 of
  the days' highest seconds left out because their process rows could not be read to tell whether a stress tool ran,
  so the typical peak may be too low", since the Inputs line of the stress tools is an optional line, which the
  reply's cap of Inputs lines cuts first ([ipc.md](ipc.md) §6.3; test
  `advice_points_tests::d4_states_the_peak_seconds_whose_process_rows_did_not_read`). A stored process block of the
  analysed group that does not decode is such a read for
  the hours of its 4 h block, for D4, H1-01 and H1-04 alike (item 503; before, its hours read as having process rows
  and no stress tool), and so is one that the daily job's process step or an upgrade's blob rewrite moved to
  quarantine (item 513, BC-3401; before, its hours read as having no process rows from then on); another group's
  block that does not decode changes nothing (the quarantine keeps no group: a quarantined block at a start where the
  analysed group has a stored block is another group's). One extreme day cannot size the
  advice (BC-950).
- Memory readings that could not be read (item 530, BC-977; `Telemetry::not_read`, §12.5a): a stored block of
  `mem.commit` or `mem.commit.limit` that does not decode leaves its seconds out, so the daily peaks, the high seconds
  and the recurrence are lower bounds. D4 then concludes only what the readings read show: the advised item when they
  show the pressure (a typical peak at 90 % of two daily peaks or more, 60 s, and the recurrence), with a note that
  the size may be too small ("The readings of the commit limit over 2.0 h could not be read: the size comes from the
  other readings and may be too small."); the stress-test checks of the high seconds (insufficient evidence when
  their process rows were not checked) and the peak above the cap ("most likely a stress test or a memory leak",
  information), which the readings read already show. Otherwise D4 is insufficient evidence, never "stayed below 90 %"
  or "not often enough": "The readings of the commit charge (the memory programs reserved) over 24 h of the last 7
  days could not be read, so whether the charge stayed at 90 % of the commit limit (the RAM plus the page file) or
  more, and how often, is not known." The texts name each series not read with its own time (review 530-tests-7: the
  commit limit alone was named "the commit charge readings", and two series' times were merged into the larger one).
  A block of `mem.total` after the newest reading of the RAM read leaves the RAM not known (review 530-tests-3): D4
  then judges nothing against the RAM (the cap, the sizes, whether the RAM ran short; the summary names no RAM figure)
  but keeps what the RAM does not decide, the information that the pressure does not recur often enough or that
  Windows enlarged the page file; an item that would size the page file is insufficient evidence ("... or more for
  4.0 h, often enough for advice, but the newest reading of the RAM Windows sees could not be read, so Perfy cannot
  compare the peak with the RAM to size the page file."). A block of `mem.available` leaves the RAM's shortage not
  known (no "the commit limit ran short, not the RAM"). A block of `label.workload` that holds a high-commit second,
  in place or moved to quarantine, leaves out the labels of that UTC day's high seconds; the other days' labels make
  the cause's labels, and the Inputs paragraph names the days and the first block ("workload labels of the
  high-commit seconds: 1 day left out, a block of the labels did not read (label.workload: the block of ... does not
  decode (...))", in the line a read error of the labels takes, BC-820; a read error of the labels wins and the line
  names it only). D4 states the days in its own evidence too, right after its cause and episodes lines
  (`CommitDetail::labels_days_left_out`; items 575 and 559, BC-820): "workload labels of the high-commit seconds: 1 day
  left out (2026-10-05) because a block of its labels could not be read, so the workload of that day's high-commit
  seconds is not known" (at most three dates, then "and N more"), since the reply's cap of 16 Inputs lines cuts the
  labels line before any other line of the paragraph ([ipc.md](ipc.md) §6.3; test
  `advice_points_tests::d4_states_the_day_its_labels_left_out_when_the_reply_cuts_its_inputs_line`). The high seconds
  of a day left out count in the labels' shares as "labels not read" (review
  575-tests-1): 1 000 s labelled Local AI next to a day of 3 000 s left out is 25 % of the seconds, not 100 %, so it
  gives no "unload the models" step. When every day of high seconds is left out, the labels are a missing input of
  D4, "telemetry label.workload of the high-commit seconds (not read)", the words D4 uses after a
  read error too (I3); since review 611-tests-2 they no longer end "named in the inputs", as the labels line that names
  a read error is an optional Inputs line, which the reply's cap cuts first. One without a high-commit second leaves out
  nothing. Item 575 (BC-3494): from item 530 to item 575 such a block was a read error of the labels of the whole
  window, for as long as a quarantined block stayed in it.
- Above the cap: when 1.25 × (typical peak − RAM) exceeds the RAM, D4 advises no pagefile. It says the commit peak
  is unusual and names the process with the most private bytes in that second ("The commit charge (the memory
  programs reserved) reached 249.5 GiB while occt.exe held 190.0 GiB: most likely a stress test or a memory leak, so
  no page file change is advised."): information, not a fix.
- Only stress-tool seconds at 90 % of the limit (the typical peak and the other seconds are below): D4 is ok and
  says that a stress test pressed commit; nothing is advised. A typical peak below 90 % of the limit is ok too: the
  summary counts the days that reached 90 % and says that a change needs the typical peak at 90 % (382: no claim
  that the pressure does not recur). Without any second at 90 %, the summary says that the charge stayed below it
  over the hours of memory data.
- Cap WSL memory: WSL2 runs without a `.wslconfig`, so its default cap is 50 % of RAM.
- Unload idle LLMs (item 387, one wording for every item, `words::UNLOAD_MODELS`: Ollama's `ollama stop` with the
  model's name or `keep_alive` set to 0, LM Studio's Eject or `lms unload`); models resident in VRAM likely raise
  system commit, since
  every WDDM allocation has a committed backing store. Only when the cause names an inference runtime
  (`workload::is_inference_runtime`) among its 3 images, or local AI labels cover 50 % or more of the labelled high
  seconds (245, DEC-206; AI seconds elsewhere in the window are not a cause).
- The WSL step follows the stored labels of the 30-day telemetry window (`Telemetry::workload_use`, H1-22,
  BC-1012): named when VM seconds exist, left out when the labels show none, worded as a condition ("If you use
  WSL2, ...") when no labels were read. While virtual machines hold about half of the RAM (`vm_at_cap` ≥ 60 s), D4
  advises no lower cap (H1-07, BC-1011); item 387 (T4-09, BC-3118): its note says "Virtual machines held about half
  of the RAM together for <time> in the last 30 days", since the tag adds up every virtual machine at any time of
  the labels' window, and names no BUILD.vmcap title (that item exists only for builds, and its title depends on
  `vmmemwsl`). Item 410 (BC-3156): the note goes on "half of the RAM is WSL's memory cap unless .wslconfig sets
  another, so no lower WSL cap is advised", as BUILD.vmcap says since item 405; it called half of the RAM "WSL's
  default memory cap" as if that were the cap in force, while Perfy does not read the file. Without a usable
  `mem.available` sample D4 says available memory was not measured instead of "commit-only pressure" (H1-15,
  BC-1013).
- RAM purchase only through the MEM rule of §6.2 (physical pressure), never for COMMIT alone.

### D5 X3D setup

- CCD0 (LP 0-15, 96 MiB L3) carries the V-Cache. The configuration that keeps games on the cores with V-Cache
  (Balanced plan, the V-Cache service and driver, Game Mode) is in place; with it, Windows parks the other core
  chiplet (CCD) while a game runs. These requirements come from community guidance; no AMD document was found
  (confidence Medium, said by the certainty sentence only since 382). D-04 (2026-11-22, item 395): the agent reads
  whether the Xbox Game Bar is installed for the user (`game_bar`, §11), and `game_bar` `absent` adds the Info step
  "Install the Xbox Game Bar from the Microsoft Store: AMD's guidance for these processors asks for it with Game
  Mode, and reports say the V-Cache driver uses it to detect games." after the other steps (a passed card becomes
  advised, Info). With `present`, the passed summary names the Xbox Game Bar among what was checked; with `unknown`
  (the query failed) or any other value the passed card notes "Whether the Xbox Game Bar is installed is not known:
  Perfy's agent could not read it.", and with no key (no agent report) "Whether the Xbox Game Bar is installed is not
  known yet: Perfy's agent reads it while you are signed in."
  Source of the step: AMD's setup guide for the Ryzen 9 7950X3D and 7900X3D (community.amd.com, February
  2023; its address now redirects to AMD's community notice) asks to turn Game Mode on and to install and update the
  Xbox Game Bar (5.823.1271.0 or newer), as reported by TweakTown (2023-03-02) and Tom's Hardware; it gives no
  reason, so the game detection rests on press reports. The AMD chipset release note read (7.06.02.123, 2026-11-22)
  does not mention the Game Bar. Why the agent reads it: the one registry read Microsoft documents for the Store apps
  installed for the current user (`HKCU\Software\Classes\ActivatableClasses\Package`, "Find the Application User
  Model ID of an installed app", 2024-10-31) finds no such key on a Windows 11 build 26300 PC that has the Game Bar
  installed, while the documented package query `GetPackagesByPackageFamily` (appmodel.h) answers for the calling
  user only, so the service in session 0 cannot ask it.
- When the power plan leaves Balanced, the service stops, the driver is removed or Game Mode is turned off, the card
  shows the change for 7 days (`ALERT_DAYS`, D-05). It is no alert: the state comes from the current values.
- 250: the incomplete configuration is Info, not Warning (community guidance); the plan step names the active plan
  (a custom copy of Balanced reads as another plan; `custom` reads "a custom plan, not Balanced itself", 382); the
  evidence gives the L3 per CCD in MiB; the certainty sentence says that Perfy's facts hold no AMD document, not that
  none exists.
- Steps (382): a service that is not installed (`x3d.service` `absent`) gets one step, to install AMD's chipset
  driver package, which installs the service and the driver; a stopped service whose start type is not Automatic is
  set to Automatic in Services, then started. D-05 (2026-11-22): the change history lists only power plan changes
  away from Balanced (by name or GUID), as it lists only regressions of the service, driver and Game Mode keys: a
  change to Balanced is a fix, and a change between two other plans adds nothing to the plan step. A listed plan
  change that was undone reads "is Balanced again".
- Scope (CS-C2): the V-Cache layout comes from the inventory's L3 size per CCD (`cpu.pkg0.ccdC.l3_bytes`: one CCD of
  at least 64 MiB, two equal CCDs of at least 64 MiB, or two different with the larger at least 64 MiB), else from
  the CPU facts table (§6.4). V-Cache on the only CCD (5800X3D, 7800X3D, 9800X3D, ...) or on both CCDs (9950X3D2) is
  not applicable and says why: "V-Cache is on every core of the Ryzen 7 9800X3D: Windows needs no core preference,
  so there is nothing to set. Confidence high: its only core chiplet has 96 MiB of L3, read from Windows." An X3D
  name with neither gives insufficient evidence ("This processor is not in Perfy's CPU table, and Windows did not
  report the L3 cache size of each core chiplet: which cores have V-Cache is not known."). When Windows did report the
  sizes and none reaches 64 MiB, the text says what was read ("... and Windows reports 32 MiB of L3 on each core
  chiplet (CCD): no core chiplet with 3D V-Cache, so which cores have V-Cache is not known."; item 440); the
  "did not report" text stays for sizes that are absent or do not parse. Only one V-Cache CCD of two runs the
  configuration
  check, with this machine's texts unchanged.
- No V-Cache (CS-C6, cpu-support.md §7.1, §8.3): a processor whose name has no X3D model is not applicable under the
  title "Core placement for games" ("Nothing to set: the AMD driver and power plan settings that keep games on one
  core chiplet apply only to some AMD Ryzen 9 processors, and this processor is not one of them.", 382): no text
  names V-Cache or X3D on such a processor, Intel included.

### D6 SMR HDD and SATA link

- D: holds games on an SMR drive (rated workload < 55 TB/year). Telemetry rules (`stutter_disk`, DISK D: during GAME,
  `smr_cliff`) decide whether moving games to NVMe is advised.
- The CRC count of 12 may be historical; an increase while Perfy is monitoring suggests the SATA cable or connection.
- Recurrence (248, DEC-205, AR-04): the collector counts the rises of `disk.crc_errors` between consecutive samples
  (`CounterSpan::rises`, `last_rise_at`; a fall, a counter reset, is no rise). One rise is one event (a loose cable
  or a single disturbance): watching, with the sentences "The SATA link error count of <model> rose once in the last
  30 days, on 2026-10-03, to 747. One rise can come from a single electrical disturbance or a cable that was moved;
  Perfy advises a cable check if it rises again within 30 days." Advised from `D6_RISES` (2) separate rises, the
  summary naming them, the date of the last and the count reached. A rate is not used: one rise of many errors is
  still one event.
- Window (D-06, item 390, review T2-10): only the rises of the last `D6_RISE_DAYS` (30) days before the evaluation
  count. The collector still reads every kept reading of `disk.crc_errors` (`advice_cmd::disks`, from the series'
  first sample): `first` and `first_at` stay the oldest kept reading, the highest value before the window is known
  (a low reading just before it is no rise inside it, review I1), and `last_rise_at` dates the last rise of all
  kept readings; `counter_rises` counts only the rises at or after `now − 30 days`. A successful cable change stops
  the rises, and the item is no longer advised at most 30 days after the last one; a rise after the change still
  counts. A count that rose while Perfy kept readings but not in the last 30 days is watched: "The SATA link error
  count of <model> is 751 and has not risen in the last 30 days; it last rose on 2026-08-30." The window is the same
  for every history choice: raw readings are kept 30 days by default, so before item 390 the kept history set the
  window, which "Keep everything" left unbounded. The rule's texts name the window from the same constant.
- Readings that could not be read (item 530, BC-977): a count with a stored block of `disk.crc_errors` that does not
  decode (`Telemetry::not_read`, by the disk's model) may hold rises: it is advised only from the two rises its
  readings read show, and otherwise not judged ("The SATA link error count of <model> has readings that could not be
  read, so whether it rose is not known.", the summary of an insufficient-evidence item instead of "No known SMR hard
  disk and no SATA link error", or a note beside another disk's verdict); no "rose once", "has not risen" or
  "unchanged" is said of it. Review 530-correctness-3 (BC-3404): such an entry is passed only for the blocks that can
  change the rises of the 30 days, those that meet them and one before them with no reading read between it and
  them (it may hold the rise that the window's first reading would otherwise make). A block wholly before the 30 days
  with a reading read after it, before them, changes neither those rises nor the latest value of a count that does
  not fall, so the count is judged as without it (before, D6 judged nothing for as long as the block was kept, for
  good with "Keep everything"): the Inputs line names it, a last rise that it may hold is given without a date ("... is
  6 and has not risen in the last 30 days."), and when it holds the oldest kept readings (`NotRead::oldest`) the
  oldest reading named is the oldest read ("The SATA link error count of <model> is 5, unchanged since the oldest
  reading Perfy could read, on 2026-09-01: these errors happened before it (the older readings Perfy keeps could not
  be read).").
- Texts (item 383, review T2): the advised summary defines CRC errors once ("transfers damaged between the disk and the
  board, which are then repeated") and says that the count "rose in the last 30 days"; its step names the disk and
  starts with "Shut down and switch off the power supply". The last step says when the item ends instead of "Perfy
  alerts again" (D6 never alerts): "Perfy counts the rises of the last 30 days: once the count has not risen for 30
  days, this item is no longer advised." An unchanged count is "unchanged since the oldest reading Perfy keeps, on
  <date>" (`CounterSpan::first_at` is the oldest kept sample, not the date of the last change; item 390: it is
  Perfy's first reading only while Perfy has recorded for less than the raw history, or with "Keep everything"),
  with "Perfy advises a cable check if the count rises on 2 separate occasions within 30 days". A listed SMR disk is
  named as a shingled hard disk whose long writes can slow down sharply; the workload items Game data on a hard disk
  and Hard disk write slowdown decide on moving files to a faster drive (D6 does not check that an NVMe drive
  exists). A SATA model the facts file does not list (a hard disk not known as SMR) is named in the certainty reason
  ("<model> is not in the facts file's list of shingled (SMR) hard disks") instead of the note "SMR unknown"; item
  387 (T2-13): a SATA drive whose inventory class (`disk.<i>.class`, the model compared as D11 compares it) is `ssd`
  or `nvme` is left out of the SMR lookup and named as an SSD ("<model> is an SSD by the inventory, which shingled
  recording does not concern"); with NVMe drives only, the reason says that they have no SATA link and are not hard
  disks.

### D7 Network

- No advice from the link type alone. `wifi_degraded` episodes lead to wired advice; `wan_bound` episodes alone give ok
  ("its network slowdowns ... came from the Internet connection, not from the Wi-Fi link: no Ethernet advice.").
- Window and recurrence (248, DEC-205, AR-02, AR-04): the evidence names the window of the stored labels the
  episodes come from (`NetworkSummary::episodes_window`, the 30-day telemetry window; the interface and its RSSI
  stay over the last 24 h) and the episodes per day (`EpisodeDays`: count, days, days with 60 s or more, longest,
  first and last). Advice needs at least 3 episodes and their recurrence: 3 days with 60 s or more of them
  (`EPISODE_DAY_SECONDS`, `EPISODE_RECURRENCE_DAYS`), or one episode of 10 min (`EPISODE_SUSTAINED_SECONDS`); weak
  links that do not recur give ok with "not often enough for advice" and the thresholds.
- Texts (item 383, review T2; item 432, BC-3236): the episodes fall "in <time> of labelled use on <n> days", the
  labelled seconds and days the episodes were tagged on (`WorkloadUse::labelled_seconds`, `labelled_days`), never
  "between <first day> and <last day>" of the window that was read (which named days the labels did not cover) and
  never "from ... to" (which read as weak for the whole period); the evidence line "NET episodes window" gives the
  window read and the labelled time in it. The advised summary names the link speed's reference (its
  median of the last 7 days) and repeats no threshold. The second step reduces the distance and the walls between the
  PC and the access point (or adds an access point or mesh node); it no longer names the 6 GHz band, which carries
  less far than 5 GHz and 2.4 GHz and needs an adapter and an access point Perfy does not check. With Internet-limited
  episodes as well, weak-link episodes that do not recur are named with both counts (before, the text said the
  slowdowns did not come from the Wi-Fi link); with no weak link at all the text says "never weak". Not applicable
  reads "The network link with the most traffic in the last 24 h is not Wi-Fi"; without stored labels, "Perfy has no
  stored record of network slowdowns yet". Without a median RSSI the certainty reason names no signal strength
  (BC-3091).
- Coverage (432, BC-3236): the episodes are tagged on labelled seconds only, so "never weak" and "not often enough for
  advice" are claims about the labelled time. With less than `WIFI_LABELLED_MIN_SECONDS` (3,600 s, 1 h) of labelled
  use the item is insufficient evidence ("Perfy has 1 min of labelled use on 1 day so far, too little to tell whether
  the link is weak while the network limits the PC", missing "waiting for data: 69 s of labelled use (at least 3600
  s)"). One hour is the least that can hold the shortest recurrence the rule advises on (a day with 60 s of weak
  link, or one episode of 10 min) and the coverage D4 and D12 ask before they conclude that nothing is wrong. A
  recurring weak link is advised whatever the labelled time, since the episodes were seen.

### D8 PATH folder permissions

- Title "PATH folder permissions" (249, AR-09; was "Machine security hygiene", which overstated what is checked).
- PATH directories writable by non-admins let other accounts plant DLLs that a SYSTEM or service process may load
  (the C:\ root grants Authenticated Users inheritable Modify on folders created there; `vcruntime140.dll` is not a
  KnownDLL). Inventory re-checks PATH hygiene (V9). The summary names who can do it from the trustee the collector
  found (item 383, T2-02): "any signed-in user" for Everyone, Authenticated Users, Users, Interactive, a NULL DACL or
  an owner that is one of those groups; "one local or domain account", "one account Perfy does not name", "the
  folder's owner, an account other than an administrator", "guest accounts", "Store apps" or "accounts other than
  administrators" otherwise. For a local or domain account and for one Perfy does not name, the step that removes the
  entry gives the folder's Properties, Security tab instead of a command.
- The steps (249, AR-09) are icacls commands, which ship with Windows, in a Command Prompt run as administrator
  (`rules::path_acl_steps`): back up the folder's permissions (`icacls "<folder>" /save
  "%USERPROFILE%\perfy-path-acl-<folder>-<inventory date>.txt"`, item 383: named after the folder and the date, since
  /save replaces an existing file without asking and a number per inventory gave another folder's backup the same
  name); stop the inheritance and give full control to SYSTEM and Administrators and read and run to Users
  (`/inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-32-545:(OI)(CI)RX"`, well-known
  SIDs so that no localised name is needed; the step says that every inherited entry goes, including any read
  access of Store apps); remove the named trustee's own entry (`/remove:g "*<SID>"`) or, for an untrusted owner, give
  the folder to Administrators (`/setowner "*S-1-5-32-544"`); the undo restores the saved permissions on the parent
  folder (`icacls "<parent>" /restore <file>`, since /save names the folder relative to its parent), and after the
  owner step it says that the previous owner is not saved (/save keeps no owner). The side effect is named: programs
  that update themselves in that folder need administrator rights afterwards. The development script
  `fix-path-acl.ps1` (M0b.4) is never named: the package does not ship it.
- Command lines (item 383, BC-3090): a backslash right before a closing quote escapes the quote (MSVCRT and
  `CommandLineToArgvW` rules), so `icacls "C:\" /restore ...` and an entry written with a trailing backslash
  (`C:\Python27\`) gave icacls one broken argument. The folder is written without its trailing backslash and quoted;
  a drive root as the parent is written unquoted (`icacls C:\ /restore ...`). An entry that is itself a drive root
  gets no permission step, only its removal from the machine PATH. A folder of a user profile, written
  `C:\Users\<user>\...` by the collector, gets the sentence to replace `<user>` in each command. The first step that
  removes a PATH entry says where the machine PATH is edited (Settings, System, About, Advanced system settings,
  Environment Variables, Path under System variables). `rules_config_tests` parses every generated command with
  those rules.
- A machine PATH folder that does not exist (DEC-85, option B) is judged on its nearest existing parent: a Warning
  when a non-administrator can create a subfolder there (add-subfolder, WRITE_DAC, WRITE_OWNER, GENERIC_ALL or
  GENERIC_WRITE for a trustee other than SYSTEM, Administrators or TrustedInstaller, or an untrusted owner), since
  whoever creates the first missing folder owns it and can create the rest; information (state ok, 249) when only
  administrators (or only service accounts) can, with the removal of the entry as an optional note; "not checked"
  with the reason when the parent's ACL cannot be read or no ancestor exists.
  The advised fix is to remove the PATH entry; a folder created as an administrator in a drive root still needs an
  administrators-only ACL, because it inherits Modify for Authenticated Users. Item 383 (T2-07): the step names the
  trustee without its access mask ("C:\ lets Authenticated Users create it") and gives the commands that create the
  folder with write access for administrators only, from the first missing folder below the existing parent (`mkdir
  "C:\Tools" && icacls "C:\Tools" /inheritance:r /grant:r ... && mkdir "C:\Tools\bin"`), so that no folder on the way
  stays writable. A missing folder only administrators can create next to a folder whose permissions could not be read
  is no longer "nothing to fix" at High (item 383, T2-03): the item lacks evidence, as the unreadable folder alone
  gives, and the summary counts the folders that could not be checked.
- A PATH entry on the network (UNC path or network drive) is never opened, since Perfy has no network access (BC-74):
  it is listed as not checked (Info, confidence Medium) with the action to remove network folders from the machine
  PATH, since whoever controls the share can plant DLLs there. Device and relative entries are not checked either,
  with the action to replace them with absolute folders.
- Board-vendor utility drivers with a CVE history (for example MSI's NTIOLib, Gigabyte's gdrv, ASUS's AsIO, ASRock's
  AsrDrv) are not checked. The note reads "Not checked by Perfy yet: loaded hardware-utility drivers with known
  security flaws (...) and the Windows Installer policies." (item 383). A folder writable by service accounts only is
  information: "...: no user account can place files there, only that service's own code; information only."
- Candidate check, not built (MSI security research; [architecture.md](architecture.md) §7.8 proposes it for `doctor`):
  weakened Windows Installer policies. `AlwaysInstallElevated` in HKLM → Critical; `EnableUserControl`,
  `DisableLUAInRepair`, `SecureRepairPolicy` = 2 or allow-list keys, `AllowLockdownBrowse/Media/Patch`,
  `DisableRollback` → Warning; repairs of Perfy by non-admin users (MsiInstaller event 11728) → information. None was
  set on 2026-10-03.

### D9 Memory slot population

- Decided 2026-10-04 (DEC-87, option A). The channel of each module comes from its SMBIOS Bank Locator (type 17
  offset 0x11, `memory.<i>.bank`), else from its device locator (`memory.<i>.locator`); the board's slots and
  their channels from `memory.slot.<j>.{locator,bank,populated}` (M7a.14).
- Recognised forms (`advice::slots`): bank `P0 CHANNEL A` (AMD AGESA, measured here) and `CHANNEL A` /
  `CHANNELA` elsewhere in the string *(unverified)*; device locator `DIMMA2` (MSI, measured here; channel A, slot
  2), `DIMM_A2` (ASUS-style), `DDR5_A1` (ASRock-style), `ChannelA-DIMM0` and `Controller0-ChannelA-DIMM1` (Intel
  client, channel `A of controller 0`, which the texts write "channel A of controller 0", item 383) *(all
  unverified)*. Intel boards write `BANK 0`, `BANK 1` as bank
  locators, which name no channel. Any other text, or a bank and a device locator that disagree, leaves the
  channel unknown: the rule never guesses. A channel read from an unverified form gives confidence Medium.
- Verdicts:
  - Warning when every module sits on one channel and the board has slots on another ("single channel: half the
    memory bandwidth"); the action names the slots: the board's preferred slots for two modules when the facts
    file has them, else the empty slots of the other channel(s). With one module the fix is a second module, a
    purchase: the item then has no cost class. Ceiling: the bandwidth of one and of two channels at the modules'
    speed (8 B per transfer per channel), up to twice as much; the text gives no formula and uses the words of the
    Memory profile ceiling (item 383, T2-20), its kind included ("an upper bound from the memory's theoretical
    speed", item 410, BC-3148). Item 383 (T2-21, T2-22): a second module, or a module moved, goes to
    one of the empty slots ("DIMMB1 or DIMMB2 (channel B)"; "an empty slot of channel B" when the board names none),
    "so that each channel holds one module" for two modules, "the same number of modules" for an even count on two
    channels, and "as evenly as the channels allow" otherwise; the purchase step says that the ceiling tells which
    work gains from it.
  - Info when two modules run dual channel outside the slots the board's manual prefers for two modules.
  - Ok when dual channel in the preferred slots, or on several channels when no preference applies (3 or 4
    modules; an unbalanced population gets a note: the same amount of memory on each channel lets all of it use the
    channels at once, item 383).
  - Not applicable when every slot of the board is on one channel.
  - Insufficient evidence ("not checked") when a module's channel is unknown (the reason is listed), or when every
    module is on one channel and the board's slots or their channels are not known.
- Slot preference facts (`PlatformFacts::slots`, fixed specifications without expiry since 250): AM5 boards with
  daisy-chained slots usually prefer the second slot of each channel (A2 and B2) for two modules. Only boards with a
  source get an entry; today five MSI AM5 boards, DIMMA2 and DIMMB2, from an MSI AM5 user guide ("Always insert memory
  modules in the DIMMA2 slot first", read 2026-10-04) *(partially verified: not checked in every listed board's guide;
  the DIMMB2 pairing is in the guide's slot table image, not machine-read)*. The item cites the fact with its
  caveat, lowers its confidence to Medium, and asks the user to confirm in the manual.
- 250: a step that moves modules comes after "Confirm in the board manual's memory installation section which slots
  to use", with a note on static electricity (touch a bare metal part of the case; hold the modules by their edges).

### D10 OEM update tool

- Decided 2026-10-06 (DEC-113 (3)). On a Dell, HP or Lenovo system (`system.manufacturer`, matched like the OEM
  system facts of §6.4) the vendor's tool for BIOS and driver updates should be installed: Dell Command | Update; HP
  Support Assistant (consumer models) or HP Image Assistant (business models); Lenovo Vantage (Commercial Vantage on
  Think models) or Lenovo System Update. Any other maker: not applicable.
- Detection (collector, [sensors.md](sensors.md) §12): installed applications are never enumerated. Each tool is
  looked for at its documented install path under the two Program Files folders the registry names, and its main
  executable's file version is recorded; the keys exist only on a system of that vendor.

  | Key | Path (under `Program Files` or `Program Files (x86)`) | Source (read 2026-10-06) |
  |---|---|---|
  | `oemtool.dell.dcu` | `Dell\CommandUpdate\dcu-cli.exe` | Dell Command \| Update 5.x Reference Guide and User's Guide, "Dell Command \| Update CLI": "go to %Program Files (x86)%\Dell\CommandUpdate and run the dcu-cli.exe command"; Dell KB 000497911 |
  | `oemtool.hp.hpsa` | `HP\HP Support Framework\HPSF.exe`, older `Hewlett-Packard\HP Support Framework\HPSF.exe` | HP Support Community posts and deployment notes *(unverified: support.hp.com pages did not load; no HP document found)* |
  | `oemtool.lenovo.su` | `Lenovo\System Update\tvsu.exe` | Lenovo CDRT System Update Deployment Guide ch. 2 ("%ProgramFiles%\Lenovo\System Update") and System Update FAQ ("C:\Program Files (x86)\Lenovo\System Update\tvsu.exe /CM") |
  | `oemtool.lenovo.vantage` | the image of the service `VantageService` (one SCM query by name) | Lenovo CDRT Commercial Vantage FAQ ("Restart-Service -Name VantageService"); the Vantage app itself is a Store package, whose per-user queries do not answer for the service account |

  HP Image Assistant is a SoftPaq extracted to a folder the user chooses (HP's HPIA page), so Perfy cannot see it:
  the advice for an HP business model says so.
- Minimum versions (`PlatformFacts::tools`, lower bounds like the BIOS facts, DEC-113: a version below one is
  outdated whatever the fact's age; at or above it the item is ok, with a note once the fact is older than 120 days):

  | Tool | Minimum | Advisory | Provenance |
  |---|---|---|---|
  | Dell Command \| Update | 5.7.1 | DSA-2026-309 (11 CVEs) | dell.com KB 000501378, published 2026-08-18: "Versions prior to 5.7.1" affected (DSA-2026-190 before it: 5.7.0) |
  | HP Support Assistant | 9.55.10.0 | HPSBGN04141 (CVE-2026-19915) | HP's CVE record, published 2026-09-22, updated 2026-09-29, read 2027-01-01: "versions prior to 9.55.10.0" (HPSBGN04131 of 2026-09-03 before it: 9.53.2.0; until 724 the minimum was 9.11, of 2022). *Caveat: the bulletin itself did not load from support.hp.com; the HPSF.exe file version is taken as the product version* (confidence Medium) |
  | HP Image Assistant | none | - | HP's HPIA page notes "Fixes a potential security vulnerability" in 5.3.3 (2025-11-17) without a bulletin ID; HPIA is not detected anyway |
  | Lenovo System Update, Lenovo Vantage | none | - | Lenovo's advisory pages (support.lenovo.com) refuse automated reads (HTTP 403) and download.lenovo.com disallows robots, so no fixed version was read from an official page; the Vantage Service version is not the Vantage app or add-in version the advisories list |

- Verdicts:
  - Advised (Info) when none of the vendor's tools is installed: "Install <tool> from <vendor>'s support site to
    receive BIOS and driver updates", with the tool chosen by the model line (HP: EliteBook, EliteDesk, EliteOne, Elite,
    ProBook, ProDesk, ProOne, Pro, ZBook and Z workstations are business models, read from `system.product`; Lenovo:
    Think models, read from the OEM system fact's model name; otherwise both tools are named). Confidence Medium,
    High when the OEM BIOS facts show the installed BIOS older than a listed release (§6.4).
  - Advised (Warning) when an installed tool is below its minimum: "Update <tool>" with the advisory. Confidence High,
    Medium for a caveated fact. Item 383 (T2-48): the summary states the finding ("Dell Command | Update 5.4.0 is
    older than 5.7.1, the first version with the fixes of Dell security advisory DSA-2026-309"), and the advisory is
    named as what it is (Dell and Lenovo "security advisory", HP "security bulletin").
  - Item 383 (T2-27, T2-44): the summaries and the certainty reasons say how the tools were looked for ("Perfy found
    no <vendor> update tool in the folders it installs to"; "the tools are looked for at their install paths"), and the
    reason is built from what happened: the tools compared with a minimum, those without one, an unread version, a
    tool not read in every folder (the Medium cause of a partial reading).
  - Ok when a tool is installed and not below its minimum, or has none (noted); an unreadable version (`present`) is
    noted as not compared. A version below the minimum while `oemtool.error` names the tool (`<key>: ...`, another
    folder of the tool was not read) is partial evidence: a note says so, no update is advised, and the confidence
    is Medium (OEM-SR-01, BC-2880; the collector's flag for a partly checked tool is a later item).
  - 250 (AR-11): when the tool for the model may be one Perfy cannot see (HP Image Assistant on business or unknown
    HP lines; Dell SupportAssist, which Dell's consumer lines ship with, on Dell consumer or unknown lines, read from
    `system.product`: Latitude, OptiPlex, Precision and Vostro are business, Inspiron, XPS, Alienware and the G
    series consumer), no tool seen is information with the install step as a note, not advice that never clears.
    Item 383 (T2-25): Dell's names since January 2025 count too: "Dell Pro ..." and "Dell Pro Max ..." (successors of
    Latitude and Precision) are business, "Dell" followed by a size, "Dell Plus" and "Dell Premium" consumer
    *(unverified on a real system: the product name is taken as "Dell Pro 14 PC14250", as the DMTF product registry and
    Dell's listings name the model)*; before, a Dell Pro read as an unknown line and passed with the "cannot see"
    text although Perfy sees Dell Command | Update. The summary names the tool Perfy cannot see (T2-26: "HP's
    business models use HP Image Assistant, which Perfy cannot detect"), and the HP note says why, without "ignore
    this advice" (no advice is given).
  - Insufficient evidence without `system.manufacturer`, or when an OEM system's tool keys are missing and none
    shows an installed tool (`oemtool.error`, `oemtool.service_error` are cited).

### D11 SSD fill level

- Next step 47 (SSD-FILL, 2026-10-14). An SSD writes fast into a cache of fast flash taken
  from its free space; on most TLC and QLC drives that cache shrinks as the drive fills, so long writes on a nearly
  full drive run at the slower native speed of its flash. Module `perfy_analyze::advice::ssd`.
- Inputs (`Telemetry::drive_writes`, read by `perfy-collector`'s `advice_drive`): per physical disk with a
  `disk.write.bytes` series (keyed by its entity, so two disks of one model are two drives; passed by model, never
  the serial), per UTC day of the last 90 days, the day's highest `disk.fill` (one envelope column per day) and the
  mean rate of each minute of its long writes: a minute every second of which wrote at least 50 MB/s [P] (its
  1-min envelope holds a sample per second and its minimum is at least that), in a run of at least 2 such minutes
  [P]. The level the drive is at is the median (the lower middle of an even count) of its raw `disk.fill` readings
  of the 15 UTC minutes up to its newest
  reading of the 24 h before the evaluation (item 370: a day's highest kept a drive freed during the day full until
  the next UTC day; item 375: one odd reading, a volume briefly unmounted, does not decide, and past raw retention a
  rollup mean is not taken as a reading); it decides whether the drive is judged and is the level the texts name,
  and the evidence states the minute of that newest reading; without a raw reading in those 24 h, or when that read
  fails (named in the Inputs paragraph, the days kept), the newest day's highest, dated in the evidence. The newest
  day's highest and its write minutes stop at the evaluation time (item 375), so an evaluation as of a past time
  takes none of that day's later data. BOUND (BC-975): the history of at most 64 drives in (model, entity) order
  (FILL-HARDEN I2, the providers'
  disk-number bound; the others are passed without days and counted in the Inputs paragraph); at most 180 days of
  write minutes over all drives, newest first, with the job's interrupt
  checked before each read; the writes of a drive the inventory names a hard disk are not read; a day served only
  by hour rollups gives no minutes. A store error on one drive's history passes that drive without days and the
  Inputs paragraph names it (its model and the error); the other drives keep theirs (FILL-HARDEN I3). The inventory's
  `disk.<i>.class` decides the medium (`nvme`, `ssd`; `hdd` is left out; without a class,
  NVMe health series mean an SSD; otherwise the drive is not judged and a note says so); `disk.<i>.volumes` names
  the drive letters, and `disk.<i>.nand` (`qlc`) lowers the threshold. Letters and the NAND type are used only when
  one disk has the model.
- Thresholds [P]: 75 % full (65 % on a QLC drive). A drive counts as full when its latest fill is at or above the
  threshold and it was on at least 3 days; fewer days is a one-off fill (a large copy moved away again) and is not
  judged. The emptier side is the days at least 10 points below the threshold, before or after the full days (item
  364: a drive freed and filled again is compared with the period it was freed; before, only the days before the
  first full day counted). Each side needs 10 min of long writes; the typical speed of a side is the median of its
  minute rates.
- Verdicts: advised (Info, confidence Medium) when the full side's speed is at least 30 % [P] below the emptier
  side's, with both speeds, their minutes, days and fill ranges ("The ... drive (C:) is 85 % full, and its long
  writes (50 MB/s or more for at least 2 min) ran at a median of 120 MB/s over 16 min in total on 4 days at 80 % to
  85 % full, against 480 MB/s over 30 min in total on 10 days at 60 % to 64 % full when it was emptier: most SSDs
  write fast into a cache kept in their free space ..."; item 383, T2-28, T2-29: the long write defined where it is
  first named, the minutes a total, "most SSDs" since some keep a cache of fixed size); one step per drive frees
  space on it down to the highest fill at which its long writes were fast ("until it is at most 64 % full, the level
  at which its long writes were fast", item 383, T2-30: just below the threshold may not bring that speed back) or
  moves large files, and the ceiling is the speed of the emptier side ("an upper bound measured on this PC", item 410,
  BC-3148). Confidence Medium because the speed of a long
  write also depends on the data's source, which is not recorded; the reason also says what was read (the fill level
  and the write speed, every minute). Item 363: advised with confidence Low when the full side has its 10 min of
  long writes but the emptier side has fewer (no emptier day at all when Perfy was installed on a drive that was
  already full and it stayed full), with the full side's speed, minutes, days and fill range and what the emptier
  side lacks ("...; no day at most 65 % full was recorded to compare them with: most TLC and QLC SSDs write fast into a
  cache ..."); the step frees space down to the threshold ("until it is below 75 % full", since no fast level was
  measured), and the ceiling is long writes that keep the cache's speed for longer ("an estimate
  from how most TLC and QLC SSDs work, not a speed measured on this drive", item 410, BC-3148). Confidence Low
  because no slowdown was measured and some SSDs keep a cache of fixed size. When another drive's slowdown was
  measured, the advice keeps confidence Medium and names such a drive in a note. Ok when no SSD is above the
  threshold, the fill was a one-off, or the speed held. Insufficient evidence when a full SSD has fewer than 10 min
  of long writes on its full days, or no fill level is recorded; a drive judged fine next to it gets its own sentence
  ("...: no slowdown from the fill level."), not a place under "cannot be judged yet" (item 383, T2-43). Not
  applicable when the only drives with write rates are hard disks.
- 250 (AR-11): "no slowdown" has the confidence of "slowdown" (Medium, the same readings); disks on a removable or
  virtual bus (`disk.<i>.bus` `usb`, `sd`, `mmc`, `virtual`, `file-backed`), and drives the inventory no longer lists
  (item 273), are neither judged nor named in the notes. Not done: the fill in free GB (the drive's capacity is not
  passed to the rule) and leaving out the minutes the drive throttled (the long-write minutes carry no throttle flag).
- Fill level (DEC-147): the gauge series `disk.fill` (used share of the disk's fixed volumes, 0 to 1) per physical
  disk, sampled every 60 s from `GetDiskFreeSpaceExW` over the letters of `disk.<i>.volumes` (sensors.md §6.3). A
  store without it (data recorded before it existed) gives D11 insufficient evidence. No inventory source writes
  `disk.<i>.nand` yet.

- Observed days and the date of the level (432, BC-3236): a fill on fewer than `FULL_DAYS_MIN` (3) days is called a
  one-off only when the drive was read on at least `OBSERVED_DAYS_MIN` (7) days: a week is the span in which a copy
  that is then moved or deleted ends, and in which a lasting fill would have reached 3 days with room to spare. A
  drive read on fewer days is insufficient evidence ("is 94 % full on 2026-11-20, but it was observed on 1 day only,
  too few to tell a one-off fill from a lasting one", missing "waiting for data: 1 day of fill readings of <model>
  (at least 7 days)"); many observed days with a fill on one of them stay a one-off, unchanged. A level that is not
  from the last 24 h (no raw reading, so the newest day's highest) names its day in every summary, as the evidence
  line did.
- Readings that could not be read (item 557, BC-977, BC-3443; §12.5a): the days' highest fill levels, the latest level
  and each day's long writes are envelopes (`advice_drive`); a stored rollup row or block of `disk.fill` or
  `disk.write.bytes` that does not decode is data not read, passed with the drive (`DriveWrites::not_read`; review
  557-correctness-2: two drives of one model each carry their own, so one drive's damaged data never withholds its
  twin's verdict; `Telemetry::not_read` holds them by model for D17) and named in the Inputs line, and a latest level
  that a newer reading in such data may change is not passed (`d11_takes_no_latest_level_*`). D11 then
  states no absence from the drive's data: a slowdown the readings read show stays advised, with the note "Some of the
  fill level or write readings of <drive> could not be read (the stored data is damaged): the speeds compared come from
  the readings read."; a drive below the threshold at its latest reading read stays fine; any other verdict (full with
  nothing to compare, "no day at most 65 % full was recorded", "kept their speed", "had no long write", a one-off, no
  fill level stored) becomes "Some of the fill level or write readings of <drive> could not be read (the stored data
  is damaged): the slowdown of a nearly full SSD cannot be judged yet.", the series among the missing inputs. Before,
  such a day read as a day without a fill level or long writes (`advice_drive_tests::d11_takes_*`). Item 558
  (BC-3443): a read of the drives' history that failed whole, or for one drive (an entry of `disk.fill` and of
  `disk.write.bytes` with no seconds, for every drive or for that drive's model), gives the same sentence with "(the
  read of the stored data failed)" in place of "(the stored data is damaged)", never "no fill level stored" (§12.5a).

### D12 Integrated graphics memory

- [cpu-support.md](cpu-support.md) §7.2, CS-C3, module `advice::cpu_rules`. Integrated graphics take a frame buffer
  from RAM at start-up (UMA) and borrow shared memory at run time. Inputs: `gpu.<i>.kind` and `gpu.<i>.vram` (the
  dedicated segment of the adapter whose kind is `integrated`), `memory.<i>.size`, `mem.total` (memory summary), and
  `CpuTelemetry::igpu_use`: the adapter's `gpu.util.3d` over the telemetry window, taken while the machine was in use.
- Verdicts: a reservation below 1 GiB [P] is ok. With no discrete card the integrated graphics draw the screen: ok
  with the in-use text ("The integrated graphics use 2.0 GiB of RAM reserved at start-up and borrow more as programs
  need it: memory in dual channel at its rated speed matters more for them than for a graphics card (see Memory
  profile and Memory slot population). Nothing to change."; item 383, T2-32: programs, not games only, and dual
  channel, not two modules only). Next to a discrete card: advised (Info, free, confidence Medium) when the 3D use
  stayed below 1 % [P] of at least 1 h [P] of active time ("The integrated graphics reserve 2.0 GiB of the 32.0 GiB
  of RAM (Windows can use 29.8 GiB): this memory is set aside at start-up, and the integrated graphics did almost no
  3D, video or compute work in 7 days (3D 0.1 %, video 0 %, compute 0 % of 9.0 h of active time). Confidence
  medium: ..."; item 383, T2-33: each engine's share, not the 3D share under three names); step: the integrated
  graphics memory option to its minimum (often called UMA Frame Buffer Size on AMD boards, DVMT Pre-Allocated on
  Intel boards *(unverified per board)*), and, as a second sentence, the integrated graphics off when no screen uses
  the board's outputs, with a note on the way back when the card stays black (three sentences: restart, the BIOS
  screen and Safe Mode, clearing the CMOS; #143); ceiling: the size of the reservation ("Up to 2.0 GiB more RAM for
  Windows, an upper bound: the size of the reservation, read from the graphics driver.", item 410, BC-3148); on a
  laptop, `rules::is_laptop` (249, AR-07), the step never turns them off, since the built-in screen may use them); ok
  when used, next to a card with the use found ("... are in use: 3D, video or compute work on 3 of 7 days (...)", or the
  shares on average; item 383, T2-32: games run on the card there); a reservation below 1 GiB is "too little to be
  worth a BIOS change" (T2-31); insufficient evidence without the use, with less than 1 h of it, or with a GPU whose
  kind is not written. Not applicable without integrated graphics.
- The collector passes `igpu_use` over the last 7 days (CPU-TELEMETRY, §11 "Rules D12-D14"): the samples of the
  seconds whose `label.state` is not IDLE. On the reference desktop D12 gives a verdict once the store holds an hour of
  such seconds with the integrated GPU's `gpu.util.3d` (2.0 GiB reserved); without the labels it stays insufficient
  evidence.
- Video and compute use (249, AR-09): the collector also reads the adapter's `gpu.util.video_codec` and
  `gpu.util.compute` over the same in-use seconds (`IgpuUse::mean_video`, `mean_compute`; `None` without the series)
  and counts the days of use: UTC days with 60 s or more in which any of the three engines was at 5 % or more
  (`IgpuUse::busy_days`, `IGPU_BUSY_*` [P]). Any engine at 1 % or more on average, or use on 2 days or more, keeps the
  integrated graphics (ok, the in-use text): encoding or decoding on them (a recording, a transcode) is use. The
  advice needs all three idle; its confidence is at most medium (a program or a screen that needs them later is not
  known), and its summary says "video and compute not recorded" after the shares when those series were not read.
- Readings that could not be read (item 530, BC-977, BC-3404; `Telemetry::not_read`): a second whose `label.state`
  block does not decode is no second in use, and one in which a series of an engine does not decode is left out of
  that engine. With such readings D12 gives no "almost no work" advice, and, when they leave no use or less than an
  hour of it (review 530-tests-6), no "not recorded yet" or "too little" either: "The integrated graphics reserve 2.0
  GiB of RAM, but some readings of their use could not be read, so Perfy cannot tell whether they are needed." Use the
  readings read show stays information. The RAM Windows can use is not named while its newest reading could not be
  read (BC-3441).

### D13 Hybrid processor setup

- CS-C3. Inputs: `cpu.hybrid` (`yes`; cpu-support.md §5.2), else the group kinds `cpu.pkgP.ccdC.kind` (`p_cores` or
  `e_cluster` mean hybrid), else the CPU facts table, else an AMD vendor (one core type, at confidence Medium since
  item 383, T2-37: an AMD processor outside the table may be a laptop or Zen 4c/Zen 5c part, so one core type is the
  usual case, not a reading); `power.plan`, `power.plan_guid`, `game_mode`, and `power.mode` when the agent writes it
  (cpu-support.md next step 4).
- Advised (Info, free, confidence High) on a hybrid part with Game Mode off, the Power saver plan or the Best power
  efficiency mode: "Game Mode is off on a processor with P-cores and E-cores: Microsoft says Game Mode helps keep a
  game's frame rate steady, and it may help Windows keep the game's threads on the P-cores (unverified). Confidence
  high: read from the Windows settings." with one step per finding (item 383, T2-35: no Microsoft or Intel document
  found says that Game Mode places threads on the P-cores, search 2026-11-22). On a processor with two types of core
  that is not Intel's, the text says "two types of core", "the faster cores" and "the slower cores", and the
  confidence is Medium (PG-05, BC-1504). Ok with Game Mode on and another plan.
  Not applicable with one core type (the text names no core type). Insufficient evidence when the core types or the
  settings are not in the inventory; the Power saver plan alone is enough to advise.
- Game use and AC power (249, AR-06): the settings matter for games, so with workload labels that show no GAME second in
  the 30-day window (`WorkloadUse::game_seconds` 0) the findings are information ("... but no game ran in the last 30
  days ... nothing to change now") with the steps as a note "If you play games on this PC: ..."; item 367: while the
  labels cover fewer days (`WorkloadUse::labelled_days`), the text names them ("on the 3 days with recorded use in
  the last 30 days", BC-2301: days with use, which say nothing of how long Perfy has recorded); without labels the
  item stays advised with a note that Perfy cannot tell yet. Item 432 (BC-3236): "no game ran" needs at least
  `GAME_LABELLED_MIN_SECONDS` (3,600 s) of labelled use (`WorkloadUse::labelled_seconds`); with less the item is
  advised as without labels, with the note "Perfy has labelled 1 min of use so far, too little to tell whether games run
  on this PC", since a game session of under an hour does not count for the GAME workload's own minimum. On a laptop
  (`rules::is_laptop`) that ran on battery more
  than on AC power over the last 7 days (`CpuTelemetry::ac`, from `power.ac`; item 432: over at least
  `AC_RECORDED_MIN_SECONDS`, one hour, recorded), the Power saver plan and the Best power
  efficiency mode save the battery as designed: they are a note (plug in and choose another mode for a game), not
  advice; Game Mode off is still advised. The ok summary then names the setting and the battery use ("Game Mode is
  on; the Power saver plan is active, and this laptop ran on battery most of the time, where it saves the battery as
  designed (see the note for games)"; item 383, T2-36: before, "the Power saver plan is active on battery: Windows
  can keep games on the P-cores", although the plan does not change with the power source).
- Power source readings that could not be read (item 530, review 530-robustness-2; BC-977, BC-3442): the seconds of a
  `power.ac` block that does not decode are on neither power source, and they may all have been on AC power, so the
  laptop ran on battery most of the time only when its battery seconds read outnumber its AC seconds read plus the
  seconds not read; otherwise the power source is not known, as when it is not recorded (the settings are advised),
  and the block is a missing input. Before, 20 h on AC power in such a block and 2 h on battery read gave "this laptop
  ran on battery most of the time ... Nothing to change".

### D14 Power limits

- CS-C3, decision CS-D7 option a. Inputs: `cpu.vendor` (else the name), `CpuTelemetry::power_limits`: the latest
  `cpu.pl1.limit`, `cpu.pl2.limit` and `cpu.pl1.time` of the window and the seconds with `cpu.throttle` (the broker
  read the package registers; cpu-support.md §4.3), and the CPU facts table's figures per limit
  (`CpuSpec::intel_figures_w`, 249): the 2024 default profile (Intel Default Settings) on 13th and 14th generation,
  else the processor base power for PL1 and the maximum turbo power for PL2 (PL1 was compared with the turbo figure
  before 249, so a board running PL1 at the turbo power passed). The figure names "Intel Default Settings" and the step
  selects that profile, never the Baseline profile below it; no value to type.
- K processors without a documented default PL1 (REL-F09, 2026-11-22, BC-3136; `cpus::PL1_DEFAULT_UNDOCUMENTED`: Core
  i9-12900K, Core Ultra 5 245K, 7 265K and 9 285K): reviews give PL1 = PL2 = the maximum turbo power as Intel's
  default for them (TechPowerUp, Igor's Lab, Tom's Hardware, as cited in the reliability review of 2026-11-22), and
  Intel's documents read on 2026-11-22 give no default PL1: the 12th generation datasheet (Intel 655258, Volume 1,
  rev. 011 of 2025-05-30, "Package Turbo Specifications (S / HX - Processor Lines)") lists for the 8+8 core 125 W line
  a recommended PL1 of 125 W with a 56 s time window and a PL2 of 241 W, no minimum or maximum for either, and the
  PKG_PWR_SKU register (614h) for the default limits; Intel's i9-12900K product page gives the base power (125 W) and
  the maximum turbo power (241 W); Intel's Core Ultra 200S launch briefing (October 2024) gives 125 W and 250 W (285K,
  265K) or 159 W (245K), and its tests run the 285K and 265K at PL1 = PL2 = 250 W; the Core Ultra 200S datasheet
  (Intel 832586) did not download. On these rows D14 compares PL1 with no figure: PL1 above the base power with PL2
  within the maximum turbo power gives insufficient evidence and no step ("The board sets PL1 and PL2 (the long- and
  short-duration power limits) to 241 W; Intel's documents give no default PL1 for the Core i9-12900K to compare PL1
  with, and PL2 is within its maximum turbo power, 241 W."), with the missing input "fact Intel's default PL1 for
  the <model>"; PL2 above the maximum turbo power or a missing limit still advises, the figure naming the PL2 figure
  only ("Intel's maximum turbo power for the Core i9-12900K is 241 W, its figure for PL2 (Intel's documents give no
  default PL1 for it)") and the step "select the board's Intel default limits (often called Intel Default Settings),
  then check that PL2 is at most Intel's figure above". The non-K Core i5-12400 keeps its comparison of PL1 with the
  base power (65 W, the datasheet's recommended PL1 for the 6+0 core 65 W line, with a 28 s time window).
- Not applicable on a laptop (a laptop row of the CPU table, or `rules::is_laptop`, 249 AR-07: the PC maker sets the
  limits), nor on a server processor (a server row of the CPU table: the server's firmware sets them). Not applicable
  on AMD (or any other vendor) and on Intel without broker data: most Intel machines have no PawnIO,
  and an always-present insufficient-evidence card would be noise. Advised (Info; cost "-", BIOS settings the user
  decides) when PL1 or PL2 exceeds Intel's figure by more than 0.5 W, or reads 4000 W or more (no effective limit):
  "The board sets PL1 and PL2 (the long- and short-duration power limits) to 4095 W, no effective power limit; Intel
  Default Settings for the Core i9-13900K is 253 W for both (Intel's default profile, 2024): without a limit the
  processor draws as much power as its cooling and temperature allow, and on this generation Intel advises its default
  profile for stability. The limits are BIOS settings; Perfy does not change them. Confidence medium: the limits are
  read from the processor; Intel's figures come from Perfy's CPU table and have not been checked against Intel's
  product pages yet." Confidence Medium: the table's figures are unverified, and "no effective limit" without a row
  rests on the register alone (249: the board may enforce a limit Perfy does not read). Ok within the figure.
  Insufficient evidence without the vendor, without a usable limit, or with a limit below 4000 W and no figure for the
  model ("... to compare them with"). An absent limit is never read as "no limit" (not read and disabled look the
  same).
- Texts (item 383, review T2): the first PL1 or PL2 of each text says what it is ("PL1 (the long-duration power
  limit)", T2-40). The step names Intel's figure only when the summary gives one (T2-38): with the default profile,
  "select Intel Default Settings and its profile whose limits match Intel's figure above"; with the base and turbo
  figures, "the board's Intel default limits ..., which follow Intel's figures above"; without a row, the board's
  Intel default limits, named Intel Default Settings on boards with a BIOS from 2024 or later, and on older boards the
  option that lifts the limits turned off (often named Multi-Core Enhancement or Enhanced Multi-Core Performance)
  *(unverified per board)*. The Tau note says what it means ("The processor may stay above PL1, up to PL2, for about
  56 s (Tau) before PL1 applies"). Without a PawnIO reading the item stays not applicable (CS-D7) and says "Perfy
  reads the power limits only through the optional PawnIO hardware access, which recorded none, so this check is
  skipped" (T2-39).
- Warning instead of Info on the 13th and 14th generation models once a facts review confirms the figures
  (`cpus::INTEL_FACTS_CONFIRMED`). The lock bit of `MSR_PKG_POWER_LIMIT` has no series and is not shown.
- Readings that could not be read (item 530, review 530-correctness-2; BC-977, BC-3443): a limit whose newest
  reading may be in a stored block that does not decode is passed as `None` and named in `Telemetry::not_read` (which
  D14 reads since): the limits read that exceed Intel's figure stay advised, with the reading not read as a missing
  input; otherwise D14 is insufficient evidence ("The board sets PL2 (the short-duration power limit) to 253 W, within
  Intel Default Settings for the Core i9-13900K, 253 W for both (Intel's default profile, 2024), but the newest
  reading of PL1 (the long-duration power limit) could not be read, so it is not checked."), never "nothing to
  change". With neither limit read it says "The newest readings of the processor's power limits could not be read, so
  they are not checked." instead of "its power-limit register gave no value", and with no reading read in the window
  at all "Readings of the processor's power-limit registers could not be read, so the power limits are not checked."
  instead of "PawnIO ... recorded none" (not applicable). Before, a PL1 of 4095 W in the block not read read as a
  limit not given, and PL2 within the figure gave "nothing to change". Item 558 (BC-3443): a read of the power limits
  that failed whole is passed as an entry of each of the four series, with no seconds, and gives the same last text
  (§12.5a); D12 reads such an entry of `gpu.util.3d`, passed when the integrated GPU's read failed, as readings of its
  use that could not be read. Review 558-correctness-1: the readers of the integrated GPU's use, the power limits and
  the power source are optional each on its own (`advice_cpu::cpu_telemetry`), so a failure of one passes only its own
  rule's entries and leaves the others what they read; before, any of the three failing failed all of them, and D14
  said that the power-limit registers could not be read on a PC that stores none.
- The collector passes `power_limits` over the last 7 days (`advice_cpu::power_limits`): the latest `cpu.pl1.limit`,
  `cpu.pl2.limit` and `cpu.pl1.time` of the broker (source `pawnio`, entity `cpu/pkg0`) and the seconds with a
  `cpu.throttle` mask; without any of these series the item is not applicable.

### D15 Crashes and restarts

G-01 (REL-F10, RD-09, item 409; `advice::crashes`). Inputs: the System log as stored (§2), its stop errors (BugCheck
1001), fatal hardware errors (WHEA-Logger 18), unexpected restarts (Kernel-Power 41) and graphics driver resets
(Display 4101) over the last 30 days (`lookback::SYSTEM_LOG_DAYS`) within the window read, counted per kind with the
date of the last one. Kept with the history tier (`lookback` D15, 30 days).

- Sources (read 2026-11-22). Steps only where Microsoft documents them (DEC-247):
  - a stop error: Microsoft Support, "Troubleshooting Windows unexpected restarts and stop code errors" (no date
    shown): remove hardware added before the errors, check Device Manager for a device marked with an exclamation
    point, keep 10 % to 15 % of the drive free and install the latest updates, then restore Windows to a restore point.
    The page's safe-mode step is left out: Perfy runs, so Windows starts.
  - a fatal hardware error: Microsoft Learn, "Bug Check 0x124 WHEA_UNCORRECTABLE_ERROR" (2022-12-12), Cause: "If
    over-clocking has been enabled, try disabling it. Confirm that any cooling systems such as fans are functional. Run
    system diagnostics to confirm that the system memory isn't defective." (Windows Memory Diagnostic, `mdsched`).
  - an unexpected restart: Microsoft Learn, "Event ID 41 The system has rebooted without cleanly shutting down first"
    (2026-02-12): Windows logs it after a stop error, a power cut, the power button held down or a PC that stopped
    responding, and tells them apart only in the event data (BugcheckCode, PowerButtonTimestamp), which Perfy does not
    read; its troubleshooting steps depend on that data, so D15 gives none for restarts alone.
  - a graphics driver reset: Microsoft Learn (archived), "Event ID 4101 — Display Driver Timeout Detection and
    Recovery" (updated 2007-12-11): Windows resets a graphics driver that stopped responding for 2 seconds; the reset
    names no cause, and the page's steps (a newer driver, the TDR registry delay) are not judged (RD-10), so D15 gives
    none.
- States: insufficient evidence without the System log or with a window that runs backwards ("The System log has not
  been read yet, so crashes and restarts are not known."; missing input "System log: BugCheck 1001, WHEA-Logger 18,
  Kernel-Power 41 and Display 4101 events (not read yet)"). Review 558-tests-2 (BC-3443): when the read of the stored
  System log failed whole (an entry of `Telemetry::not_read` with the metric `system.log`), "The System log events
  Perfy stored could not be read, so crashes and restarts are not known.", the missing input ending "(could not be
  read: <error>)"; before, the log read "not read yet" while the Inputs paragraph named the read error. Information (ok,
  Info, confidence high "read from the Windows System log") with no event ("The System log records no stop error, fatal
  hardware error, unexpected restart or graphics driver reset from 2026-10-23 to 2026-11-22."). Advised (Warning, free)
  with a stop error or a fatal hardware error: the steps of the hardware page first (overclock off, cooling, memory
  test), then those of the stop error page. Information otherwise (unexpected restarts or graphics driver resets alone),
  with the counts.
- Texts (§12.7): "The System log records 2 stop errors (the last on 2026-11-20) and 3 unexpected restarts (the last
  on 2026-11-20) from 2026-10-23 to 2026-11-22: Windows stopped or restarted without closing the programs, which loses
  their unsaved work."; with graphics driver resets alone the reason after the colon is "the graphics driver stopped
  responding for 2 seconds or more and Windows reset it, which makes the display freeze or flicker". A day at the
  store's cap reads "at least" ("at least 100 graphics driver resets"). Notes say what an unexpected restart and a
  graphics driver reset are, and that the reset names no cause. Evidence: one line per kind ("BugCheck 1001: 2 from
  2026-10-23 to 2026-11-22"), at the time of the last event.
- Tests: `crashes_tests.rs` (each state, the step order, the window, the cap, absurd entries, the certainty sentence,
  the wording check); the advice property test draws random System logs with absurd entries; the collector's
  `system_log_tests.rs` takes stored events through `advice_cmd::evaluate`.

### D16 Drive health

- Coverage (432, BC-3236): "No error count rose in <time> and no drive reports a warning" names the time the counts
  were read over (the first to the last reading, at most the 30-day rise window: "the last 30 days", or "the 7 days of
  readings"), and is said only when every count was read over at least `D16_OBSERVED_MIN_SECONDS` (86,400 s, one day):
  a count rises when the drive meets an error while it is used, a day holds a normal pattern of use, and the pending
  and uncorrectable counts can fall back to 0, so a count at 0 now does not say it was 0 throughout. With less, the item
  is insufficient evidence and keeps what holds at once ("No drive reports a warning at its latest reading: <drives>.
  Its error counts were read over 12 min only, too little to tell whether one rises."; missing "waiting for data: 12
  min of error count readings (at least 24 h)"); a warning or a worn-out drive is advised from the first reading. A
  drive with no error count claims no rise. The evidence lines and the watched counts ("has not risen in the 7 days of
  readings") name the same time.
- Readings that could not be read (item 530, BC-977, BC-3443): a drive with a series in `Telemetry::not_read` (a stored
  block of a count in the window, or one that may hold its newest warning, spare or wear, does not decode) is not
  judged: what its readings read show (a rise, a warning, a worn-out drive) is still advised, but no "has not risen" or
  "unchanged" is said of a count not fully read, the drive is never among those that report nothing, and the item
  says "The health readings of <drive> could not all be read, so it is not judged." (insufficient evidence when
  nothing else is advised or watched, a note otherwise; the series in the missing inputs). Item 558 (BC-3443): a read
  of the drives' health that failed whole (an entry with the metric `disk.health`, no seconds, no drive) gives "The
  drive health readings of the last 30 days could not be read, so the drives are not judged." with the error as the
  missing input, never "No drive health readings of the last 30 days are stored." (§12.5a). Item 557 (BC-977): the
  envelope of a count before the 30 days (its oldest kept reading and highest value, `advice_cmd::health_span`) reads
  a stored rollup row or block that does not decode as not read too: such a span is passed when it can change what D16
  reads (no reading read after it before the 30 days, so it may hold a higher value than the highest read; or none
  before it, so it may hold the oldest kept reading that "unchanged since the oldest reading Perfy keeps" names), and is
  only named in the Inputs line when readings read lie on both sides of it. Before, a count whose oldest day did not
  decode was "unchanged since the oldest reading Perfy keeps" while that reading was lower
  (`advice_points_tests::d16_says_nothing_unchanged_from_a_rollup_before_its_window_that_does_not_decode`). Review
  557-correctness-1: a span with no reading read before it but readings read after it, before the 30 days, may hold
  only the oldest kept reading (a lifetime count does not fall), so it does not withhold the verdict: it is passed as
  `NotRead::oldest`, the count is judged over its window, and a count unchanged in the readings read is "unchanged since
  the oldest reading Perfy could read, on <date> (the older readings Perfy keeps could not be read)", the date being
  that of the first UTC day after those spans that holds a reading read; the series is a missing input. Before, the
  drive was not judged for as long as its oldest kept day stayed in the store. Item 587 (BC-3619): an envelope column
  is one to two days wide, so the first column read can span two day starts; the date comes from one more query over
  that column, one column per UTC day (at most three days), after one column for the part day before its first
  midnight. Before, it was the first day start in that column, a day early when that day held no data
  (`d16_dates_the_oldest_reading_it_could_read_by_the_first_day_holding_one`). A reading read in that part day dates
  it by the day the spans end in (review 587-tests-1:
  `d16_dates_the_oldest_reading_it_could_read_by_the_day_a_span_ends_in`, a raw block of 00:00-04:00 that does not
  decode). Review 557-robustness-1 (BOUND,
  BC-975): the envelope before the 30 days is one query in one column per UTC day, and the side of each such span is
  decided from those columns, with one more one-column query only for a span that starts or ends inside the first or
  last column read (at most two days); before, each span made two queries over the kept history
  (`d16_reads_many_rollups_before_its_window_that_do_not_decode_in_bounded_time`).

- Item 410 (2026-11-22, gap G-02 of the coverage catalogue, review-notes/advice-reliability-2026-11-22/W5-coverage.md):
  the drive health series of [sensors.md](sensors.md) §6.2, read by no rule before. Module `advice::health`. Inputs
  (`Telemetry::drive_health`, `perfy-collector` `advice_cmd::drive_health`): per disk entity (its model, never the
  serial), the lifetime counts SMART 5 (`disk.reallocated`), 197 (`disk.pending`) and 198 (`disk.uncorrectable`) of
  a SATA drive and the media errors (`disk.media_errors`) of an NVMe drive, each over every kept reading with its
  rises of the last 30 days (`D16_RISE_DAYS`, counted as D6 counts its link errors: a rise only above the highest
  value before it; the raw samples of the window, and one envelope before it in one column per UTC day, so that years
  of "Keep everything" are never read at once); and the latest usable `disk.critical_warning`, `disk.spare` and
  `disk.wear` of those 30 days (an IMPLAUSIBLE newest reading gives way to the newest usable one).
- Thresholds and sources (read 2026-11-22):
  - NVMe: Microsoft Learn, "NVME_HEALTH_INFO_LOG" (nvme.h reference, 2021-02-19), which documents the NVM Express
    SMART / Health Information log: critical warning bit 0 "the available spare space has fallen below the
    threshold", bit 2 "the NVM subsystem reliability has been degraded due to significant media related errors or any
    internal error", bit 3 "the media has been placed in read only mode", bit 4 "the volatile memory backup device has
    failed" (each a finding, with the spare left for bit 0); bit 1, a temperature above or below a threshold, is a
    note that points to NVMe thermal throttling; bits 5 to 7 are reserved there (a note, not judged). The bits
    "represent the current associated state and are not persistent", so the latest reading decides. A percentage used
    of 100 "indicates that the estimated endurance ... has been consumed, but may not indicate an NVM subsystem
    failure" (the ATA Percentage Used Endurance Indicator of a SATA SSD reads the same); media errors count
    "occurrences where the controller detected an unrecovered data integrity error".
  - SATA: Backblaze, "What S.M.A.R.T. Hard Drive Errors Actually Tell Us About Failures" (blog, October 2016): SMART 5,
    187, 188, 197 and 198 are the counts Backblaze uses; "When the RAW value for one of these five attributes is
    greater than zero, we have a reason to investigate"; one of them was above zero on 76.7 % of the failed drives
    and on 4.2 % of the operational ones. Perfy stores 5, 197 and 198 (187 and 188 are not read).
  - The steps: back up first, then the drive maker's diagnostic tool, which decides on the drive (the makers'
    support sites publish one for their drives); Perfy names no product.
- States: advised (Warning) when a count rose in the last 30 days and is above 0, or a health bit is set; advised
  (Info) when the only finding is a percentage used of 100 % or more; watching when a count is above 0 without a rise
  in the window ("unchanged since the oldest reading Perfy keeps", or "has not risen in the last 30 days", as D6
  watches its link errors), with "Perfy advises a backup and the maker's check if such a count rises within 30
  days"; a count that rose and is back to 0 (pending sectors resolved) is a note; ok otherwise, naming each drive with
  its wear. Insufficient evidence without a usable reading of the last 30 days. Confidence high: the counts and the
  warnings are read from the drives themselves. Two steps per drive with a finding, the drive named by its model and
  its letters (when one disk of the inventory has the model): "Back up the files you need from the <model> drive (D:)
  to another drive now, before anything else." and "Then run the diagnostic tool of the drive's maker (from the
  maker's support site) on the <model> drive (D:), and follow what it finds: the maker decides whether the drive needs
  replacing."
- Texts: "On the <model> drive (D:), the count of reallocated sectors (sectors the drive replaced with spare ones
  after errors) rose 2 times in the last 30 days, to 24, the last time on 2026-10-02: Backblaze, which records the
  health of many thousands of its hard disks, found one of five such error counts, this one among them, above zero on
  77 % of its drives that failed and on 4 % of those still working."; "The <model> drive
  (C:) reported at its latest reading, on 2026-10-04 12:00 UTC, that its spare capacity, which replaces worn-out
  blocks, has fallen below the threshold its maker set (8.0 % spare left): the drive raises this critical warning
  about its own health, as the NVMe specification defines it."
- Readings no drive reports (AGENTS.md §15): a count of 2^53 or more, a warning byte that is not an integer from 0 to
  255, a spare outside 0 to 1 and a wear outside 0 to 255 % are left out and never fire; the evidence says so for a
  warning byte and a wear ("not a reading (left out)"), not for a count or a spare.
  Not in the lookback table (`advice::lookback`): lifetime counts, as D6's; D17, D18 and D19 read the newest
  readings of the last day (`lookback::LATEST_DAYS`), which every history choice keeps.

### D17 Free space on the Windows drive

- Item 410 (2026-11-22, gap G-13), advised branch item 419 (2026-11-23): how much space is free on the disk that holds
  Windows. Module `advice::system_volume`. The disk is the one whose `disk.<i>.system` is `yes`; its model finds its
  stored readings (two disks of one model cannot be told apart: insufficient evidence). Input (item 419,
  `Telemetry::drive_free`, `perfy-collector` `advice_cmd::drive_free`): the free bytes of the disk's fixed volumes
  (`disk.free`, [sensors.md](sensors.md) §6.3), the median of its readings of the 15 minutes up to the newest one of
  the last 24 h, as D11 reads the fill level (of an even count the upper middle, so that a drive freed a minute ago is
  judged by its new reading). Without such a reading (a store from before item 419), the fill level D11 reads
  (`DriveWrites::latest_fill`) is stated as item 410 did.
- Source (Microsoft Support, "Free up space for Windows updates", read 2026-11-23): "The total free disk space your
  device requires to complete an update varies. Typically, feature updates require 6 GB – 11 GB or more of free space,
  while quality updates require 2 GB – 3 GB or more."; "For devices with reserved storage, an update will first use the
  reserved storage space before using other disk space."; the steps under "Start > Settings > System > Storage": "Turn
  on Storage Sense" and "Select Cleanup recommendations, review the suggested files, and then select Clean up."
- Rule (item 419): the upper end of each range is the threshold, in GB of 10^9 bytes. Below 3 GB a monthly quality
  update can need more than is free: advised, Warning (the monthly updates carry the security fixes). Below 11 GB a
  feature update can: advised, Info. From 11 GB: ok. Why the upper ends: Microsoft gives each need as a range "or
  more", so a drive below the upper end lacks the space that some update of that kind needs, which the step remedies,
  and Perfy cannot tell which update comes next. Why 10^9 bytes: Windows writes sizes in binary units labelled GB, so
  Microsoft's GB may be 2^30 bytes; less than 3 x 10^9 bytes is less than 3 GB in either reading. Reserved storage is
  not read (no documented reading without administrator rights), so every advised text has the note "Where Windows
  keeps reserved storage for updates, an update uses it before the free space; Perfy does not read whether this PC has
  some."
- Texts. Summary: "The Windows drive (C:) has 5.2 GB free at the latest readings (the median of the 15 min to
  2026-10-04 11:58 UTC): Windows needs free space on its drive to install updates, typically 2 GB to 3 GB or more for
  a monthly quality update and 6 GB to 11 GB or more for a feature update, as Microsoft gives them, so a feature update
  can need more than is free." (below 3 GB: "so even a monthly update can need more than is free"). Steps: "Free at
  least 5.8 GB on the Windows drive (C:) for a feature update: in Settings, System, Storage, select Cleanup
  recommendations, review the suggested files and select Clean up." (below 3 GB: "Free at least 1.2 GB on the Windows
  drive (C:) for the monthly updates, and 9.2 GB in all for a feature update: ..."), then "Turn on Storage Sense on the
  same page, so that Windows removes temporary files on its own." The amounts are arithmetic on the reading: the free
  space rounded down (the drive has at least that much), an amount to free rounded up (at least that much frees
  enough); MB below 1 GB, one decimal below 100 GB. Ok: "... so updates have room." with the note "Settings, System,
  Storage shows how much space is free; its Cleanup recommendations and Storage Sense remove temporary files and other
  files Windows no longer needs." Confidence high: the free space is read from Windows every minute.
- Several drive letters on the Windows disk: the free space is theirs together (no volume entity exists,
  sensors.md §6.3), so the Windows drive has at most that much. A shortage is certain and advised ("..., so a feature
  update can need more than is free on the Windows drive, which has at most that much."); enough space is not:
  information, "Perfy records the free space of the whole disk, not of each drive, so it cannot tell how much of it is
  on the Windows drive." Without `disk.<i>.volumes` the same.
- No duplicated step (BC-3172): when SSD fill level advises freeing space on this drive (its step names the drive),
  D17 is information that states its reading, with the note "SSD fill level advises freeing space on this drive." (and
  the reserved storage note when the drive is short). D17 judges again at each evaluation and gives its own step once
  SSD fill level no longer advises freeing space there while the drive is still short.
- Fill level only (item 410's information, a store from before item 419): "The Windows drive (C:) is 93 % full at the
  latest readings (...): Windows needs free space on its drive to install updates, .... Perfy has no reading of the
  drive's free space in the last 24 hours, so it cannot tell whether that much is free.", with the free space named
  among the missing inputs. Confidence high: the fill level is read from Windows every minute.
- A free space reading that could not be read (item 557, BC-977, BC-3443; §12.5a): when a stored block of `disk.free`
  that does not decode may hold a reading newer than the newest one read, the collector passes no free space for the
  disk (`advice_cmd::drive_free`) and the series in `Telemetry::not_read`. D17 then says "The newest reading of the
  free space on the disk that holds Windows could not be read (the stored data is damaged), so whether updates have
  room is not known." (with the fill level read: "... Perfy could not read the newest reading of the drive's free
  space (the stored data is damaged), so it cannot tell whether that much is free."), never "was not recorded in the
  last 24 hours"; the missing input names the block, and a fill level not read the same way is named too. Item 558
  (BC-3443): a free space read that failed whole (an entry with the metric `disk.free`, no seconds, no disk) is named
  the same way, with "(the read of the stored data failed)" in place of "(the stored data is damaged)" (§12.5a).
- Insufficient evidence without `disk.<i>.system`, with several disks marked, without the disk's model, with two
  stored disks of its model, or without a usable free space or fill level in the last 24 h (a free space that is
  NaN, infinite, negative or above 2^60 bytes, a fill level that is NaN, infinite, below 0 or above 1.05, is no
  reading); an absurd free space never fires the item.

### D18 Power settings

- Item 410 (2026-11-22, gap G-07): the power plan, the power mode and Energy saver on every PC, one item. Module
  `advice::power_settings`. Inputs: `power.plan` and `power.plan_guid` (inventory, read again at each Refresh, LC-06),
  and the newest readings of the last 24 h of `power.saver`, `power.effective_mode` with a power mode (codes 0 to 4 of
  `EFFECTIVE_POWER_MODE`; a game in Game Mode, 5, or mixed reality, 6, hides the mode, so the newest reading before it
  is taken) and `power.ac` (`Telemetry::power_state`, `perfy-collector` `advice_cmd::power_state`).
- Findings, judged as the settings apply at the latest reading, on a PC without a battery or a laptop plugged in: the
  Power saver plan (Windows describes it in Control Panel, Power Options, as saving energy "by reducing your
  computer's performance where possible", and the power mode "will appear on a device only when the Balanced power
  plan, or any plan that is derived from Balanced, is selected": Microsoft Learn, "Customize the Windows performance
  power slider", updated 2025-02-25); Energy saver on (Microsoft Learn, "Energy saver", 2024-06-19: it balances
  performance against energy use, "Users cannot change the power mode" and "Display brightness is reduced by 30%"
  while it is on); the Best power efficiency mode with Energy saver off (code 1, which Energy saver's standard mode
  shares: Microsoft Learn, "EFFECTIVE_POWER_MODE"; Microsoft Support, "Power settings in Windows 11": it reduces power
  consumption "by limiting background activity", and "Tips to improve PC performance in Windows": "If power usage is
  not a concern, selecting Best performance can help the CPU run at higher performance when needed"). With the Power
  saver plan the mode is not judged (Windows does not offer it; the plan's step comes first). All read 2026-11-22.
- Steps: the plan, D13's "Select the Balanced power plan in Control Panel, Power Options." (Microsoft's "Change the
  power mode for your Windows PC": with another plan, "open Control Panel > System and Security > Power Options", then
  select Balanced); the mode, D13's "Choose a power mode other than Best power efficiency in Settings, System, Power &
  battery."; Energy saver, "Turn Energy saver off in Quick Settings, or in Settings, System, Power & battery, Energy
  saver, where you can also turn off Always use energy saver." Advised (Info, free) with the steps; confidence high:
  "the plan is read from Windows' settings, and the power mode and Energy saver from Windows' power readings".
- One item, no step repeated (decision of item 410): D5 (X3D) and D13 (hybrid processors) check the plan and the mode
  on their PCs for reasons of their own (V-Cache parking, the faster cores). D18 reads the items `evaluate_with` built
  before it: a finding whose step an advised D5 or D13 gives already (D5's or D13's "Select the Balanced power plan",
  D13's power mode step) is named in D18's summary with the note "Hybrid processor setup gives the step for the power
  plan." and no step of its own; with every step elsewhere D18 is information, so that the setting is not counted
  twice in "To act on". Why this way: those items keep their processor-specific reasons and their tests, and D18's
  steps and theirs stay one text each (`cpu_rules::BALANCED_PLAN_STEP`, `POWER_MODE_STEP`); D13 shown as information
  (no game ran) gives no step, so D18 gives it, since these settings slow every workload, not games only.
- On battery (a laptop on battery at the latest reading) the settings save the battery as designed, as D13 says for
  a laptop: information, "At the latest reading this laptop ran on battery, where these settings save the battery as
  designed: ... Nothing to change on battery.", and a note that Perfy checks them again while it is plugged in. A
  laptop (`rules::is_laptop`, or a `power.ac` series) without a `power.ac` reading gives insufficient evidence and
  names it. With nothing found, ok with what was read ("The Balanced plan is active, the power mode is Balanced and
  Energy saver is off: nothing to change."), and what was not read named ("Perfy has no recent reading of the power
  mode and Energy saver, so they are not checked."). Values no reading has (a flag other than 0 or 1, a mode code that
  is not an integer from 0 to 4, NaN) count as not recorded.
- A newest reading that could not be read (item 530, review 530-tests-6; BC-977, BC-3443): the collector passes no
  reading whose newest may be in a stored block that does not decode and names the series in `Telemetry::not_read`.
  D18 names it so, never as a reading it has not: "The newest reading of the power mode could not be read, so it is
  not checked." after what was read; "The power plan is not recorded, and the newest readings of the power mode and
  Energy saver could not be read, so the power settings are not checked." when nothing was read; "... whether the
  laptop was plugged in at the latest reading is not known (the newest reading of the power source could not be
  read)" on a laptop; the block is the missing input. Before, such a reading read as no recent reading, or an older
  one was taken for the newest. Item 558 (BC-3443): a read of the power state that failed whole is named the same way
  (`Telemetry::not_read`, metric `power.state`, no seconds), in each of the three paths, with the error as the missing
  input, named once however many of the three settings it leaves unread (review 558-correctness-2); §12.5a.

### D19 Wired network speed

- Item 410 (2026-11-22, gap G-15): a wired Ethernet link at 10 or 100 Mbit/s of an adapter that supports 1 Gbit/s
  or more. Module `advice::wired_link`. Inputs (`Telemetry::wired_links`, `perfy-collector` `advice_cmd::wired_links`):
  per interface without a Wi-Fi signal series, its newest receive link speed (`net.link.rx`, stored in B/s, passed in
  bit/s) of the last 24 h. Item 419 (2026-11-23): with the adapter's kind and highest speed from the inventory
  (sensors.md §12, joined by `net.<i>.entity`): `net.<i>.kind` (`wired` from the interface type Ethernet over an
  Ethernet medium, `wifi`, `other`; `wired_link::kind_is_wired`) and `net.<i>.speed_max` (the highest speed the
  driver lists in its standardized `*SpeedDuplex` keyword, `<n> Mbit/s`; `wired_link::speed_max_bits`, which takes
  1 Mbit/s to 1 Tbit/s and nothing else). An interface the inventory names Wi-Fi is left out as one with a signal
  series is. Either value absent (an inventory from before item 419, a driver that lists no speed, an interface the
  inventory does not list) or one no adapter has (another word, another unit, 0, above 1 Tbit/s) is not known.
- Source of the threshold: Gigabit Ethernet over copper (1000BASE-T, IEEE 802.3 clause 40) needs all four pairs of a
  category 5 or better cable, and a link whose cable or port cannot carry it falls back to 100 Mbit/s or 10 Mbit/s
  (a link at 10 or 100 Mbit/s within 0.5 %). Source of the steps: Intel, "Ethernet Link Speed Capped at 100 Mbps"
  (support article 000058908, last reviewed 2021-07-08, read 2026-11-22): a Gigabit adapter "reporting as 100 Mbps is
  almost certainly a physical issue with the networking equipment", usually the cable; "Cat 6 is preferred to Cat
  5e"; "Try different ports on your access point (hub, switch, router)" and power-cycle it; the adapter stays on Auto
  Negotiation.
- States: advised (Info, free) when the adapter is wired Ethernet and supports 1 Gbit/s or more (from the inputs),
  with the steps "Replace the network cable with one labelled Cat 5e or better (Cat 6 preferred), and check that both
  plugs click into place." and "If the link stays slow, plug the cable into another port of the router or switch, one
  that supports 1 Gbit/s, and switch the router or switch off and on again. Leave the adapter's speed setting on Auto
  Negotiation.", and the ceiling "Transfers through this link at most 10 times as fast (1 Gbit/s against 100 Mbit/s),
  an upper bound: a connection to the Internet that is slower than the link gains nothing."; information (ok) while
  the type or the highest speed is not known: "A network adapter other than Wi-Fi is linked at 100 Mbit/s (latest
  reading ...): a wired link falls back to 100 Mbit/s or 10 Mbit/s when its cable is damaged or has fewer than the four
  working pairs that 1 Gbit/s needs, or when a port at either end is slower. Perfy has not recorded the adapter's type
  and highest speed, so it cannot tell whether this link runs below what it could." (a wired adapter whose driver
  lists no speed: "A wired Ethernet adapter is linked at 100 Mbit/s (...): .... Its driver does not list the speeds
  the adapter supports, so Perfy cannot tell whether this link runs below what it could."), with the cable and port
  check as a note. Item 419: a wired adapter of less than 1 Gbit/s linked below its highest speed (10 Mbit/s on a
  100 Mbit/s one) is information that says so, outside the advised rule's source: "A wired Ethernet adapter that
  supports up to 100 Mbit/s is linked at 10 Mbit/s (...): a wired link runs below its adapter's highest speed when its
  cable is damaged or a port at either end is slower." Ok for links at other speeds, at their adapter's highest speed
  (within 0.5 %), or of an adapter that is not Ethernet; the text says what was checked: "The wired network adapter is
  linked at 1 Gbit/s: no wired link fell back to 100 Mbit/s or 10 Mbit/s below what its adapter supports." ("wired"
  when the inventory names every link so, else "network adapter other than Wi-Fi"; a 2.5 Gbit/s adapter at 1 Gbit/s
  is not judged, a port of 1 Gbit/s gives 1 Gbit/s). Not applicable when the network data has no link other than
  Wi-Fi; insufficient evidence without network data. Speeds no link has (NaN, 0, negative, above 1 Tbit/s) are left
  out. Confidence high: the link speed is read from Windows. Item 530 (BC-977, BC-3443): an adapter whose newest link
  speed could not be read (`net.link.rx` in `Telemetry::not_read`: a stored block after its newest reading read does
  not decode, or the links' read failed) is no adapter without a link: the advised and information items of the
  links read stay, with "The newest link speed of a network adapter other than Wi-Fi could not be read, so whether its
  link fell back is not known." as a note; that sentence is the summary of an insufficient-evidence item instead of
  "no wired link fell back" or of not applicable.
- Measured here (item 419, 2026-11-23: the non-elevated console host for 150 s on this PC, then `perfy-collector query
  advice` on its store): the wired adapter's driver lists 0, 1, 2, 3, 4, 6 and 2500, so its `net.<i>.speed_max` is
  `2500 Mbit/s` and its kind `wired`; its link ran at 1 Gbit/s, so D19 was ok ("The wired network adapter is linked at
  1 Gbit/s: ...", evidence "1 Gbit/s at ...; the adapter supports up to 2.5 Gbit/s; wired Ethernet"), and the Wi-Fi
  interface was left out (the Inputs line counted 1 adapter). D17 read `disk.free` of the Windows disk (one letter,
  C:; far more than 11 GB free) and was ok ("..., so updates have room."), with its fill level in the evidence.

## 4. Change events and post-change checks

The service reads the inventory at start, at resume, hourly, after a device change and when the agent sends new facts,
and records one change event per key that was added, removed or changed ([storage.md](storage.md) §4): BIOS version and
date, microcode; memory modules with their speed and voltage (EXPO); GPUs (BAR size, VRAM, HAGS), displays, disks and
network adapters; the V-Cache driver and service; Windows build, power plan, VBS/HVCI state; pagefile settings,
`.wslconfig` hash, PATH folders, Game Mode, the Xbox Game Bar and the BitLocker state. The first reading of a key that
no stored snapshot had, the `usb` and `platform` families and `net.virtual_count` write no event. Not recorded: GPU
driver and Adrenalin versions, the chipset driver version, Ryzen Master SDK and PawnIO installs, and the display mode
Windows runs (`display.<i>.mode` is the monitor's preferred timing). Change events appear on the Timeline and in
Sessions & events; Compare takes one of the last 30 days as the anchor of its mode "Before / after a change".

Devices are matched by identity, not by inventory index (#85, live audit LE-03, BC-04). Inventory indices are
positions in one snapshot: turning the integrated GPU off moved the discrete GPU from `gpu.1` to `gpu.0`, and the
post-BIOS check compared `gpu.1` before with an absent `gpu.1` now and raised a false "Resizable BAR is off again".
The checks that compare one device at two times (`advice::devices`) pair the devices of the two times by a
serial-free identity: a GPU by `gpu.<i>.device` (PCI `VVVV:DDDD`), else `name`; a memory module by its slot
(`locator` and `bank`); a disk by `model`, a network interface by `entity`, a display by `monitor`. Equal
identities pair in index order (two cards of one model, which Perfy cannot tell apart without a serial number), and
devices without an identity on both sides by equal index, as before #85: a guess, since such a module is one whose
SMBIOS locator string is empty (the collector stores no empty string) and such a GPU one whose PCI id and name reads
failed. The post-BIOS check does not compare such a pair when a field read on both sides differs (another part number,
manufacturer, size or type: two modules, N4-AFX-05), and the stability watch keeps it (§5). An identity built from
optional keys changes when a key appears or is not read in one snapshot (N4-ANL-01: `memory.<i>.bank` is stored since
M7a.14, so a BIOS change older than it lists each slot by `locator` alone), so the devices left are paired next by the
identity keys read on both sides: a GPU by `name` when one side has no `device`, a module by `locator` when one side has
no `bank`. Last, when as many devices are left on each side, two devices of one index pair if a field that names the
hardware (a GPU's `device` or `name`, a module's `part_number`, a disk's `model`, an interface's `entity`, a display's
`monitor`) is read on both sides with one value, or if one side has none of the identity and naming fields (a module
whose SMBIOS strings are empty, a GPU whose reads failed: the collector stores a module's slot labels and part number,
and a GPU's PCI id, with their first keys, N4-AFX-08), and never if a field read on both sides differs: one of those, or
a module's `manufacturer`, `size` or `type`, which keep apart two kits that share one part number text that names no
model (N4-DSR-D-01). A module's `part_number` or `manufacturer` that reads a firmware placeholder ("Unknown",
"Undefined" or "NOT AVAILABLE", in any case and padding) is not read: it names no model and no maker, so it neither
pairs nor separates two modules. The reference machine's firmware reports the maker of its memory kit as "Unknown", so
a BIOS update that names the maker does not split the kit (N4-AFX-01), and two kits that both report "Undefined" are not
one model (N4-AFX-02). A slot label is an SMBIOS string that the firmware supplies and a BIOS update can rewrite, so it
neither pairs nor separates two modules: without a part number on both sides, the modules of one index in other slots
may be another kit and are not compared. The speeds and the voltage never separate two modules: the checks compare them,
and `memory.<i>.speed` moved with `configured_speed` when EXPO was enabled in a test. The
post-BIOS check compares each pair (the value before at the old index, now at the new one): a GPU listed before and not
now is not compared, with a note naming it by its name in the earlier snapshot, its PCI ids when no name was read then
("The graphics adapter AMD Radeon(TM) Graphics was listed before the BIOS change and is not listed now; it was not
compared.", LV-08), as is a memory module gone from its slot; only `off` now is a Resizable BAR
regression (an `unknown` or absent state gets a "not known now" note). D3's change evidence is the latest change of the
GPU's own state, made while it sat at the changed key's index; the change that a move wrote at an index (the integrated
GPU's `off` replaced by the discrete GPU's `on`) is not cited.

## 5. Stability watch (after a memory change)

- 250 (AR-11, DEC-207): the watch is not shown while the System log is not read (`Telemetry::system_log` `None`: the
  `eventlog` source covered nothing of the last 30 days, or a window that runs backwards; D2's step names the
  events to look for in Event Viewer instead), and a watch that found no event is not shown after its 14-day window;
  one that found events stays an alert.
- Input (G-01, REL-F10, item 409): the stored System log per UTC day and kind (§2, [sensors.md](sensors.md) §20),
  which made the watch run for the first time. Each day of a watched kind from the change to the end of the watch
  counts (`SystemLog::in_span`); on the day of the change, a day whose last event is after the change counts as at
  least one event and one whose events are all before it counts none (the first and last times are known, the others
  not), so the summary then reads "At least 1 System-log error event since the memory change on ..."; a day at the
  store's cap counts as at least its count. Evidence: one line per day and kind ("WHEA-Logger 19: 3 on 2026-11-20",
  "Kernel-Power 41: at least 1 on 2026-11-19"). A note says when the log was read only from a day after the change
  ("The System log was read from <day> only: events between the change and that day are not known.") or last read
  more than a day before now ("The System log was last read on <day>: later events are not known yet.").

- Starts when a change event shows a new memory configuration (for example EXPO enabled); runs 14 days. A configuration
  is new for a slot: at each time of a `memory.<i>` change, newest first, the modules just before and just after are
  paired by slot (§4), and a module that got another part number or a higher configured speed or voltage starts the
  watch. Modules without a slot label pair by their index (§4), so a module replaced at its index starts the watch
  (N4-AFX-05). A key that appears or disappears starts no watch, nor does a part number that reads a firmware
  placeholder on one side (§4, N4-AFX-01). A module removed from an earlier slot moves the later modules down one index,
  which starts no watch by itself (#85); a module that moved and changed at once is compared at its old and its new
  index.
- Reads the **System log only**: WHEA-Logger 18/19/47, Kernel-Power 41, BugCheck 1001 (`inputs::WATCHED_EVENTS`;
  D-09, 2026-11-22: not WHEA-Logger 17, a corrected error whose component is usually a PCI Express link, logged on
  some PCs before any memory change, while the alert's step rolls the memory back). Any of these raises an
  alert with the rollback path; when the memory speed is already lower than the one set at the change, the first
  step keeps it there until a stress test passes at a higher speed (382).
- The Application log is not read, since any interactive user and AppContainer apps can write to it. The watch notes
  "Perfy does not use the Application log: any program can write to it." Perfy never takes status from its own
  Application-log events.
- No events is not proof of stability: non-ECC DDR5 DRAM errors are not reported to Windows. The result says so, and
  the advice keeps the stress-test step.
- The SoC voltage is not part of the watch: a sustained excess above 1.30 V gives the Warning item "D2 SoC voltage"
  (§3 D2; needs the Ryzen Master helper).

## 6. Telemetry rules per workload

### 6.1 Evidence minima and early signals

| Workload | Minimum evidence for normal advice |
|---|---|
| GAME | ≥ 3 sessions / 3 h on ≥ 2 days (248, DEC-205: one evening cannot meet it; since 249 the wire carries the days, "≥ 3 sessions and ≥ 3 h on ≥ 2 days", and the window's early-advice line names the missing days, reading the older text without them too) |
| BUILD | ≥ 10 builds or 2 h |
| AI | ≥ 3 sessions / 1 h |
| VR | ≥ 2 sessions / 1 h |
| RENDER | ≥ 3 renders or 2 h (DEC-172: one long render is evidence) |

Before the minimum is met, the Advice page shows "Early signals (Low, n sessions)" for that workload from its first
session. MEDIA, VM and OTHER have no workload-specific rules in v1; their time counts in the cross-workload rules of
§6.2.

One early-signal policy for every workload and cross-workload rule (246, DEC-203, AR-03):

- An advice item below its evidence minimum is an early signal: information, outside "To act on" and the badge,
  confidence Low, no purchase, and scored as a Low item: its confidence counts at most `LOW_SCORE_CAP` (0.49, just
  below the Medium threshold) in `share × severity × confidence / (1 + cost)`, never the raw label confidence (an
  early signal scored 0.622 above an advised item on the development PC). Its data period line gives the dates of
  its data (the page shows it on the early signal's row), and a note says what it waits for, the minimum in words
  (T5-17): "Early signal: shown as information at least until Perfy has 3 sessions and 3 h of gaming on 2 days."
  ("at least": the finding must also recur, DEC-205); an item held back by its recurrence and the cross-workload
  items: "Early signal: shown as information until it recurs." Its summary ends "Perfy is not sure yet: there is
  too little data for advice so far." below the minimum, and "Perfy is not sure yet: this has not come back on
  enough days for advice so far." when the minimum is met but the finding did not recur (T5-01, BC-3121).
- An information item (designed behaviour or a measured state with nothing to change, for example GAME.gpupower,
  VR.gpupower, X.power, GAME.display at the card's limit or at the refresh of a display that advertises no higher rate,
  GAME.cpu1t placed, X.commit with a page file Windows manages) stays information with weaker evidence, at confidence
  Low: weaker evidence never makes an item more prominent. GAME.gpupower and VR.gpupower are therefore given below the
  minimum too.
- A workload whose last session ended more than `STALE_DAYS` (14) days before the evaluation (without a stored
  session, its last labelled day) ages out: its rules run as below the minimum, and each item becomes information
  with no step, purchase or "after" item, its certainty sentence "Perfy no longer advises on it: its data is older
  than two weeks.", and the note "Last seen on 2026-09-19, more than 14 days ago: shown as information only; Perfy
  advises again when it recurs." Information rather than no item, so that the section keeps what was found and
  when.

### 6.2 Rules (free fixes listed before purchases)

**GAME**

- Display (`GAME.display`, item title "Frame rate is capped"): CAPPED covers ≥ 30 % of GAME time. H is the median
  headroom of the capped time: the idle share of each frame of the busier of the graphics card and the processor (384;
  analytics.md §7.2, `H = 1 − max(G, C) / F`). The gain it allows is `1 / (1 − H)`, counted at most 2 × [P]
  (`DISPLAY_GAIN_MAX`, H1-11: the time per frame is taken as constant, and in a spin-waiting limiter's seconds H is the
  GPU's alone). Below a gain of 1.10 [P] (`DISPLAY_GAIN_MIN`; SPIN-CAP, DEC-150) the PC is close to its own limit:
  information, no step and no purchase, the summary saying that "a higher-refresh display or a higher frame cap would
  give less than 10 % more frames per second". With a spin-waiting limiter H comes from GPU busy (analytics.md §7.2):
  the 2026-10-14 evidence (60 fps on 60 Hz, GPU busy 14.4 of 16.7 ms) gives a gain of about 1.16. REL-F16 (2026-11-22,
  BC-3155): H is one median over every game's capped time, not a game's own, so no text gives the frame rate it would
  allow or a gain from it, and the item has no ceiling.
  From a gain of 1.10 on, the median frame rate against the refresh rate decides the step (H1-12). The frame rate is the
  median over the sessions of their capped seconds' median (D-15, item 391; the session summary's capped frame rate,
  analytics.md §11.2), the frame rate the cap held. When a session of the window was stored before that figure, it is
  the sessions' whole median `fps_p50`, which covers their uncapped time too, so the cap step is worded as a condition
  (384). The evidence names the figure used (`workload_session.fps_capped` or `workload_session.fps_p50`). At ≥ 95 % of
  the refresh [P]: when the display advertises a rate at least 1.05 times higher [P], the refresh step (item 408 below),
  with a note to raise the game's cap after it (384: with VRR to a few frames per second below the new refresh, so that
  the frame rate stays in the display's VRR range; without VRR to it, or remove the cap); otherwise information,
  "nothing to change" on a display of 120 Hz or more with VRR, "this is how a frame cap or vsync is meant to work" on
  another, where a display below 120 Hz gets the note "An option, not advice: a display of 120 Hz or more with variable
  refresh at ...". Below the refresh: with the capped frame rate, "Raise the frame cap that held the game at about N
  frames per second, in the game or the graphics driver, to ..." (the same VRR rule); with the whole median, "If the
  game or the graphics driver caps the frame rate below ..., raise that cap to ...". Without the frame rate or the
  refresh rate: the refresh step when a higher advertised rate is known, else the conditional cap step, with the display
  option as a note. No display purchase is advised in any case.
  REL-F20 (BC-3157): on a laptop (the shared laptop test) a cap can be the one Windows or the graphics driver sets on
  battery, so the steps that raise a cap start with "When the laptop is plugged in" (the conditional step says "while
  the laptop is plugged in") and add "A cap that Windows or the graphics driver sets on battery saves the battery: leave
  that one."; the note to raise the cap after the refresh step adds the same sentence.
  Item 408 (2026-11-22, RD-08, BC-3146, BC-3155, BC-3157; `advice::workload_rules::refresh`). **The rate.** The item
  compares frame rates with the rate Windows ran the display at (`session.display.refresh`, item 406): the collector
  takes the median of that series over each GAME session's seconds (`workload_cmd::headroom_and_game_seconds`,
  `GameFold`; raw data, no stored change) and the item uses the latest session's, with the frame rates of the
  sessions Windows ran at that rate
  (within 1 %, `SAME_RATE`); the sessions at another rate, or without a reading while others have one, are left out,
  and an evidence line counts them. Only without any reading (sessions stored before item 406, no agent) the
  monitor's preferred EDID mode stands in, and no text gives it as the running rate. The summary states the rate:
  "Windows ran the display at 60 Hz, and the monitor advertises up to 144 Hz." (or "..., the highest rate the monitor
  advertises."), with the preferred mode "The monitor's preferred mode is 60 Hz and it advertises up to 144 Hz; Perfy
  did not read the rate Windows ran it at."; the frame rate is held "at" or "below the display's refresh" ("the refresh
  of the display's preferred mode" without a reading). The refresh step, when the highest advertised rate is at least
  1.05 times the running one, sets it: "Set the refresh rate to 144 Hz in Settings, System, Display, Advanced display,
  where Windows offers that rate at your resolution: Windows ran the display at 60 Hz, and the monitor advertises up to
  144 Hz." ("When the laptop is plugged in, set ..." on a laptop); without a reading it stays the check of REL-F02. The
  cap steps raise a cap to the running rate ("to 144 Hz, or remove it"; with VRR "to a few frames per second below
  144 Hz"), and without a reading to "the refresh rate Windows runs the display at (Settings, System, Display,
  Advanced display)". After the step is followed, the next sessions read the new rate: no step names the old one
  (test `after_the_refresh_step_no_step_caps_at_the_old_rate`). **The display** (item 466): the monitor's facts
  (preferred mode, advertised rates, VRR range, and their evidence lines) are those of the display that showed the
  game, not always the primary display's `display.0`: the collector gives each session the inventory index that
  `session.display.index` held in most of its GAME seconds, and the items read `display.<n>.*` of the session the
  running rate comes from (without a running rate, of the latest session with an index). Without an index (sessions
  stored before item 466, no agent) they read `display.0` as before. With a monitor of up to 144 Hz as the primary
  display and the game on a 60 Hz one, no step sets 144 Hz; the other way round, the 144 Hz step comes (tests
  `the_refresh_step_reads_the_display_that_showed_the_game`, `a_game_on_a_faster_second_display_gets_its_refresh_step`).
  Item 483 (R466-F1): the index is a position in the display list of its second, which a dock, a change of primary
  display or a display added ahead of another changes, so the collector resolves each GAME second's index to the
  monitor at that position in the inventory snapshot in effect then (`display.<n>.monitor`, the EDID's manufacturer and
  product code), the session takes the monitor of most of its seconds (`ShownOn`), and the items read the display that
  monitor is today, wherever the list puts it
  (`after_a_change_of_the_displays_the_sessions_monitor_is_read_where_it_is_now`).
  When the inventory no longer lists that monitor, or the snapshot named none at that index (no EDID, a display
  connected after the snapshot, no snapshot), the items read no display's EDID facts: no refresh step from advertised
  rates, no VRR step or range, no preferred mode, no display fact cited; the steps on the running rate stay
  (`a_monitor_no_longer_listed_gives_no_edid_step`). Before, such a session read `display.0` or another monitor. The
  agent's facts reach the inventory at most every 10 minutes (SG3AR-F02), so the seconds just after a change of the
  displays can resolve against the former list; the majority of a session's seconds decides.
  **The SPIN-CAP state per game** (BC-3155): the
  collector also gives each game's median headroom over its CAPPED seconds (the game of the stored session holding
  the second, `GameHeadroom`), and "the PC is close to its own limit" needs the highest of them to give less than 1.10
  ("in each game the busier of the graphics card and the processor was idle at most about N of each frame"); without
  per-game medians the window's median decides only when the sessions name at most one game. **The power source**
  (G-08, BC-3157): the collector counts the CAPPED GAME seconds on mains power and on battery (`power.ac`, the newest
  sample within 10 s; written only while a battery is present). On a laptop with those counts, a step that raises a
  cap needs the capped time on mains power to reach the item's own 30 % of the gaming time; below, no step raises a cap,
  and a note gives the share of the capped time on battery and says that "on battery, laptops lower their power and can
  cap the frame rate by design, to make the battery last" (ASUS ROG, "How to improve your gaming laptop's performance
  on battery power", 2023-02-17, read 2026-11-22: NVIDIA BatteryBoost is on by default on battery and capped the frame
  rate at 30 fps in ASUS's test); an item left without a step is information. The frame rates of a laptop come from its
  sessions mostly on mains power (a session's GAME seconds by power source), so a battery cap of 30 fps does not read as
  the cap of the game.
- `vsync_quantised` on ≥ 10 % of GAME time → lower settings, or a VRR display (item 408: the tag is set against the
  rate Windows ran the display at, classifier version 18, and the half-refresh cap names it: "cap the frame rate at
  72 frames per second, half the 144 Hz Windows ran the display at"). 249: no item when the display
  advertises a VRR range (`display.<n>.vrr` of the display that showed the game) and the sessions' median frame rate
  lies inside it (72 fps on a 48-144 Hz display is not a vsync step); on a VRR display the first step turns variable
  refresh on in the driver and the display's menu; the graphics-settings step only when the GPU limited at least as much
  as the processor, and the step for the main thread's settings (or a frame cap at half the refresh) when the processor
  limited ≥ 10 % of the gaming time; it says that lowering the resolution does not help there (384: the main thread's
  settings are graphics settings in most games). Title "Frame rate drops in steps with vsync" (384).
- VRAM spill (`GAME.vram`): (1) close the background VRAM holders the collector saw: the programs other than the game
  that held ≥ 2 GiB of GPU memory during the GAME seconds read for the game's own graphics memory (`gpu.proc.*` with the
  stored instance's image, `WorkloadTelemetry::game_vram_holders`, H1-10); a note says when there was none, and only
  without the per-process series is the step generic, naming an inference runtime only when one ran during GAME (384:
  how to unload a model in Ollama and LM Studio); (2) lower textures or resolution. No purchase, no graphics memory
  class and no need in GiB (held since 2026-11-22, the reliability report's §6, BC-3159: the spill onset that can set
  the VRAM limit on its own has no evidence yet). The game's measured GPU memory in a typical session (the
  second-highest session peak, from two sessions on) is evidence, and the note `VRAM_SIZE_HELD` says that no size is
  given until a measurement supports it (on a laptop the laptop note instead, REL-F03 below). The summary says "was
  full" with `vram_full` seconds and "was under pressure" when only the spill grew (249); the evidence and the
  recurrence line say the same (384).
- GPU dominant ≥ 50 % of GAME time and CAPPED under 30 % of it (`GAME.gpu`) → upscaling and settings first, then a
  higher GPU tier. The upscaling step names the upscaler of the graphics card's vendor (item 411 below) with FSR, which
  runs on any card (PG-10): "Enable FSR (upscaling) ..." on AMD, "Enable DLSS or FSR ..." on NVIDIA, "Enable XeSS or FSR
  ..." on Intel, and "Enable upscaling (FSR, DLSS or XeSS) ..." for another vendor or an unknown GPU. REL-F03
  (2026-11-22, BC-3147): on a laptop (the shared laptop test, `rules::is_laptop`, as the CPU and cooler purchases read
  it) GAME.gpu, GAME.vram, VR.gpu, AI.vram, AI.membw and RENDER.vram give no graphics card purchase, no graphics memory
  class and no gain of a faster card, keep their free steps, and note `LAPTOP_NO_GPU_PURCHASE` ("This PC is a laptop:
  its graphics chip is part of the laptop's board and cannot be replaced, ...").
  Item 411 (BC-3150): the vendor-named steps (this upscaler, GAME.gpupower's setting and RENDER.cpu's video encoder)
  name the vendor of the card the workload's time used (`workload_rules::device::card_vendor`: the card of the item's
  device line, the GPU with the most limiting seconds, else the most ON seconds, from its PCI vendor id), and the
  primary GPU's only when the rollups name no card.
- Board power limit (`GAME.gpupower`, #80, module `advice::workload_rules::gpu`; decided 2026-10-16, wording
  W2 with the rollback sentence of W3, GP-01 to GP-07 of the retired review note
  [gpu-power-tag](review-notes/RETIRED.md)): with the evidence minimum met, the GPU `power` tag (#79) on ≥ 20 % of GAME
  time [P] and the hotspot limit (`thermal` tag) on less than 10 % of those seconds [P] → an information item (state ok,
  no step, no purchase, not counted in "To act on" nor in the badge, ranked after the items with a cost, N4-ANL-10): the
  board power, not the temperature, set the clock; the power limit is a setting of the card in AMD Software
  (Performance, Tuning) on an AMD card, else in its vendor's tuning software, and the user's choice; the ceiling is
  about 1-3 % more frames, only while the GPU limits the frames (estimated from published tests of similar cards, not
  measured; 384: a range, not "at most"), with more power draw, heat and fan noise; the rollback is the slider back to
  its default, also when the fans become too loud. The summary says the hotspot was at its limit in less than 10 % of
  the power-limit time (384: it said "stayed below its limit", which the 10 % allowance does not give). No value to
  type. The ceiling: the one review that gave a figure measured about +100 MHz of clock at +10 % power on a 330 W
  partner RX 9070 XT, about 3-4 % of a 2600 MHz clock, and frame rates scale less than clock; no source measured fps for
  the slider alone, so 1-3 % is inferred, not measured (sources retrieved 2026-10-16, third-party, unverified:
  [ocinside.de, ASRock RX 9070 XT Taichi OC](https://www.ocinside.de/review/asrock_rx_9070_xt_taichi/5/),
  [hwcooling.net, tuning a Gigabyte RX 9070 XT in AMD
  Software](https://www.hwcooling.net/en/tuning-gigabyte-radeon-rx-9070-xt-performance-in-amd-software/7/)). The
  confidence is the classifier's class, never called "inferred" (the limit is the driver's reading or the model's
  prior), and at most Medium when the driver's power limit was not read. The tags are counted in the label rollups, so
  the item reads the stored labels, whether the live classifier stored them or the relabel (DEC-153) recomputed them.
  Below the evidence minimum it stays information at confidence Low (246, DEC-203; it was not given then, since an early
  signal counted in "To act on"). AI is left out: token generation is mostly bound by VRAM bandwidth, and the estimate
  comes from game tests.
  Item 408 (G-08, BC-3157): the collector counts the GAME seconds with the `power` tag on mains power and on battery.
  On a laptop with those counts and more of them on battery, the ceiling says that most of those seconds were on
  battery, where laptops lower their power by design (the source of GAME.display above), so the limit there is the
  battery's, not a setting of the card, that plugged in the card can draw more, and that Perfy gives no figure; the
  notes on the card's setting are left out. With some seconds on battery, a note gives their share and says that the
  limit in them was the battery's; a laptop without counts gets a note that the power source was not read.
  Item 411 (G-04): on an NVIDIA card the `power` and `thermal` tags come from the driver's clock-event reasons
  (classifier version 19: SW Power Cap, "the clocks have been optimized to ensure not to exceed currently set power
  limits"; SW or HW Thermal Slowdown; NVML API Reference, `nvmlClocksEventReasons`, R550, read 2026-11-23), so the item
  is given on NVIDIA cards, which had no per-model prior and never the tag; the texts there say "its temperature" (NVML
  reads no hotspot), and the reasons count as the driver's reading (`gpu_power_limit_read`), so no Medium cap for a
  model's typical limit. The agent does not read NVIDIA's power limit itself: the power-cap reason is the driver's
  statement that the limit set the clock, and no text gives the limit's value.
- CPU_1T → only the step that applies (X3D-PLACEMENT). Placed: the V-Cache CCD ran the game (`x3d_misplaced` on no
  second, and the CCD without V-Cache parked during ≥ 50 % of the measured GAME seconds [P]) → "The V-Cache CCD
  ran the game: CCD1 was parked n % of the game's time.", no action, state ok. Misplaced (`x3d_misplaced` on some
  seconds) → the Game Bar step ("Remember this is a game") only if Windows does not list the game (as a check
  when the listing is unknown), and the D5 step that item 411 below gives. Unknown (no V-Cache CCD in the
  inventory, or too few parked flags) → the Game Bar step worded as a check and the D5 step (a check unless D5 is
  advised); the note says which (384: no parking reading, or the parked share and the 50 % it needs). Only on a part D5
  applies to (D5 advised, ok or watching, placement data, or an X3D model when D5 has no conclusion), where the step to
  lower the settings that load the main thread follows the X3D steps; on any other CPU that step stands alone, with no
  X3D or V-Cache step (H1-09), and a note that the resolution does not help and that a CPU with faster cores or a larger
  cache, or faster memory, raises the limit (384). The Game Bar step has GAME.ecores' wording ("In Xbox Game Bar (Win+G,
  Settings), tick ...", 384). Family wording (CS-C5): on a hybrid part whose game also ran on the E-cores (GAME.ecores)
  the first step is "See Game threads ran on the E-cores first"; on an AMD part with `ccd_split_game` seconds a note
  gives their share and says that threads on different core groups (CCDs) exchange data more slowly than within one,
  that Windows puts the busiest threads on the fastest cores first so that a game with more busy threads than one group
  holds runs on both, and that there is nothing to change (confidence low, inferred; 384: it said the chipset driver
  keeps a game on the first CCD, which is the V-Cache driver's behaviour on X3D parts). REL-F02 (2026-11-22, BC-3146):
  no step caps the frame rate at the display's refresh (ADVICE-ACTION gave one from 1.05 × the refresh):
  `display.0.mode` is the monitor's preferred EDID mode, not the rate Windows runs the display at, so a 144 Hz monitor
  whose EDID prefers 60 Hz got "Cap the frame rate at the display's 60 Hz" for a game at 100 fps, also after
  GAME.display's refresh step was followed. Item 408 (RD-08): the step comes back on the rate Windows ran the display
  at, never on the preferred mode. The games of the sessions at that rate (GAME.display's set) whose main thread limited
  them and whose own median frame rate is at least 1.05 times the rate (`FPS_OVER_REFRESH`, BC-3155: each game's median,
  not one over every game) get "Cap the frame rate at 60 Hz, the rate Windows ran the display at, in the game or in the
  graphics driver: game.exe ran at a median 100 frames per second, and the frames the display cannot show still load the
  main thread." (with VRR "a few frames per second below 60 Hz, ..., which keeps it in the display's VRR range"); when
  the monitor advertises a rate at least 1.05 times higher, the step sets that rate first ("Set the refresh rate to
  144 Hz ...: game.exe ran at a median 100 frames per second, above the 60 Hz Windows ran the display at, and the
  monitor advertises up to 144 Hz."), and the evaluation at the new rate decides the cap. Without a reading, no cap
  step.
  Item 411 (BC-3135): the chain to X3D configuration names what that item shows. While it is advised, "Apply the steps
  of X3D configuration first (see X3D configuration): they restore the part of the configuration that keeps games on
  the cores with V-Cache that it found missing." and the item waits for it; while it has no conclusion (or none was
  evaluated), the check of the four parts (`D5_CHECK`); when it found the configuration in place, or does not apply,
  no X3D configuration step for a misplaced game.
- GAME.ecores (CS-C4, [cpu-support.md](cpu-support.md) §7.3, module `advice::workload_rules::cpu`): `ecore_misplaced` on
  ≥ 5 % of GAME time [P] (a hybrid processor; inferred from the load of each core group, so the certainty says
  inferred and the confidence is at most Medium) → "Game threads ran on the E-cores": the summary gives the share
  of the gaming time and, since 249, needs the processor (CPU_1T or CPU_ALL dominant) to limit ≥ 5 % of it too (on a
  GPU-bound game the placement costs no frames); the summary names the games of the sessions the processor limited;
  steps in order: Game Mode on (only when `game_mode` is off), Game Bar's "Remember this is a game" (a check unless
  the listing shows the game unlisted), the Balanced plan (Control Panel, Power Options) when the Power saver plan is
  set and a power mode other than Best power efficiency (Settings, System, Power & battery) when that mode is set,
  each its own step worded as the power setup check words it (384). Item 408 (G-08, BC-3157): on a laptop a
  power-saving plan or mode makes the battery last by design, and Windows keeps the power mode chosen on mains power
  apart from the one on battery (Microsoft Learn, "Customize the Windows performance power slider", read 2026-11-22:
  `DefaultOverlayAcPowerScheme`, `DefaultOverlayDcPowerScheme`). The collector counts the `ecore_misplaced` GAME
  seconds on mains power and on battery; on a laptop with those counts the two steps need the E-core seconds on mains
  power to reach 5 % of the gaming time (`ECORE_SHARE`), else a note gives their share on battery and no plan or mode
  step is given; the steps read "When you game with the laptop plugged in, select the Balanced power plan in Control
  Panel, Power Options; on battery, the Power saver plan makes the battery last." and "With the laptop plugged in,
  choose a power mode other than Best power efficiency in Settings, System, Power & battery: Windows keeps the mode
  chosen on mains power apart from the one on battery." (a laptop without counts gets the same wording). D-17 (item
  391): the label rollups count the
  seconds in which the processor limited the frames while the game's threads ran on the E-cores (analytics.md §11.2);
  the item fires when they reach ≥ 5 % of GAME time [P], scores that share, says "the processor limited the frames
  in N of that time" (a part of the E-core time), adds the overlap's share of the gaming time to the evidence, and
  needs 10 min of it on 3 days for advice. When a day of the window has a label rollup stored before the overlap (not
  measured), the item keeps the 249 condition (both shares ≥ 5 % of GAME time) and gives the processor's share of the
  whole gaming time (384). GAME.cpu1t's step "See Game threads ran on the E-cores first" follows the same condition,
  so it never points to an item that is not there. No "keep the game in the foreground" step (249,
  AR-09: the tag counts the seconds the game had
  the foreground); the ceiling is worded without a number (the clocks per core group are not in the summaries); a
  note says that turning E-cores off is not advised. No purchase.
- HDD dominant ≥ 5 % of GAME time, or `stutter_disk` ≥ 60 s [P] → move the install folders of the games of the
  sessions the HDD limited (their game, below) to an NVMe drive, or to an SSD when the inventory lists no NVMe disk
  (H1-23), with room for them and through the launcher's own move option where it has one (384). D-14 (item 391):
  with every disk classed `hdd` there is no free step (the move needs a drive the PC does not have); the purchase "an
  SSD for the games (an NVMe drive if the board has a free M.2 slot)" at a medium cost is the item's step, status
  advised, so the item stays advised through it (ADVICE-ACTION) and counts in "To act on" at its cost; below its
  evidence or recurrence it is an early signal whose purchase waits (384 gave a free step that said the PC needs an
  SSD first). A disk without a class makes the SSD a condition ("if the PC has one"). 249: stutter
  counts only when a hard disk limited some gaming seconds (the aggregates or a session's limiters) or the game's own
  reads were on one (a stored DISK episode of a hard disk during GAME whose top list holds a session's game); a
  hard disk elsewhere in the PC is not the game's. Without hard-disk seconds the summary says the game stuttered while
  it read from a hard disk, never "limited 0 %".

**VR**

- `encoder_bound` → the streaming software's encode resolution, bitrate and codec (Meta Quest Link, Virtual Desktop
  or Steam Link named as examples, 384); never a GPU purchase.
- GPU (VR) → render resolution and refresh rate first, then a GPU tier. The summary says that the game renders as
  many frames as the GPU can draw and the VR runtime fills in the rest. REL-F12 (2026-11-22, BC-3152): no ceiling;
  it gave the gain of a tier assumed 1.5 × as fast, an assumption that DEC-204 removed from GAME.gpu, and VR has no
  frame rate to bound a gain with. No purchase on a laptop (REL-F03).
- Board power limit (`VR.gpupower`, #80): as `GAME.gpupower` over VR time, at most Medium as every VR item, with the
  certainty sentence of its class, not the "inferred" one: the limit is the driver's reading or the model's prior
  (N4-ANL-06).
- `air_link` + NET → wire the PC to the router, then the headset on 5 GHz, or on 6 GHz when the headset and the
  router support Wi-Fi 6E (384: 6 GHz is the headset's band, not an alternative to the cable). The summary says that
  the PC sent the stream over its own Wi-Fi (what `air_link` measures) and, since D-17 (item 391), that its network
  link was busy near its capacity in N of that time: the label rollups count the seconds with both (NET ON with
  `air_link`, analytics.md §11.2); the item fires when they reach ≥ 5 % of VR time [P], scores that share, lists it
  in the evidence and needs 10 min of it on 3 days for advice. When a day of the window has a label rollup stored
  before the overlap (not measured), the item keeps the 384 condition (`air_link` seconds and NET ON ≥ 5 % of VR
  time) and gives the NET ON share over the whole VR time.

**BUILD**

- `MsMpEng` ≥ 10 % of BUILD CPU → Dev Drive (Defender performance mode) or exclusions. 249 (AR-09): the Dev Drive
  first, with the source trees, the build outputs and the package caches (the Cargo registry, the NuGet packages
  folder, the npm cache); folder exclusions only when a Dev Drive is not possible, for the project folders only,
  never a drive root, %TEMP%, Downloads or a process, with the warning that excluded files are not scanned at all and
  the undo (remove the exclusion from the same list). The cause is worded as likely: a scheduled scan during a build
  counts too.
- CPU_1T ≥ 20 % of BUILD time → BUILD.link. 249 (AR-06): the single-thread seconds are attributed to the busiest
  thread's program from the BUILD CPU_1T episodes' top lists; linking when linkers (`LINKERS`) hold half or more of
  the attributed time (`LINK_ATTRIBUTED_SHARE` [P]): then `lld-link` / `rust-lld` unless the sessions' top images
  already show an lld linker (H1-17), with where each is set (T4-28: CMake 3.29's linker type LLD; `rust-lld.exe` as
  the target's linker in Cargo's configuration file). Otherwise, or without top lists, the item is titled
  "Single-threaded build steps" (`TelemetryItem::title`, carried on the wire as the item's title) without the lld
  step. 272: when `rustc.exe` leads the attributed time, the steps are `cargo build --timings` (which crates the other
  cores wait for), `debug` set to `"line-tables-only"` in the dev profile of Cargo.toml with LTO off (BC-3116: in
  words, since the wording check reads " = " as a formula and `profile.dev` as a key), and splitting the crate the
  others wait for (T4-29: for test builds, moving its large test modules into integration tests, which `cargo build`
  does not compile); otherwise the build tool's timing report and the same settings in general words. LTO and
  codegen units are not the lever named first: a measured Rust workspace had neither as the cause (PROGRESS row 270).
  `MsMpEng.exe` with `DEFENDER_THREAD_SHARE` [P] (5 %) or more of the attributed time adds a note pointing at the Dev
  Drive step of BUILD.defender. Both give the single-thread time per build (the ceiling: "An upper bound: a faster
  serial step saves at most the single-thread time of each build, ...") and are at most Medium. A deliberate choice of
  linker (DEC-132) is recorded by declining the item in the window (DEC-208). The Dev Drive step states its
  preconditions (T4-32: administrator rights, 50 GB free, no conversion of an existing drive; Microsoft Learn).
- CPU_ALL dominant ≥ 50 % of BUILD time [P] → BUILD.cpu: a compiler cache (`sccache` among them) is its one free step
  ("Designed behaviour and bounded estimates" below); its CPU purchase is the last bullet of this list.
- `vm_at_cap` → BUILD.vmcap. 249 (AR-06): the cap compared with is WSL's default, half of the RAM (the service keeps
  only the hash of `.wslconfig`, so the item says the cap was not read). `vmmemwsl` among the builds' busiest programs
  is WSL; `vmmem` alone is a Hyper-V virtual machine (Windows Sandbox, Docker, another, or WSL on Windows builds before
  `vmmemwsl`): information, its memory set in its own settings. T4-09 (BC-3118): the tag adds up the working sets of
  every virtual machine, which a note says; the title is "WSL memory cap reached" only when `vmmemwsl` is among the
  busiest programs, else "Virtual machine memory at half of the RAM", and a machine that is not among them is not
  named ("which one is not recorded"). T4-10: a build runs in the virtual machine only when the machine holds
  `WSL_BUILD_SHARE` [P] (10 %) or more of the builds' CPU time; any other build is a Windows build, whose summary says
  that the memory the machine holds is not available to it; it gets "Shut WSL down when you are not using it (wsl
  --shutdown in a terminal)" (for an unidentified machine, shut down the virtual machines not in use), never a higher
  cap, and only when Windows had MEM or COMMIT ON on ≥ 5 % of the compiling time; otherwise it is information ("Windows
  was not short of memory while compiling"). A build in WSL while Windows itself had MEM or COMMIT ON on ≥ 5 % of the
  compiling time is information (a higher cap would take memory from Windows). Otherwise the step follows the file's
  state: without the file, create it with a `memory` line of three quarters of the RAM (the default cap is half);
  with the file, check its line and raise it if needed (H1-07); when `wsl.config` shows neither (`not checked`, `no
  user profile`, `network path: not checked`, no value), create or edit the file with that line (OEM-SR-02, BC-2880);
  each ends with "Then run wsl --shutdown in a terminal: WSL reads the file when it starts again." (T4-33).
  REL-F19 (2026-11-22, BC-3156): the service reads only the file's hash, so the texts hold whether the file sets a
  memory line or not: the summary says "half of the RAM is WSL's memory cap unless .wslconfig sets another" (it called
  half of the RAM "WSL's default memory cap"); with a file, "Check the [wsl2] section ...: without a memory line WSL's
  cap is half of the RAM (32 GiB). If the builds in WSL need more and the line is missing or lower, set memory=48GB";
  when the file was not checked, the line "unless it already sets that much or more"; without the file, unchanged.
- The CPU purchase of BUILD.cpu: with a CPU line-up fact for the processor (one is listed: the 9950X3D as the top Zen 5
  AM5 part, the 9950X3D2 a sidegrade, AM5 supported by AMD through 2029) there is none, and the note says "No CPU
  purchase is advised: wait for the next generation on the same socket."; after the fact's expiry a note says so, also
  without a purchase. RAM purchase only through the memory rule below. Without a CPU line-up fact (CS-F03,
  CS-C5, N3A-F04) the purchase names the family's category, never a model, and only when the CPU facts table lists
  a processor of the same vendor with more cores for the same socket (§6.4, cpu-support.md §7.5): "a processor with
  more cores for the same socket (AM5)", on Intel "(LGA1700; E-cores also speed up builds)". A processor with the
  most cores of its socket gets the note "Perfy's table of processors lists none with more cores than the Ryzen 9
  7950X for its socket (AM5), so no CPU purchase is advised." (N3V-F03: the table, not every part); one outside the
  table (its socket unknown) a note and no purchase; none when the vendor is unknown.

**AI**

- VRAM ON or dominant ≥ 20 % of AI time [P] → AI.vram: a smaller quantisation or a shorter context, then a card for the
  VRAM need = 1.15 × the graphics memory of the AI process in a typical session, its part in system memory through the
  GPU included (the second-highest session peak, from two sessions on), rounded up to the 24 / 32 / 48 GB class.
- Model already in graphics memory (GPU dominant ≥ 50 % of AI time, MEM_BW and VRAM ON each under 5 %, `offload` under
  1 %) → AI.bandwidth: tokens/s ≤ VRAM bandwidth / model bytes; information, no purchase ("Designed behaviour and
  bounded estimates" below).
- MEM_BW → free fixes first (a smaller quantisation or a shorter context), then EXPO (D2), then VRAM per the sizing
  above ([ai-inference.md](ai-inference.md) §5, AI.5). The placement (`offload` share, the AI process's VRAM and
  system-memory parts) is evidence, and the ceiling is the formula of ai-inference.md §4.4: now, all in VRAM and
  with EXPO.
  Item 411 (BC-3135): the memory step names the step Memory profile shows (`rules::d2_step`): "Then enable the memory
  profile (EXPO, see Memory profile)." for its profile step; "Then set the memory speed that Memory profile gives (see
  Memory profile)." for a speed it sets by hand (two modules on a channel, two kits, or an EXPO-only kit on Intel),
  the gain then "With the memory
  speed of Memory profile"; and "Then follow the step of Memory profile (see Memory profile)." after the stability
  watch's alert, with no gain (its speed lies below the one that logged the errors). "After the BIOS update" is named
  when Memory profile waits for it (its `after`), no longer by BIOS update's state alone.
  249 (AR-09): AI.membw also fires on `offload` ≥ 20 % of AI time (a partial offload with free VRAM shows no MEM_BW
  but still runs layers from system memory). Its first step compares the model's need (1.15 × the AI process's
  typical session peak) with the installed VRAM: a model that fits is told to put every layer on the GPU with the
  runtime's GPU layers setting (T4-13: llama-server `-ngl all`, Ollama's `num_gpu` parameter, named since item 387
  allows it in `words::problems`, LM Studio's GPU Offload); one that does not, to use a smaller quantisation or a
  shorter context so that it fits, naming both sizes; without either size the step is a check. T4-02 (BC-3112): the size
  is the AI process's GPU memory, so layers kept on the processor are not in it; with MEM_BW on ≥ 5 % of AI time
  (`MEM_BW_FITS`: both MEM_BW rules need the process's threads at full load) or an offload with less than the tag's
  0.5 GB of non-local memory, a part that fits concludes nothing (the step raises the GPU layers until the graphics
  memory is nearly full), and a part that does not fit is "more than about" its size. D-12 (2026-11-22): AI.vram then
  gives no graphics card size (it gave "at least" the class of the part, which can still be too small), with the note
  "No graphics card size is given: the AI process held 19.9 GiB of graphics memory in a typical session, but part of the
  model ran on the processor, and Perfy does not measure that part."; a part above every class keeps its "No GPU
  purchase: ... more than the 48 GB class" note. AI.membw, whose purchase refers to that size, then has none either.
  Measuring the processor's part (ai-inference.md §4.1, the CPU-side copy) is a later item. T4-01:
  with graphics adapters in the inventory, none discrete, and no offload, the item is titled "Model runs on the
  processor from system memory" and its step is a smaller quantisation. Its purchase refers to AI.vram's size only
  when AI.vram gives one ("a graphics card with enough memory for the model, of the size given under Model larger
  than VRAM"). Title "Part of the model runs from system memory". T4-04 (BC-3113): the placement's figures are
  "estimated token-rate limits", "about" each, with the note that the process's whole memory counts as the model
  (the real limits are somewhat higher) and that a mixture-of-experts model, which reads only part of its weights per
  token, can run faster. REL-F07 (2026-11-22, BC-3150): with two discrete cards, AI.vram, AI.membw and AI.vramtaken
  compare the model's need with the graphics memory of the card that held the model, the card AI.vram's device line
  names (its graphics memory first, `workload_device::card_device`), and AI.membw and AI.bandwidth take the bandwidth
  fact of their card; before, all took the first discrete card by index. A named card that the inventory lists as
  integrated, or does not list, falls back on the first discrete card. On a laptop AI.vram gives its measured evidence
  but no size and AI.membw no purchase (REL-F03). REL-F04 (BC-3148): the memory-profile gain says "an upper bound",
  the placement and AI.bandwidth figures say they are estimates.
- The AI tags of ai-inference.md §4.5, each on ≥ 5 % of AI seconds [P], give a free fix and no purchase:
  `wrong_gpu` → select the discrete GPU in the runtime (llama-server `--device`, `--list-devices`); `vram_taken` →
  close the programs holding VRAM (the item's Cause line names them) or unload the other model (Ollama `ollama stop`
  or `keep_alive` 0, LM Studio's Eject or `lms unload`); `kv_growth` → a shorter context or a smaller KV cache type
  (item 387: Ollama's `num_ctx`, `OLLAMA_FLASH_ATTENTION=1` and `OLLAMA_KV_CACHE_TYPE=q8_0` named); `cpu_split`
  (AI-D3, a hint) → fewer CPU threads may help when the part in system memory dominates (llama-server `-t`, Ollama
  `num_thread`).
  249 (AR-09): AI.vramtaken only when the others' graphics memory (the installed VRAM less the model's part in it
  while offloaded) is at least the model's part in system memory, so that the model would likely fit without them (a
  27 GiB model on a 16 GiB card does not); otherwise, or when Perfy cannot compare, the holders of the tagged VRAM
  episodes become a note under AI.vram, which concludes "closing them alone does not make the model fit" only from
  the comparison and otherwise says that Perfy could not compare (T4-07, BC-3115); AI.vram's notes point only to the
  AI items that are shown. AI.kvgrowth (title "Model memory grows out of VRAM") states the AI process's measured peak
  and, while offloaded, the median of its part in system memory, in GiB, without claiming that the context grew
  (llama.cpp-based runtimes allocate the KV cache at load *(unverified)*), and its step names flash attention as the
  prerequisite of a q8_0 V cache (T4-06, BC-3114: llama-server `--flash-attn on --cache-type-k q8_0 --cache-type-v
  q8_0`; the flag takes a value).
- Software-stack support is the selection criterion, worded for any vendor ("choose one that the inference runtime
  you use supports", H1-19). No product names.

**RENDER** (DEC-172; `advice/workload_render.rs`, a child of `workload_rules`)

- CPU (`RENDER.cpu`): CPU_ALL dominant ≥ 50 % of RENDER time [P] with CPU-render seconds (`render_cpu`) → when a 3D
  renderer that can render on a graphics card is among the sessions' busiest programs, GPU rendering is under 5 % of the
  rendering time [P] and the inventory lists a discrete GPU (249: integrated graphics are not one): "Render on the
  graphics card if your renderer supports it" (with Blender's setting place when `blender.exe` is among them: Cycles
  Render Devices, then GPU Compute in the render properties, 384); when an encoder or an editor that exports is among
  them and the hardware encoder is under 5 %: use the GPU's video encoder (384: "GPU", since integrated graphics count),
  named by the vendor of the GPU the renders used, else of the primary GPU (AMF, NVENC, Quick Sync; PG-10), "when its
  quality is good enough for your use". 249: x264, x265 and SvtAv1EncApp alone among the busiest programs get "encode
  with ffmpeg (h264_amf, h264_nvenc, h264_qsv and their HEVC and AV1 forms) or HandBrake with its hardware encoder"
  instead of the export-settings step. Then the purchase of `BUILD.cpu` (the CPU line-up fact, else
  `cpu::build_purchase`: a category with more cores for the same socket, never a model; on Intel "E-cores also speed up
  renders and exports", 384), with the same bound as its ceiling. The speed-up of a render on another device is not
  measured, so the steps give no figure.
- GPU (`RENDER.gpu`): GPU dominant ≥ 50 % of RENDER time [P] with GPU rendering (`render_gpu`) ≥ 50 % of it [P] →
  information, no free fix, no purchase and no ceiling: the note says that Perfy cannot estimate the gain of a faster
  graphics card and that such a card must be one "that the renderer you use supports" (H1-19: some renderers run on one
  vendor's cards only).
- Graphics memory (`RENDER.vram`, title "VRAM spill during renders", 384): VRAM on ≥ 5 % of RENDER time and spill ≥ 1 %
  (the `GAME.vram` thresholds) → close the other programs that hold graphics memory before rendering, reduce texture
  sizes or set the renderer's texture memory limit. No purchase and no size (held since 2026-11-22, BC-3159, as
  GAME.vram): renders on the card (`render_gpu` seconds) get the note `VRAM_SIZE_HELD`, renders on the processor alone a
  note that a larger graphics card helps only renders that run on it, a laptop the laptop note. A note names the
  programs that held graphics memory in the renders' VRAM episodes (249). 384: the summary, the evidence and the
  recurrence line say "full" or "under pressure" as `GAME.vram` does, and the summary says that a render on the card
  waits (the item fires for renders on the processor too).
- Not given to RENDER: the board power limit item (its 1-3 % estimate comes from game tests), Defender and the link
  step (BUILD's), an item for the video encoder at full load. The cross-workload rules apply as to every workload.

**Cross-workload**

- Memory: COMMIT ON while MEM is OFF → free fixes only (D4). X.memory advises more RAM only when MEM (physical pressure:
  available < 10 %, pages input, compression growth) is ON for ≥ 5 % of a workload's time (or of the whole use) and
  on ≥ 3 days, after the free fixes, and gives no kit size (REL-F06 below). Its free steps are whole-PC ones (T4-35):
  close or limit the programs that use the most memory (its Cause line names those Perfy recorded; Task Manager's
  Processes page, sorted by Memory, shows them at any time), close unused browser tabs and background programs, and turn
  off programs not needed at startup (Task Manager, Startup apps); while the Commit pressure check is advised, its
  fixes, of which a WSL memory cap and unloading models free memory and a page file size does not (T4-36). Its summary
  says that Windows pages memory to the disk or compresses it (T4-34), and its ceiling for local AI that enough free
  memory stops the paging but gives no token rate above the memory's speed (T4-16; REL-F04: the token rate is "an
  estimate from the memory's theoretical speed"). REL-F06 (2026-11-22, BC-3151): the RAM purchase names no kit size:
  "more RAM: a DDR5 kit of matching modules with more than the installed 64.0 GiB DDR5 in 2 modules; two modules keep a
  higher official speed than four" (and the board's maximum when the board facts give it), with the note
  `RAM_SIZE_NOT_GIVEN`: the commit peak overstates what programs need, and the memory in use cannot exceed the RAM.
  The typical daily peak of the larger of the two stays evidence and still decides whether the step is given (1.15 ×
  it within the installed RAM: no purchase, the pressure comes from programs holding memory together); a PC whose
  installed RAM reaches the board's maximum gets no purchase. X.commit (title "Commit limit
  nearly reached while RAM was free", T4-37) adds the step to close or restart the programs that hold the most commit
  while it is advised (T4-39), names the page file dialog as D4 does, and its no-purchase note says that more RAM
  would also raise the limit but a larger page file does it for free (T4-38).
  Item 411 (BC-3135): X.memory's step "Apply the steps of the Commit pressure check that free memory (a WSL memory cap,
  unloading models); its page file size frees none.", its wait for that check and its RAM purchase queued behind it
  need the check to show such a step (`rules::d4_frees_memory`); a Commit pressure check advised with page file steps
  only is not waited for, and the purchase follows its own free steps (it waited behind the check's state).
- RAM purchase after the free steps (D-11, 2026-11-22; T4-35, report-style.md §5): X.memory's free steps appear from
  its third day with ≥ 10 min of memory shortage, as before; its RAM purchase appears only once memory still ran short
  on 3 more such days after the day the item first met its recurrence (the third such day, the day its free steps
  were first advised), so the free steps get those days to work and the earliest purchase is on the sixth day
  (`RAM_PURCHASE_DAYS_AFTER`). The days are those of the 30-day window, read from the stored data alone: no stored
  state, no user action, and a day older than the window no longer counts. Until then, when the typical daily peak calls
  for more RAM, the note "A RAM purchase waits until memory still runs short, 10 min or more a day, on 3 days after the
  free steps were first advised (1 so far)." replaces the purchase, and the evidence line "1 day with at least 10 min of
  it after 2026-10-03, the third such day" names the day; below the recurrence the note says that the purchase needs
  both waits. Those 3 days also count without the MEM ON seconds that no stress-tool check covered (N4-DSR-F-01): a
  purchase that reaches them only with those seconds is withheld with the stress-tool note, the item staying advised.
- Whole-PC memory and commit (278, DEC-213): X.memory and X.commit are whole-PC rules, as X.power is. Their share,
  sentence, recurrence, cause and data period all count the same seconds: every workload's labelled seconds of the
  window without the stress-tool seconds (H1-04), the unlabelled seconds excluded. The sentence states the condition's
  time, the whole use and the split by workload: "Windows' commit limit (RAM plus the page file) was nearly reached in
  1.3 h of 28 h of use over 7 days from 2026-09-28 to 2026-10-04 (by workload: compiling 46 %, gaming 31 %, general
  use 23 %); during that time the RAM itself did not run short." and "Memory ran short in 45 min of 5.0 h of use over
  5 days (by workload: local AI use 100 %): ...". Before, each took the one workload with the highest share and phrased
  the finding over its time, while the cause lines described every workload's episodes: a stale 48-minute session
  could head an item whose cause showed 19 episodes over 10 days of compiling and gaming.
  - Thresholds: `MEM_SHARE` and `COMMIT_SHARE` (5 %) were set as shares of one workload's time; a share of the whole
    use is a weighted mean of the workloads' shares, so 5 % of it would hide a condition confined to one workload
    behind long hours of other use. They keep their meaning as the item's gate: the condition reaches 5 % of the time
    of one workload with ≥ 10 min (H1-05) or of the whole use (`reaches`). The recurrence then decides advice
    (DEC-205): ≥ 3 UTC days with ≥ 10 min of the condition, a day summing every workload's seconds of it (6 min while
    compiling and 6 min while gaming make a day). Below, the item is an early signal (X.commit with a page file
    Windows manages: information).
  - X.commit's "commit only" test (`MEM_OFF_SHARE`, 1 %) reads MEM over the time of the workloads in which commit
    neared its limit, not over the whole use: memory short in another workload says nothing of the seconds near the
    limit. With MEM ON in that time the sentence says "the RAM itself ran short in only 0.4 % of the time of those
    workloads".
  - N4-DSR-F-01 is unchanged in substance: the seconds not checked for a stress tool are left out of both sides of the
    whole share and of each workload's share and out of the days, over every workload.
- CPU cooling: `thermal_limit` on ≥ 20 % of CPU-bound time on ≥ 3 days → on a processor that boosts to its limit by
  design and with a measured clock loss of ≥ 15 % ("Designed behaviour and bounded estimates" below), clean dust from
  the cooler's fins, the fans and the case filters (T4-42), check cooler mount, paste, fan curves (in the BIOS or the
  board maker's app) and airflow, then consider a cooler of a higher heat-dissipation class; on a laptop, clean the air
  vents and fans, keep the vents free, and try the strongest cooling or fan mode of the PC maker's app, with no cooler
  purchase; otherwise information. Family notes (CS-C5, `advice::workload_rules::cpu::cooling_notes`; notes only, the
  summary is shared): a Zen 4 or Zen 5 part without V-Cache "boosts until 95 °C by design (AMD): ... the loss is clock
  speed, not a fault"; an Intel part "slows itself at its maximum temperature (TjMax 100 °C)", with the Thermal
  Velocity Boost steps named as designed on the 13th and 14th generation i9 rows, and, when D14 advises, "The board sets
  power limits above Intel's figure (see Power limits): the processor reaches its maximum temperature before a power
  limit applies." X3D parts get no note. REL-F08 (2026-11-22, BC-3153): on a processor whose boost behaviour the CPU
  facts table does not give (AMD before Zen 4, a processor outside the table, none named) the item is information:
  no step, no cooler purchase (not even as an option) and no `1 / (1 − loss)` figure; its summary ends "Perfy does not
  know whether this processor boosts until its temperature limit by design, so it does not advise on cooling from
  this.".
  Item 411 (G-04, `advice::workload_rules::checks::cooling_unread`): `thermal_limit` needs the processor's temperature
  (PawnIO on Intel; the Ryzen Master SDK or PawnIO on AMD), while `clock_deficit` is measured on every processor, so
  on most Intel PCs X.cooling, X.vrm and D14 had nothing to say, which reads as "no problem". When the collector finds
  no sample of `cpu.tctl`, `cpu.temp.package` or `cpu.throttle` in the window (`WorkloadTelemetry::cpu_temperature_read`
  false; not checked: no item) and, over the cross days of the share's workloads, the `clock_deficit` seconds less the
  seconds at a power limit (per day, a lower bound of the loss no power limit explains; the plateau rule's inferred
  limit is X.power's) reach the 20 % of CPU-bound time, X.cooling is insufficient evidence, titled "All-core clock lost,
  temperature not read": "In at least 50 % of the 3.3 h during which all its cores were busy (by workload: compiling
  100 %), the processor ran at least 10 % below the clock of the first seconds of the same runs, and no power limit
  Perfy reads explains it: Perfy does not read this processor's temperature, so it cannot tell whether the temperature
  limit lowered the clock.", the missing input "telemetry cpu.temp.package (the processor's temperature and its limit;
  Perfy reads them through PawnIO)", a note that without it Perfy cannot tell a temperature limit from the board
  slowing the processor or a current limit (the cases of X.vrm), no step, no purchase, confidence Low; its days the
  cross items' (3 with 10 min). D14 says why it is skipped without PawnIO (item 383) and is unchanged. Item 463
  (2026-12-06): the stress tool's seconds leave the `clock_deficit` seconds as they leave the CPU-bound time
  (`CrossDay::stress_deficit`; the scan ranks the hours by their `clock_deficit` seconds too, as a stress hour
  without the temperature has no `thermal_limit` second); before, a stress run's clock loss counted against a
  CPU-bound time without it.
- Power (X.power, CS-C5, "Power limit sets the all-core clock"): `pl1_limit`, `pl2_limit`, `ppt_limit` and
  `probable_power_limit` together on ≥ 20 % of CPU-bound time [P], information (it describes designed behaviour); with
  ≥ 3 days of ≥ 10 min its confidence is the label class, else Low (246, DEC-203: never an early signal). A second at
  several of them counts once (N3A-F01): the cross scan counts the seconds it read, and
  the hours it did not read count per minute bucket the larger of PL1 and PL2 plus PPT and the inferred limit (a
  lower bound: PPT and the inferred limit never hold with another of them); without the scan, the same bound of the
  day's tags. The summary names the limit that held most (PL1 long-term, PL2 short-term, PPT power allowance), or
  "probably held a power limit" when the plateau rule inferred it (no limit named, confidence at most Medium). The
  plateau rule takes a missing temperature for one below the limit, so the cross scan counts the inferred seconds
  whose package temperature and its limit were read (`CrossDay::probable_read`, `probable_temp`; N3V-F05: a stored
  `cpu.temp.limit` or `cpu.htc.limit`, or the CPU facts table's TjMax, as the rule needs both); below 90 % [P] of them,
  or without the scan (N3A-F03, decided 2026-10-15): "a power or temperature limit probably held the all-core
  clock: ... its temperature was not read, so Perfy cannot tell the two apart" (without the scan's rows "whether its
  temperature was read could not be checked", N3V-F06), confidence Low (its score a Low item's), the ceiling names a
  higher power limit and a cooler that removes more heat, and a note names the temperature sources. No
  step and no purchase (cost "-"): the notes say nothing changes if the speed is acceptable, that PL1 and PL2 are
  BIOS settings with Intel's default profile as the upper bound Perfy describes (with Intel's stability advice only
  on the 13th and 14th generation rows, which have a default profile; other rows name their maximum turbo power), or
  that Precision Boost Overdrive raises the AMD allowance; Perfy changes none of them. The ceiling: a higher limit
  lets long all-core work run faster, with more heat and power; for a measured PL1 or PL2 (N3A-F08) only while the
  broker's reading (`WorkloadInputs::power_limits`, the summary D14 reads) is below Intel's figure for the model
  (default profile, else maximum turbo power), "PL1 is already at or above Intel's default profile for the ...:
  Perfy describes no higher limit." at or above it, and no ceiling without the reading or the model. On Intel the
  inferred limit's ceiling (N3V-F07; it comes without the broker's reads) names a higher limit only up to Intel's
  figure for the model, "if the board's limit is below it" while no reading says where the board is, and the same
  "already at or above" text when a reading does. REL-F15 (2026-11-22, BC-3154): the label rollups count the
  temperature limit and the power limits per day, not per second, so when `thermal_limit` (without the stress-tool
  seconds) also held on a day of the share's workloads that had power-limit seconds, a measured limit is not said to
  have set the clock instead of the cooling: "the processor ran at its power allowance (PPT), and it also reached its
  temperature limit on those days, in up to 30 min of that time: a power or temperature limit set the clock" (up to:
  per day the smaller of the two counts), "If it was the power limit, this is how ...", an evidence line with that
  time, and the ceiling of an unknown cause (a higher limit if a power limit held the clock, a cooler that removes
  more heat if the temperature limit did). The inferred limit keeps its text: its tag needs the temperature below the
  limit in its seconds (RunA S7 had `ppt_limit` 21 s and `thermal_limit` 118 of 118 s).
  Item 411 (BC-3136, BC-3138): the PL1 figure of the ceilings is the one D14 compares PL1 with: on a row without a
  default profile whose default PL1 Intel's documents give (the Core i5-12400: its base power, 65 W, the datasheet's
  recommended PL1 for its line), "Intel's base power for the Core i5-12400 (65 W), its figure for PL1", and the BIOS
  note names both figures ("its base power (65 W) for PL1 and its maximum turbo power (117 W) for PL2"); it named the
  maximum turbo power (117 W) for PL1, so following X.power made D14 advise the default limits again. The rows with a
  default profile keep it, and the K rows whose default PL1 Intel's documents do not give (D14 does not judge PL1
  there, REL-F09) keep the maximum turbo power.
- Board (X.vrm, CS-C5, "The board slowed the processor"): `prochot` ≥ 60 s [P] over the window on ≥ 2 days [P] (one
  day: early signal) → check the airflow over the voltage-regulator heatsinks next to the socket; a BIOS update can
  change the board's limits. 248 (DEC-205, AR-04): only the seconds while the processor was busy count: per day
  aggregate the `prochot` seconds up to its CPU_ALL ON seconds (an upper bound, the rollups do not pair them per
  second; idle seconds give no item); advice needs ≥ 30 s [P] (`PROCHOT_DAY_SECONDS`) on each of 2 days. The
  regulators' own thermal bit (`VR_THERMAL` of the throttle reasons) is not among the stored tags, so the summary
  never names heat as the cause: "the board's voltage regulators were too hot or the board reached its own current
  limit; Perfy cannot tell heat from a current limit"; the step is a check of the airflow "if heat caused the
  signal" ("can remove it"), and the summary gives the busy time with the signal as "up to" (T4-46). A note says that
  Perfy reads the signal on Intel processors only. The cause and when lines come from the CPU_ALL episodes tagged
  `prochot`, when there are some.
- GPU cooling (X.gpucooling, item 411, G-05, `advice::workload_rules::checks::gpu_cooling`; title by finding): the GPU
  tags of classifier version 19 over every workload's time; an evidence line gives the time the card was busy (per
  workload the ON seconds of its busiest GPU, summed). A card at its temperature limit is designed behaviour, never
  called a fault: AMD states that a junction (hotspot) temperature of up to 110 °C during typical gaming is expected and
  within specification (AMD's statement on the RX 5700 series, as reported by Tom's Hardware and PC Gamer in 2019;
  source S25 of the coverage catalogue), and NVIDIA's driver keeps the GPU below its maximum operating temperature by
  lowering its clocks (SW Thermal Slowdown, NVML API Reference, `nvmlClocksEventReasons`, R550, read 2026-11-23). So the
  `thermal` tag on ≥ 20 % [P] (`GPU_COOLING_SHARE`) of the workloads' time gives an information item, "Graphics card at
  its temperature limit": "The graphics card ran at its temperature limit in 42 % of 4.0 h of activity (by workload:
  gaming 100 %): at the limit it runs at the clock its cooling allows, which is how it is designed to work." (item
  455: of the workloads' time, since the tag is set at the limit whether the card is busy or not), the
  vendor's statement as a note, its confidence the label class with 3 days of 10 min, else Low. The hotspot 30 °C
  [P] (`tags::GPU_HOT_GAP_C`) or more above the edge temperature at the limit (`gpu_hot_gap`) is stated, not judged:
  no card maker gives a limit for that difference (an AMD employee's forum reply on the RX 7900 XTX reports, quoted by
  the press, is no document). Two signals are faults and give advice (`GPU_FAULT_SECONDS` 60 s over the window, 30 s
  on each of 2 days, X.vrm's thresholds; one day: an early signal): the fan reading 0 while the card was at its
  temperature limit (`gpu_fan_stopped`: ADLX's rpm, else NVML's intended speed; in a zero-rpm mode the card is cool),
  title "Graphics card fan stopped at its temperature limit", and NVIDIA's HW Thermal Slowdown (`gpu_hw_thermal`:
  "reducing the core clocks by a factor of 2 or more", an indicator that the temperature is too high), title
  "Graphics card slowed by overheating". Their steps are a card maker's guide's (ASUS, "[Graphics Card] Cooling –
  Troubleshooting Guide", FAQ 1056058, last updated 2025-12-16, read 2026-11-23): for the fan, check that the fans
  turn under load and that nothing blocks them, then whether a fan stop mode (0 dB or Zero RPM) keeps them off, then
  the card maker's support; then clean the dust from the card's fans and heatsink, the case fans and filters; keep
  space around the case's vents and check that the case fans move air; return an overclocked card to its default
  clocks. On a laptop: the fans (then the PC maker's support), the vents and the maker's strongest cooling mode (the
  steps of X.cooling on a laptop). A note says that a card cooled by a water block has no fan of its own, so its fan
  reading of 0 says nothing there. No purchase. The cause and when lines come from the GPU episodes with the tag of the
  finding.
- PCIe link (X.pcie, item 411, G-12, `advice::workload_rules::checks::pcie_link`, "Graphics card link below its
  capability"): `pcie_slow` (an NVIDIA card busy, GPU ON, while its link generation or width was below the highest that
  the card and the system allow: NVML `nvmlDeviceGetMaxPcieLinkGeneration`, "the maximum PCIe link generation possible
  with this device and system", and `...Width`, read since item 411) on ≥ 20 % [P] (`PCIE_SLOW_SHARE`) of the busy time,
  with 10 min on each of 2 days for advice (one day: an early signal). Only busy seconds count: cards lower their link
  while they idle to save power (ASUS, "[Graphics Card/Motherboard] PCIE Interface Operation Mode (Speed) Confirmation",
  FAQ 1055579, last updated 2026-05-06, read 2026-11-23). The steps are that page's: check the BIOS PCIe link speed
  setting of the card's slot (Auto, or the highest generation the card supports); check in the board's manual whether an
  M.2 drive or a card in another slot shares lanes with the card's slot; seat the card fully, and check the slot and the
  card's contacts for dust or damage. A riser cable is not in it: a note only. No figure (the cost of a slower link
  depends on the work; one review measured a few percent in games on one card, S42, no document). On a laptop,
  information without steps (its graphics chip is part of the board). AMD cards: no per-second link reading, no item.
- NVMe: `nvme_thermal` on ≥ 3 DISK episodes of an NVMe drive → check that the drive sits under a heatsink (many boards
  ship one per M.2 slot), its thermal pad and the airflow (free; T4-48: the step no longer assumes a heatsink). Then
  (D-13, 2026-11-22) a purchase, low cost, "only if the limit remains after the free fixes": "an M.2 heatsink for the
  drive, if it has none (many boards include one for each M.2 slot)" ("for each drive that has none" with several
  drives); none on a laptop (the shared laptop test, BC-2947), whose case seldom has room for one. The item stays free
  (its step first); as an early signal its purchase waits ("Purchase advice waits for more evidence."). The free space
  of a drive is not this item's: D11 reads an SSD's fill level, D17 the free space of the Windows drive. 249 (AR-08):
  the tag set is per second, not per device, so X.nvme reads only the episodes of an NVMe drive (`Media::Nvme`, the
  inventory's class or the NVMe health series) and X.hdd only those of a hard disk; X.nvme states the throttled time and
  the composite temperature peak of those episodes (`WorkloadTelemetry::nvme_temp_peaks`, `disk.temp` read by the
  collector over at most 32 episodes of one hour). Item 454 (2026-12-06): the throttled time is the drive's own
  thermal-management time (`WorkloadTelemetry::nvme_throttle`: the `disk.throttle.time` deltas the collector sums over
  each of those episodes, to 30 s after its end, the SMART log's read period, and before the next episode of the same
  drive, capped by that window's length plus 30 s; two drives of one model give the larger count, not their sum: the
  episodes name a drive by its model), and the recurrence counts those seconds (3 days
  of 60 s or more, or 10 min in one episode); before, the episodes' length stood for it, so a 12-min install with
  4 s of throttling read "slowed itself once for 12 min" and met the recurrence. Counters read that never rose
  (the tag from the temperature within 3 °C of its warning level alone) give "ran within 3 °C of its warning
  temperature ... without slowing itself", never advice, when every episode was read (the collector reads the
  newest 32; an episode not read may have throttled, and counts for the recurrence by its length, the episodes
  read by their own thermal-management time); without the counters read the item names the episodes'
  disk activity ("neared its warning temperature or slowed itself to lower it in 3 disk episodes of 15 min of disk
  activity in all") and that the drive's warning and critical temperatures (WCTEMP, CCTEMP) are not read (the
  classifier's tag rests on the thermal-management counters; its explanation names WCTEMP only when it is read).
  T4-47: the summary says that the drive (or drives) slowed itself to lower its temperature, as its
  thermal-management counters show, in the singular or plural.
- HDD: `smr_cliff` on ≥ 2 episodes of a hard disk → move often-written data to an SSD. With the SMR fact of the model,
  the disk is a purchase ("an SSD, or a CMR (conventional, not shingled) hard disk, for data written in long runs") and,
  when the fact gives the rated workload, a note compares the data read and written in a year with it (T4-11: the
  makers' workload rate counts the data transferred to or from the disk). Without the fact the item is information
  without a purchase, its step an option in a note (249, AR-08). The disk's busy time during interactive use is not
  evaluated: the item lists it as missing, since the agent does not report it yet. Item 387 (BC-3101): the move's target
  follows the inventory's disk classes as GAME.disk's does ("to an NVMe drive with room for it", "to an SSD with room
  for it", "to an SSD" with "The PC has only hard disks, so this needs one first" when every disk is a hard disk, "...,
  if the PC has one" without classes). The confidence reason of X.nvme, X.hdd and X.network below their recurrence is
  the recurrence's text alone (T4-50). The text says that the disk is SMR only when the facts do (H1-20). The
  classifier's write run (classifier version 13) continues through busy seconds that still write at 1 MB/s or more
  (`SMR_KEEP_BYTES_PER_S`), so a cliff below 20 MB/s is tagged, and a hit needs reads below 5 MB/s in the same second
  (`SMR_READ_MAX_BYTES_PER_S`: concurrent reads slow a hard disk's writes without any cache filling).
- Network: `wifi_degraded` on ≥ 3 episodes → wired link (D7); `wan_bound` alone gives no item (nothing to do), and is
  a note of the Wi-Fi item: the Internet connection is the limit, a cable does not raise it (H1-21). 249: an
  episode tagged `wan_bound` is not counted as a weak link; the free steps come before the cable: the router's
  place, the 5 GHz or 6 GHz band if the adapter and the router support it (Perfy does not read which bands the
  adapter supports, so the step is a condition), and the adapter's driver.
- Evidence minima of the cross items (bug hunt H1-05, BC-1010): a workload's own share counts for the memory and
  commit gate only with ≥ 10 min of seconds (as DEC-143; the whole use counts every workload, DEC-213); X.memory,
  X.commit, X.cooling and X.power need ≥ 3 days with ≥ 10 min of their condition, a day summing the seconds of the
  workloads their share counts (DEC-213, BC-2956), the episode items (X.nvme, X.hdd, X.network) the recurrence of the
  table below (3 days with 60 s of their episodes, or one episode of 10 min); below, the item is an early signal
  with confidence Low. X.commit refers to the D4 pagefile fix only while D4 is advised and shows its size step
  (REL-F01, BC-3135: `rules::d4_sizes_page_file`); otherwise it gives its own check of the pagefile settings and says
  why no size is given (H1-06, BC-1011). When D4 found that no page file size clears its finding (above the cap of
  DEC-142, no size up to the RAM keeping the typical peak at 85 % of the limit, or the custom page file already that
  large; `rules::d4_no_page_file_size`), whatever D4's state, X.commit gives no page file step and says "The Commit
  pressure check gives no page file size: by its last 7 days, a larger page file would not clear this.", and its RAM
  note says that commit near its limit alone does not show that the RAM is short (instead of "a larger page file
  raises it for free"). 245 (DEC-204): with a page file
  Windows manages (`pagefile.mode` `automatic` or `system managed`) and D4 not advised, X.commit is information with
  no step and never chains to D4's information; its sentence is scoped to its data and dates ("in 2.0 h of 4.0 h of
  use over 4 days from 2026-09-30 to 2026-10-03 (by workload: local AI use 100 %); during that time the RAM itself did
  not run short").

**Recurrence before advice** (248, DEC-205, AR-04). Every remaining workload rule is advised only when its condition
recurs; below, it is an early signal (information, confidence Low, no purchase) with the note "Not advised yet: <the
condition> for <the minimum> or more on N days (<dates>); advice needs 3 days. A single evening or burst is not a
pattern.", and every such item has the evidence line "recurrence" with the same thresholds and days.

| Rule | A day counts with | Days | Or |
|---|---|---|---|
| GAME.display, GAME.vsync, GAME.vram, GAME.gpu, GAME.cpu1t, GAME.ecores | 10 min of the condition (capped, `vsync_quantised`, VRAM ON, GPU or CPU_1T dominant; GAME.ecores: `ecore_misplaced` while CPU_1T or CPU_ALL dominant, counted by the label rollups since D-17, `ecore_misplaced` alone in a window with a rollup stored before) | 3 | |
| GAME.disk | 60 s of a hard disk dominant or `stutter_disk` | 3 | |
| VR.encoder, VR.gpu, VR.airlink | 10 min (`encoder_bound`, GPU dominant, NET ON with `air_link`: counted by the label rollups since D-17, the smaller of the two counts in a window with a rollup stored before) | 3 | |
| BUILD.defender | 10 min of build sessions with `MsMpEng.exe` at ≥ 10 % of their CPU time | 3 | |
| BUILD.link | 5 min of CPU_1T dominant (link steps are short) | 3 | |
| BUILD.cpu (its compiler-cache step) | 10 min of CPU_ALL dominant | 3 | |
| BUILD.vmcap | 60 s of `vm_at_cap` (it fired on 60 s in 30 days) | 3 | |
| AI.membw, AI.vram, AI.wronggpu, AI.vramtaken, AI.kvgrowth | 5 min of the condition (AI sessions are shorter) | 3 | |
| RENDER.cpu, RENDER.vram | 10 min (CPU_ALL dominant, VRAM ON) | 3 | one render limited by it for 2 h (DEC-172) |
| X.nvme, X.hdd, X.network | 60 s of the item's episodes | 3 | one episode of 10 min |
| X.vrm | 30 s of `prochot` while busy | 2 | |
| X.gpucooling (its faults, item 411) | 30 s of `gpu_fan_stopped` or `gpu_hw_thermal` | 2 | |
| X.pcie (item 411) | 10 min of `pcie_slow` | 2 | |

X.memory, X.commit, X.cooling and X.power already needed 3 days with 10 min (§6.2), a day summing the seconds of the
workloads their share counts (DEC-213). GAME's evidence minimum also needs
2 days (`Minimum::days`, "≥ 3 sessions and ≥ 3 h on ≥ 2 days"), so one evening of three sessions cannot meet it.
Information items (GAME.gpupower, AI.bandwidth, AI.cpusplit, RENDER.gpu and the information states) have no
recurrence test: their evidence only sets their confidence (§6.1). Advised items whose resource has stored episodes of
the workload (GAME.gpu, GAME.vram, VR.gpu, BUILD.cpu, BUILD.link, AI.membw, AI.vram, RENDER.cpu, RENDER.vram, X.network,
X.vrm) carry the cause and when lines of §7 (DEC-206); without such episodes they add none.

**Designed behaviour and bounded estimates** (247, DEC-204, AR-05, AR-06). These rules supersede the bullets above
where they differ. An information item has state ok, no step and no purchase; a purchase it would name becomes the
note "An option, not advice: ...". Every gain or size figure is an upper bound with its assumption, or the item says
that Perfy cannot estimate the gain. REL-F04 (2026-11-22, BC-3148): every ceiling with a figure says in its text
which kind it gives: an upper bound (true by construction: GAME.gpu, BUILD.link, BUILD.cpu and RENDER.cpu, GAME.ecores,
AI.membw's memory profile, X.cooling's loss "measured on this PC"), or an estimate (AI.membw's placement, AI.bandwidth,
X.memory's token rate, GAME.gpupower's 1-3 %); the window's label above it is neutral ("Possible gain", ui.md).

- The game of a GAME session (GAME-TARGET, 274; `SessionSummary::game_image`), which every GAME item that names
  games uses (GAME.gpu, GAME.ecores, GAME.disk and its own-reads test, the VRAM peaks and sizing, X3D-PLACEMENT's
  Game Bar check): the session's stored game, the image of the process the GAME label named in most of its seconds
  (the foreground for a user mapping or a presenting streak, else the PresentMon target; summary version 3,
  [storage-format.md](../dev/storage-format.md) §6.3). A session stored without one (summaries before version 3,
  Game Mode alone) takes its busiest program by CPU time that the classifier's seed lists do not give to another
  workload (compilers, linkers and build tools, rendering programs, inference runtimes and `python*`, browsers and
  media players, virtual machines, VR runtimes, Perfy's window), and names none when no program qualifies. The
  busiest program alone named a compiler and Python as games while a build ran beside a game (BC-2954).
- GAME.gpu: the games are named from the game of the GPU-bound sessions (evidence `workload_session.game`); the summary
  says "outside the N % of capped time" (no clause when nothing was capped). The refresh is the rate Windows ran the
  display at (item 408, RD-08, BC-3146: GAME.display's sessions at it); without a reading the highest rate the monitor
  advertises (its EDID rates and the top of its VRR range), which bounds any rate Windows runs it at; without that the
  preferred mode. The figures are each game's own, from its sessions (BC-3155; the stored game): its median frame rate
  and its GPU-bound share x (the GPU-dominant seconds of its sessions over their seconds). With every GPU-bound game at
  ≥ 90 % [P] (`GPU_AT_REFRESH`) of the refresh: information, "the frame rate of each game is close to the display's
  refresh (at least 90 % of it), so a faster graphics card would add few frames the display can show, mostly in the
  heavier scenes" (384: from 90 % a faster card still adds up to about 11 %), no ceiling. Below it: the upscaling and
  settings steps, and the ceiling of any faster card, the largest of the games' `min(1 / (1 − x), refresh / fps)`, "an
  upper bound for the game with the most to gain, b.exe: the GPU limited 60 % of its time ..." (the rest does not speed
  up and the display shows at most its refresh); the GPU-tier purchase only when that bound reaches 1.10 [P]; without
  the frame rate or the refresh, no ceiling and no purchase ("Perfy cannot estimate the gain of a faster graphics
  card"), with the missing input named.
- GAME.gpupower (and VR.gpupower): information without the trend note (a "rising" trend read as a warning); in GAME,
  with the frame rate of every game at ≥ 90 % of the refresh (item 408: each game's median over its sessions, BC-3155,
  against GAME.gpu's rate, RD-08), the ceiling says that a higher power limit adds few frames
  the display can show (384), without the 1-3 % figure; in VR the ceiling adds that the runtime's fixed frame rates
  can hide so small a gain (384). Confidence at most Medium when the driver's board power limit
  (`gpu.power.limit`) has no sample in the window (`WorkloadTelemetry::gpu_power_limit_read`, from the catalogue's
  last tick): the tag then used the card model's typical limit, which a note says. Kept as its own item rather
  than a note of GAME.gpu, which fires on different seconds.
- GAME.display: the highest advertised refresh is the largest of `display.<n>.refresh_rates` (EDID detailed timings) and
  the top of `display.<n>.vrr`, values outside 0-1000 Hz ignored, of the display that showed the game (item 466, §6.2).
  When it is ≥ 1.05 [P] × the rate the item compares with, the step is a free one, with no ceiling (REL-F16). With the
  rate Windows ran the display at (item 408, RD-08) it sets the highest rate: "Set the refresh rate to 144 Hz in
  Settings, System, Display, Advanced display, where Windows offers that rate at your resolution: Windows ran the
  display at 60 Hz, and the monitor advertises up to 144 Hz." With the monitor's preferred EDID mode only (REL-F02,
  2026-11-22, BC-3146), which is not the rate Windows runs, it is a check that claims no running rate: "If Windows runs
  the display below 144 Hz, set it to 144 Hz in Settings, System, Display, Advanced display, where Windows offers that
  rate at your resolution: the monitor advertises up to 144 Hz." At the refresh of a display that advertises no higher
  rate: information ("this is how a frame cap or vsync is meant to work"), the ≥ 120 Hz VRR display an option in a note
  (none on a display of 120 Hz or more), and, without EDID rates, a note to check whether Windows offers a higher rate.
  Frame rate or refresh unknown: the refresh step when a higher advertised rate is known, else the conditional cap step;
  no purchase. Without the headroom series the item is insufficient evidence (`Phase::InsufficientEvidence`, wire state
  `InsufficientEvidence`), not an early signal.
- BUILD.cpu: "as a parallel build is designed to"; information unless a compiler (`cl.exe`, `clang.exe`,
  `clang++.exe`, `clang-cl.exe`, `rustc.exe`, `gcc.exe`, `g++.exe`, `cc1.exe`, `cc1plus.exe`, `nvcc.exe`) is
  among the busiest programs of the builds and no compiler cache (`sccache.exe`, `ccache.exe`, `buildcache.exe`)
  is: then the step "Use a compiler cache for repeated builds (sccache for rustc.exe): none was among the programs
  with 5 % or more of the builds' CPU time, so Perfy cannot tell whether one is in use; skip this step if it is."
  (T4-08, BC-3117: a cache's own process rarely reaches the busiest programs' 5 %, so its absence there is not a
  reading; the caches named follow the compilers: sccache, ccache or buildcache for C and C++, sccache for rustc,
  sccache or ccache for nvcc) and the item is advice; with a cache, the note "A compiler cache already runs during the
  builds". The CPU purchase (also RENDER.cpu's) states its bound `1 / ((1 − x) + x / k)` with x the all-core share and k
  the ratio of hardware threads of the largest processor of the socket in the table to this one's (the work scales at
  most with the threads at the same clocks; the rest does not speed up). T4-30 (item 387): the text says the figure is
  for a processor "of the same generation and clocks", and when a larger row of the socket is of another generation,
  that such a processor also differs in its work per clock, which the figure leaves out. No purchase below 1.10 or
  without a larger processor; when the workload's seconds reached a power or temperature limit, a note says a processor
  with more cores within the same limits gains less. An information item keeps the purchase as an option note. The
  figure says "an upper bound" (REL-F04). BC-3158 (2026-11-22): the bound counts hardware threads, and an E-core's
  thread does less work than a P-core's, so on a socket with E-cores (this processor's or a larger row's) the count
  overstates the gain: no figure, and the note "Perfy gives no figure of the gain: it would count every hardware thread
  as a full one, and E-cores do less work than P-cores."; the purchase keeps its 1.10 gate on the bound (an overstated
  bound below it leaves the true gain below it too).
- RENDER.gpu: information, only with `render_gpu` on ≥ 50 % [P] of the rendering time (`RENDER_GPU_SHARE`; one
  second used to gate it); no purchase: "Perfy cannot estimate the gain of a faster graphics card", and the card
  must be one the renderer supports.
- AI.bandwidth: information ("This is how token generation works on a graphics card: nothing to change"), only with
  `vram_bw` on ≥ 50 % [P] of the `generate` seconds and `offload` under 1 % [P] of AI time; the token ceiling stays,
  no purchase.
- AI.cpusplit: information. The summary says the threads kept at least half of the logical processors busy (the
  tag's test), never "every physical core"; the note "Compare the runtime's tokens per second with fewer threads
  (llama-server: -t; Ollama: num_thread)"; the physical core and thread counts only from the CPU
  facts table.
- X.cooling: on a processor that boosts to its temperature limit by design (`workload_rules::cpu::boosts_to_limit`: AMD
  Zen 4 and Zen 5, Intel processors of the table), information unless the measured loss, `1 − clock / max(first
  seconds, cool-start clock)`, is ≥ 15 % [P] (`COOLING_DEFICIT_ADVISED`); an unmeasured loss counts as below. The
  held clock against the base clock is not tested: the base clock is not among the inputs. The ceiling of a better
  cooler is `1 / (1 − loss)`, the measured clock difference, stated once as a bound against the clock the loss is
  measured from ("the clock of the first seconds" or "the clock of the runs that started cool", T4-41; the work
  speeds up less than the clock); the cooler purchase only when it reaches 1.10 [P] ("No cooler purchase: the clocks at
  the limit were not read" otherwise). The information summary names both thresholds, each against its clock (T4-40: the
  counted seconds are at least 10 % below it, advice from 15 %). The summary names the workloads of the seconds at
  the limit ("by workload: compiling 70 %, gaming 30 %"); the cause line names the programs (DEC-206). REL-F08
  (BC-3153): on any other processor (not known to boost to its limit) the item is information without the purchase and
  without the figure; REL-F04: the figure reads "measured on this PC against ...: ..., an upper bound".
- X.power: information, with "This is how the processor is designed to run long all-core work: it holds its power
  at the limit set for it." (T4-43: "If it was the power limit, this is how ..." when a temperature limit may have
  held the clock) and the workloads of the seconds at a power limit. The Precision Boost Overdrive note states that
  AMD's warranty does not cover a processor run beyond its specifications and that a stability test follows the
  change (T4-45, report-style.md §5).

### 6.3 Scoring and ceilings

- Per workload and resource the advisor computes: time share as dominant, severity (mean S̃), recurrence (days with
  ≥ 10 min), number of sustained episodes, tag shares, mean confidence.
- `score = share × severity × confidence / (1 + cost)`, with cost classes 0 free, 1 low, 2 medium, 3 high. Items are
  ranked per workload; free fixes come before purchases, and a purchase stays queued until the free fixes for the same
  resource are done or do not apply.
- Ceiling: `1 / ((1 − x) + x / k)`, where x is the share of time limited by the component and k its speed-up.
- Bandwidth ceilings (AI): DRAM bandwidth = 8 B × the channels in use × the configured MT/s (`value::dram_bandwidth_on`:
  76.8 GB/s on two channels at 4800 MT/s; two channels are assumed, and the text says so, when the modules' channels are
  not known); VRAM bandwidth from the card's fact (640 GB/s for the listed card). The token rates of AI.membw are those
  of `value::ceiling_gains` (ai-inference.md §4.4): `1 / (vram_bytes / bw_vram + ram_bytes / bw_dram)` as placed now,
  with everything in VRAM, and with `bw_dram` × the memory profile's speed over the configured one. The gain of the
  memory profile alone is `1 / ((1 − x) + x / k)`, with k that speed ratio and x the larger of the MEM_BW and `offload`
  shares of AI time.
- Display ceiling: up to `1 / (1 − H)` times the frame rate. Not shown since REL-F16 (2026-11-22): H is one median
  over every game's capped time; it still decides GAME.display's SPIN-CAP state.
- Each ceiling's text says which kind of figure it gives: an upper bound (true by construction), an estimate, or a
  value measured on this PC (REL-F04, BC-3148); the window labels it "Possible gain".

### 6.4 Platform facts

The platform and product facts are compiled into Perfy (`advice::facts`, `advice::cpus`, `data/boards.tsv` and
`data/oem.tsv`), each with an as-of date and its source, and valid for 90 days (`VALID_DAYS`) unless this section says
otherwise. Fixed specifications (250, AR-10: a processor's official memory speed, a graphics card's memory (item
709), a disk model's SMR recording, a board's slot preference) do not change after the product's release, so they do not
expire (`Fact::fixed`; the provenance
says "a fixed specification"). An expired fact is not used: the item says that it expired, or lists it as missing. BIOS
releases and fixed microcode revisions are lower bounds instead (DEC-113): a fact means "a release at least this new
(version V, date D) existed on the as-of date" and never expires. Rule D1 uses it as follows:

| Installed BIOS (or microcode) | Fact at most 120 days old | Fact older than 120 days |
|---|---|---|
| older than D (below the fixed revision) | outdated (advised) | outdated (advised): "at least V dated D existed on <as-of>; a newer one may exist" |
| D or newer (at or above the fixed revision) | current as of <as-of> (ok, with the fact's age) | cannot confirm it is current (insufficient evidence; the fact's age is listed as missing evidence) |
| newer than D and not the listed release (250, AR-10) | the fact is stale: "Perfy cannot say whether a newer one exists" (insufficient evidence, a check step), never "current" | the same |

Every fact with an end is in one list, `perfy_analyze::advice::fact_dates`, built from the facts themselves, with the
end dates of the AMD and NVIDIA library windows: `cargo xtask facts --dates` prints it, and `cargo xtask msi` names
each fact that ends within 60 days of the build and refuses a package with one that has ended (item 724).

A lower bound only (`Fact::is_lower_bound_only`, item 724): when a reading cannot show that nothing newer exists (a
catalog that states an old date of its own, a source that is not the vendor's), the fact is as of the source's own date
and the day it was read is kept beside it (`Fact::read_on`). If the source was already more than 120 days old on that
day, the fact never confirms "current" and has no end to watch for: both commands name it, with its two days, and the
package is not refused. Today these are the AMD microcode fix (a source of 2025-11-13) and Dell's catalog (of
2026-06-12), both read on 2027-01-01. A newer source makes each an ordinary fact again.

**OEM systems (DEC-113).** A Dell, HP or Lenovo PC carries the vendor's own board, whose SMBIOS type 2 product is not a
retail board name, so its BIOS fact is matched by system manufacturer plus the key of the vendor's update catalog
(`perfy_analyze::advice::oem`). A recognised OEM system never falls back to the board facts.

| Vendor | `system.manufacturer` | Key (inventory) | Catalog | Rows |
|---|---|---|---|---|
| Dell | starts with `Dell` | system ID, 4 hexadecimal digits (`system.sku`, SMBIOS type 1 SKU) | `downloads.dell.com/catalog/CatalogPC.cab` (Authenticode, signer Dell Technologies Inc.) | 610 systems as of 2026-06-12, the date the catalog read on 2027-01-01 states; robots.txt disallows the catalog, fetched with the override approved in DEC-113 |
| HP | `HP`, or starts with `HP ` or `Hewlett-Packard` | platform ID, 4 hexadecimal digits (`board.product`) | HP Image Assistant `platformList.cab` (Authenticode) and `ftp.hp.com/pub/pcbios/<ID>/<ID>.xml` | 330 platforms, all with a BIOS release, as of 2027-01-01 |
| Lenovo | `LENOVO` | machine type, first 4 characters of `system.product` | CDRT `catalogv2.xml` (XML signature), Think-branded products only | 1,329 machine types, 1,327 with a BIOS release, as of 2027-01-01 |

- Scope: Dell and HP systems released from 2020 on, Lenovo models released from 2017 on (decided
  2026-11-12, item 224). The catalogs carry no launch date, so each fetcher applies a documented heuristic
  ([scripts/dev/facts/README.md](../../scripts/dev/facts/README.md)); a few models just outside the scope pass, a few
  Lenovo desktops inside it are left out. Lenovo consumer lines (IdeaPad, Yoga, Legion, LOQ) are not in the catalog.
- Data: `crates/perfy-analyze/data/oem.tsv` (vendor, key, model, BIOS version, BIOS date, source domain; one
  `# as_of` line per vendor, and a `# read_on` line for a catalog that states an earlier date of its own), at most 256
  KB (178 KB today), built by `cargo xtask facts` with every row validated (key form per vendor, ISO dates,
  ASCII-printable text within length caps, `https` sources on the vendor's catalog domains); an invalid row fails the
  build, none is dropped. A row with `-` as BIOS fields names the system without a BIOS claim: a Lenovo machine type
  listed under two models with different BIOS images (13E1, 30FR), or a BIOS dated after the as-of date (none today; a
  `# future_bios` header line names them).
- Rule: the lower-bound table above, with one addition: catalog dates can be package dates, days after the ROM date
  that `bios.date` reports, so an installed `bios.version` that shows the listed release as a whole word (HP
  `T95 Ver. 01.25.00`; ThinkPad `N3BET48W (1.48 )` for `1.48_1.28`; ThinkCentre `M2WKT65A` for `M2WKT65A_1.101`) is
  never called older. The actions name the vendor's update tool (Dell SupportAssist or Dell Command | Update; HP
  Support Assistant or HP Image Assistant; Lenovo Vantage or Lenovo System Update) and support page, also on a
  system of these vendors that the facts file does not list or lists without a single BIOS (item 425).
- Update tools: rule D10 (§3) checks that the vendor's update tool is installed and not older than the minimum
  version of the vendor's security advisories (`PlatformFacts::tools`, lower bounds).
- Unverified on real machines *(no Dell, HP or Lenovo PC here)*: that Windows reports the HP platform ID as the type 2
  product, the Lenovo machine type at the start of the type 1 product name, and the Dell system ID as the type 1 SKU
  (vendor documentation and a Dell community post), and the SMBIOS version forms above.
- Refresh: run the fetchers (`pwsh -NoProfile -File scripts\dev\facts\fetch-<vendor>.ps1`, non-elevated; output in
  `target\facts\oem\<vendor>\`), then `cargo xtask facts`, review the diff of `oem.tsv` and what the command reports
  as lost, and commit it. A vendor without fresh input, or whose input has no row, keeps its committed rows and as-of
  date. The as-of date is the day the source was read; for Dell it is the date the catalog itself states, since Dell
  can leave an old one on its server (item 724). `fetch-lenovo.ps1 -Refresh` and `fetch-dell.ps1` stop at
  robots.txt unless the override switch is passed; it is approved for these two catalog files only (DEC-113,
  2026-10-06), at most once per release refresh.

**Retail boards (DEC-113).** Any other machine is matched by its board in the retail board facts database,
`crates/perfy-analyze/data/boards.tsv` (`perfy_analyze::advice::boards`), which also holds each board's memory
capacity for the telemetry rules.

- Scope: retail desktop boards for AM4 (A520, B550, X570: the 2020+ boards), AM5 (A620, B650(E), X670(E), B840,
  B850, X870(E)), LGA1200 (400 and 500 series), LGA1700 (600 and 700 series) and LGA1851 (800 series), with the
  workstation, business and embedded chipsets of those sockets (W480, W480E, Q470, Q470E, W580, Q570, W680, Q670,
  Q670E, R680E, Q870, W880). W790 and other server or HEDT sockets are out of scope; a board without a chipset (an
  AM5 or LGA1700 SoC board) is dropped.
- Fields, one row per board: vendor, SMBIOS type 2 product as the vendor reports it, chipset, socket, memory type
  (DDR4 or DDR5), DIMM slots, maximum memory (GiB, as the specification states it), the newest non-beta BIOS version
  (as SMBIOS reports it) and its date, and `product_verified` (`no` when the product is a naming convention or the
  model name that nobody has read in SMBIOS); `-` = not stated. One `# as_of` header line per vendor gives the as-of
  date (the date the newest releases were observed) and the official sources. No model text beyond the product, no
  URL and no vendor prose is stored.
- Sources, official only; the as-of dates are in the file's header, and the last refresh is described in
  [scripts/dev/facts/README.md](../../scripts/dev/facts/README.md) ("The refresh of 2027-01-01"):

  | Vendor | Sources | Boards (AM4 / AM5 / LGA1200 / LGA1700 / LGA1851) | BIOS / slots / maximum |
  |---|---|---|---|
  | ASUS | www.asus.com listing and tech-spec APIs, rog.asus.com spec pages, the support page's BIOS list (betas excluded); release dates | 661 (70 / 176 / 122 / 228 / 65) | 99.4 % / 85.9 % / 85.3 % |
  | MSI | download-2.msi.com only (www.msi.com answers HTTP 403): BIOS release notes and ROM entries in the BIOS archives, user guides; sub-releases (1A91) excluded; ROM build dates | 352 (32 / 119 / 66 / 84 / 51) | 99.7 % / 61.1 % / 61.1 % |
  | Colorful | the JSON endpoints behind www.colorfulgroup.com/en and www.colorful.cn (list, specification, downloads); the BIOS archives sit behind a Referer check and are not fetched | 289 (16 / 54 / 67 / 126 / 26) | 99.3 % / 99.7 % / 99.7 % |
  | Maxsun | www.maxsun.com.cn download and product pages, the www.maxsun.com store catalogue | 240 (13 / 37 / 38 / 112 / 40) | 82.1 % / 63.8 % / 48.3 % |
  | Supermicro | www.supermicro.com product pages, BIOS download entries (build date in the file name) and the BIOS RSS feed (publication date of BIOS+BMC bundles) | 38 (0 / 2 / 14 / 12 / 10) | 100 % / 100 % / 100 % |
  | EVGA | www.evga.com data.json, manuals (memory, as a fixed table: EVGA no longer makes boards) and the update.bat of each BIOS package | 12 (2 / 0 / 6 / 4 / 0) | 100 % / 75.0 % / 75.0 % |
  | NZXT | support.nzxt.com Downloads and Specs articles | 11 (1 / 3 / 2 / 3 / 2) | 63.6 % / 100 % / 90.9 % |
  | Gigabyte | none yet: www.gigabyte.com answers HTTP 403 to automated clients; the assisted browser session of `scripts/dev/facts/gigabyte-assisted` (DEC-113) writes the same input format, not run yet | 0 | - |
  | ASRock | none yet: every host answers with an Imperva bot-protection challenge; pending sample pages from a tester | 0 | - |
  | Biostar | none: every host (www.biostar.com.tw, www.biostar-usa.com) answers with a Cloudflare challenge; no fetcher | 0 | - |

- Matching: the vendor from `board.manufacturer` (an absent manufacturer admits every vendor, any other manufacturer
  has no board facts), then `board.product` compared without case or white space, never as a substring. The vendor
  conventions (*unverified* = not read in SMBIOS; such a product is stored but only an equal inventory product finds
  it, and its facts carry the caveat "board product name not verified in SMBIOS", which lowers the confidence):

  | Vendor | `board.manufacturer` starts with | `board.product` |
  |---|---|---|
  | ASUS | `ASUSTeK` (or is `ASUS`) | the model name as the BIOS list writes it |
  | MSI | `Micro-Star` (or is `MSI`) | `<model> (MS-xxxx)` |
  | Gigabyte | `Gigabyte` | the model name without the revision |
  | ASRock | `ASRock` | the model name |
  | Colorful | `COLORFUL` *(unverified)* | the official model string with its revision, `CVN B760M FROZEN WIFI V20` *(unverified)* |
  | Maxsun | `MAXSUN` (read in a BIOS image) | 7 boards read in official BIOS images (`MS-Challenger B650M`, `SK-LCB B760M` for the Milestone B760M D5, `MS-TZZ H510M` for the Challenger H510M V3); LGA1700, AM5 and LGA1851 boards outside the Milestone series: `MS-<model>` without the revision *(unverified convention)*; older boards: the model name *(unverified; they report pinyin codes)* |
  | Supermicro | `Supermicro` or `Super Micro` *(unverified)* | the board model without `MBD-` and `-O`/`-B`, `X13SAE-F` *(unverified)* |
  | EVGA | `EVGA` *(unverified: the update tool checks no manufacturer)* | the product EVGA's BIOS update checks before flashing (`MB_Model` in update.bat), `Z690 DARK KINGPIN`; the X570 boards: the model name *(unverified)* |
  | NZXT | `NZXT` *(unverified; the boards are built by ASRock)* | the model name, `N7 B550` *(unverified)* |

  MSI reports `<model> (MS-xxxx)` and one MS code can carry several
  boards, one per BIOS line (`1.x`, `2.x`): the BIOS fact of an MSI board is found by MS code and the installed BIOS
  line (from `bios.version`), so a release-note typo in the product (`MEG X670 ACE` for the X670E board) still finds
  its BIOS family; D1 then names the match as evidence. The capacity facts match by product only. An unknown board
  gets "no fact for this board in the facts file" (insufficient evidence).
- Rule: the lower-bound table above. An installed `bios.version` equal to the listed version is never called older:
  ASUS lists release dates, later than the build date SMBIOS reports for the same release (MSI rows carry the ROM
  build date). NZXT firmware shows a `P` prefix that the Downloads tables omit (`P3.90` = `3.90`, per NZXT's own
  articles; not yet seen in an SMBIOS dump): the comparison ignores it on NZXT boards.
- Expiry: a BIOS fact confirms "current" for 120 days after its as-of date and stays a lower bound afterwards; a
  capacity fact (slots, maximum memory) is valid 2 years (a BIOS update can raise the supported maximum).
- Size budget: at most 256 KB, checked by `cargo xtask facts` (115,183 bytes today for 1,603 boards, about 72 bytes
  per board). The file is
  compiled into `perfy-analyze` and so into `perfy-collector`.
- Validation (`cargo xtask facts`): the input's structure is strict (header, 11 fields or 12 with `smbios_verified`
  `yes`/`no`, vendor, at most 4,000 rows and 4 MiB; a violation fails the build); a row without an SMBIOS product is
  stored under its model name, unverified; content is normalised and filtered with every drop reported: a product that
  is not a plain ASCII board name of at most 64 characters, a chipset outside the fixed list, a socket that is not the
  chipset's, or a source that is not `https` on the vendor's domains drops the row; an implausible memory type, slot
  count (1 to 8) or maximum (4 to 1,024 GiB, a whole module size per slot) empties the field (the ASUS page's
  "196 GB" for ROG STRIX B660-F GAMING WIFI); a BIOS release with a malformed version, a date before 2019 or after the
  as-of date is dropped from its row (Maxsun's `E1.2G&A9`). Rows with the same product are merged, differing fields
  emptied (MSI's PRO B660M-A CEC WIFI DDR4 sits on two BIOS lines: no single release; Maxsun board revisions share
  one product: 278 rows give 240 boards), verified when any of them is. A
  memory type, slot count or maximum that no input row states keeps the committed value of the same board (the same
  product and chipset and, for MSI, the same BIOS line), unless the input states another of the three differently (item
  724). In Perfy the parser is bounded (1 MiB, 20,000 lines, 128-byte fields) and a property test feeds it mutated windows of the file.
- Gaps: ASUS states no slot count or maximum for about 100 older boards; MSI user guides were found for about 61 % of
  the rows; boards whose early MSI BIOS files were removed from the server can be missing when they were never found
  before (MS-7D76); MSI's beta status of sub-releases is inferred from the version form, not read on the blocked
  support page. Colorful's 3 X570 boards are outside its fetcher's scope (not fetched yet); 18 Maxsun boards have no
  download page (no BIOS) and revisions merged under one product lose their BIOS release; 4 NZXT articles give no
  build date; Supermicro BIOS+BMC bundles carry the RSS publication date, which moves when only the BMC part changes;
  EVGA's X570 boards have no memory facts. Most products of Colorful, Maxsun, Supermicro and NZXT are unverified (see
  Matching): a board whose SMBIOS product differs simply has no fact.
- Refresh ([scripts/dev/facts/README.md](../../scripts/dev/facts/README.md)): `pwsh -NoProfile -File
  scripts\dev\facts\fetch-asus.ps1 -Refresh` (about 15 minutes), `fetch-msi.ps1 -Refresh` (about 6 hours) and the
  same for `fetch-colorful.ps1`, `fetch-maxsun.ps1`, `fetch-supermicro.ps1`, `fetch-nzxt.ps1` and `fetch-evga.ps1`,
  non-elevated, output in `target\facts\boards\<vendor>\`; then `cargo xtask facts`, review the diff of
  `boards.tsv`, re-bless the advice goldens (`PERFY_BLESS=1`: the D1 fact lines of the MSI and ASUS fixtures change) and
  commit. A vendor without fresh input keeps its committed rows and as-of date.

Facts used today (as of 2026-10-03):

| Fact | Source class |
|---|---|
| 9950X3D: TDP 170 W, stock PPT 200 W, TjMax 95 °C, 128 MB L3; DDR5-5600 with one DIMM per channel, DDR5-3600 with two (fixed specifications) | AMD product page; reviewer for PPT |
| AM5 supported through 2029 | AMD (Computex 2026) |
| The 9950X3D is the top Zen 5 AM5 part; the 9950X3D2 (192 MB L3, 200 W, launched 2026-04-22) is a sidegrade with the same memory specification | AMD product page; press |
| Five MSI AM5 boards with four slots, among them MPG X870E CARBON WIFI: two modules go in DIMMA2 and DIMMB2 (D9; as of 2026-10-04; a fixed specification) *(partially verified: DIMMA2 first is the text of one MSI AM5 user guide, the DIMMB2 pairing is in its slot table image)* | MSI user guide |
| Desktop SMR hard disks (`smr_drives`, three Seagate and six Western Digital models; a fixed specification); the rated workload, 55 TB/year, for the 8 TB Seagate model only | Seagate manual; Seagate and Western Digital SMR disclosures (2020) |
| RX 9070 reference (PCI device `1002:7550`): 16 GiB, VRAM bandwidth 640 GB/s | AMD product page; ADLX |

**CPU facts table (CS-C1).** `perfy_analyze::advice::cpus` holds the rows of
[cpu-support.md](cpu-support.md) §7.5, compiled in, plus the X3D models D5 names (5600X3D, 5700X3D, 5800X3D,
7600X3D, 7900X3D, 9900X3D, 9950X3D2), the i5-14600K of D1's Intel group and the Ryzen 9 5950X (AM4's processor with the
most cores): 33 desktop rows. Each row gives the vendor, generation, P-cores and E-cores, threads, CCDs, V-Cache layout
(`VCache::None`, `OnlyCcd`, `OneOfTwo`, `EveryCcd`), L3, AMD TDP and PPT or Intel base power, maximum turbo power, Tau
and the 2024 default profile (13th and 14th generation), TjMax, Thermal Velocity Boost, the integrated graphics and the
D1 microcode group. The server row of cpu-support.md §1.1 and the 29 Intel laptop rows of §1.2 (221c: soldered,
`CpuSpec::mobile`, checked at Intel's pages on 2026-11-11; D14, X.power, X.cooling, X.vrm, BUILD.cpu, D12 and D1's flash
step use laptop texts for them) follow.

- Matching (`cpus::find`): the vendor from whole words of `cpu.name` (`AMD` or `Ryzen`; `Intel`; never `Core`,
  which AMD names carry in `16-Core Processor`), then a word equal to a row's token of that vendor (`9800X3D`;
  Intel words without their `i3-` to `i9-` prefix, `13900K`, `285K`). A trailing `F` on an Intel word (`13900KF`,
  `12400F`) matches the row without integrated graphics. No part of a word matches (`13900KS` and `7600` find no row).
- Provenance: "AMD and Intel product specifications, as of 2026-10-15; offline knowledge, not checked at the vendor
  page" on every desktop row until a facts review with network access (next step 5 of cpu-support.md). Specifications
  never expire (CS-D8). The Intel default profiles and the D1 microcode fix (0x12F, as of 2027-01-01,
  `MicrocodeGroup::RaptorLakeVmin`, CPUID models 0xB7 and 0xBF) are lower bounds; while `cpus::INTEL_FACTS_CONFIRMED`
  is false (CS-D6), D1's Intel finding (until 250, which made a microcode fix a Warning on both vendors) and D14 stay
  Info and say "unverified" in their evidence.
- Tests (`advice/cpus_tests.rs`): names as Windows writes them, texts that find no row, F variants, unique tokens,
  per-family consistency (AMD SMT threads, V-Cache layouts against CCDs and L3, Intel threads with and without
  Hyper-Threading, base power at most the maximum turbo power, default profiles and the D1 group exactly on 13th and
  14th generation, TjMax 100 °C or 105 °C on Arrow Lake), the 9950X3D row against the facts above, and arbitrary
  names (no panic).

## 7. Outputs

- **Advice page** ([ui.md](ui.md) §3.7 has the layout; DEC-210, DEC-203, DEC-207, DEC-208): one ranked list of the
  items to act on (Alert, then Advised; cost class, then score) across the setup checks, the workloads and the
  cross-workload items, filtered by section chips; one compact row per item (state, title, a one-line finding, the
  first sentence of the summary, D-19; cost) that opens in place to its summary, cause, episodes, steps,
  purchase with ceiling, evidence, sources, "Why?", "Decline" and the links to Measurements and Sessions; collapsed
  groups below for information, early signals (with the dates of their data), passing checks, checks waiting for
  data, declined items and the details (telemetry window, inventory, inputs, each workload's evidence);
  not-applicable checks are not shown.
- **Device lines** (D-18, DEC-246, item 396, `workload_rules::device`): a workload or cross-workload item about one
  graphics card or about drives carries one evidence line per device with the source `telemetry device`
  (`workload_rules::DEVICE`) and the resource as the classifier names it, never a serial number: `GPU 1002:<device id>`
  (the card's PCI vendor and device ids) for GAME.gpu, GAME.vram, GAME.gpupower, VR.gpu, VR.encoder, VR.gpupower,
  AI.vram, AI.bandwidth, AI.vramtaken, AI.kvgrowth, RENDER.gpu and RENDER.vram (the card with the most limiting
  seconds in the workload's time for a GPU item, the most VRAM ON seconds for a VRAM item, each falling back on the
  other); `DISK <model>` for the hard disks GAME.disk names (else those of the game's sessions and disk episodes),
  the NVMe drives of X.nvme's throttling episodes and the hard disks of X.hdd's write-slowdown episodes (at most 4,
  in name order). The lines follow the cause and when lines, before the rule's own evidence, so that the wire's cap
  of 16 evidence lines keeps them. The other items have none (processor, memory, display, network, settings, and
  AI.wronggpu, which is about the choice between two GPUs). A source label, not a field: the item's layout is
  unchanged. The window's decline fingerprint takes them, so that an item declined for one card or drive comes back
  by itself when it concerns another ([ui.md](ui.md) §3.7, Declined); the evidence list shows them as "Device".
- **Cause and episodes on the wire** (DEC-206): an episode-based item carries its cause and its episodes as evidence
  lines with the reserved sources `cause` and `when` (`perfy_wire::advice::EVIDENCE_CAUSE`, `EVIDENCE_WHEN`), the
  cause first. The UI protocol only adds messages between versions, never fields, so the item's layout is unchanged
  and a window of any supported protocol shows them; the window shows them as the "Cause" and "When" lines of the
  item's open row (D-19: no longer as its closed row's finding), `perfy report` lists them as evidence.
- **Cause and when lines** (DEC-206, 244, `perfy_analyze::advice::cause`): the cause line names the 3 images with the
  largest seconds-weighted share of the quantity the episodes' top lists hold (private bytes as "commit" or "private
  memory", CPU time, the busiest thread, disk I/O, GPU time, graphics memory; analytics.md §10), each with its share
  of the seconds, then "other" (the images below 5 % or past the third, and the "other" bucket) and "unattributed"
  (seconds without a top list), then the workload labels of the same seconds: `ollama.exe 62 % of the commit charge,
  firefox.exe 11 %, other 27 %; Local AI 100 %`. Seconds whose label is not known (D4's high seconds of a day left
  out, item 575) count in the labels' shares and are named last ("labels not read 75 %"). Names are merged without
  regard to case, sanitised and cut at 64 bytes; shares outside 0-1 are left out and a list above 1 in all is scaled to
  1; ties are ordered by name; an attribution keeps at most 4 096 images, D4's holders at most 64 per hour (the rest
  count as "other"). A name with a character other than letters, digits, `.`, `_` and `-`, or one of the line's words,
  is shown in double quotes with a quote or backslash escaped, so a crafted image name cannot read as another entry.
  Each episode is cut to the window it is read for (a stored episode can start before it). Without data: `not
  attributed: <why>` (no stored episode, no program at 5 %, network use not measured per program), never a guess. The
  when line: `80 times on 6 days, 12 min in all; longest 77 s on 2026-11-09 20:35 UTC, 22 s on 2026-11-12 11:43, 21 s on
  2026-11-08 16:23` (one episode: `once: 77 s on ...`; none: `no episode stored`). The episodes per rule (30-day
  window): X.commit COMMIT, X.memory MEM, X.cooling CPU_ALL with `thermal_limit`, X.power CPU_ALL at a power limit,
  X.nvme and X.hdd the DISK episodes of their tag, GAME.disk the game's DISK episodes on a hard disk or with
  `stutter_disk`, GAME.cpu1t the game's CPU_1T episodes, AI.vramtaken the AI workload's VRAM episodes with `vram_taken`
  (the model's runtime among the holders: the cause lists, the step does not name a program to close). D4 builds its own
  from the process rows it reads (§3, D4). The cause covers the seconds the finding counts (DEC-213, BC-2956): X.commit,
  X.memory, X.cooling and X.power take the episodes labelled with a workload their share counts (every workload with
  seconds for X.commit and X.memory, those with ≥ 10 min for X.cooling and X.power; an episode without a workload label
  is none of them); a workload rule takes its workload's episodes.
- **Session summary**: time, states, limiter shares, peak scores, top processes, and for games the frame rates (p50 and
  p1). Shown in Sessions & events when a session is opened.
- **Annotations and marks**: `Annotate{from, to, kind, text ≤ 120 chars}` and `Mark{start|stop, label}` (at most 10 in
  any 60 s and 1,000 per UTC day per SID, stored with the caller SID); CLI `perfy mark start|stop <label>`;
  `perfy run [--workload render] --label <l> -- <cmd…>` records wall time, exit code and process-tree CPU time for
  repeatable build and LLM benchmarks (their limiter shares come from the stored labels, in Compare).
- **Compare statistics** (`perfy_analyze::compare`): two windows, or the two sides of a change event, compared by units:
  the workload sessions (of one workload or all) or the `perfy run` runs of one label. Metrics per unit: frame rate p50
  and p1 (games), wall time and process-tree CPU time (runs), unit length, CPU temperature (Tctl), GPU temperature and
  CPU package power; limiter shares. 95 % confidence intervals come from a bootstrap over the units (2,000 resamples,
  at least 2 units on a side), not seconds, because seconds are autocorrelated. A "not comparable" warning appears when
  the coverage (by more than 10 points), classifier version, workload mix (by more than 20 points) or coolant
  temperature (by more than 2 °C) differ; no coolant series exists, so that check reads as not checked. The workload mix
  is one warning, by time, then one by units, each naming the workloads that differ by the window's display names:
  "Workload mix differs: Gaming 82 % of the labelled time on A against 0 % on B, Compiling 8.3 % against 69 %." (LV-07,
  `advice::words::workload_name`).
- **`perfy report`** (`crates/perfy/src/cli/report.rs`): a summary, the as-of date with the data window, and a header
  (generation time in UTC, Perfy and classifier versions, inventory time, coverage, redaction state, order of the
  items); then the Advice page's groups (DEC-210): "To act on", "For information" and "Early signals" in full, "All
  good", "Not enough data" and "Declined" as short lists, without the checks that do not apply to the PC; then
  "Workloads" with each workload's evidence, time and limiter shares (none for a workload seen for less than 10 minutes
  with no advice item, DEC-143), "Changes, annotations and runs", and "Appendix: inputs and sensor coverage".
- **`perfy report --hardware`** (compatibility.md §5, HR-1): this computer's hardware support for an issue, without
  the advice: the Hardware support rows, each source's status, reads and metrics, the AMD runtimes, and the
  inventory's hardware families; redacted and escaped as below.

## 8. Redaction and sanitising

- The report and exports are produced by the client: the collector streams data over the UI pipe and the client writes
  the file in its own context. The collector never opens a client-supplied path.
- Redacted by default (`--no-redact` turns it off), each by a placeholder that names its class (`redact::CLASSES`):
  Windows user name, computer name, user-profile paths (`%USERPROFILE%\…`), e-mail addresses (the git author e-mail
  too), SIDs, UUIDs, MAC addresses and network interface aliases (the user's free text: both values of a `net.N.alias`
  change event become `<interface-alias>`, CR-R10-F01, and so does a `net.N.alias` inventory value in the hardware
  report). Perfy never reads the SMBIOS UUID, the SMBIOS, EDID and battery serial numbers or asset tags. Disk serial
  numbers, GPU PnP instance ids and interface GUIDs are in entity keys; the export and the hardware report leave them
  out by construction (`export::entity_text`: a disk by its model, a GPU by its vendor and device ids, an interface by
  its position), since no class covers a disk serial number. Image names of processes are kept (decision: process names
  kept). The same rules apply to exports ([storage.md](storage.md) §12).
- Report and terminal texts go through the fuzzed `sanitize` module: Markdown escapes ``\`*_[]()<>!#|~{}&$`` and the
  characters that start a block, breaks URLs, `www.` and `@` so that no link forms, and never emits links or images
  taken from data; CLI output escapes C0/C1 controls, line separators, bidirectional controls and other invisible
  characters (`sanitize::needs_escape`). CSV text cells (`cli::export::field`) get a `'` prefix when they start with
  `= + - @`, TAB, CR or LF (OWASP), and are quoted, with `"` doubled, when they hold a comma, a quote or a line break.
  Strings that other users or devices influence (process names, annotations, USB, SMBIOS, EDID and disk strings) are
  treated as untrusted.
- CSV uses the invariant format ('.' decimal separator, ',' field separator) whatever the user's locale.

## 9. Verification (M7)

- Day-0 rules on inventory fixtures with an injected date (`crates/perfy-analyze/tests/advice.rs`): this machine
  (scrubbed), the same after a BIOS flash and with the integrated GPU off, a clean machine (EXPO on), four DIMMs,
  Re-Size BAR off, a single channel, and nine other processors.
- Telemetry rules on constructed label summaries (`crates/perfy-analyze/tests/workload_advice.rs`), and on the store
  after a trace of 8 UTC days replayed at maximum speed, with the daily rollup job run under an injected time
  (`crates/perfy-collector/src/workload_cmd_tests.rs`: Compiling, Local AI, commit and hard disk rules; the Gaming and
  VR rules only on constructed summaries).
- Report goldens (`perfy-testkit` `golden::assert_text`); redaction tests with fixture inventories carrying fake
  identifiers; sanitize campaigns (≥ 10^6 cases, `slow` tier); part-number decoder tables.
- A memory change (EXPO turned on) starts the stability watch (`watch_tests.rs`); Compare across a change event
  (`compare_cmd_tests.rs`).

## 10. Open items and resolved inconsistencies

1. Analytics research proposed opt-in online currency checks for BIOS and drivers; the approved plan has no network
   access, so v1 has no online checks (facts file only).
2. Research used a global window (≥ 7 days with ≥ 10 h ACTIVE, Interactive seconds counted twice); PA-1 replaced it by
   the per-workload minima of §6.1, which the plan adopted.
3. Research mapped "RAM / commit → 2×64 GB"; PA-6 restricts RAM advice to physical pressure (MEM) after free fixes.
4. The research draft's "watch WHEA errors" for EXPO is replaced by the stress test plus the System-log watch (§5).
5. The Installer-policy check under D8 comes from the MSI security research; it is not built, and DD3 (DEC-83) decided
   the MSI build tool only.
6. The agent's value 5 of the BitLocker shell property reads as `suspended` (`agent_hub::bitlocker_state`), a mapping
   not verified beyond the values seen; no rule says that BitLocker is still suspended.

## 11. Implementation (M7a)

Module `perfy_analyze::advice` (pure, safe Rust; parsers deny indexing, unchecked arithmetic and `unwrap`). The CPU
facts table is `advice::cpus` (§6.4, CS-C1).

- Model (M7a.1): one `Item` per check of a rule (day-0 rule, post-BIOS checks, stability watch) with
  its state (alert, advised, watching, ok, not applicable, insufficient evidence), severity on the machine-check
  scale (Info, Warning, Critical), cost class, confidence, summary, evidence lines (source key and value), missing
  inputs, ordered actions, ceiling, notes and the rules that must come first. Items are ordered: alerts, advice
  (free fixes first, D1 before D2 and D3), watches, passed checks, not applicable, insufficient evidence. Item 365:
  within one state and cost, an item with confidence Low comes after the others, unless another item must come
  after it (its rule is in that item's "after" list). The text rendering passes every string through `sanitize`.
  The window titles a check of a rule other than its day-0 check after it (`Item::card_title`, T5-09: "BIOS update,
  checks after the update", "Memory profile (EXPO), stability watch", "Memory profile (EXPO), SoC voltage"), and
  the wire sends no confidence for an item that concludes nothing (`Item::concludes`, T5-07).
- Part-number decoder (M7a.2, `advice::part`): table-driven decoding of the rated speed, CAS latency, module size,
  kit size and profile kind (EXPO, XMP, both, JEDEC, or unknown when the number does not state it) for the series
  listed in the module documentation: Corsair (Vengeance, Vengeance RGB, Dominator), G.Skill DDR5 and DDR4,
  Kingston FURY and ValueRAM, Crucial (CT JEDEC, CP Pro), TeamGroup (T-Force, T-Create, Elite), Samsung DDR4
  modules (221d: the field and speed-code tables of Samsung's DDR4 SDRAM Memory Product Guide, May 2018; JEDEC) and
  Lexar DDR4-3200 SODIMMs (exact numbers only: Lexar's three retail numbers and the `LD4AS008G-3200ST` the 8 GB
  module reports; JEDEC CL22). Any other number,
  or a known prefix with an unexpected field or an implausible value, decodes to "unknown"; the decoder never
  guesses. Covered by a table test, a refusal table, a property test and a `slow` campaign of 10^6 arbitrary inputs.
- Rules D1-D9 (M7a.3, `advice::rules`, `advice::slots` for D9, `advice::evaluate`; D12-D14 below; the others of §3: D10
  `advice::oemtool`, D11 `advice::ssd`, D15 `advice::crashes`, D16 `advice::health`, D17 `advice::system_volume`, D18
  `advice::power_settings`, D19 `advice::wired_link`): inputs are the latest inventory snapshot, the inventory
  change events, summary telemetry (`advice::inputs`: memory and commit statistics, disk models with their
  `disk.crc_errors` span, the primary network link with `wifi_degraded` and `wan_bound` episode counts, System-log
  events) and the platform facts (`advice::facts`, 90-day validity, BIOS and microcode facts as lower bounds;
  `PlatformFacts::builtin()` holds the §3 and §6.4 entries, each with its own as-of date, and the retail board and OEM
  system facts of `data/boards.tsv` and `data/oem.tsv`). A rule whose inputs are absent reports "insufficient
  evidence" and lists them.

  | Rule | Inventory keys | Telemetry and facts | Fires when | Thresholds |
  |---|---|---|---|---|
  | D1 | `bios.version`, `bios.date`, `board.{manufacturer,product}`, `system.{manufacturer,product,sku}`, `cpu.microcode`, `bitlocker.*`; `cpu.name`, `cpu.vendor`, `cpu.model` for Intel | facts: newest BIOS per board or per Dell, HP or Lenovo system (§6.4), first fixed microcode (same upper 24 bits of the AMD patch level; Intel 13th and 14th generation desktop: 0x12F from the CPU facts table, Info while unverified); both are lower bounds (DEC-113) | BIOS date older than the facts' release, or microcode below the fixed revision (Warning), whatever the fact's age; "current" (ok) needs a fact at most 120 days old, otherwise insufficient evidence ("cannot confirm it is current") | 120 days |
  | D2 | `memory.<i>.{part_number,size,speed,configured_speed,configured_voltage}`, `cpu.name` | part-number decoder; facts: official speed per DIMM count | configured speed below the decoded rated speed of every module (an undecoded part, or a decoded size that differs from `memory.<i>.size`, gives insufficient evidence); with two modules on a channel (from the modules' channels, item 387; more than two modules when the locators do not tell) the target is the CPU's official speed for two per channel, never the rated profile, and without that fact the rule reports insufficient evidence; after a stability-watch alert the first step sets a speed below the one that logged errors, or JEDEC | - |
  | D3 | `gpu.<i>.{device,vram,bar_max,resizable_bar,kind}` | - | the discrete GPU's `resizable_bar` is `off`, or unknown with a 256 MiB BAR; without `gpu.<i>.kind` the discrete GPU is the adapter with the most VRAM, at least 4 GiB [P] (confidence Medium), so the integrated GPU's 256 MiB BAR never fires the rule | 4 GiB [P] |
  | D4 | `pagefile.{mode,config}`, `wsl.config`; with the RAM short too, `pagefile.files` and `disk.<i>.{volumes,class,system}` (D-10) | `mem.commit`, `mem.commit.limit`, `mem.available`, `mem.total`, `mem.pagefile.usage` | commit ≥ 90 % of the limit for ≥ 60 s outside stress-tool seconds, and a typical peak (second-highest daily peak) ≥ 90 % [P]; "ok" needs ≥ 1 h of data [P]; advised only with recurrence (3 days with 60 s, or one 30 s episode [P]) and a page file that is off, custom and small, or managed by Windows at 98 % of an unchanged limit for 10 s [P], else information (245); page file size (REL-F01): initial = typical peak / 0.85 − RAM, which keeps the peak at 85 % of the limit (`PAGEFILE_TARGET_RATIO`), in whole GiB, at least 4 GiB [P]; maximum 2 × that; both at most the RAM, the maximum never below the largest page file Windows used; no size when a page file as large as the RAM would not reach the 85 %; a typical peak with 1.25 × (peak − RAM) above the RAM gives no pagefile advice and names the holder of the peak (DEC-142) | 60 s, 1 h, 4 GiB [P] |
  | D5 | `cpu.name`, `cpu.pkg0.ccdC.l3_bytes`, `power.plan`, `x3d.service`, `x3d.driver`, `game_mode`, `game_bar` | CPU facts table (V-Cache layout) | a dual-CCD X3D part with one V-Cache CCD (7900X3D, 7950X3D, 9900X3D, 9950X3D, or measured so) without the Balanced plan, the running service, the driver or Game Mode, or with `game_bar` `absent` (D-04, item 395); V-Cache on every CCD (single-CCD X3D, 9950X3D2) is not applicable | 64 MiB L3 |
  | D6 | - | disk models and `disk.crc_errors` (oldest kept and latest value, rises of the last 30 days); facts: SMR models | the CRC count rose on 2 separate occasions in the last 30 days (Warning); one rise in them, older rises, an SMR disk or a stable non-zero count gives a watch | 30 days |
  | D7 | - | primary link, `net.wifi.rssi`, `wifi_degraded` and `wan_bound` episodes | Wi-Fi primary with ≥ 3 `wifi_degraded` episodes [P] that recur (3 days with 60 s of them, or one of 10 min; 248); `wan_bound` never leads to Ethernet advice; without stored NET episodes, or when not advised with under 1 h of labelled use (432), insufficient evidence | 3 episodes [P] |
  | D8 | `path.<nnn>.{dir,acl,parent,parent_acl}`, `path.entries`, `path.error` | - | a folder writable by a non-administrator trustee, or a missing folder whose nearest existing parent lets a non-administrator create it (`parent_acl` `creatable by non-admins`), is a Warning; other missing folders give Info advice, with "not checked" and the reason when `parent_acl` is `unreadable`, `no existing parent folder` or absent (snapshots before M7a.13; confidence Medium); service-SID writers or creators (`writable by service accounts only`, `creatable by service accounts only`, or `S-1-5-80-` in older snapshots) are information only; `network path: not checked`, `device path: not checked` and `relative path: not checked` entries give Info advice (remove or replace them) and are listed as not checked (BC-74) | - |
  | D9 | `memory.<i>.{locator,bank}`, `memory.slot.<j>.{locator,bank,populated}`, `memory.slots`, `board.product` | facts: slots preferred for two modules per board | every module on one channel of a board with slots on another (Warning); two modules dual channel outside the preferred slots (Info); a module's channel unknown, or one channel without the board's slot channels: insufficient evidence | - |

  Inventory keys: the M2b inventory has `display.*`, `gpu.*`, `pagefile.*`, `wsl.config` and
  `path.*`. Since M2b.20-M2b.26 the collector also writes, in the formats these rules parse
  ([sensors.md](sensors.md) §12): `bios.{vendor,version,date}`, `board.{manufacturer,product}`, `cpu.name`,
  `memory.slots`, `memory.count`, `memory.<i>.{locator,bank,type,size,speed,configured_speed,configured_voltage,
  manufacturer,part_number}` and `memory.slot.<j>.{locator,bank,populated}` (SMBIOS types 0, 2, 4 and 17; `bank`
  and the slot keys since M7a.14), `cpu.microcode` (`Update Revision`, `0x0B404027`),
  `power.plan` and `power.plan_guid` (`Balanced`, or `custom` without the GUID), `x3d.{service,service_start,
  driver,driver_state}`, `vbs.state` and `hvci.state` (code-integrity options, no WMI) and `gpu.<i>.kind`
  (`integrated` or `discrete`, so D3 no longer infers the discrete GPU from its VRAM). A source that fails gives
  `<source>.error`. `game_mode`, `game_bar` and `bitlocker.*` are per-user or shell facts that the agent reads (M4a.2);
  without them the collector writes `not_available.game_mode` and `not_available.bitlocker` instead of a placeholder
  value, so D5 lists `game_mode` as missing and D1 keeps its BitLocker note. The collector merges the console session
  agent's facts into each inventory snapshot (`agent_hub::merge_facts`; a change of them triggers a snapshot, at most
  one per 10 minutes, SG3AR-F02): `game_mode` (`on` or `off`) and `bitlocker.<letter>` for each fixed volume with a
  value replace `not_available.game_mode` and `not_available.bitlocker`. `System.Volume.BitLockerProtection` values: 1
  `on`, 2 `off`, 3 `encrypting`, 4 `decrypting`, 5 `suspended`, 6 `locked`, 8 `waiting_for_activation`, otherwise
  `code <n>`; only 1 is confirmed (a protected volume, read 1 on 2026-10-04), the others *(unverified)*. `game_bar`
  (item 395, agent protocol 5): `present` when at least one package of the family
  `Microsoft.XboxGamingOverlay_8wekyb3d8bbwe` is installed for the user (`GetPackagesByPackageFamily`), `absent` with
  none, `unknown` when the query fails or answers garbage; the service writes no key for it, so without an agent report
  there is no `game_bar`. While the agent is not connected (its restart, a collector start or upgrade), each family
  keeps its last known values (`agent_hub::FactsCarry`, seeded from the last stored snapshot; LUI-08, BC-313), so a
  restart writes no `on -> (absent) -> on` change events; a family never reported keeps its placeholder.
- Rules D12-D14 (CS-C3, `advice::cpu_rules`; §3): `advice::evaluate_with(inputs, &CpuTelemetry)` evaluates every
  rule with the CPU-family telemetry (`inputs::IgpuUse`, `inputs::PowerLimitSummary` and `inputs::AcPower`, the power
  source D13 reads); `advice::evaluate` passes none. The collector reads it over the last 7 days (`perfy-collector`
  `advice_cpu`, CPU-TELEMETRY) and calls `evaluate_with`: per integrated GPU of the inventory (matched to its
  `gpu.util.3d` series by `gpu.<i>.device`), its 3D, video codec and compute use in the seconds whose `label.state` is
  not IDLE and the days with 60 s or more of an engine at ≥ 5 % (249), each sample clamped to 0 to 1 (no labels: no use,
  so D12 says the use is not recorded); the latest `cpu.pl1.limit`, `cpu.pl2.limit` and `cpu.pl1.time` of source
  `pawnio` on `cpu/pkg0`, and the seconds with a `cpu.throttle` sample that is an exact integer below 2^24
  (N3B-F09); no such series: no summary (D14 not applicable). A read error leaves its input out and is named in the
  Inputs paragraph, which names these inputs only when the store holds them. Moving `CpuTelemetry` into
  `Telemetry` is left for later.

  | Rule | Inventory keys | Telemetry and facts | Fires when | Thresholds |
  |---|---|---|---|---|
  | D12 | `gpu.<i>.{kind,vram}`, `memory.<i>.size` | `mem.total`; `gpu.util.3d`, the video codec and the compute use of the integrated GPU while in use | an integrated GPU reserves ≥ 1 GiB, a discrete card exists, and over ≥ 1 h of active time each engine read is used < 1 %, with fewer than 2 days of 60 s at ≥ 5 % (249) | 1 GiB, 1 %, 1 h, 5 %, 60 s, 2 days [P] |
  | D13 | `cpu.hybrid`, `cpu.pkgP.ccdC.kind`, `cpu.name`, `cpu.vendor`, `power.plan`, `power.plan_guid`, `game_mode`, `power.mode` | CPU facts table; `power.ac`; the labels of 30 days (whether a game ran) | a hybrid processor with Game Mode off, the Power saver plan or the Best power efficiency mode; information when ≥ 1 h of labels show no game; on a laptop mostly on battery the plan and the mode are a note | - |
  | D14 | `cpu.vendor`, `cpu.name` | `cpu.pl1.limit`, `cpu.pl2.limit`, `cpu.pl1.time`, `cpu.throttle` seconds; CPU facts table (Intel's default PL1 and PL2: default profile, base power or maximum turbo power) | PL1 or PL2 above Intel's figure for it + 0.5 W (PL1 only where Intel's documents give the model's default PL1, REL-F09), or, without a row, ≥ 4000 W; not applicable without broker data (CS-D7) and on laptop and server processors | 0.5 W, 4000 W |

- Post-change checks (M7a.4, `advice::watch`) over `InventoryChange` events; the value a key had before an event is
  the `old` value of its earliest change at or after the event, else its current value:
  - D1 post-BIOS checks, after the latest `bios.version` or `bios.date` change: microcode changed or not (Info),
    `vbs.state` and `hvci.state` no longer running, any `gpu.<i>.resizable_bar` from `on` to another value, any
    `memory.<i>.configured_speed` lower than before, integrated graphics listed before and not now. A regressed
    setting is an alert (Warning) with its fix; integrated graphics no longer listed, with no regressed setting, are
    information with their step (D-03); keys absent before and after are listed as not checked.
  - D2 stability watch, after the latest change that raises a `memory.<i>.configured_speed` or
    `configured_voltage` or replaces a `memory.<i>.part_number` (keys that appear or disappear, and lower speeds,
    do not start it: a newer collector adds keys, and a rollback is the safe direction): 14
    days of System-log events WHEA-Logger 18, 19 and 47 (not 17, D-09), Kernel-Power 41 and BugCheck 1001; any
    event is an alert with the rollback path (and a note when the configuration has changed since); otherwise "watching
    until" the end date, then ok. Without the System log (no events stored by the `eventlog` source, G-01) the watch is
    not shown (250). The Application log is not used.
  - D5 change history, inside the D5 X3D configuration card (one card; BC-590), while D5 applies: within the last
    7 days [P], the power plan leaving Balanced (D-05), the V-Cache service leaving `running`, the driver removed, or
    Game Mode turned off; a key not read in one snapshot is no change by itself (BC-313): each value is compared with
    the last value known before it, across such gaps (R18-F02: `running -> (absent) -> stopped` is listed, its evidence
    marked "not read in between"), and a first value with nothing known before it lists nothing. Each change is one
    evidence line and one note in UTC ("The V-Cache service was stopped on 2026-10-09 19:09 UTC and is running again;
    nothing to do." or "... and is still not running."). The card's state and severity come from the current values
    only: a Warning stays only while the current value is still the bad one; an undone change is information.
- Never-say checks (CS-C6, cpu-support.md §7.1, §8.3): `words::problems` also finds a value given for a setting the
  user decides (N3A-F06): a clause that names the setting (PL1, PL2, Tau, ICCmax, PBO or Precision Boost Overdrive,
  Curve Optimizer, a voltage, voltage offset or offset other than the SoC voltage, Vcore, an undervolt, a power
  limit by any of its names, PPT, TDC or EDC), holds a number with a unit (W, A, V, mV, MHz, GHz, s, °C, %) or a
  signed number ("-20", "negative 20"), and has an imperative verb or its gerund ("Raising ...") at its start or after a
  comma, "and", "or", "then", "first" or "also", unless it opens as a description ("The board", "The processor",
  "Intel's", "Perfy", an article), or, whatever it opens with, after "so", "you may", "consider" and the like
  (`STRONG_LEADS`); a value linked right after the setting's name ("a PL1 of 300 W") outside such a description; or a
  number right after Curve Optimizer, PBO or a voltage offset. So `wording_problems` refuses "Set PL1 to 253 W",
  "Set the long-term limit (PL1) to 125 W", "Undervolt the processor by 50 mV" and "Lower the core voltage to
  1.25 V", and keeps "The board sets PL1 and PL2 to 4095 W" and D2's SoC voltage bound. The tests
  `day_0_texts_on_other_cpus_never_name_what_the_family_lacks` (`tests/advice.rs`) and
  `workload_texts_on_other_cpus_never_name_what_the_family_lacks` (`tests/workload_advice.rs`) evaluate the CPU
  fixtures with and without CPU telemetry: no Intel text (titles included) names a CCD, SMT, V-Cache, X3D, EXPO,
  Smart Access Memory, fTPM, SVM or Ryzen Master; no AMD text names an E-core, a P-core, Intel PTT or VT-x; no text
  on a processor without V-Cache names V-Cache, X3D or the V-Cache service.
- Fixtures (M7a.9, `crates/perfy-analyze/tests/advice.rs`): scrubbed inventories in `tests/fixtures/advice/`
  (`this-machine-m2b`: the keys the M2b collector wrote, measured 2026-10-04 and generalised;
  `this-machine-collector`: every key the collector writes after M2b.26, measured 2026-10-04 and generalised
  (D1 and D2 advised, D3 ok with confidence High, D5 missing only the agent's `game_mode`); `this-machine`: the
  same plus the agent's `game_mode` and `game_bar` with the §3 values; `after-bios-flash`; `after-bios-igpu-off`;
  `clean`; `edge-rebar-off`; `edge-four-dimms`; `edge-single-channel`, two modules in DIMMA1 and DIMMA2, D9 Warning; the
  CPU fixtures of CS-C2 to CS-C6, `cpu-i9-13900k`, `cpu-i5-12400f`, `cpu-core-ultra-9-285k`, `cpu-ryzen-7-7700x`,
  `cpu-ryzen-9-7950x`, `cpu-ryzen-7-9800x3d`, `cpu-ryzen-9-9950x3d2`, `cpu-ryzen-5-8600g` and
  `cpu-xeon-platinum-8259cl`, synthetic with the facts of cpu-support.md §5.2, whose goldens hold only D1, D2, D3, D5
  and D12-D14, some evaluated again for goldens of their own: `cpu-i9-13900k-pawnio` (PL1 and PL2 at 4095 W),
  `cpu-ryzen-5-8600g-with-card` (unused integrated graphics) and two with an unknown memory profile) with goldens
  `tests/golden/advice-*.txt`, and four property tests: every cited input exists and every firing item has evidence and
  a confidence; a rule or check whose input family is removed never fires; shuffled inventory items, disks, change
  events and System-log events give the same text; absurd inputs never panic and give well-formed advice.

## 12. Implementation (M7b)

### 12.1 Telemetry rules (M7b.1)

Module `perfy_analyze::advice::workload_rules` (pure; the same lint denials as §11). `evaluate(WorkloadInputs)`
reads a `WorkloadTelemetry` summary that the collector builds from the store (label rollups per UTC day and
workload, sessions, episodes, the median headroom of CAPPED seconds, the adapter VRAM peak during AI sessions),
the day-0 `Advice` (the state and the step of D2, D4, D5, D7 and D14), the inventory snapshot and the platform facts.
Entity names are identifier-free labels (GPU vendor and device id, disk model, interface kind).

- Rules and their stable IDs: GAME `GAME.display`, `GAME.vsync`, `GAME.vram`, `GAME.gpu`, `GAME.cpu1t`, `GAME.ecores`,
  `GAME.disk` and `GAME.gpupower`; VR `VR.encoder`, `VR.gpu`, `VR.airlink`, `VR.gpupower`; BUILD
  `BUILD.defender`, `BUILD.link`, `BUILD.cpu`,
  `BUILD.vmcap`; AI `AI.membw`, `AI.vram`, `AI.bandwidth`, `AI.wronggpu`, `AI.vramtaken`,
  `AI.kvgrowth`, `AI.cpusplit`; RENDER `RENDER.cpu`, `RENDER.gpu`, `RENDER.vram` (DEC-172); cross-workload `X.memory`,
  `X.commit`, `X.cooling`, `X.power`, `X.vrm`, `X.gpucooling`, `X.pcie`, `X.nvme`, `X.hdd`, `X.network`. Thresholds are
  those of §6.2; where §6.2 gives none they are [P] constants of the module (VRAM ON ≥ 5 %, CPU_1T dominant ≥ 20 % in
  GAME, HDD dominant ≥ 5 % in GAME, `encoder_bound` ≥ 10 % of VR time, MEM_BW ON ≥ 20 % of AI time).
- Evidence minima (§6.1): "≥ 3 sessions / 3 h" is read as both conditions; BUILD and RENDER need either (§6.1 says
  "or"); the BUILD count is its sessions. Below the minimum every item is an early signal: confidence Low, free fixes
  only, the purchase replaced by the note "Purchase advice waits until Perfy has enough data on this workload." ("...
  waits until this comes back on enough days." for an item held back by its recurrence, "... waits for more
  evidence." for a cross-workload item). MEDIA, VM and OTHER
  get a section with their time shares and no items. The cross-workload rules use their own recurrence ("Recurrence
  before advice", §6.2), below which they are early signals.
- An item lists its free fixes first; its purchase is a separate part at category and specification level with a
  status: after the day-0 items still advised (`AI.membw` after D2, `X.memory` after D4; the page reads "Purchase,
  high cost, after Memory profile (EXPO): ...", T5-13), "only if the
  limit remains after the free fixes" when those are settings Perfy cannot observe, or advised when the item has no free
  fix (`GAME.disk` on a PC whose disks are all hard disks). `X.commit` never carries a purchase; `VR.encoder` blocks the
  VR GPU purchase; `GAME.gpu` is not given while CAPPED covers ≥ 30 % of GAME time.
- Score `share × severity × confidence / (1 + cost)`: share is the time share of the item's condition in the
  workload's seconds (an episode rule: the share of labelled seconds its episodes cover); severity is the mean S̃
  of the resource over its ON seconds in the workload's sessions, each ON second weighing the same (stored per
  session since the M2c format freeze, DEC-99 item 5; sessions stored before it give the mean of their peak S̃;
  0.6 without either);
  confidence the workload's mean label confidence, capped at Medium for MEM_BW and VR. Items are ranked by cost
  class (free first, items without free fix or purchase last), then score.
- Approximations, all stated in the item text: label rollups keep tags and ON-seconds per 60 s bucket, not per
  workload, so the collector shares them among a bucket's workloads in proportion to their seconds; the AI VRAM
  sizing uses the AI process's peak of local + non-local memory when the store has the per-process series (AI.1,
  AI.5); the adapter's dedicated-memory peak, its fallback, is a lower bound and sizes nothing (H1-03, §12.2b); the
  HDD busy during Interactive use needs an input that does not exist yet and is listed as missing.
- GAME.cpu1t (X3D-PLACEMENT) reads two summaries the collector builds from the store (`StoredHistory`), each over
  the most recent 20 h of the GAME seconds it needs, read one hour at a time (BC-975: the query time-out is 5 s):
  the seconds with every logical processor of the CCD without V-Cache parked (`cpu.parked`; the V-Cache CCD is the
  one with the larger L3 of the inventory, `cpu.pkgP.ccdC.l3_bytes`), and, per misplaced game (the game, §6.2, of a
  GAME session that an `x3d_misplaced` episode overlaps, M2, BC-976), the seconds at which Windows listed it as a
  game and did not (`session.game_listed`, from the agent's read of `HKCU\System\GameConfigStore\Children`,
  undocumented), counted only while that game is the stored foreground process; an unknown second is not counted. A
  slice whose process block of the analysed group does not decode, stored or moved to quarantine by the daily job's
  process step (item 513), is left out: whether the game had the foreground then is not known (L3, BC-977; before,
  that block's seconds counted as seconds in which the game did not have the foreground), so the slice's seconds are
  not counted, the Inputs line counts them with the block ("; N s not read, left out (process rows: the block of ...
  does not decode (...))"), and the other slices count (item 575, BC-3494; from item 513 to item 575 such a block made
  the whole list a read error, for every misplaced game, until it was older than the 20 h read).
  A stored block of `session.game_listed` that does not decode leaves the game's seconds in it uncounted, as seconds
  without a value, and the Inputs line counts them ("; N s not read, left out (...)", item 514).
  A game is "not listed" when its not-listed
  seconds are at least its listed ones; the Game Bar step is given when one misplaced game is not listed, the check
  when a listing is unknown, nothing when every one is listed.
- Platform facts added for these rules: the RX 9070 VRAM bandwidth (640 GB/s, a fixed specification), the 9950X3D
  line-up and the AM5 horizon (as of 2026-12-31, 90 days), and the boards' memory capacity from `data/boards.tsv` (730
  days, `boards::CAPACITY_DAYS`). The line-up's product names appear only while its fact is valid; after that a note
  says that it expired.
- Tests: unit tests per rule (`workload_rules_tests.rs`); goldens `tests/golden/workload-advice-*.txt` for a generalised
  week of the development PC, early signals and no data; property tests: shuffled inputs give the same
  text, and on random summaries no early signal carries a purchase or a confidence above Low, every item cites
  evidence, free fixes rank before purchases, `X.commit` never buys and MEM_BW and VR items stay at most Medium.

### 12.2 Telemetry summary from the store (M7b.2)

`perfy-collector` `workload_cmd::telemetry` builds the `WorkloadTelemetry` of the last 30 days [P] read-only;
`query advice` prints it after the day-0 advice (`advice_cmd::evaluate` returns both, for the later pipe
request).

- Per UTC day and workload, from the L1 label rollups (stored days, and days computed from raw data after the
  `label_rollup` mark): seconds, seconds per state and per dominant resource come exactly from the state ×
  dominant × workload combinations; ON-seconds, tag seconds and the confidence are shared among a bucket's
  workloads in proportion to their seconds (tags over the bucket's active share). IDLE seconds are left out.
- Sessions and episodes of the window; the median `label.headroom` over each workload's CAPPED seconds (raw data);
  the highest `gpu.vram.dedicated` of the discrete GPU (inventory `gpu.N.kind`) during AI sessions; and the AI
  placement (AI.5): per second of an AI session, the GPU memory of the `gpu.proc.{first,second}` holder that counts
  for the AI workload, on the adapter where it holds the most; the peak of local + non-local and the medians over
  the seconds whose `label.tags` hold `offload`. Without such a second the placement is absent and AI.vram keeps the
  adapter-level peak (R24-F03, BC-470; tests `the_ai_placement_comes_from_the_stored_per_process_series`,
  `a_game_holding_more_vram_is_not_the_ai_placement`). Bound (next step 45, BC-975): only the most recent 20 h of AI
  seconds are read, in hour slices with an interrupt check; each holder PID of a session is tested once from its
  stored instance and its ancestors' images (`perfy_analyze::workload::ai_image_chain`: the compiled default app
  map, else an inference runtime or `python*` in the tree; the per-second compute test of `python*` of
  `ai_members` is left out, since no process block is decoded). Item 514 (BC-977, BC-3404): a second in a stored block
  of a holder series that does not decode is left out whole and counted, and the Inputs paragraph names it ("GPU
  memory of the AI processes: N s of the AI sessions not read, left out (...)"); before, a holder series read as no
  value there, so that the second could count another AI holder's memory. A second in such a block of `label.tags`
  alone keeps its memory (the peaks, the AI process) and is left out of the offload medians only, as a second whose
  offload is unknown ("GPU memory of the AI processes while offloaded: N s of the AI sessions whose tags were not
  read, left out (...)"); the item's review found that leaving it out whole lost the day's AI session from the peaks
  and from the VRAM history. These lines are optional Inputs lines, which the reply's cap of Inputs lines cuts first,
  and AI.vram does not repeat them in its own item yet, so a reply over the cap can show its session need without them
  (BC-3818, open; review 611-tests-1).
- Names: GPU vendor and device id, disk model with its medium from the inventory's `disk.N.class` (else SSD when
  the disk has NVMe health series), `Wi-Fi` or `wired` for an interface.
- The GAME seconds (item 408; `workload_cmd::headroom_and_game_seconds`, `GameFold`, since item 504;
  `WorkloadTelemetry::game_seconds`): one UTC day at a time over the days whose rollups hold GAME seconds, the series
  `label.workload`, `label.state`, `label.tags`,
  `label.headroom`, `session.display.refresh`, `session.display.index` and `power.ac` (from 10 s before the day); per
  stored GAME session the median running refresh rate over its seconds with a value in `REFRESH_RANGE`, the monitor
  of most of its seconds (item 466: the display index, a whole number 0-15; item 483: resolved to `display.<n>.monitor`
  of the inventory snapshot in effect at each second, unidentified without one; a tie to an identified monitor. Review
  R483: the snapshots are read newest first, `inventory_history_newest_with`, so a window with more than 1000 keeps its
  latest ones and its older seconds are unidentified; a snapshot that does not decode is left out; each monitor is
  looked up in a map; and the Inputs paragraph names an inventory read error, the snapshots left out and the time
  before which seconds are unidentified, `workload_cmd::DisplaysRead`) and its seconds by power source; the
  CAPPED, `ecore_misplaced` and `power` GAME seconds by power source; per game the upper median of `label.headroom`
  over its CAPPED seconds. An optional input: a read error leaves it empty (the items then read the preferred mode and
  no power source) and the Inputs paragraph names it; an interrupted read ends the evaluation. No stored or wire
  change: the series are the raw data of the window. Item 504: read in one pass with the headroom
  (`workload_cmd::headroom_and_game_seconds`), which reads a day's `label.headroom`, `label.state` and
  `label.workload` once for both. Item 514 (BC-977): a stored block of one of these series that does not decode, or
  (item 529) that was moved to quarantine, leaves its UTC day's GAME seconds out when it is a `label.workload` block
  (its seconds may be GAME seconds) or holds a GAME second (a `power.ac` block: within the 10 s hold before one); the
  other days' GAME seconds count, and the Inputs paragraph names the days left out and the first block (§12.5a).
  Before item 514, its seconds read as GAME seconds without that series (no tag, no refresh rate) or as seconds that
  were not GAME or CAPPED; until item 529, it was a read error that left the GAME seconds of the whole window out. It
  is no read error of the headroom, whose seconds count only with their three label values: the block's seconds are
  left out of it.
- D7 now gets the stored NET episodes tagged `wifi_degraded` and `wan_bound`, but only when the window has labels:
  a store without labels keeps D7 at insufficient evidence.
- Test (`workload_cmd_tests.rs`, about 12 s): fixture seconds over 8 UTC days (ten F2 builds, three 120 s F14
  inference runs, four 120 s F5b commit runs, the F6 SMR copy) written as a trace, replayed by the console host
  at maximum speed, then the real daily job under an injected "now"; the per-day seconds and dominant seconds
  from the rollups equal those of the per-second records, and the advice gives `BUILD.cpu` (minimum met),
  `AI.membw` and `X.commit` as early signals, and no `X.hdd` (one write cliff, H1-20) (golden
  `tests/golden/advice-replayed-week.txt`).
  The replayed week holds no GAME or VR seconds: their rules are tested on constructed summaries.
- Severity (§12.1) is the mean S̃ the sessions store over the resource's ON seconds. For sessions stored without that
  mean, only those in which the resource reached the ON onset count (a peak below 0.6 says nothing about how hard it
  limits).
- Inputs that exist only for some PCs (item 438, BC-3238; `advice_cmd::InputsApply`): the Inputs paragraph writes the
  SoC voltage line for an AMD processor (`cpu.vendor`, else the vendor of `cpu.name`), and the line of the parked flags
  of the CCD without V-Cache and the Windows game list of the misplaced games for an inventory with a V-Cache CCD
  (the classifier's own rule, `perfy_analyze::inventory::vcache_group`). Other PCs, and an inventory that says
  nothing about the processor, do not get lines for inputs they cannot have; stored data does not bring a line back (a
  provider stores `cpu.parked` for every PC), and the X3D placement uses the same V-Cache rule. The VRAM peaks line
  applies to any GPU and stays. A line that is written for an input the PC has but that gave nothing reads "no data".

### 12.2a History on the telemetry items (ADV-H)

`perfy_analyze::advice::workload_history` adds, with no wire or store change, to the items of `workload_rules`:

- Every workload item cites a `telemetry data period` evidence line ("16 h of gaming in 4 sessions on 4 days, 2026-09-27
  to 2026-10-04"); cross-workload items cite "22 h of use on 6 days, ...". X.commit and X.memory,
  whose share is of the whole use without the stress-tool seconds (DEC-213), name that use as their finding does:
  "5.0 h of use on 5 days, 2026-09-29 to 2026-10-03", followed by the window's whole use in brackets when stress-tool
  seconds were left out ("(of 6.0 h of use on 6 days, 2026-09-28 to 2026-10-03)"; LV-12, BC-2883). Their days are
  the labelled days with seconds left, as the whole use counts them: a day whose seconds all ran a stress tool is no
  day of it (N4-ANL-04), and a time is never "over 0 days" (N4-DSR-D-04). Before DEC-213 they named one workload's
  time ("47 min of local AI use on 1 day, 2026-10-16 (of 150 h of use ...)"). In the workload items the days and the
  range are the days the workload's sessions ran on (a session over midnight counts both days), the labelled days
  only when no session is stored (LE-27, BC-2641); the workload section's day count and the "over N days" of a share
  in the workload items ("in 50 % of 47 min of local AI use over 1 day") are the same days. The recurrence of
  X.memory and X.commit counts the days with at least 10 min of the condition summed over the workloads (DEC-213),
  so it can count fewer days than the "over N days" beside it. One day is named once ("on 1 day, 2026-10-16"). The
  Advice page shows it as "Based on ..." under the item's summary. T5-18 (item 387): the sessions are counted in the
  workload's unit, as the page's Details count them ("in 4 builds" for Compiling, "in 3 renders" for Rendering,
  `words::sessions`).
- A trend note for the rules whose condition is a share of the workload's seconds (state, tag, ON or dominant
  resource: `GAME.display`, `.vsync`, `.vram`, `.gpu`, `.cpu1t`, `.ecores`, `.disk`, `VR.encoder`, `VR.gpu`,
  `BUILD.cpu`, `.link`, `.vmcap`, `AI.membw` (the larger of MEM_BW ON and `offload`), `AI.vram`, `RENDER.cpu`, `.gpu`,
  `.vram`): the share over the first and over the second half of the workload's days with
  data, with their dates, "rising" or "falling" from 10 points, else "steady". Nothing is told below 4 days with
  data or 1 h in a half. T3-16 (item 387, BC-3100): the VRAM share is "graphics memory under pressure" without
  `vram_full` seconds in the days read and "graphics memory full" with them, as the items' summaries name it.
- `GAME.vram` and `AI.vram` add the peak dedicated VRAM, by game for GAME and by AI process for AI: the
  collector (`advice_cmd::vram_peaks`) reads, over the GAME sessions of the window (the 400 most recent),
  `gpu.vram.dedicated` of the discrete GPU and groups the peaks by the session's game (§6.2, GAME-TARGET; the image
  with the largest CPU share before it). The adapter is read, not the process, and the line says so (LE-08): "peak
  dedicated VRAM of the graphics card (all programs) during the sessions, by their game: ...". For the AI sessions
  (LE-08) it takes the AI process of each session from the AI placement read (`workload_cmd::ai_placement_read`: the
  `gpu.proc.*` holder that counts for the AI workload) and that process's own highest local memory, and the line says
  that it is the process's own memory; an AI session without such a holder (CPU inference, or beyond the placement's
  20 h of the most recent AI seconds) is left out. The adapter's memory under the busiest CPU process named Defender,
  xtask and test binaries as holding 14 GiB while a model ran (live audit of 0.1.448). Perfy stores no model name, so
  "per model" is the inference runtime's image. A failing read leaves the line out and nothing else. A stored block of
  `gpu.vram.dedicated` that does not decode leaves its seconds of the GAME sessions out of their peaks, and the Inputs
  line counts them ("; N s not read, left out (...)", item 514, BC-977).
- A headroom trend on `GAME.display` (D25, DEC-135): the collector's headroom read
  (`workload_cmd::headroom_and_game_seconds`, `HeadroomFold`, since item 504) also gives the median H per UTC day
  over the CAPPED seconds (`WorkloadTelemetry::headroom_days`), and the item's note compares the
  median of the per-day medians over the first and the second half of the days with a value ("Trend of how much of each
  frame the busier of the graphics card and the processor was idle while the frame rate was capped: 25 % from ... to
  ..., 50 % from ... to ... (daily medians): rising."), with the share trend's thresholds (4 days, 1 h per half, 0.10).
  No store or wire change: it is a note of the item.
- Not done: an exact range per item (needs a range on the wire item, T2 PD-2, with the next wire version): the
  page links the whole telemetry window of the reply instead.

### 12.2b Stress tools and robust purchase sizes (bug hunt 2026-10-13, H1-01 to H1-04)

- Stress seconds (H1-04, BC-990): `X.memory`, `X.commit`, `X.cooling` and `X.power` (N3A-F02: a stress test reaches
  the power limit by design) leave out the seconds in which a known stress or burn-in tool
  (`perfy_analyze::workload::is_stress_tool`, the D4 seed list) ran in the process rows of the same second, from
  both sides of their shares and from their recurrence days, and name the tools in a note. The collector
  (`workload_cmd::cross_scan`) reads the per-second records and process rows of the hours whose L1 buckets hold MEM
  ON, COMMIT ON, `thermal_limit` or power-limit seconds (X.power's tags, N3A-F01), the busiest 48 hours at most
  (BC-975, with an interrupt check per hour;
  the process rows through `advice_cmd::StressHours`, shared with D4 and H1-01, within the evaluation's bound of 48
  block reads, which the scan reads last (N4-COL-01), its hours in rank order, so that the bound refuses the
  lowest-ranked ones; an hour beyond it is not read, as one beyond the 48 hours) (`WorkloadTelemetry::cross_days`).
  No stress-tool check covers the hours left unread, refused or not readable (N4-DSR-F-01, BC-2730): their seconds
  count in the shares and days as the rollups give them, and the collector passes their MEM ON, COMMIT ON, lost-clock
  and power-limit seconds and those hours apart (`CrossDay::unchecked`). A cross item whose verdict (it holds, or
  meets its 3 days) changes when those seconds are left out as stress seconds would be gives no purchase and is an
  early signal at confidence Low; its evidence and missing inputs name the time and the hours not checked (the hours
  only when there are some, never "0 hours"; N4-F01-02). The Inputs paragraph counts the hours left unread and the
  hours that did not read. An hour that meets a stored block of a label series the scan reads (the state, the
  workload, the tags, the stored reference clock, the memory and commit roles, the all-core role and score) that
  does not decode did not read (item 514, BC-977): before, its seconds read as seconds without that series, so that a
  `label.tags` block gave its hours no thermal-limit or power-limit second and no hour was named.
- `X.cooling` counts only the `thermal_limit` seconds that also have `clock_deficit`: Tctl at its limit under
  all-core load is designed behaviour on CPUs that boost to it. The hours the collector read count their seconds
  from their labels; the hours it did not read count, per minute bucket, the smaller of its `thermal_limit` and
  `clock_deficit` seconds (`Unchecked::lost_clock`, as not checked for a stress tool; N4-F01-02, N4-F01R-01,
  BC-2730: a day aggregate's share of a mixed bucket is never set against the label count, and the read hours'
  deficit seconds never bound the unread hours' thermal seconds). Since COOLING-REF (DEC-152) `clock_deficit` compares
  the clock with the first 10 s of the same all-core run (analytics.md §6), so `X.cooling` fires on stored data. Its
  text states the measured clocks when the cross scan read them ("At the limit it held 95 °C at 4.8 GHz, against 5.4 GHz
  in the first seconds of the same all-core runs."; evidence `cpu.freq.actual`): `workload_cmd::cross_scan` also reads
  `cpu.freq.actual` and the package temperatures (`cpu.tctl`, `cpu.temp.package`) of each scanned 4 h block, from
  15 min before it, rebuilds each second's episode reference from the stored CPU_ALL score (`tags::EpisodeClock`) and
  gives the medians over the `thermal_limit` seconds with `clock_deficit` and no stress tool
  (`WorkloadTelemetry::cooling`); a clock read error leaves the clocks of its 4 h block out and is named in the
  Inputs paragraph, and so is a stored block of these series or of the temperature limits that does not decode (item
  514; before, its seconds read as seconds without a clock, a temperature or a limit). The line counts what the
  errors left out: "CPU clocks at the thermal limit: read error (...); the clocks of 4 scanned 4 h blocks left out"
  (and "the temperature limits of N scanned 4 h blocks left out" for a limit's error); it said "the item gives no
  clocks", which held only when every block failed (item 514 review, BC-132). A
  note says that a run that starts hot shows a smaller loss.
- Cool-start clock (DEC-152, `workload_cmd::cool_start_clock`): before the cross scan, the collector reads the first
  10 s of the most recent 100 CPU_ALL episodes of the 30 days, from after the last CPU or BIOS change event
  (`bios.*`, `cpu.name`, `cpu.vendor`, `cpu.family`, `cpu.model`, `cpu.stepping`, `cpu.microcode`), one UTC day at a
  time with the interrupt check (package actual frequency, `cpu.tctl` and `cpu.temp.package`, `cpu.htc.limit` and
  `cpu.temp.limit`). A run is a cool start when its first temperature reading is at least 15 °C below the limit
  (the stored cHTC or Intel limit, else the model's TjMax); its start clock is the median of at least 5 sane
  readings (0 to 20 GHz). The learned clock is the 90th percentile of the cool starts' clocks, from at least 5 of
  them. The cross scan then counts a `thermal_limit` second with a clock and an episode reference as lost clock
  speed when the clock is below 0.9 × max(the reference, the learned clock), and the stored `clock_deficit` tag
  otherwise; the classifier's per-second tag keeps the per-episode reference. A `thermal_limit` second in which a
  measured power or current limit holds (`ppt_limit`, `tdc_limit`, `edc_limit`, `pl1_limit`, `pl2_limit`,
  `current_limit`; `workload_rules::MEASURED_POWER_LIMITS`) never counts (N3C-F03, BC-1400): that limit, not the
  cooler, set the clock, and the cool starts of a lighter load would otherwise blame the cooler for it; in hours the
  scan did not read, the `min(thermal_limit, clock_deficit)` bound loses, per minute bucket, the smallest of its
  thermal-limit, clock-deficit and largest single-limit seconds (N3A-F07: a second at PPT and EDC counts once, and
  power-limit seconds outside the thermal seconds take nothing off; without the collector's rows, the same of the
  day's tags); the Inputs paragraph gives both times ("thermal limit: 10 min at a measured power or current limit
  ... left out of the lost clock speed", "thermal limit: up to 5 min of the hours not read estimated at a measured
  power or current limit ...").
  The item then reads "From a cool
  start it reaches about 5.4 GHz (the 90th percentile of 12 all-core runs that started cool over 30 days); held at
  95 °C, it ran at 4.8 GHz." (N3C-F12: nine in ten cool starts ran at or below a 90th percentile, so not "usually")
  with an evidence line; the Inputs paragraph names the runs read, the cool
  starts and the clock ("none (fewer than 5)"), and a read error, which leaves the per-episode reference alone. A
  stored block of a series it reads around a run's start (the stored reference clock, the temperatures, the limits,
  and the package clock for runs of labels written before the stored reference) that does not decode leaves the runs
  whose read seconds it holds out, and the clock is learned from the other runs; the line counts them ("; 3 runs not
  read, left out (cpu.tctl: the block of ... does not decode (...))"; item 514, BC-977, BC-2509: before, the run read
  as one without its reference, temperature or limit, and before the item's review such a block failed the whole
  clock, every run of the 30 days with it).
- RAM need (H1-01, BC-991): `X.memory` gives its purchase, without a size (REL-F06, §6.2), only when the need exceeds
  the installed RAM. The need is 1.15 × the typical daily peak of memory use: per UTC day the highest minute of the
  larger of `mem.commit` and in-use memory (`mem.total` − `mem.available`, per-minute envelopes), skipping minutes with
  a stress tool, then the second-highest day (the highest with one day; `WorkloadTelemetry::memory_need`,
  `workload_cmd::memory_need`). The stress-tool check reads the process rows of at most 48 hours (BC-975; the hours are
  shared with D4 and H1-04, `advice_cmd::StressHours`, within the evaluation's bound of 48 block reads, read after D4
  and before H1-04, N4-COL-01);
  a minute of an hour that did not read is not a peak candidate, and the Inputs paragraph counts them. A peak
  minute that a bound leaves unchecked leaves the need unsized (no purchase, the daily peaks named as missing;
  N4-COL-01, BC-2686): the peaks of the other days would understate it, and the Inputs paragraph says so. A minute whose
  memory data could not be read (item 557, BC-977: a stored rollup row or block of `mem.commit`, `mem.total` or
  `mem.available` that does not decode; before, a `mem.commit` day that did not decode read as a day without memory
  data) is not read, and its UTC day is left out (item 611, BC-3494, as D4's labels since item 575): the other days
  give the peaks, and the line of samples not read names the days ("daily memory peaks over the last 30 days: 14400 s,
  1 day left out (2026-10-05), so the RAM need is sized from the other days and may be too low if the peak fell on
  that day (...)"; at most three dates, then "and N more"). With every day that holds memory data left out, no need
  is sized ("..., 3 days left out (...), so the RAM need is not sized (...)"). X.memory states the same days in its
  own evidence (`WorkloadTelemetry::memory_need_days_left_out`; items 611 and 559, BC-820): "daily peaks of memory
  use: 1 day left out (2026-10-05) because its memory data could not be read, so the typical daily peak may be too
  low", or "... so the typical daily peak is not known". The reply's cap of 16 Inputs lines cuts the line of samples
  not read before any other line of the paragraph ([ipc.md](ipc.md) §6.3), so without that evidence line a reply over
  the cap showed a peak, or a "No RAM purchase" note, sized without a day and no word of it (security review of
  2026-12-28, finding inputs-1; tests
  `workload_cmd_tests::x_memory_states_the_day_left_out_of_a_*_when_the_reply_cuts_its_inputs_line`). The same holds
  for the minutes the walk skipped because their process rows did not read (L3: whether a stress tool ran then is
  not known, so the day's peak falls to a lower minute), which only the optional line of the daily memory peaks named
  ("N peak-candidate minutes unknown"): with a sized need, X.memory states them too
  (`WorkloadTelemetry::memory_need_minutes_unread`, review 611-robustness-1): "daily peaks of memory use: 62 of the
  days' highest minutes left out because their process rows could not be read to tell whether a stress tool ran, so
  the typical daily peak may be too low" (test
  `workload_cmd_tests::x_memory_states_the_peak_minutes_whose_process_rows_did_not_read`).
  Both lines come right after the item's first line of memory shortage, ahead of the per-workload lines: X.memory can
  hold 17 evidence lines or more (cause and when, up to 8 workloads, the recurrence, the data period, the peak, the
  seconds not checked for a stress tool), and the wire keeps the first 15 of a longer list (review
  611-correctness-1; test `workload_cmd_tests::x_memory_keeps_the_caveats_of_its_peak_when_the_wire_cuts_its_evidence`).
  A day with
  fewer than 60 minutes of
  memory data gives no peak when another day has 60 or more; a day left out counts as such a day when its minutes
  read plus its minutes not read reach 60, so the shorter days are still left out, and with only shorter days left
  no need is sized, never one from a few minutes after a boot (review 611-correctness-1). When the need is not sized
  for another reason (a peak minute not checked for a stress tool), the part names the days left out without the
  consequence ("..., 1 day left out (2026-10-05) (...)"), and that reason's own line says why (review
  611-correctness-2); X.memory's evidence then names no day, its missing peaks being that reason's. The reason: one
  damaged or moved block would otherwise withhold the advice for up to a month
  (from items 557 and 610 to item 611, one span on any day of the 30 withheld the need for the whole window, and a
  block moved to quarantine keeps its row until the history retention deletes it, [storage.md](storage.md) §10).
  The cost: the need is understated when the highest or
  second-highest peak fell on a day left out; X.memory's evidence and the Inputs line say so. A span counts where it
  comes from a row H1-01 reads: a `mem.commit` block, or a `mem.total` or `mem.available` block of a day that holds
  `mem.commit` minutes, or a ticks row of the memory group (the sample group of those series; each read of one of its
  series lists the group's moved ticks rows, whichever series' data the row held), that does not decode or was moved to
  quarantine and reads as not read (item 584, §12.5a; items 610 and 617). A row reads as not read where its block is
  read from raw data, or where its day's rollup holds no sample over the block; a day rolled up while the row decoded
  reads that rollup and the moved row changes nothing. A moved block of another `mem.*` series, such as
  `mem.commit.limit` or `mem.pagefile.usage`, a moved `mem.total` or `mem.available` block of a day without `mem.commit`
  minutes, and a ticks row of another sample group are not read by H1-01 and leave out nothing. The tests
  `advice_points_tests::h1_01_leaves_out_the_day_of_a_moved_*`, `h1_01_sizes_the_need_with_a_moved_*`,
  `h1_01_sizes_the_need_from_the_other_days_and_names_the_day_of_a_moved_commit_chunk` and
  `h1_01_sizes_no_need_when_every_day_is_left_out` pin each case.
  No purchase, with a note, when the need fits in the installed RAM (`memory.N.size`), when the installed RAM reaches
  the board's maximum (board facts), or when the memory is soldered (LPDDR); without the peaks or the module sizes the
  item lists the missing input. A purchase waits for the days after the free steps (D-11, §6.2 Cross-workload).
- Game VRAM (H1-02): `GAME.vram` needs `spill` on ≥ 1 % of GAME seconds besides VRAM ON ≥ 5 %. It gives no size and no
  purchase (held, BC-3159, §6.2); the measured memory of a game is evidence: the collector (`workload_cmd::game_vram`)
  reads, over the most recent 20 h of GAME seconds of the 200 most recent GAME sessions, one hour at a time (BC-975),
  the highest local + non-local GPU memory of the session's game (§6.2, GAME-TARGET; the `gpu.proc.*` holder whose PID
  had that image at that second, from the stored process instances, checking the 16 highest seconds at most). The
  evidence line gives the second-highest session peak of the game with the highest one, and its highest peak (≥ 2
  sessions); without the per-process data there is no such line. Item 514 (BC-977): a second in a stored block of a
  holder series that does not decode is left out for every holder and counted, and the Inputs paragraph names it ("GPU
  memory of the games' main processes: N s of their sessions not read, left out (...)"); before, only that series read
  as no value there. That line is an optional Inputs line, which the reply's cap of Inputs lines cuts first, and
  GAME.vram does not repeat it in its own item yet (BC-3818, open; review 611-tests-1).
- AI VRAM (H1-03): `AI.vram` sizes from the AI process's local + non-local GPU memory per AI session
  (`AiPlacement::sessions`): 1.15 × the second-highest session peak, with ≥ 2 sessions, compared with the installed
  VRAM. No purchase, with a note pointing to `AI.vramtaken` and `AI.kvgrowth`, when the need fits; a session whose
  peak is above the need is named as a one-off. Without the per-process series the adapter's dedicated memory per
  session (`WorkloadTelemetry::ai_vram_sessions`) is shown as evidence only: it cannot exceed the installed VRAM, so
  it is a lower bound of the need and sizes nothing. Layers on the processor (T4-02's `cpu_part`) make the per-process
  peak a lower bound too: no fit and no class (D-12, §6.2 AI).

### 12.2c Lookbacks and recorded time (#87, #88)

`perfy_analyze::advice::lookback::LOOKBACKS` lists how far back each rule reads and which store tier keeps that data
(DEC-183, RS-2): D2 30 days of SoC voltage (raw) and its 14-day watch (the System-log events, stored since G-01 and
kept with the history tier), D4 7 days (raw), D5 7 days of changes (kept), D7 1 day of traffic (raw) and 30 days of
episodes, D11 90 days of fill and write history (minute rollups), D12 and D14 7 days (raw), D13 30 days of workload
labels (whether a game ran, T5-33), D15 30 days of System-log events (history tier, G-01), D17, D18 and D19 1 day of
readings (raw), D1 400 days of changes (kept), and the telemetry rules 30 days of labels,
sessions and episodes plus raw data for the headroom and the stress check. `lookback::lacking(tiers)` gives the rows
a history choice does not reach back to, for the Settings warning: each row reads "Advice, Commit pressure: needs 1
week of history for the memory and commit peaks" (the page's title of the check when the window holds the advice,
"Workload advice" for the telemetry rules), and the summary counts the setup checks, not the rows ("5 setup checks
and the workload advice lack evidence" for 1 week since G-01, T5-08). 1 day lacks every row of more than a day except
those kept whatever the choice (D1, D5), 1 week the 14-, 30- and 90-day rows, 1 month D11 only, 1 year and longer none.
D4's 30 days of low virtual memory warnings have no row: they add evidence to D4's 7-day verdict, and its texts give the
span the log covered. The texts that name these lengths
take them from the table; the collector's own constants (`advice_cmd::SOC_DAYS`, `MEMORY_DAYS`, `NETWORK_HOURS`,
`CHANGE_DAYS`, `advice_cpu::CPU_DAYS`, `advice_drive::DRIVE_DAYS`, `workload_cmd::WORKLOAD_DAYS`) still hold the same
values and are to read the table.

The rules measure over recorded time: shares are of labelled seconds, recurrence counts days with data, trends split
the days with data, D12 takes its mean over its active seconds, and sessions and episodes end at a gap in the data.
A period without recording (#88) therefore shortens the evidence but changes no share or verdict by itself (tests
`a_stopped_period_between_the_recorded_days_changes_no_verdict`,
`d4_gives_the_same_verdict_when_a_stopped_period_widens_its_window`,
`d12_gives_the_same_verdict_when_a_stopped_period_widens_its_window`).

### 12.3 Annotate and Mark (M7b.3)

- Wire v2 requests `Annotate` and `Mark` ([ipc.md](ipc.md) §6.3), stored as events 7 and 8 with the caller's
  SID ([storage.md](storage.md) §4), 10 per minute per SID.
- `perfy mark start|stop <label>` and `perfy run [--workload render] --label <label> -- <command> [<argument>...]`
  (`perfy` crate, `cli` module; `--pipe <name>` for a console host in debug builds only). `perfy run` sends a
  start mark, enters a job object without limits (`perfy_win::accounting`) so that the command's whole process tree is
  accounted, runs the command with the console inherited (the first Ctrl+C is left to the command), then sends a stop
  mark with the wall time, the exit code and the tree's CPU time minus its own, and exits with the command's code. The
  command runs even when the collector cannot be reached; standard error then says which mark is missing. Each
  mark uses a new connection, since a long build outlives the 10-minute idle limit.
- The limiter shares of a run are computed from the stored labels of the window between its marks when it is
  compared or reported (§12.4, §12.6); they are not sent by the client. Both marks of `perfy run` carry the root of
  its process tree (DEC-99 item 4): `perfy` itself (PID and CreateTime), checked by the collector against the
  pipe's client process and stored with the mark; the process provider marks the rows of the tree while the run
  is open and the classifier tags them BUILD, or RENDER after `--workload render`, whose start mark carries the
  workload (DEC-172; a mark sent again without its root drops it, which standard error says; analytics.md §4).
- Tests: wire round trips, goldens and decoder refusals (control and bidi characters, 121 characters, a run on a
  start mark, labels); store payload round trips and refusals; an `os` test of the console host storing ten
  requests with the caller's SID and refusing the eleventh (`QuotaExceeded`); `perfy` CLI tests against a console
  host (marks stored, `cmd /c exit 7` gives exit code 7 with a measured CPU time, the command still runs without
  a collector, usage errors).

### 12.4 Compare statistics (M7b.4)

- `perfy_analyze::compare` (pure): two sides of units (workload sessions, or `perfy run` runs of one label), per
  metric the mean of each side with a 95 % bootstrap interval over units (2000 resamples [P], percentile
  interval, generator seeded per metric so that the numbers are reproducible), and the difference B − A with its
  interval; no interval with fewer than 2 units on a side. Metrics: fps p50 and p1 (GAME sessions), wall time
  and process-tree CPU time (runs), mean Tctl, discrete-GPU temperature and package power, unit length. Limiter
  shares are over the units' labelled seconds. "Not comparable" when the mean unit coverage differs by more than
  10 points [P], the classifier rules that labelled the units differ (H4-03: per stored label, the newest
  `CLASSIFIER_VERSION` raise that can change its workload, `compare_cmd::LABEL_CHANGES`; a BUILD unit before and
  after the GAME change of version 3 is comparable; raise 14 counts only on a machine whose inventory snapshots in
  effect over the units list a disk model with a whitespace run, or when they cannot tell, analytics.md §11.3), a
  workload's share of the units' labelled time, or of the
  compared units themselves (sessions; a run has no workload of its own), differs by more than 20 points [P]
  (N4-COL-02: the means and intervals weigh units, so 2 long games and 10 short builds against 12 short games and the
  same builds have the same mix by time and still differ in the units averaged), or the mean coolant
  temperature differs by more than 2 °C [P]; a check without input is listed as not checked (coolant always: the
  collector passes no coolant temperature). There is no frame-time CDF: the frame rates compared are the sessions' p50
  and p1.
- `perfy-collector query compare` (`compare_cmd`): `--a <from>/<to> --b <from>/<to>`, or `--around <utc>
  [--days N]` for the two sides of a change event (the days before and after it, the second side ending at "now"
  at the latest); `--workload W` or `--label L`. Runs pair a stop mark carrying a result with the latest start
  mark of the same label (else the stop minus the wall time, at most 31 days before the stop: the wall time is the
  client's value, and it set the extent of the unit's reads, R476-B1; the pipe refuses a stop mark of a run longer
  than 31 days, ipc.md §6.3; R476b2: a first clamp to the day before the window cut a 72 h run ending 2 h into the
  window to 26 h of means, limiters and coverage). A unit's samples and per-second records
  are read in 4 h pieces with the job's interrupt checked between two, so that one piece is held at a time;
  per-unit coverage is labelled seconds over the
  unit's length, and the workload mix is that of the units compared: their ACTIVE labelled seconds per workload,
  from the per-second records (LE-05; the mix of every labelled second of the window, from the L1 label rollups,
  called a Gaming session against a Compiling session comparable when both windows were mostly general use).
  The per-second records are read from the label series of the fields Compare uses only (the state, the workload,
  the version and the roles; item 514, BC-3321). A stored block of one of them that does not decode makes its
  seconds unknown (BC-977): they are left out of the unit's limiters, mix and versions and of the length its
  coverage is taken over (a unit with no other second has no coverage), and a "not checked" line per side names
  them: "the labels of 300 s of the units of after, not read (label.state: the block of ... does not decode (...)):
  left out of their coverage, limiters, workload mix and classifier versions". Before, a block of any label series
  made its seconds unlabelled, so that a `label.tags` block on one side read as "Coverage differs" (test
  `compare_cmd_tests::a_label_block_that_does_not_decode_is_left_out_of_its_units_and_named`). Item 530: a stored
  block of `cpu.tctl`, `gpu.temp` or `cpu.power.package` that does not decode is left out of the unit's means, and a
  "not checked" line per side names it: "the temperature or power samples of 7200 s of the units of before, not read
  (cpu.tctl: the block of ... does not decode (...)): left out of their means"; before, a mean read those seconds as
  seconds without a sample, and nothing said so (test
  `advice_points_tests::compare_names_the_unit_seconds_left_out_of_the_means`).
  A unit whose time falls in both windows (a session or a run across the boundary of a change, or in the
  overlap of two windows) cannot tell one side from the other: it is left out of both sides, before the means
  and the workload mix, and named in a "not checked" line: "the Gaming session of 3.0 h that spans both
  windows, left out of both sides", or "2 sessions that span both windows (Gaming 3.0 h, Compiling 5 min), left
  out of both sides", at most three named (item 453, 2026-12-06: it was a unit of both sides with the same
  numbers, so a long game around a change compared with itself). The comparability verdict is not changed.
  The event rows that a side's read of its run marks refused (a payload that does not decode or longer than its cap)
  are named in a "not checked" line: "the runs of after: 2 stored event row(s) of the window and the day before it
  could not be read (the newest: invalid data: mark bits): a run they record may be missing" (item 519, BC-3329;
  test `compare_cmd_tests::the_event_rows_a_sides_read_of_its_marks_refused_are_named`).
- Tests: unit tests (a clear speed-up gives an interval below zero, identical sides an interval around zero, one
  unit no interval, determinism, each not-comparable reason, limiter shares, escaping); a replayed store of eight
  F2 builds with run marks whose wall time drops after day 2 (`compare_cmd_tests.rs`, golden
  `tests/golden/compare-runs.txt`).

### 12.5 Advice and Compare over the pipe (M7b.5)

- Wire v2 requests `Advice{at}` and `Compare{a, b, workload | label}` ([ipc.md](ipc.md) §6.3), answered on the
  query pool from a read-only view: `ipc::advice_wire` turns the day-0 items, the telemetry advice and the
  comparison into the bounded documents of `perfy_wire::advice` (texts cut at 1024 B, lists capped with a "... and
  n more" line), and adds the inventory changes, annotations and runs of the window (never the stored SID).
- The UI's `DataSource` has `advice` and `compare`; the in-memory trace source answers them from documents a test
  or the screenshot builder gives it (a trace has no store).
- Tests: wire round trips, goldens, random campaigns and the 16 MiB bound with every cap filled; decoder refusals
  for compare windows and texts above their cap; evidence capping; an `os` test asking a console host for advice
  (D1-D11 present, no workload section without labels, a 1970 time refused) and a comparison (no unit, warning).

### 12.5a Advice computed in the background (ADVICE-BG, 2026-10-14)

On 0.1.313 with 13 days of games and AI sessions the evaluation took longer than the 5 s query
time-out, so the Advice page and `perfy report` failed. The evaluation now runs off the request path
(`ipc::advice_bg`):

- A worker evaluates on a below-normal thread of its own (not the query pool), one evaluation at a time. An
  evaluation still running after 60 s of awake time, or when the service stops, is interrupted (the store reads'
  interrupt, BC-975); the previous result stays. Item 502 (BC-2680): the worker looks at the evaluation every 50 ms
  and counts the time since its previous look, at most 1 s, so a sleep of the PC during an evaluation counts 1 s;
  before, the deadline was a time on the monotonic clock, which counts the sleep, so such an evaluation was ended
  at the first look after the resume and the next one waited the retry's minute (before a first result, the
  window and `perfy report` got an error meanwhile). The same count places the evaluation's end at its start plus
  its awake time (`AwakeCount::end`): the result of an evaluation across a sleep is then as old as its time says
  after the resume, and the schedule below counts its age, its gaps and its back-off from that end (an answer for
  a given time, which a sleep does not age, is held 10 s from the end on the clock). The evaluation's times (the
  service log's line, `AdviceStatus`, the window's Health page) leave the sleep out too, all but the second the
  deadline counts, from the part that held it, which the times record on the worker's clock
  (`Timings::leave_out`); the log line gives the time left out. Its memory is that of one evaluation, whose reads
  are bounded (BOUND) and which keeps at most 16 MiB of decoded blocks for the reader under way (item 504, below),
  plus the last result, a bounded `AdviceReply`, and the memo of sealed process blocks below.
- Memo of sealed process blocks (item 503, 2026-12-20; `advice_memo`): the worker keeps, across its evaluations,
  the per-hour results of each sealed 4 h process block that an evaluation read whole through
  `advice_cmd::StressHours` (the stress-tool seconds and D4's commit holders), with what they were computed from:
  the identity of the analysed group's stored blocks of the range (row id, start, tick and row counts, blob length,
  read without the blob) and D4's wanted seconds of the block. An evaluation takes a block from the memo instead of
  reading it only when the block lies before the group's sealed-until mark in its snapshot and both are unchanged,
  so a block that retention deleted, a block the open block or the stage rows still hold, and a block whose wanted
  seconds changed are read again; a failed, interrupted or partly undecodable read is not kept. A kept block counts
  as a block read toward the bound of 48, so the evaluation, its Inputs paragraph and the reply are those of a fresh
  evaluation (equality tests against fresh evaluations, `advice_memo_tests`), with one exception: a kept block
  whose stored bytes are damaged in place, its row id, start, counts and length unchanged, keeps its key, so the
  memo answers it as it read it where a fresh read finds it undecodable or unreadable, until retention deletes it,
  the cut of old blocks or the byte bound drops it, or the service restarts ([storage.md](storage.md) §11).
  Bound: 16 MiB counted on the heap (`advice_memo::MEMO_BYTES_MAX`; a block took about 1.2 KiB on the 14-day
  measure store, one in which a stress tool ran every second counts 347,776 bytes, so 48 of them fit), the oldest
  blocks dropped first. Each evaluation first drops the blocks older than any evaluation reads (31 days), counted
  from the earlier of its time and the service's clock, so that an `Advice` as of a time ahead does not empty the
  memo. The evaluations of the pool (without a worker) and of the console host's `query advice` read every block.
  On the 14-day measure store the worker's later evaluations took 1.34 to 1.36 s against 2.14 to 2.66 s without
  the memo (two release hosts run in turn on a loaded PC, 1.8 times; [overhead.md](../dev/overhead.md) §8.6).
- Schedule of the kept result (item 254, 2026-11-15; `ipc::advice_schedule`): on request and when its inputs
  changed, never while no client asks. Before, an evaluation ran 15 s after the start and every 10 minutes without
  condition (P-F01 of the performance audit of 0.2.4: 3.3 to 4.4 s of CPU and +88 to +119 MB per run, 143 runs a
  day). The rules:
  - A client counts as present for 5 minutes after its last `Advice` without a time, or its last Refresh (the
    window asks every 2 minutes while it is drawn). Without one, a change only marks the result out of date and
    the worker's thread waits without a timer.
  - While a client is present: a change of the configuration (an inventory snapshot with other facts, a changed
    `config.toml`, the end of a relabel pass, a reading of the facts a user fixes that differs) is evaluated 5 s
    after it, at most one such evaluation per minute; a change of the stored telemetry (a session or an episode
    the classifier handed to the store, a daily job that ended, the end of the one-time repair of the stored Ryzen
    Master records with samples flagged, item 301) at the earliest 10 minutes after the previous
    evaluation, so a machine whose episodes end every minute is evaluated as often as before and never more;
    without a change, the result is evaluated again 60 minutes after it was computed.
  - A failed evaluation keeps the result and is tried again 1 minute later, doubled at each further failure, at
    most 60 minutes apart, while a client is present.
  - The facts a user fixes in Windows (LC-06: the power plan, the V-Cache service and driver, the pagefile, the
    machine PATH), which each evaluation read again and handed to the store when they differed, are read every 10
    minutes by the worker's control thread without an evaluation (`FactsWatch`): the store records their changes
    at the pace it did, and nothing is read while recording is stopped.
  - After a sleep of the PC (item 502, BC-3292): the worker's timed wait does not count the sleep while the
    monotonic clock does, so the facts reading, the fallback or a retry whose time passed during the sleep waited
    the rest of that wait, up to 10 minutes. The host wakes the worker at each resume, where it wakes the sampling
    lanes (the service at its power event, the console host at its own notification, `Trigger::resumed`; the
    worker logs the wake-up at the debug level): what fell due runs then, the fallback and a retry only while a
    client is still present, as at any other time. A result evaluated across the sleep is as old as its time
    (above): the first request after a sleep longer than the fallback's hour finds it out of date and is told the
    advice is being prepared, as after any pause, and the evaluation it starts is not held by the gap after the
    evaluation that ended at the resume.
- Reads by day (item 254, 2026-11-15; recommendation 2 of the audit): the headroom (three label series over 30
  days), the SoC voltage (30 days) and D4's memory series (7 days) are read one UTC day at a time
  (`advice_cmd::utc_days`); a day of a 1 Hz series is 86 400 points, 2.6 MiB in the store's read, where the window
  of 30 days was 79 MiB per series. The headroom keeps the values of the CAPPED seconds only; D4 keeps the joined
  commit seconds of its window (24 bytes each: the peak walk and the high seconds need them in order), folds the
  available memory and the pagefile use as they are read, takes the RAM from the newest day that has it, and
  keeps the workload labels of the high seconds only. The figures are those of the reads of the whole window
  (differential tests against the former reads on seeded stores, with runs that cross midnights). Private bytes
  gained during each read, debug build, stores of a PC that is always on (`advice_measure_tests`, `slow_` tier):
  headroom +343 MiB before and +18 MiB after (4.1 s and 2.1 s); SoC voltage +193 MiB and +6 MiB; D4 under seven
  days of constant commit pressure +155 MiB and +97 MiB, what is left being the process rows of the four-hour
  blocks it reads for the stress tools and the holders (its series reads alone took 1.18 to 1.25 s before and 1.15
  to 1.22 s after, by turns on one store).
- Reads within one evaluation (item 504, 2026-12-20; F4 of
  [the performance hunt](review-notes/performance-hunt-2026-12-20.md)): the readers that read a series in many
  short ranges keep the decoded sealed blocks of each series' last read for its next read (`advice_reads`, through
  the `DecodedBlocks` of item 260): the one-hour slices of the game VRAM, the AI placement, the X3D placement and the
  game list, the sessions of the VRAM history, and the blocks of the cross scan. A compacted day, or a 4 h block, is
  thus decoded once for the reads that follow each other on it, where each slice decoded it again. The cross scan
  reads only the label series it uses, at most 8 (`workload_cmd::scan_metric`: the state, the workload, the tags,
  the stored reference clock, the roles of memory and commit, the role and score of all-core CPU), where it read
  every label series of the catalogue. The headroom and the GAME seconds read the UTC days in one pass
  (`workload_cmd::headroom_and_game_seconds`): a day's `label.headroom`, `label.state` and `label.workload` are read
  once for both; a read error of the headroom still ends the evaluation, and one of the GAME seconds' own reads
  still leaves only them out (tests with one series' read error and an interrupt, `advice_reads_tests`). The
  headroom counts the values of the window's CAPPED seconds by value (`workload_cmd::ValueCounts`: one entry per
  distinct value, `label.headroom` being stored to 0.001), where it kept 8 bytes per second, so that the pass does
  not hold the CAPPED GAME seconds' values twice (the GAME seconds keep them per game): on 30 days with a game
  capped all day the pass gained +56 MiB of private bytes at most, as the two passes did, against +88 MiB with
  the values kept per second. Bound: a reader keeps at most 16 MiB of decoded blocks (`advice_reads::KEPT_BYTES`; a
  block past it is decoded at each read), the readers run one after the other and each drops its blocks when it
  ends, and nothing is kept from one evaluation to the next (that waits for a measurement on the PC's own data).
  The results are those of the former reads: differential tests against plain reads of every label series and
  against the two passes, on seeded stores with compacted days, the open block, sessions across a UTC midnight and
  chunks that do not decode (`advice_reads_tests`; on the 14-day measure store, `advice_measure_tests`). One
  exception: a read error of a label series the cross scan does not use no longer leaves the block's hours unread
  (before, any label series' read error did), nor, since item 514, a block of such a series that does not decode.
  The cross scan goes through its blocks in the rank of their hours,
  so it decodes a day again when it comes back to it after another day; keeping more than the last read did not
  pay on the 14-day measure store (keeping every block that fits in 16 MiB made 240 decodes of ticks and chunk
  blobs against 132 once full, keeping all of them, 25 MiB, the same 132). On that store the cross scan made 132
  decodes against 912, the game VRAM 35 against 240, the AI placement 90 against 280; the later evaluations of a
  release host took 0.61 to 0.74 s against 0.71 to 1.19 s (means 0.68 and 1.03 s, the memo on), the cross scan
  0.24 to 0.29 s against 0.38 to 0.65 s ([overhead.md](../dev/overhead.md) §8.7).
- Blocks that do not decode (item 514, 2026-12-20, BC-977): a stored sealed block of a series that does not decode
  gives none of its ticks to a read (`RawRead::corrupt` names it), and each reader takes its seconds as unknown
  through its own path for data it could not read (`advice_reads::UnreadSpan`; each reader's above, Compare's in
  §12.4, the timeline's and Explain's in [analytics.md](analytics.md) §12).
- Blocks moved to quarantine (item 529, 2026-12-22, BC-977): the daily job moves to quarantine the undecodable rows
  its steps meet (`Writer::quarantine`; its rollup, compaction and label-rollup steps read each series' chunks of
  each completed day), and so does an upgrade's blob rewrite; a moved chunk reads as samples without a value and no
  read reports it, so that from the next night on its seconds read as seconds without the series again. Since schema
  v3 ([storage.md](storage.md) §4) the quarantine row of a raw chunk or ticks row keeps its sample group, its series
  (a chunk) and its block's end at the move, and `advice_reads::unread_spans` adds the span of each such row of the
  series a reader reads (its chunks and its group's ticks rows, `StoreView::quarantined_blocks`): every reader of
  item 514 and item 530 takes it as a block that does not decode, and its cause says "does not decode and was moved
  to quarantine (...)". A reader of a series' newest sample (`view.latest`: D16, D18, D19, `query now`) takes a
  quarantined block at the series' last tick as such a block too (`advice_reads::quarantined_at`); the doctor's
  self-cost reads a range, whose spans `unread_spans` gives.
  - A moved chunk whose place the store wrote again (item 581, 2026-12-23, BC-3571): the quarantine row stays until
    retention, while the relabel writes every label series of a block it relabels, and a moved `label.version` chunk
    makes its block pending. A moved chunk's samples are therefore unknown only at the ticks where the read has
    neither a value nor a flag, as in the recompute ([analytics.md](analytics.md) §11.3): `unread_spans` gives the
    stretches of those ticks (the whole block when none holds a sample, nothing once the relabel wrote a value or a
    flag at every tick), and `quarantined_at` counts a moved chunk only when the tick holds no sample. A moved ticks
    row leaves no tick known and keeps its whole block. Before, the raw readers above (the label reads of the cross
    scan, the GAME seconds, the slice readers, Compare, `query timeline` per second, the pipe's `TimelineNotRead`,
    Explain's stored record) named the rewritten seconds as not read until retention deleted the quarantine row (tests
    `relabel::tests::a_moved_label_block_that_the_relabel_wrote_again_is_read_by_the_timeline_and_explain`,
    `advice_reads_tests::a_moved_label_block_written_again_is_read_by_the_game_seconds`). A moved `label.state` chunk
    is not written again: the relabel keeps the seconds whose stored state it cannot read, which hold no sample and
    stay not read. The envelope readers (item 584) read no label series, which only the relabel writes again.
    - Residual (review 581-correctness-2): the relabel writes a label series without a value at a second whose label
      has none for it (the workload of an IDLE second, the reason of a label without one, every label series of an
      unlabelled second), and the store keeps no record that tells such a tick from one of a chunk no longer stored
      (a relabel that writes only such samples writes no chunk at all). Those ticks stay not read after the relabel:
      an unknown second is never read as one without the series (BC-977). Telling them apart needs a stored record of
      the rewrite (test
      `relabel::tests::a_moved_label_chunk_keeps_the_ticks_the_relabel_wrote_without_a_value_as_not_read`).
    - The readers of the label rollups keep the whole block (review 581-correctness-1): the per-minute timeline's
      blocks (`timeline::minute_unread`: `query timeline` per minute, the pipe's per-minute `TimelineNotRead`) and the
      cross scan's left-out hours (`workload_cmd::quarantined_label_hours`) set the spans against the stored rollups,
      which leave out the whole block of a moved chunk of a series that places seconds for as long as its quarantine
      row stays (perfy-store `label_rollup::quarantined_spans`), and a day with a row in quarantine keeps its stored
      rollups (`label_rollup::write_day_if_whole`). They take `advice_reads::unread_blocks`, the whole block of every
      moved row, so that the seconds a relabel wrote again, which no rollup holds, stay named as not read there
      instead of reading as time without data (test
      `advice_reads_tests::a_moved_label_block_written_again_stays_not_read_for_the_rollup_readers`).
    - Bounds (item 609, 2026-12-23, BC-3710, BC-3711, BC-3712, BC-3570): the stretches of item 581 come from the
      store's rows, which a damaged or tampered file can make many, so each read is bounded whatever the store holds.
      A read takes at most 1,024 moved rows of its series, distinct by block start, stored end and origin
      (`advice_reads::MAX_MOVED_BLOCKS`), each block once however many quarantine rows name it (the table has no
      unique key), and takes a range that meets more as not read whole ("more than 1024 stored rows of the range do
      not decode and were moved to quarantine"); two rows of one start whose damaged ends are cut to the same day end
      count apart against the bound and give one block. That span stands for the whole range, not a block
      (`UnreadSpan::past_bound`): the per-minute timeline, the per-second timeline's left-out seconds and the cross
      scan's left-out hours take its ticks as unknown without reading a label series over it, so that each of their
      reads stays within one block of at most one UTC day (review 609-robustness-1, test
      `moved_runs_tests::a_label_range_past_the_bound_is_left_out_without_a_read_over_it`). A moved chunk
      gives at most 1,024 stretches (`MAX_RUNS_PER_BLOCK`) and the moved chunks of one read at most 4,096 together
      (`MAX_RUNS_PER_READ`); a chunk past either is not read over its whole block, as before item 581. A quarantine
      row's reason is read cut at 240 characters (`perfy_store::quarantine::REASON_CHARS`, the length the Inputs
      entries keep), from at most 960 bytes decoded lossily (item 635); a reason longer than 3,840 bytes is not read
      and reads as "reason of N bytes, not read" (item 633). The read sorts its ticks once, finds each
      chunk's ticks by binary search, adds its spans through
      a set of those held and checks the job's interrupt at each moved block; `NotReadSeries` and the per-second
      timeline's labels (`timeline::stored_labels`, through `advice_reads::SpanUnion`) find a span in a set or by
      binary search. So a read gives at most its corrupt rows plus 5,120 spans, each cause at most about 1 KB. What
      an evaluation holds across its reads is bounded too (item 616, 2026-12-28, BC-3769, BC-3770, BC-3771): the
      readers keep the spans they did not read in `advice_reads::NotReadSeries` holders, 16 kept until the rules run
      (the memory reader's 5 series over 8 UTC days, the SoC voltage's 31 days per series, the 3 holders of the disks
      and the 3 of the drive health with one read per disk series, the network's 2 reads per interface and one more,
      the power settings, the wired links, the free space, the drive writes, and the CPU telemetry's 3), one per drive
      (at most `advice_drive::DRIVES_MAX`, 64) during the drive-writes read with its up to 180 write-day reads, and
      one per session at a time in the VRAM history (one read per GPU series), and in `workload_cmd::telemetry_read`
      one for H1-01's RAM need (`memory_need`: `mem.commit`, `mem.total` and `mem.available` over each UTC day of its
      window), one per AI session at a time (`ai_vram_peak`: one read per GPU series), one per NVMe episode at a time
      (`nvme_throttle`) and one for the NVMe temperature peaks (`nvme_temp_peaks`: one read per episode and drive
      series). Their reads add up: the memory holder's 40 reads alone could hold about 205,000 spans, each twice with
      its own copy of a cause. A holder now keeps each series' extents once (a set) and the cause of its first span,
      which is all its readers use (the seconds, the first cause, whether a window meets a span), and at most 4,096
      extents in all (`advice_reads::MAX_HELD_SPANS`), or one per series when it holds more series, plus the one being
      added. An extent that finds the holder full first halves the extents of the series that holds the most, the one
      that filled it: its overlapping or touching extents are merged, then the smallest gaps between neighbouring
      extents. A merged gap's seconds were read: they are recorded and left out of the series' seconds, so a series
      still counts the seconds of its spans and keeps its own cause; a window that meets only a merged gap reads as
      meeting a span (the SoC voltage's recent peak is then unknown, as next to a span). Three residuals remain past the
      bound: a span added later inside a merged gap is taken as counted already; the Inputs line's union of every series
      leaves a merged gap out also where another series' span covers it (never fewer seconds than the series with the
      most, never more than the union of the extents); and a holder absorbed into another (a drive's into the holder of
      every drive, `advice_drive`) adds its merged gaps only down to the larger of the two series' counts, so the series
      counts between that count and the union of its extents (item 644, 2026-12-29, BC-3770: two identical holders past
      the bound gave 16,760 s for 27,000 s of spans, a third 6,520 s and a fourth 0 s, which the rules read as a read
      error; tests `eval_spans_tests::absorbing_two_identical_holders_past_the_bound_keeps_the_seconds_of_their_spans`
      and `absorbing_four_identical_holders_past_the_bound_reads_as_no_read_error`). A series that holds an extent
      counts at least 1 s. A holder finds a series by a map of its metric and entity and the series that holds the most
      extents by an ordered set of the series' extent counts, so an add costs a few steps whatever the number of series
      (item 638, 2026-12-29, BC-3770: each add scanned every series twice, 595,853,646 visits for 40,000 extents of
      20,000 crafted series, 375,899 units now; test
      `eval_spans_tests::the_work_of_many_adds_with_many_series_stays_a_few_units_per_extent`, which counts the work
      through accessors that count every series, index entry and set entry they visit, so a scan brought back fails
      it).
      So an evaluation holds at most 85 holders of 4,096 extents, or one per series, 16 bytes each
      plus the set's nodes; a span's cause is shared (`Arc<str>`) by the spans of one row of a read and by every copy of
      a span; and the readers that gathered the spans of many reads before adding them (the RAM's days, a drive's reads,
      the VRAM history's GPUs, and H1-01's days, an AI session's GPUs and an NVMe episode's drives) add each read's
      spans to a holder as they read. Outside the holders, the two
      readers of the CPU series keep no list of spans either (item 637, 2026-12-29, BC-3771): the cross scan's clock
      read of a block (`workload_cmd::ClockSeries::read`, its 4 h 15 min range) stops at the first series whose read
      gives a span, whose cause names the block's clock read error, so it holds at most one read's spans; and
      `workload_cmd::cool_start_clock` checks each read's spans against the day's runs as the read returns them and
      keeps one cause per run (`RunCauses`: at most `COOL_STARTS_MAX`, 100, each shared with its span), the cause a run
      left out is named by. Before, both kept the spans of every CPU series read (a day's, or the block's) in a list,
      and the catalogue gives the number of CPU series without a cap: 10,000 series with 1,024 moved rows each made
      about 11.4 GB of spans before the 60 s deadline (computed, finding spans-1 of the security review of items 625,
      608, 592, 616 and 617). The cross scan's label read of a block (`timeline::stored_labels`, the same 4 h 15 min
      range) holds at most `timeline::LABEL_SPANS_MAX` (16,384) spans plus those of the read in hand: a read that would
      take it past the bound ends it with an error, and the block's hours count as unreadable (review 637-robustness-1:
      before, it held a read's bound per label series read, and the catalogue sets that number without a cap, one
      `label.clock.reference` series per CPU package entity). The clock reads keep the series of the lowest
      `workload_cmd::CLOCK_PACKAGES_MAX` (16) CPU package numbers, so the cross scan's per-second readings hold at most
      16 packages a second (review 637-robustness-2: 15,300 s times 10,000 packages made about 153 million entries,
      computed), and check the job's interrupt at each series read. Residual: the label points of a range are held one
      per sample a series read returns, so their number follows the samples the store holds in the range, never a moved
      row multiplied by the series. Outside the evaluation, Compare's means (`compare_cmd::mean_of`, every temperature
      and power series of a unit over its 4 h pieces) and `doctor`'s self-cost (6 reads) add each read's spans to a
      holder; `timeline::stored_labels` keeps the same bound for a Compare piece and a timeline or Explain request,
      whose callers use each span's block, cause and kind. Tests of item 637:
      `span_lists_tests::the_cross_scans_clock_read_stops_at_the_first_series_whose_read_gives_a_span` (1 read of 300
      CPU series with 64 moved rows, 300 before), `the_cross_scans_label_read_stops_past_its_bound_of_spans` (257 reads
      of 300 label series with 64 moved rows each, 300 reads and 19,200 spans before),
      `under_its_bound_the_label_read_returns_every_span`, `the_clock_reads_keep_the_series_of_the_lowest_packages` (16
      of 300 packages), `the_cool_start_clock_holds_one_cause_per_run_whatever_the_reads_give` (100 causes for 1,000
      reads of 1,024 spans), `the_cool_start_clock_holds_one_cause_per_run_of_its_reads_spans` (10 causes held through
      `cool_start_clock` for the 1,280 spans its reads gave, 24,000 without the package bound),
      `each_run_keeps_the_cause_the_days_list_gave_it`,
      `the_cool_start_clock_of_many_cpu_series_leaves_out_each_run_a_span_meets` and
      `compare_cmd::tests::compare_means_hold_their_not_read_spans_within_the_bound`. Tests:
      `eval_spans_tests::the_spans_an_evaluation_reader_holds_across_its_reads_stop_at_their_bound` (6,000 spans of
      30 day reads held within the bound, all 6,000 held before),
      `past_the_bound_an_evaluation_reader_counts_the_seconds_of_its_spans` (their 30,000 s, where the series left out
      whole from its first span to its last counted 2,585,205 s),
      `a_full_holder_makes_room_in_the_series_that_filled_it` (a series of two spans keeps its 10 s and its cause,
      where it was named "more than 4096 stretches" and counted 1,000,005 s),
      `past_the_bound_a_holder_keeps_the_seconds_and_the_windows_of_its_spans`,
      `a_holder_of_more_series_than_its_bound_keeps_about_one_extent_each` and `absorbed_holders_stay_within_the_bound`.
      The
      per-second timeline's left-out seconds (`timeline::StoredRead::left_out`, item 625, BC-3710) give the union of
      the spans' pieces: the spans are taken in groups that share their ticks (past-bound spans first, then the spans
      holding skipped ticks and the spans of each block), each group cut once over each second of its spans, each
      piece filling only the seconds not left out yet; past 16,384 pieces the rest of each span is left out whole (at
      most 32,769 pieces plus two per span), the job's interrupt is checked at each group and span, and one block's
      ticks are held at a time; a past-bound span is left out whole even where the read gave ticks in it or a shorter
      span starts with it. Before, each span was cut into its own stretches,
      cause copied into each: 1,024 overlapping spans over six hours of ticks 2 s apart gave about 11 million pieces
      per label series read, which aborted the service at the failed allocation (test
      `moved_runs_tests::overlapping_spans_leave_out_the_stretches_of_their_union_once`). Before item 609,
      a sealed label block of 2^20 ticks a microsecond apart whose chunk alternated a value and none, named by one
      quarantine row with a reason of 1 MiB, gave about 524,288 spans (about 1.4e11 comparisons, about 512 GiB of
      causes), and 100,000 copies of one quarantine row computed the block's spans 100,000 times at each request
      (tests `moved_runs_tests`).
  - Label rollups: the daily job's rollups leave out the seconds of a block of `label.state`, `label.workload`,
    `label.tags` or a `label.role.*` that does not decode or was moved to quarantine
    (`label_rollup::write_day_if_whole`, `leaves_seconds_out`; BC-3491), where they wrote them as seconds without its
    series (a `label.tags` block: seconds without a tag); a block of `label.confidence` or `label.version` leaves only
    its value out. The rollups computed before the job leave out the quarantined rows' seconds the same way
    ([storage.md](storage.md) §10).
  - Cross scan (BC-3492): it finds its hours in those rollups, so it also takes the hours whose seconds the rollups
    left out for a quarantined block (`workload_cmd::quarantined_label_hours`: the hours holding ticks of such a
    block whose part of the hour holds no second in the rollups; a block moved after its day's rollups were written
    left them whole, and the scan finds its hours there). An hour of a series the scan reads is counted as unreadable
    and names the block without a read; an hour left out for a role the scan does not read (a GPU's, a disk's) is
    read from the labels, within the scan's bound of 48 hours in all, the newest first, and counted as unreadable
    beyond it (`workload_cmd::left_out_hours`; their seconds are in no rollup, so the minute buckets cannot stand in).
  - GAME seconds (review 529-robustness-1): a block of their series whose samples are unknown, where it decides a
    GAME second (any block of `label.workload`; a block of the state, tags, headroom, refresh rate, display index or
    power source that holds a GAME second), leaves that UTC day's GAME seconds out, and the other days' count; the
    Inputs paragraph names the days and the first block ("GAME seconds (...): N days left out, a block of their labels
    or readings did not read (...)"). From item 514 to item 529 such a block made the GAME seconds of the whole window
    a read error, which lasted for as long as a quarantined block stayed in the 30-day window.
  - D4's labels and the game list (item 575, BC-3494): a `label.workload` block over a high-commit second leaves out
    the labels of its UTC day's high seconds only (§3 D4), and a process block of a misplaced game's slice leaves out
    that slice only (§12.1 GAME.cpu1t); each is named in the Inputs paragraph. Before, each was a read error of the
    whole input (D4's labels over 7 days, the game list over its 20 h), for as long as a quarantined block stayed in
    it.
  - Measured on the seeded store of `advice_reads_tests`, the second day's 00:00 chunk of one label series spoiled
    before a real daily job (test profile): `label.tags`: before item 529, no hour unreadable, no error, and that
    block's 7,130 rolled-up seconds held 0 thermal-limit seconds (1,467 intact); after, the scan's 22 hours with its 2
    hours unreadable and the block named, its seconds left out of the rollups (the day's thermal-limit seconds read
    4,974 against 6,441 intact: the block's 1,467 are unknown). `label.confidence`: the rollups keep the block's 7,130
    seconds and 1,467 thermal-limit seconds, and the scan equals the intact store's (it lost 2 of the 22 hours,
    unnamed, while every input left the block out). `label.role.gpu`: the rollups leave the block out, and the scan,
    reading its 2 hours from the labels, equals the intact store's.
  - Limits: a row moved before schema v3 keeps no series, and its block still reads as samples without a value. The
    recompute (the relabel's replay, Explain's recomputed labels) reads a chunk moved since v3 as unknown too (item
    528's second part), and so does Explain's stored record. A block damaged after its day was processed stays stored
    and is read as unknown.
- The other readers of a raw series (item 530, 2026-12-21, BC-977, BC-3404): each takes the seconds of a block that
  does not decode as unknown, leaves out what they would decide and names them, in the Inputs line of its input
  ("; N s not read, left out (series: the block of ... does not decode (...))") or its own output, and the day-0 rules
  read the series concerned from `Telemetry::not_read` (one `NotRead` per series: its metric, the disk model or `mem`,
  `sys`, `cpu/pkg0`, the seconds and the first block). A rule states no absence from such a series, and keeps what
  the readings read show:
  - D4 (`advice_cmd::memory_with`): a block of `mem.commit` or `mem.commit.limit` leaves its seconds out, so the
    typical peak, the high seconds and the recurrence are lower bounds: D4 concludes only what the readings read show
    (the advised item from two daily peaks or more at 90 % with the recurrence shown, a note saying that the size may
    be too small), and else nothing ("could not be read", each series named with its own time; before, "stayed below
    90 %" or "not often enough"). A block of `mem.total` after the newest reading of the RAM read leaves the RAM not
    known: D4 judges nothing against the RAM and sizes nothing, and keeps what the RAM does not decide (§3 D4). A
    block of `mem.available` leaves the RAM's shortage not known ("whether the RAM was short too is not known"), and
    one of `label.workload` over a high-commit second, in place or moved to quarantine, leaves out the labels of that
    UTC day's high seconds, named in the Inputs paragraph and counted in the labels' shares as "labels not read"
    (item 575, BC-3494; until then a read error of the labels of the whole window, I3). `mem.pagefile.usage` is named
    only.
  - D2 (`soc_voltage`): the samples are left out; a block in the last 24 h leaves the recent peak not known, so a
    peak above the limit is never "back within" it. The SoC voltage item and D2's note and speed step read the entry
    (review 530-correctness-1, §3 D2): a sustained excess read stays the Warning, and otherwise the item concludes
    nothing, never "a brief reading" or no item.
  - D6 (`disks`) and D16 (`drive_health`): a count with such a block is judged only by the rises its readings read
    show (D6 from two rises); a newest state reading that may be in such a block is not passed. D6 and D16 then name
    the disk or drive as not judged, never as one without errors or warnings, and the other drives keep their
    verdicts. D6 reads every kept reading: a block wholly before its 30 days with a reading read after it, before
    them, withholds no verdict (review 530-correctness-3, §3 D6). The entries keep the disk's model as the rules'
    inputs carry it (review 530-correctness-4: a model cut at 64 bytes or with an escaped character matched no disk).
  - D7 (`network`): traffic samples of an interface other than the one read with the most traffic may give it more:
    the primary link is not known, also when no traffic of any interface read. The signal of the interface taken as
    the primary one is read too, and its samples left out are named. D18 (`power_state`) and D14
    (`advice_cpu::power_limits`): a newest reading that may be in such a block is not passed, and both rules read the
    entry (§3 D14, D18; review 530-correctness-2, 530-tests-6): D14 concludes only the advice the limits read show,
    D18 says the reading could not be read. D19 (`wired_links`): an adapter whose newest link speed may be in such a
    block is not passed, and D19 says that whether its link fell back is not known, never that no link fell back or
    that no adapter had a link; a read error of the links is passed the same way (it read as no adapter with a link,
    NotApplicable, BC-3443).
  - D12 and D13 (`advice_cpu`): a second whose `label.state` did not read is no second in use, so it counts for no
    engine; one in which a series of an engine did not read is left out of that engine, whatever another series of
    the engine holds; the power source's seconds are on neither source. D12 then gives no "almost no work" advice (use
    the readings read show stays information), nor "not recorded yet"; D13 says that the laptop ran on battery most of
    the time only when the seconds not read cannot change it (§3 D12, D13).
  - H1-03's adapter peaks (`workload_cmd::ai_vram_peak`) and X.nvme's peaks (`nvme_temp_peaks`) leave the seconds out
    and name them; an NVMe episode whose `disk.throttle.time` did not read is not listed (`nvme_throttle`), so X.nvme
    counts it by its length as an episode whose counters were not read.
  - Compare's means (§12.4), `perfy-collector doctor`'s self-cost (`doctor::collector_values`: a latest value that
    may be in such a block is "-", and a line names the samples left out) and `perfy-collector query now` (a series
    whose newest block does not decode reads "not read (the block of ... does not decode)", not "no data"; review
    530-correctness-5).

  The inputs that have a line of their own name the samples left out in it ("; N s not read, left out (...)"); the
  others (the integrated GPU without use read, the power source, the AI sessions' GPU memory, the NVMe episodes) name
  them in one line, "samples not read, left out: power source over the last 7 days (4800 s on AC power and 14400 s on
  battery read): 86400 s (power.ac: the block of ... does not decode (...)); ...", so that they do not push the last of
  the reply's 16 Inputs lines (`perfy_wire::advice::MAX_INPUTS`: D16 to D19) out (review 530-tests-5).

  Before, each read the seconds of such a block as seconds without the series: D6 counted one rise where two were
  stored, D16 said that no drive reported a warning while the newest warning did not read, D19 said that no adapter
  other than Wi-Fi had a link, D12 advised giving back a reservation whose busy day did not read (tests
  `advice_points_tests`, on a seeded store with the chunk of each series spoiled in turn, of an AM5 desktop, an Intel
  desktop and an Intel hybrid laptop; the rules' own in `rules_tests`, `cpu_rules_tests`, `power_settings_tests`,
  `health_tests` and `wired_link_tests`). The quarantined blocks above are read the same way by these readers (item
  529).
- Reads that fail whole (item 558, BC-3443): an optional read of D11's fill levels and long writes (`advice_drive`),
  D12's and D14's CPU telemetry (`advice_cpu`), D15's System log, D16's drive health, D17's free space and D18's power
  state that ends in a read error passes the rules an empty input and names the error in the Inputs paragraph ("read
  error (...)"; review 558-correctness-1: a reader of the CPU telemetry that fails is named in the line of samples not
  read).
  The collector now passes the rules an entry of `Telemetry::not_read` for it as well
  (`advice_cmd::read_errors`, `NotRead::read_error`: no seconds, no entity, the error as its cause; D19's links did
  from item 530 on, `links_read_error`; a drive whose own history read failed gets an entry with its model,
  `DriveRead::error_entries`), with the metric `disk.health` (D16), `power.state` (D18), `disk.free` (D17),
  `disk.fill` and `disk.write.bytes` (D11), `gpu.util.3d` (D12), D14's four series and `system.log` (D15; review
  558-tests-2). The readers of the CPU telemetry fail each on its own: D12's entry is passed when the integrated GPU's
  read failed, D14's when the power limits' read failed (review 558-correctness-1). The rules then say that the
  readings could not be read, never that they are not stored, not recorded or that no recent reading exists: D16 "The
  drive health readings of the last 30 days could not be read, so the drives are not judged."; D18 as for a newest
  reading that could not be read (§3 D18); D11 and D17 as for readings that could not be read, with "(the read of the
  stored data failed)" in place of "(the stored data is damaged)"; D12 "some readings of their use could not be read";
  D14 "Readings of the processor's power-limit registers could not be read"; D15 "The System log events Perfy stored
  could not be read". D13's text for a power source not known stays as it was. Before, D16 said "No drive health
  readings of the last 30 days are stored.", D18 "The power plan, the power mode and Energy saver are not recorded.",
  D17 "was not recorded in the last 24 hours", D12 "their use is not recorded yet" and D14 "PawnIO ... recorded none, so
  this check is skipped" (not applicable). Tests: `a_read_error_of_the_drive_health_is_no_reading_that_is_not_stored`
  (`health_tests`), `a_read_error_of_the_power_state_is_no_reading_that_is_not_recorded` (`power_settings_tests`),
  `a_read_error_of_the_free_space_is_no_reading_that_is_not_recorded` (`system_volume_tests`),
  `a_read_error_of_the_fill_levels_is_no_fill_level_that_is_not_stored` (`ssd_tests`),
  `d12_and_d14_say_a_failed_read_could_not_be_read_not_that_nothing_is_recorded` (`cpu_rules_tests`),
  `a_read_that_failed_whole_is_named_to_the_rules` and
  `the_rules_say_that_the_readings_of_a_failed_read_could_not_be_read` (`advice_points_tests`),
  `a_store_error_on_one_drive_leaves_the_other_drives_their_days` (`advice_drive_tests`). Review 558-tests-1: the
  evaluation's wiring is tested through `evaluate`, each optional read failing in turn under the fault battery
  (`advice_cmd::injected`, test builds only): `each_optional_read_that_fails_reaches_its_rule_through_the_evaluation`
  (D12, D14, D15, D16, D18), `d11_and_d17_read_errors_reach_their_rules_through_the_evaluation` and
  `one_cpu_reader_that_fails_leaves_the_others_what_they_read`;
  `a_read_error_of_the_system_log_is_no_log_that_was_not_read_yet` (`crashes_tests`).
- The readers of envelopes (item 557, 2026-12-22, BC-977, BC-3443): `StoreView::query_series` returns the data of a
  stored row it could not decode as a gap and names the row in `QueryResult::corrupt` (a rollup row, whose span is its
  UTC day, or a sealed block read for a day without a rollup). Each reader takes those spans as not read
  (`advice_reads::query_known`, `unread_spans`), names them and passes them to the rules as item 530's readers do:
  D11's fill levels, latest level and long writes (§3 D11), D17's free space (§3 D17), D16's envelope before its 30
  days (§3 D16), H1-01's daily memory peaks (§12.2b: the day is left out), and `perfy-collector doctor`'s gap list
  ([sensors.md](sensors.md) §16: "not read" lines apart from the gaps, and a problem line). Before, each read those
  days or minutes as time without data: D11 advised a full drive with "no day at most 65 % full was recorded" while
  ten such days were stored, D17 said that the free space was not recorded, D16 said a count was "unchanged since the
  oldest reading Perfy keeps" while that reading was lower, H1-01 sized the need from the other days, and the doctor
  listed a gap ("no data") (tests `advice_drive_tests::d11_takes_*`, `d17_takes_*`, `advice_points_tests::h1_01_*`,
  `d16_says_nothing_unchanged_*`, `the_doctor_names_a_rollup_*`; the rules' own in `ssd_tests` and
  `system_volume_tests`). The H1-01 part joins the line of samples not read, and the others the lines of their
  inputs, so the reply keeps its 16 Inputs lines (BC-820). Review of item 557: D16 judges a count whose only spans not
  read precede its first reading read (`NotRead::oldest`) and reads its envelope before the window in a fixed number
  of queries (§3 D16); D11 takes each drive's own spans, so that two drives of one model are told apart (§3 D11); the
  doctor lists no sub-period piece of a gap beside a span ([sensors.md](sensors.md) §16). Item 584 (BC-977): a raw
  row moved to quarantine (item 529) gives these readers a span. Where the query read raw data (the raw tier, and on a
  rollup tier the days that start at or after the daily job's rollup mark, which the result names as
  `QueryResult::raw_from`, the start of the first such day, [storage.md](storage.md) §11; item 610: not the mark itself,
  which a damaged or edited store may hold off a midnight inside a day read from its rollup), such a row reads as a
  gap, so its block is not read, as the same row left undecodable in place. A rolled-up day reads its stored rollup: one
  written while the row decoded holds the block's samples, as for the row left in place, and the block gives no span;
  one written once the row no longer decoded (the daily job's rollup step meets such a row, then the job moves it) or
  after the move holds none of them, and the block is not read where every bucket of the rollup over it holds no sample.
  There the moved row differs from the row left in place, which reads as a gap because the query reads no raw row of a
  rolled-up day: the block's seconds are unknown, not time without data, and the row left in place over such a rollup
  lasts only until the same daily job moves it (review 584-tests-2). A moved block over a day whose rollup does not
  decode adds no second span to the day's (review 584-tests-1). Residual: a block whose samples were all unusable, moved
  after its day's rollup was written, reads as not read there, where the row left in place reads as a gap. Before, a
  moved raw row read as time without data where the query read raw data, and H1-01 sized the need without its seconds
  (tests `advice_points_tests::the_doctor_reads_a_quarantined_chunk_on_the_raw_tier_as_not_read`,
  `h1_01_reads_a_*`). A rollup row moved to quarantine still reads as a gap on every tier, since it keeps no series
  ([storage.md](storage.md) §4). Each reader leaves out what its spans cover; H1-01 leaves out the UTC day of a span
  and sizes the RAM need from the other days, naming the days in the Inputs paragraph, and sizes none when every day
  with memory data, or every day of 60 minutes or more of it, is left out (item 611, BC-3494, §12.2b; the need may
  be understated when the peak fell on a day left out). From item 610 to item 611, one span anywhere in its 30 days
  withheld the need for the whole window, so one moved `mem.commit` block, `mem.total` or `mem.available` block of a
  day with `mem.commit` minutes, or ticks row of the memory group, that read as not read withheld it until the block
  left the window or the history retention deleted its quarantine row.
- Change history (item 100, 2026-12-21; N4-DSR-D-02 of
  [the delta review D](../security/audits/N4-review-2026-11-01-delta.md)): D3's change evidence and the stability
  watch pair the devices just before and just after change times (§4, §5), over up to the store's cap of 50 000
  change events. Each change time's device lists are built once, from those of the time read before it, where only a
  device with a change in between is read again (`advice::devices::Family::newest_first`); D3 pairs each time of a
  change of the Resizable BAR state once for every GPU (`Family::changes_by_device`), where it built and paired the
  lists at each such change again for each discrete GPU; the watch looks at a module that kept its index only at a
  time with a change that starts it. Memory: one device per index, and a few words per change event. The results are
  those of the former reading (differential tests against it on random histories, `devices_tests`, `watch_tests`).
  At the cap with 16 devices of one model, D3 took 17.6 to 21.5 s and the watch 2.9 to 3.7 s before, 0.10 to 0.17 s
  each after, in a release build ([overhead.md](../dev/overhead.md) §8.8). Not done: N4-DSR-D-03 of the same review, a
  stored history with one device index per change event, so that a reader follows a device without pairing. The
  store's writer (`perfy_store::inventory::record_with`) would pair the devices of the previous and the new snapshot
  when it writes their change events, with the pairing of `advice::devices` moved to `perfy-model` (`perfy-store`
  does not depend on `perfy-analyze`); the `InventoryChange` payload would gain a field (a flag bit and the index),
  which a collector of an earlier version reads as an undecodable row and leaves out; the events already stored
  (kept without limit, 400 days read) would keep the pairing above, or a migration would fill their indices from the
  stored snapshots; and the change to what the service writes would need a diff review before it runs as a service
  (AGENTS.md section 6). It would save at most the pairing that is left: 0.10 to 0.17 s for each of the two checks at
  the cap with 16 devices, release.
- `Advice` without a time answers at once from the kept result; its `at` is when it was computed, which the window
  shows as the result's age. It is refused with "the advice is being prepared; retry later"
  (`perfy_wire::ui::ADVICE_PREPARING`, a busy refusal) and starts an evaluation before the first result, and for
  the first request after a pause (no client present) that finds the result out of date and either more than 10
  minutes old or behind a configuration change, until that evaluation ended: a reader thus still gets a result
  that is at most 10 minutes old or whose inputs did not change, and that holds every configuration change.
  Exception: while the back-off of a failed evaluation holds the next one (up to 60 minutes), such a request is
  answered from the kept result, which is older than that rule allows, instead of being refused until the retry.
  When the evaluations so far failed, the refusal carries their error and the minutes until the retry.
  `Advice` with a time is evaluated by the same worker
  (ADVICE-PARTS; on the query pool it timed out on a large store): each time goes in a slot of its own (TIMED-SLOT, at
  most 4; with all four waiting, running or holding an answer not yet read, a request for a fifth time is refused
  as being prepared without a slot, and its next request tries again), evaluated one at a time in the order
  asked with the same 60 s deadline, a due evaluation of the kept result between two of them; the request is
  refused as being prepared until its result is ready, then answered from it, or from its refusal when it failed
  (not evaluated again at every retry), for 10 s after it ended; a later request evaluates it again. A time within 5
  minutes of the service's now (the Refresh button, LC-06) has a slot of its own shared by every reader (N3L-F03): a
  request while that evaluation waits or runs joins it, a request within 10 s after it ended gets its result, whatever
  time within the 5 minutes it carries, so these evaluations start at least 10 s apart and a request for another time
  never replaces a Refresh. Without a worker both run on the query pool. The console host's `query advice` computes
  directly. `perfy report` waits up to 150 s for the result (with `--at`, the evaluation for that time may follow one
  already running).
- `AdviceStatus` shows the worker's evaluations of the kept result; the evaluations for a given time are counted and
  logged, and the running ones are counted, so one kind never clears the other's "running" (ADVICE-PARTS).
- Each evaluation's parts are timed (`advice_timing`): one service-log line per evaluation, and the last one in
  the protocol 5 `AdviceStatus` reply (Perfy health card, `perfy-collector client diagnostics`). Measured times:
  [overhead.md](../dev/overhead.md).

### 12.6 Report and Markdown sanitising (M7b.7)
- `perfy report [--out <file>] [--no-redact] [--at <utc>]` (`perfy::cli::report`): the client asks the collector
for `Advice` and `Status` and writes the Markdown in its own context, to standard output or to a new file
(`perfy_win::outfile::write_new`: an existing file, a link or a network path is refused). Layout: title,
summary (items to act on, the first one, the workloads with data), as-of line with the data window, header
(generation time UTC, Perfy and classifier versions, inventory time, coverage, redaction state, order), then the items
in the groups of the Advice page ("To act on", "For information", "Early signals", "All good", "Not enough data",
"Declined"), one section per workload with data (evidence, minimum or early signals with "no purchase is advised yet",
state and limiter shares, frame rates), a table of the window's changes, annotations and runs, and an appendix with the
inputs read and the sources' statuses. Numbers keep the collector's `.` decimal point (the injected `FormatProfile` of
report-style.md §4 is not applied: open item).
- Redaction (`perfy::cli::redact`, on by default): user-profile paths, e-mail addresses (the git author e-mail
  class), account SIDs (`S-1-` with at least four sub-authorities; well-known SIDs such as `S-1-5-18` stay), UUIDs and
  GUIDs, MAC addresses, interface aliases, and the user and computer names as whole words, each replaced by a
  placeholder naming its class. Image names (the programs the report advises on) are kept, and the header says so:
  "program names are kept, so read the report before you share it". `--no-redact` turns redaction off and the header
  says so. The window never writes or copies this report (ui.md §3.8.1); the report for a public issue is
  `perfy report --hardware`.
- `perfy_model::sanitize::markdown`: every string from data is defanged (`hxxp://`, `www[.]`, `[@]`) so that no
  GitHub autolink forms, escaped as by `sanitize::text`, then every Markdown special (`\` `` ` `` `*_[]()<>!#|~{}&$`)
  and, at the start of the text, a mark that opens a list or an underline (`-`, `+`, `=`, a list number's `.`) gets a
  backslash; bounded, escapes never split. Property test of 10^5 cases in the default tier and a `slow_`
  campaign of 10^6 cases.
- Tests (`crates/perfy/tests/report.rs`): a golden of the report of the documents of `tests/common/docs.rs`;
  redaction with fake identifiers of every class (none left; all kept with `--no-redact`); no link, image, HTML,
  emphasis or bidirectional character from data; an `os` end-to-end golden: a week of fixture builds and inference
  replayed by a console host (without a pipe, so that the store holds everything), then served by a second host
  with no source, and `perfy report` over the pipe (`tests/golden/report-replayed-week.md`, the version replaced
  by `<version>`). The `perfy` crate compares its goldens itself (no dev-dependency on `perfy-testkit`, so
  `Cargo.lock` is unchanged); `PERFY_BLESS=1` rewrites them.

### 12.7 Writing rules for item texts (bug hunt 2026-10-13, H1-13, H1-14; requested 2026-10-14)

Every item text a user reads (title, summary, data period, steps, purchase, ceiling and notes; `user_texts` of
`TelemetryItem` and of the day-0 `Item`) follows four rules, in this order:

- (a) What was measured, with its denominator: "in 32 % of 9.8 h of gaming over 6 days", "3 times", "for 3 min
  while compiling" (`words::pct`, `words::time_of`, `words::duration`, `words::count`). Shares are whole percents
  from 10 %, one decimal below, the form chosen after rounding ("10 %", not "10.0 %"; "over 99 %" for a share that
  rounds to 100 % without being all of the time; "an unknown share" for one that is not finite); durations round to
  whole minutes, the hour form chosen after rounding (T5-19, T5-20, BC-3120). A span of one day names the day once,
  "on 2026-11-22", not "from 2026-11-22 to 2026-11-22" (`date::days_text`, the System log's span in D4 and D15, which a
  new installation of Windows or a cleared log makes one day; item 623, R-B-24), and its events carry no date of their
  own.
- (b) Why it limits the user, in one clause after a colon: "the game waited for its main thread while the other
  cores had time to spare".
- (c) What to expect from the fix as a range or a bound in user terms, never a formula: "at most about 82 % more
  frames per second (1.82 ×)" (`words::gain`; "no measurable gain in frames per second" for a bound under 0.5 %,
  T5-21; no text for a ratio that is not finite, and the caller then leaves the ceiling out, item 387), "the model needs
  about 22.9 GiB, its typical session peak of 19.9 GiB plus 15 %". A figure states its kind (REL-F04, 2026-11-22): an
  upper bound (true by construction), an estimate, or a value measured on this PC ("at most about 11 % more tokens per
  second (1.11 ×), an upper bound: ...", "an estimate from the memory's theoretical speed"); the workload property test
  asserts it of every ceiling with a share, a ratio or a token rate. Item 410 (BC-3148): the setup checks too (D2,
  D9, D11, D12, D19); the `advice` golden helper and property test assert it of every day-0 ceiling.
- (d) How sure Perfy is and why, as the summary's last sentence: `words::certainty` for workload items (below the
  evidence minimum, an inferred limit, or the classifier's confidence in the seconds; `words::NOT_RECURRED` for an
  item whose workload met its minimum but whose finding did not recur, T5-01; `words::CAPPED` for one rated fairly
  sure at most by a cap that is no inference while its readings were clear, T5-22, or `words::capped` with the cap's
  own reason where the rule knows it, item 387: "the power limit it compared with is the card model's typical value,
  not the graphics driver's reading", "in VR it does not read the headset's own frame timing"), the item's own reason
  for the cross-workload items ("Confidence high: 3 days with at least 10 min at the limit"), and for the setup checks
  (#42) "Confidence <class>: <reason>." from the rule's `Item::why` (what the conclusion was read from, and the
  reason of a Medium: "Confidence high: read from the Windows settings.", "Confidence medium: the BAR size is read
  from the card's resources, but the discrete GPU is told apart by its memory size."). `evaluate_with` appends it
  to every concluded item (a confidence and a state other than insufficient evidence, `Item::concludes`), passed
  and not-applicable checks included; the rules that wrote the sentence themselves (D5's scope, D11, D12 to D14)
  give their reason as `why`, so their texts are unchanged and one code path writes every sentence.
  `Advice::without_certainty` names a concluded item without a reason; the `advice` golden tests assert it is
  empty on every fixture.

- (e) What was observed (432, BC-3236, "a verdict states a window it did not observe"): a summary or an evidence line
  that says nothing happened ("never weak", "no error count rose", "no game ran", "only on 1 day so far") names the
  time that was observed (the labelled seconds and days, the span of the readings, the days with a fill reading), not
  the window that was read or the nominal one. When the observed time is under what the claim needs, the item is
  insufficient evidence ("Not enough data"), says what already holds, and names the missing time as "waiting for data:
  <observed> (at least <needed>)" (`words::waiting_for_data`), as D4 does for its memory data ("75 s of memory data (at
  least 3600 s)"). The minimums, each with its reason in the rule's code comment:

  | Rule | Claim | Minimum observed |
  |---|---|---|
  | D4 | no commit pressure | 3,600 s of memory data |
  | D7 | the link was never weak, or not weak often enough | 3,600 s of labelled use |
  | D11 | a fill is a one-off | 7 days with a fill reading |
  | D12 | the integrated graphics are unused | 3,600 s of active time |
  | D13 | no game ran; the laptop ran on battery most of the time | 3,600 s of labelled use; 3,600 s of power source |
  | D16 | no error count rose | 86,400 s between the first and the last reading of each count |

Never in these texts: classifier states and resource codes (`CPU_1T`, `CAPPED`, `ON`), workload codes (`GAME
seconds`), tag names (`stutter_disk`), rule and plan ids (`D4`, `GAME.vram`, `M7b`, `DD3`), the planning marker
[P], formulas (`=`, `1 / (1 − H)`, `16 B × 6000 MT/s`), design-document references (`advisor.md §6.2`) and
inventory key templates (`gpu.<i>.kind`). Another item is named by its title ("see Memory profile"). File names
(`fix-path-acl.ps1`, `MsMpEng.exe`) and settings names the user types (`keep_alive`, `q8_0`; since item 387 Ollama's
`num_ctx`, `num_gpu`, `num_thread`, `OLLAMA_FLASH_ATTENTION`, `OLLAMA_KV_CACHE_TYPE` and the ffmpeg encoders
`h264_amf`, `h264_nvenc`, `h264_qsv`) are allowed, and since item 410 (TC-N2, BC-3170) the consoles and Control
Panel applets the user types (`services.msc`, `ncpa.cpl`) and a setting name that ends in x before a bracket ("Intel
VT-x (Intel)", TC-N1: the formula marker "x (" counts an x that stands alone, as in "1.25 x (P − R)"). The
evidence, missing-input and source lists are the technical detail and keep series names and keys.

`words::problems` finds the forbidden forms; `WorkloadAdvice::wording_problems` and `Advice::wording_problems`
apply it to every item text. The `workload_advice` and `advice` golden tests, the unit test
`generated_item_texts_carry_no_codes_formulas_or_markers` and the collector's replayed week assert that they are
empty; since #80 the workload property test asserts it on random summaries too. The power-limit items
(`GAME.gpupower`, `VR.gpupower`, #80) name the setting and give no value to type, so they pass `words::problems`
without an exception (reviewed 2026-11-01: `words.rs` unchanged); the check still refuses "Raise the power limit
slider to +10 %." and "Set the power limit to 330 W." (`workload_gpu::tests`).

An item that is advised (or alerting) offers something to do (ADVICE-ACTION, reported 2026-10-15): at least one
free step, a purchase, or an item whose steps come first. An item that has none is an observation: `evaluate` shows
it as information (`ok`) with its finding kept and the note `NO_STEP_NOTE`, and it is not counted in "To act on" nor
in the badge. An alert is never lowered (N3L-F06): an alert without a step is a rule bug and stays an alert.
`Advice::without_step` and `WorkloadAdvice::without_step` list what is left, advised items and alerts (always
empty); the `golden` helpers of the `advice` and `workload_advice` tests assert it on every fixture, so a rule that
ends advised without a step shows as a note in its golden, and one that raises an alert without a step fails the
test. D2 and D3 wait for D1 (`after`) only when D1 is still advised after this rule.
