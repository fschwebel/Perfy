# CPU support: Ryzen without V-Cache, single-CCD X3D, APUs and Intel

Perfy's CPU code, labels and advice assume the development PC's processor (two CCDs, V-Cache on CCD0, AMD power and
temperature sources). This design extends them to every Ryzen desktop family and to Intel Core 12th-14th generation
and Core Ultra 200S: topology groups from CPU sets (P-cores, E-core clusters, CCDs), Intel temperatures, throttle
reasons and power limits read through PawnIO IntelMSR (`read_msr` only), family-aware tags and advice, and a test plan
built on synthetic layouts and a fake IntelMSR module.

Status: design of 2026-10-15, built (PROGRESS.md #59, #60): topology groups, labels, classifier, advice and the
IntelMSR lane. The IntelMSR module has no pin yet, so no release loads it (CP.2 gate). Decisions CS-D1 to CS-D8
(§10) were built as recommended and are not confirmed; checked against the code 2026-12-31 (0.3.485)

## 1. Scope, sources and constraints

- In scope: AMD Ryzen desktop Zen 2 to Zen 5 (with and without V-Cache, with one or two CCDs, APUs); Intel desktop
  Core 12th, 13th and 14th generation (Alder Lake, Raptor Lake), Core Ultra 200S (Arrow Lake), parts without E-cores
  (i5-12400 class). Servers are in scope since 2026-11-09 (§1.1), common Intel laptop processors since 2026-11-11
  (§1.2). Other laptops, Meteor Lake and Lunar Lake (low-power E-cores on another tile) and HEDT are out of scope;
  the grouping rule of §5.1 handles them without special cases, unverified.
- Sources, all used offline (no network access on 2026-10-15):
  - Repository documents at commit `bee42283`: [compatibility.md](compatibility.md) (§3.2, C-D1 to C-D8, layers
    L0-L3), [sensors.md](sensors.md) (§3, §10), [analytics.md](analytics.md) (§3, §6), [advisor.md](advisor.md) (§3,
    §6.2, §12.7), [metrics.md](metrics.md) (§1), `crates/perfy/src/ui/cpu_view.rs`,
    `crates/perfy-broker/src/broker/pawnio_calls.rs`, `crates/perfy-collect/src/providers/cpu.rs`,
    `crates/perfy-analyze/src/{tags,mapper,inventory}.rs`, `crates/perfy-analyze/src/advice/rules.rs`.
  - Intel 64 and IA-32 Architectures Software Developer's Manual, volume 3B (thermal and power management) and volume
    4 (model-specific registers), from knowledge; the bit positions below were not re-read at the source tonight and
    each row that matters is marked *(unverified)* where the manual differs per model.
  - AMD and Intel product specifications (cores, caches, TDP, PPT, TjMax), from knowledge, marked *(unverified)*; the
    facts table of §7.5 records them with "offline knowledge, 2026-10-15" until a facts refresh checks them at the
    vendor pages.
  - Linux `k10temp` and `arch/x86/include/asm/intel-family.h` for register offsets and model numbers, as facts only
    (no code or table translated; DEC-04), recalled and marked *(unverified)*.
  - Microsoft Learn: `SYSTEM_CPU_SET_INFORMATION` (EfficiencyClass, LastLevelCacheIndex), `PROCESSOR_RELATIONSHIP`,
    Quality of Service levels for threads (EcoQoS, foreground), Game Mode; from knowledge *(unverified wording)*.
- Constraints (AGENTS.md §6, §7, §15): no hardware purchase (C-D6 testers first); read-only hardware access through
  the compile-time allow-list (DEC-107); Perfy never writes an MSR and never calls a module's write function; no new
  privileged code runs elevated or as a service before a diff security review and its gate; no IntelMSR read has
  run on hardware (the module is not pinned); every new source reports Supported, Not supported (reason) or Untested
  (L1) and its failure leaves every other source working.

### 1.1 Server processors

Decided 2026-11-09 (PROGRESS.md next step 59): server CPUs are in scope, starting with the Xeon
Platinum 8259CL of the AWS g4dn machines of the T4 sessions (#170: Windows Server 2025 in a virtual machine with 4 of
the processor's 48 logical processors).

- Facts table (§7.5): a server row is found like a desktop one; its socket says it is a server part
  (`Socket::server`). It gives the TDP only (`Power::Server`: no maximum turbo power, PPT or default profile, so D14
  and X.power compare no limit with it), no TjMax (Intel's pages give a case temperature for Xeon parts, so the
  classifier takes no thermal limit from the table, CS-F02), no integrated graphics, and its own provenance
  (`cpus::Provenance`), which the evidence lines and the facts line of Components (CPU, What Perfy reads) show. A Xeon's `F` suffix names
  another part, so a server row never matches the desktop `F` variant.
- Advice: BUILD.cpu names no purchase for a server processor and says that on a virtual machine the processor count
  is the machine's size; D14 does not apply (the board's Intel default profile is a desktop-board setting). The other
  rules need no server case: one core type gives D13 not applicable, no V-Cache gives D5 not applicable, no
  `ecore_misplaced` without E-cores.
- Xeon Platinum 8259CL figures, as of 2026-11-09: 24 cores, 48 threads, 2.5 GHz base (the name Windows reads), 3.5 GHz
  turbo, 35.75 MiB L3 (Linux `/proc/cpuinfo`: 36 608 KiB), TDP 210 W, LGA3647, Cascade Lake (CPUID family 6, model
  55h). Intel's product pages do not list this AWS part: cores and threads from AWS's instance specifications
  (g4dn.metal: 96 vCPUs, 48 cores, two processors) and PassMark's listing; the turbo clock from PassMark's listing. TDP: 210 W
  in PassMark's, HMC's and PC-Builds' databases and in reseller listings (UnixSurplus, eBay, AliExpress, Enterasource's
  title), none citing a source; 165 W in Newtown Spares' and Enterasource's specification tables; Intel's 24-core
  Cascade Lake parts give 165 W for the Platinum 8260 (2.4 GHz) and 205 W for the 8268 (2.9 GHz). 210 W is kept as the
  majority figure *(unverified; rechecked 2026-11-09)*. Clocks are not stored in the table.
- Two processors (TWO-SOCKET, #182, DEC-190): the CPU headline (Now's CPU card and the CPU tile) is the whole
  machine's load, the mean of every logical processor, with one line per processor under it ("Processor 1",
  "Processor 2"); each processor has its own limit and temperature rows, marked "(P1)", and its own scheduler column.
  Cores are numbered across the machine as the collector numbers them (§5.1 step 3: the core rank is global), and
  every group and core name carries the processor's mark ("All cores (P1)", "Core 24 (P2)"; hover "CPU 50 (P2 core
  26, thread 0)"); a package entity reads "Processor 2". Components adds the machine's "Cores"
  and "Logical processors" and name each processor's facts ("Cores, processor 2"). One processor reads as before.
  The classifier already read every logical processor of every package (CPU_ALL and CPU_1T on the machine's load,
  every group in `ccd_busy`, the logical-processor count of the machine; `mapper_tests`
  `two_processors_give_the_machine_wide_load`). Its package-level readings come from every package since #184
  and #193 (TWO-SOCKET-LIMITS, TWO-SOCKET-VALID, analytics.md §3.1): each package is judged against its own limits
  (Tctl, PPT, package power, PL1 and PL2, a limit taken as for one processor: plausible, else TjMax), the throttle
  bits are OR-ed, and the clock is the busiest package's (also in X.cooling's clock scan); a limit hit by the second
  processor only is classified, and one processor is classified as before. The broker still reads its MSR
  and SDK values on one package and stores them on `cpu/pkg0` (a second package's reading would be new privileged
  code); PDH and the Windows energy meter give every package. Advice: D5 and lesson 1.3 read package 0's L3
  facts, which is right for the single-socket V-Cache parts they concern; BUILD.cpu counts no cores. The power
  estimate adds every package's CPU power and takes the machine's load (#185, TWO-SOCKET-POWER, sensors.md §17; a
  package without a value is left out and named), and the Measurements navigator draws the machine's load (#186,
  TWO-SOCKET-NAV, weighted by logical processors).
- A virtual machine is not detected: the facts give the model's cores, not the machine's; the window shows the
  machine's own counts from Windows. D2's memory profile wording (XMP) is not adapted to server memory (registered
  modules have no XMP profile); not changed.

### 1.2 Laptop processors

A tester's report of 2026-11-11 (221c: a Core i5-8250U laptop) showed the facts line "not in Perfy's table of CPU
facts". The table now lists 29 common Intel laptop processors, each checked at its intel.com specification page on
2026-11-11 (`cpus::INTEL_MOBILE`; no figure from another source):

| Generation | Models | Cores, threads | L3 | Power figures Intel lists | Graphics |
|---|---|---|---|---|---|
| Kaby Lake R, 8th U | i3-8130U, i5-8250U, i5-8350U, i7-8550U, i7-8650U | 2C/4T (i3), 4C/8T | 4, 6 or 8 MiB | TDP 15 W, cTDP-down 10 W, cTDP-up 25 W (i3-8130U: no cTDP-up listed) | UHD Graphics 620 |
| Whiskey Lake, 8th U | i5-8265U, i5-8365U, i7-8565U, i7-8665U | 4C/8T | 6 or 8 MiB | TDP 15 W, cTDP 10 to 25 W | UHD Graphics for 8th generation processors |
| Comet Lake, 10th U | i5-10210U, i5-10310U, i7-10510U, i7-10610U | 4C/8T | 6 or 8 MiB | TDP 15 W, cTDP 10 to 25 W | UHD Graphics for 10th generation processors |
| Tiger Lake, 11th UP3 | i5-1135G7, i5-1145G7, i7-1165G7, i7-1185G7 | 4C/8T | 8 or 12 MiB | no TDP listed; cTDP-down 12 W, cTDP-up 28 W | Iris Xe, 80 or 96 EUs |
| Alder Lake, 12th U, P | i5-1235U, i5-1245U, i7-1255U, i7-1265U; i5-1240P, i7-1260P | 2P + 8E, 12T; 4P + 8E, 16T | 12 or 18 MiB | U: base power 15 W, maximum turbo power 55 W; P: 28 W, 64 W | Iris Xe eligible (UHD with single-channel memory), 80 or 96 EUs |
| Raptor Lake, 13th U, P | i5-1335U, i5-1345U, i7-1355U, i7-1365U; i5-1340P, i7-1360P | as Alder Lake | 12 or 18 MiB | as Alder Lake | as Alder Lake |

Every page lists a Tjunction of 100 °C. The i7-8550U's page names its code name "Kaby Lake", the other 8th
generation U pages "Kaby Lake R" (the same die); its row says so in its caveat. Not stored: clocks, memory speeds,
Minimum Assured Power (12th and 13th generation; the i5-1235U's page lists none, its "with IPU" SKU's page 12 W).

- Marker: a laptop row's socket is `Socket::Bga` ("BGA, soldered"; the packages are FCBGA1356, FCBGA1528,
  FCBGA1449 and FCBGA1744), so `CpuSpec::mobile` and `Socket::soldered` are true, its evidence line says "mobile",
  and it has no `F` variant and no larger processor on its socket. The 8th to 11th generation rows carry their
  TDP and configurable TDP in `Power::Server` (the TDP-class variant, so no rule compares a limit with them; the
  name predates the laptop rows and is kept because the `perfy` crate matches on it); the 12th and 13th generation
  rows carry Intel's processor base power and maximum turbo power in `Power::Intel`, without Tau or default profile.
  `intel_limit_bound_w` is `None` for every laptop row.
- Advice: the PC maker sets a laptop processor's power limits for the machine's cooling and power supply, often per
  performance mode, so D14 does not apply (it names the limits read, if any, and no desktop profile); X.power names
  the PC maker's limits and the performance mode instead of a BIOS limit up to Intel's figure; X.cooling names the
  air vents and fans instead of the cooler mounting, case airflow and a cooler purchase; X.vrm names the power
  adapter and the battery instead of the socket's voltage regulators; BUILD.cpu names no purchase (soldered); D12
  never advises turning the integrated graphics off (they usually draw the built-in screen); D1's flash step names
  VT-x only (no XMP, Re-Size BAR or fan curves). D1 applies no microcode group to a laptop row: Intel's 2024 fix
  concerns 13th and 14th generation desktop processors.
- Laptops outside the table (249 ADVICE-CONFIG, AR-07): the day-0 rules read one shared laptop test,
  `advice::rules::is_laptop` (`advice::chassis::is_laptop`: a lid, a system battery that is not a UPS, or a portable
  `system.chassis` form without lid and battery facts; the window's `ui::facts::laptop` is the same function), or a
  laptop row of the table. So an AMD laptop, or an Intel laptop part the table does not list, gets D1's laptop flash
  steps (keep it on AC power during the update; VT-x or SVM Mode only), D12 never advises turning its integrated
  graphics off, and D14 does not apply. D2 and D3 keep their step on a laptop and put first that the firmware may not
  offer the setting (check the maker's manual), at medium confidence. The workload rules X.power, X.cooling, X.vrm
  and BUILD.cpu read the same test (item 269, `workload_cpu::laptop`): they name the table's model when it lists the
  processor, else "the processor"; BUILD.cpu says the processor is part of the laptop's board; X.cooling's ceiling
  names the laptop's cooling (vents, fans, fan mode) instead of a cooler; on a non-Intel laptop X.power's note names
  the maker's power limits without PL1 and PL2.

## 2. Findings in the current code

Findings in the code of 2026-10-15 (commit `bee42283`; the line numbers are of that commit): assumptions that hold
on the development PC's processor and give wrong results elsewhere. All four are fixed, each by the track named.

### CS-F01 The 200 W PPT prior applies to every CPU (Major)

- Location: `crates/perfy-analyze/src/mapper.rs:605` sets `ppt_prior_w: 200.0` for every inventory;
  `crates/perfy-analyze/src/tags.rs:177` uses it as `P_cap` whenever the Ryzen Master SDK gives no PPT value.
- Impact: on an Intel i9-13900K (PL2 253 W *(unverified)*) every all-core second above 194 W sets
  `probable_power_limit` without any limit being reached; on a Ryzen 5 7600X (PPT 142 W *(unverified)*) or 9700X
  (88 W) the tag can never fire. Both give wrong Explain text and wrong cooling or power advice inputs.
- Fix: track A, CS-A6 (§6.1): no constant prior; `P_cap` from a measured limit (SDK PPT limit, MSR PL1/PL2), else the
  in-episode plateau rule.
- Regression test: `probable_power_limit_needs_a_measured_limit_or_a_plateau` (default tier). Bug class: a constant
  of the development machine used as a default for every machine (to add to `docs/dev/bug-classes.md`).

### CS-F02 Thermal limit falls back to 95 °C (Minor)

- Location: `tags.rs:196`, `DEFAULT_CHTC_C = 95.0`.
- Impact: the fallback is only used with a Tctl reading and no cHTC limit, so only AMD. A Ryzen 7 7800X3D (TjMax
  89 °C *(unverified)*) read through PawnIO without the SDK never reaches 93 °C and never gets the tag.
- Fix: track A, CS-A6: the limit comes from the SDK's cHTC, else the facts table's TjMax for the model (§7.5), else no
  thermal tag from temperature alone.

### CS-F03 Machine-specific texts in advice (Minor)

- Location: `advice/facts.rs:266-310` and the BUILD rule of advisor.md §6.2 (a text written for one processor, "is already the top
  Zen 5 part"), applied through the facts' CPU match.
- Impact: none on other CPUs while the facts match by model; the BUILD purchase step has no wording for other CPUs.
- Fix: track C, CS-C5: per-family purchase categories (§7.4).

### CS-F04 Topology groups are dies or L3 caches only (Major for Intel)

- Location: `crates/perfy-collect/src/providers/cpu.rs` `Layout::from_topology`.
- Impact: an Intel hybrid CPU has one die and one L3, so it becomes one "CCD": P-core and E-core load cannot be told
  apart, the window shows "CCD 0" on an Intel part, and a game on E-cores cannot be detected.
- Fix: track A, CS-A1 (§5.1).

## 3. Families and their specifics

### 3.1 Family table

Values are product specifications from knowledge *(unverified)*, except the 9950X3D row (advisor.md §6.4).

| Family | Examples | Cores and groups | L3 | Specifics that change Perfy's behaviour |
|---|---|---|---|---|
| Ryzen, one CCD, no V-Cache | 7600X, 7700X (Zen 4, family 19h model 61h); 9600X, 9700X (Zen 5, 1Ah 44h); 5600X, 5800X (Zen 3, 19h 21h); 3600 (Zen 2, 17h 71h) | 6 or 8 cores with SMT, one CCD (one die record) | 32 MiB (Zen 3-5), 32 MiB per CCD; Zen 2: 16 MiB per CCX, two CCX per CCD | one group; no parking question; Zen 4 boosts until Tctl reaches 95 °C by design *(AMD, 2022, unverified wording)*; 2-CU RDNA 2 iGPU on every Zen 4 and Zen 5 desktop part |
| Ryzen, two CCDs, no V-Cache | 7900X, 7950X, 9900X, 9950X | 12 or 16 cores, two dies | 32 MiB per CCD, symmetric | two groups; cross-CCD thread communication goes through the I/O die; no V-Cache driver; Windows places a game by CPPC preferred-core order *(likely)* |
| Ryzen X3D, one CCD | 5800X3D, 7800X3D, 9800X3D, 7600X3D | 6 or 8 cores, one die | 96 MiB on the only CCD | V-Cache on every core: no CCD preference, no parking, D5 does not apply; 7800X3D TjMax 89 °C, 9800X3D 95 °C *(unverified)* |
| Ryzen X3D, two CCDs, one V-Cache CCD | 7900X3D, 7950X3D, 9900X3D, 9950X3D | two dies, V-Cache on one | 96 + 32 MiB (128 MiB) | supported today (X3D-PLACEMENT, D5) |
| Ryzen X3D, V-Cache on every CCD | 9950X3D2 (advisor.md §6.4) | two dies | 96 + 96 MiB | symmetric L3: no V-Cache CCD for placement; the window marks both CCDs (§5.4) |
| Ryzen APU | 8600G (6 cores, Radeon 760M), 8700G (8 cores, 780M), Zen 4 Phoenix, family 19h model 75h *(unverified)*; 8500G (2 Zen 4 + 4 Zen 4c); 5600G, 5700G (Zen 3 Cezanne, 19h 50h) | monolithic, one die | 16 MiB | one group; iGPU takes a UMA frame buffer from RAM at boot and borrows shared memory at run time; no CCD temperature registers (Tctl only); PCIe lanes fewer than on the CCD parts *(unverified)* |
| Intel hybrid with HT | i5-13600K (6P + 8E), i7-13700K (8P + 8E), i9-13900K and 14900K (8P + 16E), i9-12900K (8P + 8E); Alder Lake family 6 model 97h, Raptor Lake B7h and BFh *(unverified)* | P-cores with Hyper-Threading, E-cores without, E-cores in clusters of 4 sharing one L2 (2 MiB Alder Lake, 4 MiB Raptor Lake) | one L3 for all cores (up to 36 MiB) | EfficiencyClass 1 for P-cores and 0 for E-cores (compatibility.md §3.2); Windows numbers P-core logical processors first *(likely)*; Thread Director; PL1, PL2, Tau; TjMax 100 °C; Thermal Velocity Boost on i9 (one or two bins lower above 70 °C, by design) *(unverified)*; 13th and 14th generation desktop instability fixed by microcode (Vmin shift, 2024) *(unverified revision numbers)* |
| Intel hybrid without HT | Core Ultra 9 285K (8P + 16E), Ultra 7 265K (8P + 12E), Ultra 5 245K (6P + 8E); Arrow Lake-S family 6 model C6h *(unverified)* | P-cores and E-cores, one logical processor each; E-core clusters of 4 with 4 MiB L2 | 36 MiB shared | no SMT anywhere; logical processor numbering may interleave P-cores and E-core clusters *(unverified)*, so grouping never uses numbering; TjMax 105 °C *(unverified)*; Arc iGPU (Xe-LPG, 4 Xe-cores) on non-F parts |
| Intel without E-cores | i5-12400, 12400F, i3-12100; i5-13400 C0 stepping is an Alder Lake die with E-cores *(unverified)* | 4 or 6 P-cores with HT; every EfficiencyClass 0 | 12-18 MiB | one group "Cores"; no E-core rule; UHD 730 iGPU on non-F parts |

### 3.2 AMD notes

- SMN layouts (AMDFamily17 module, families 17h-1Ah): Tctl at SMN 0x59800 on every family; CCD temperature
  registers at 0x59800 + offset + 4n with a valid bit 11 (`perfy_model::board::zen_thermal`). Offsets by family and
  model, as recalled from `k10temp` *(unverified; check against the source before the allow-list entry is added)*:

  | CPU | Family, models | CCD offset | Perfy today |
  |---|---|---|---|
  | Zen 2 desktop (Matisse), Threadripper 3000 | 17h 71h, 31h | 0x154 | Tctl only |
  | Zen 3 desktop (Vermeer) | 19h 21h | 0x154 | Tctl only |
  | Zen 4 desktop (Raphael) | 19h 61h | 0x308 | Tctl only |
  | Zen 5 desktop (Granite Ridge) | 1Ah 44h (40h-4Fh) | 0x308 | Tctl and CCDs |
  | APUs (Renoir, Cezanne, Phoenix) | 17h 60h, 19h 50h, 19h 74h-75h | none read | Tctl only (kept) |
  | Zen 1, Zen+ | 17h 00h-2Fh | none read | Tctl only; their Tctl carries a vendor offset (up to +20 °C on 1800X and 2700X) *(unverified)*: the series is named Tctl and no thermal tag uses it |

- Power: EMI channels are the same on every AMD family that uses `amdppm.sys` *(likely)*; the number of core channels
  equals the number of cores. RAPL package power is not PPT (sensors.md §3.3).
- Ryzen Master SDK (broker helper `rmsdk`): unchanged. Its PPT, TDC, EDC and cHTC fields give measured limits on every
  family the SDK supports *(SDK support list unverified)*.
- Zen 4 and Zen 5 non-X3D boost until a temperature, power or current limit is reached; a Tctl at 95 °C under full
  load is the design behaviour, not a fault. Advice speaks of the clock lost, never of "overheating" (§7.1).
- Precision Boost Overdrive (PBO) and Curve Optimizer are BIOS and Ryzen Master options. Perfy describes their effect
  as information and never gives values to set (§7.1).

### 3.3 Intel notes

- Hybrid topology (CPU sets): `EfficiencyClass` is relative: higher means more performance. On a hybrid part P-cores
  read 1 and E-cores 0; on a part with one core type every core reads 0 (compatibility.md §3.2). `LastLevelCacheIndex`
  is the same for every core of one die (one L3). E-core clusters are visible as the processors sharing one L2 cache
  record (`RelationCache`, level 2, unified).
- Windows 11 scheduling *(Microsoft Learn, from knowledge, unverified wording)*: the scheduler reads the Thread
  Director (hardware feedback interface) classes and the thread's quality of service. Threads of the foreground window
  and high-QoS threads prefer P-cores; EcoQoS, background and low-QoS threads prefer E-cores. Windows lowers the QoS
  of windows that are minimised or not visible, so a game behind another full-screen window (including Perfy's) can
  move to E-cores. Game Mode gives the game priority; Xbox Game Bar's "Remember this is a game" makes Windows treat a
  program as a game. The power plan and power mode change how much work goes to E-cores ("Best power efficiency" sends
  more *(likely)*); each efficiency class has its own core-parking settings in the plan *(likely)*.
- Power limits: PL1 (long-term, "processor base power" on 12th gen and later), PL2 (short-term, "maximum turbo power"),
  Tau (the time constant of the running average that PL1 limits). Boards often ship with PL1 = PL2 or with no
  effective limit (4095 W) *(unverified, common)*. Intel published a default settings profile per model for 13th and
  14th generation in 2024 *(unverified values: i9-13900K "Performance" PL1 = PL2 = 253 W)*.
- Temperatures: each core's digital thermal sensor reads degrees below the TCC activation temperature (TjMax); the
  package sensor reads the hottest point. TjMax: 100 °C on 12th-14th generation, 105 °C on Core Ultra 200S
  *(unverified)*. Thermal Velocity Boost (i9) removes one or two 100 MHz bins above 70 °C by design *(unverified)*:
  not throttling.
- Throttle reasons: the thermal status MSRs carry live status bits (thermal monitor active, PROCHOT asserted, power
  limitation, current limit) and sticky log bits; the log bits are cleared only by writing the MSR, which Perfy never
  does, so Perfy uses the live bits only. `MSR_CORE_PERF_LIMIT_REASONS` names the limit (PL1, PL2, thermal, PROCHOT,
  VR thermal, current) on client parts *(model-specific, unverified on 12th gen and later)*.
- iGPU: UHD 730/770 (Alder and Raptor Lake, non-F parts), Arc Xe-LPG (Core Ultra 200S non-F). Intel GPUs stay on L0
  (PDH, D3DKMT temperature) until C-D2 is revisited; their memory reservation comes from D3DKMT's dedicated segment.

## 4. Data per family

### 4.1 Without elevation (L0, collector)

| Source | AMD | Intel | Change |
|---|---|---|---|
| PDH `Processor Information` | per logical processor, per core, per group | same; `Processor Frequency` may report one nominal clock for both core types, so the E-cores' actual frequency may be wrong *(unverified; tester check T3)* | group aggregates follow the new groups (§5.1) |
| `GetSystemCpuSetInformation` | parked flags, EfficiencyClass 0, LastLevelCacheIndex per CCD | parked flags, EfficiencyClass per core, one LastLevelCacheIndex | the class is kept per core and per group (facts, §5.2) |
| `GetLogicalProcessorInformationEx` | dies, L3 per CCD | one die *(likely)*, L2 per E-core cluster, L3 shared | L2 records used for E-core clusters |
| EMI | `RAPL_Package0_PKG`, one `_CORE` channel per core | `RAPL_Package0_PKG`, `_PP0` (all cores), `_PP1` (iGPU) and `_DRAM` (tester check T1, 2026-11-11: a Core i5-8250U laptop); possibly `_PSYS`; no per-core channel | channels parsed by suffix; PP0 writes `cpu.power.cores` on the package (when no core channel exists); PP1 writes `cpu.power.graphics`; DRAM writes `cpu.power.dram` (item 221); unknown suffixes are listed in `doctor` and on the Hardware support card and not stored |
| PDH `% Performance Limit`, `Performance Limit Flags` | 100 and 0 in every sample here (SMU limits are invisible) | unknown *(tester check T4)* | recorded (§4.3) for Explain and tester reports only; no tag uses them until T4 |
| CPUID (user mode, `perfy_win::cpu::identity`) | vendor, family, model | same | new inventory keys `cpu.vendor`, `cpu.family`, `cpu.model`, `cpu.stepping` |

### 4.2 Through the broker (L3, PawnIO helper, SYSTEM)

AMD (AMDFamily17, unchanged module): the CCD offsets of §3.2 for Zen 2, Zen 3 and Zen 4 desktop, each added only after
the offset is checked at the source and against HWiNFO by a tester (T8).

Intel (IntelMSR module; not pinned yet, so the helper never loads it, §4.4). The module exposes `ioctl_read_msr` (input:
the MSR address; output: the 64-bit value) and write functions for six MSRs (compatibility.md §3.2); Perfy's allow-list
names `ioctl_read_msr` only, with the addresses below. The function name and its input layout are *(unverified)* until
the module's source is read at the diff review.

| MSR | Name | Scope | Bits read | Meaning | Gate |
|---|---|---|---|---|---|
| 0x19C | `IA32_THERM_STATUS` | core | 31 | reading valid | CPUID.06H:EAX[0] (digital thermal sensor) |
| | | | 22:16 | digital readout: °C below TjMax | |
| | | | 0 | thermal monitor (TCC) active now: thermal throttling | |
| | | | 2 | PROCHOT# or FORCEPR# asserted now (by the board or another agent) | |
| | | | 10 | power limitation active now | CPUID.06H:EAX[4] (power limit notification) |
| | | | 12 | current limit active now | *(unverified on hybrid)* |
| | | | 1, 3, 5, 7, 9, 11, 13, 15 | sticky logs: never used (clearing needs a write) | |
| 0x1B1 | `IA32_PACKAGE_THERM_STATUS` | package | 22:16 | package readout: °C below TjMax | CPUID.06H:EAX[6] (package thermal management) |
| | | | 0, 2, 4, 10 | package TCC active, PROCHOT, critical temperature, power limitation, now | |
| 0x1A2 | `MSR_TEMPERATURE_TARGET` | package | 23:16 | TjMax (TCC activation temperature), °C | model list |
| | | | 29:24 | TCC activation offset, °C *(field width per model unverified)* | |
| 0x198 | `IA32_PERF_STATUS` | core | 47:32 | core voltage (VID), units of 1/8192 V *(unverified on hybrid)* | model list |
| 0x606 | `MSR_RAPL_POWER_UNIT` | package | 3:0, 19:16 | power unit 1/2^n W, time unit 1/2^n s; needed to decode 0x610 | model list |
| 0x610 | `MSR_PKG_POWER_LIMIT` | package | 14:0, 15 | PL1 in power units, enabled | model list |
| | | | 23:17 | Tau: Y = bits 21:17, Z = bits 23:22, Tau = 2^Y × (1 + Z/4) × time unit | |
| | | | 46:32, 47 | PL2, enabled | |
| | | | 63 | locked (shown as information) | |
| 0x64F | `MSR_CORE_PERF_LIMIT_REASONS` | package *(scope unverified)* | 0, 1, 6, 7, 8, 10, 11, 12 | live reasons: PROCHOT, thermal, VR thermal alert, VR current (TDC), electrical design point, PL1, PL2, multi-core turbo limit; bits 16-31 are logs, never used | model list; CS-D4 |

- Not read: APERF/MPERF (PDH gives actual frequency), `MSR_PKG_ENERGY_STATUS` (EMI gives energy), `MSR_PLATFORM_INFO`
  0xCE (not needed), PL4 and the OC mailbox (write-related), graphics and ring limit reasons 0x6B0/0x6B1.
- Model list: the IntelMSR lane exists only on vendor `GenuineIntel`. Family 6 models 97h, 9Ah (Alder Lake), B7h,
  BAh, BFh (Raptor Lake), C5h, C6h (Arrow Lake) *(model numbers unverified)* get the seven MSRs; any other Intel
  model gets the architectural thermal MSRs (0x19C, 0x1B1) only, behind their CPUID bits, and `Untested`. It does not
  read 0x198, whose VID field is model-specific, and without either CPUID bit it reads no MSR and its lane is absent
  (N3B-F04). Whether PawnIO turns the general-protection fault of an MSR a model lacks into an error is a CP.2 gate item
  ([../security/gate-checklists.md](../security/gate-checklists.md) §13, CP2G-05). AMDFamily17 and
  SmbusPIIX4 are AMD-only (vendor `AuthenticAMD`, Hygon not admitted; AMDFamily17's SMN reads for families
  17h-1Ah): on another vendor neither is loaded, and the helper never waits for the PCI or SMBus mutex, whose devices
  are absent with the reason (N3B-F03); on an AMD family outside 17h-1Ah AMDFamily17 is not loaded and the PCI mutex
  is not waited for (N4-BRK-02).
- Per-core reads: `read_msr` has no CPU argument; the IOCTL runs in the calling thread *(likely)*. The helper keeps one
  reader thread, sets its group affinity to one logical processor (the first of each core in rank order, §5.2 core
  rank), confirms `GetCurrentProcessorNumberEx` before and after the read, and discards the value when either differs
  (SOURCE_ERROR for that core); the group and the number come from one
  `GetCurrentProcessorNumberEx` call (N3B-F07, fixed by CP2-07 on 2026-11-01). After each cycle the affinity is
  restored to the thread's affinity before the lane's first pin; a restore that fails keeps the cycle's samples, is
  counted (bit 7 of the devices line's mask) and is tried again after the next cycle (N3B-F02).
  Cost: 24 cores × 2 MSRs per second *(not measured)*; a core whose read exceeds 5 ms twice in a row is skipped for 60 s.
- A read that fails (the module returns an error, for example a general-protection fault on an MSR the model lacks,
  or a transient error) leaves that value absent; after three failed reads in a row the MSR, on that core for 0x19C
  and 0x198, is held back for 60 s and then read again (N3B-F06); each failed retry doubles the hold-back, up to
  1 h, so an MSR the model lacks is read 8 times in the first hour and then once an hour, and a read that succeeds
  clears it; a start or a resume arms it again (N3F-F02). The MSRs whose read failed at the start or at a
  resume are named on the devices line itself, as a mask after `!` (`msr=8!40`: 0x64F; bits in sensors.md §10), so
  that the start sends no status beyond the supervisor's burst of 4 (N3F-F01). The other MSRs and the other cores
  continue (§15 of AGENTS.md).
- No bus mutex: MSR reads have no index or data register shared with other tools, and DEC-107 ties mutexes to writes
  and to index-and-data protocols. HWiNFO and LibreHardwareMonitor read the same MSRs at the same time without harm
  *(likely)*. `Global\Access_PCI` stays for SMN.
- Cadence: per-core temperatures, package temperature and throttle bits every 1 s; 0x1A2, 0x606 and 0x610 every 10 s
  (they change only through firmware or tuning tools).

### 4.3 New series

Names follow [metrics.md](metrics.md) §1 (domain, quantity, qualifiers; a limit ends in `.limit`). Entities: `pkg`,
`ccd` (a core group, §5.2), `core`. Plausible ranges reuse the existing ones of the same quantity.

| Metric | Entities | Unit | Resolution | Plausible | Kind | Source | Notes |
|---|---|---|---|---|---|---|---|
| `cpu.temp.package` | pkg | °C | 1 °C | -40 °C to 200 °C | gauge | `pawnio` | Intel: TjMax − 0x1B1 readout (native LSB 1 °C) |
| `cpu.temp.core` | core | °C | 1 °C | -40 °C to 200 °C | gauge | `pawnio` | Intel: TjMax − 0x19C readout, when bit 31 is set; the E-cores of one cluster may share one sensor *(unverified)* |
| `cpu.temp.limit` | pkg | °C | 1 °C | -40 °C to 200 °C | gauge | `pawnio` | Intel: TjMax − TCC offset (0x1A2) |
| `cpu.throttle` | pkg | count | 1 | any finite | state | `pawnio` | bitmask in Perfy's encoding (below), OR of the package and every core read in the tick |
| `cpu.pl1.limit` | pkg | W | 0.125 W | 0 W to 10 000 W | gauge | `pawnio` | 0x610 PL1 when enabled; absent when disabled |
| `cpu.pl2.limit` | pkg | W | 0.125 W | 0 W to 10 000 W | gauge | `pawnio` | 0x610 PL2 when enabled |
| `cpu.pl1.time` | pkg | s | 1 ms | 0 s to 1e9 s | gauge | `pawnio` | Tau |
| `cpu.voltage.core` | core | V | 0.001 V | 0 V to 3 V | gauge | `pawnio` | Intel VID from 0x198 (new entity form and source of an existing metric) |
| `cpu.temp.ccd` | ccd | °C | 0.125 °C | -40 °C to 200 °C | gauge | `pawnio` | existing row; Zen 2-4 desktop once their layouts are checked (§3.2) |
| `cpu.power.graphics` | pkg | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | Intel PP1 (iGPU) |
| `cpu.energy.graphics` | pkg | J | 1 mJ | 0 J to 30000 J | delta | `emi` | Intel PP1 energy per tick |
| `cpu.power.cores` | ccd, pkg | W | 0.1 W | 0 W to 3000 W | gauge | `emi` | existing row; on Intel the package value is PP0, no group value |
| `cpu.performance.limit` | pkg | 1 | 0.1 % | -5 % to 105 % | gauge | `pdh-cpu` | `% Performance Limit`, minimum over the logical processors |
| `cpu.performance.limit.flags` | pkg | count | 1 | any finite | state | `pdh-cpu` | `Performance Limit Flags`, OR over the logical processors (bits undocumented) |

`cpu.throttle` bits (append-only; a reason is set when any source of it reads 1 in the tick):

| Bit | Reason | From |
|---|---|---|
| 0 | thermal: the processor slows itself at TjMax | 0x1B1 bit 0, any core's 0x19C bit 0, 0x64F bit 1 |
| 1 | PROCHOT: asserted from outside the processor (board, VRM) | 0x1B1 bit 2, any core's 0x19C bit 2, 0x64F bit 0 |
| 2 | power limit, reason not named | 0x1B1 bit 10, any core's 0x19C bit 10 |
| 3 | PL1 | 0x64F bit 10 |
| 4 | PL2 | 0x64F bit 11 |
| 5 | current or electrical limit | any core's 0x19C bit 12, 0x64F bits 7 and 8 |
| 6 | VR thermal alert | 0x64F bit 6 |
| 7 | critical temperature | 0x1B1 bit 4 |
| 8 | multi-core turbo ratio limit (normal behaviour, not throttling) | 0x64F bit 12 |

The broker wire format gains append-only `BoardGroup` codes (`perfy-wire/src/broker.rs`): 7 `IntelPackage` (index 0
package temperature, 1 temperature limit, 2 throttle mask as an exact integer below 2^24, 3 PL1, 4 PL2, 5 Tau), 8
`IntelCoreTemperature` and 9 `IntelCoreVoltage` (index = core rank, at most `BOARD_VALUES` = 24 cores; cores beyond are
absent, and the PawnIO helper's devices line gives their number after `msr=<cores>+`). A wire-format change takes a
security review of the diff (AGENTS.md §6).

### 4.4 Allow-list entries (read only)

In `crates/perfy-broker/src/broker/pawnio_calls.rs`:

- `Module::IntelMsr` (pins.rs): the official signed `IntelMSR.bin` of the PawnIO modules release, bound by size and
  SHA-256 like the other modules. The pin is taken from the official release file at the gate and has not been
  taken: the lane's device is absent (`NotPinned`) and nothing is loaded.
  The window learns whether the pin exists from `perfy_model::board::intel_msr::MODULE_PINNED` (false until then;
  the pin commit sets it to true, and the broker test `the_window_knows_whether_intel_msr_is_pinned` keeps the two
  equal, CP2-08A).
- `Call::ReadMsr(IntelMsr)` with `enum IntelMsr { ThermStatus, PackageThermStatus, TemperatureTarget, PerfStatus,
  RaplPowerUnit, PkgPowerLimit, PerfLimitReasons }`, encoded as `ioctl_read_msr` with the one constant address of each
  variant and one output. No variant takes a free address.
- `FUNCTIONS` gains `ioctl_read_msr` for IntelMSR only; the SG5-03 test extends to "IntelMSR calls name only
  `ioctl_read_msr`, with an address in {0x198, 0x19C, 0x1A2, 0x1B1, 0x606, 0x610, 0x64F}", and a new test asserts that
  no `Call` names `ioctl_write_msr` or any other IntelMSR function.
- `Call::bus` returns `Option<Bus>` for the call's mutex: IntelMSR calls take none (§4.2).
- `SmnRegister::ccd(offset, n)` accepts the offset 0x308 only. `zen_thermal::CCD_LAYOUTS` (`perfy-model`) lists
  the layouts of §3.2 with a `checked` flag (only Zen 5 desktop is set); `ccd_offset` returns a checked one. The
  0x154 offset joins the allow-list when its layout is checked (T8).
- The module documentation table at the top of the file holds the IntelMSR row; "Never called" names every IntelMSR
  write function.

### 4.5 Capability states

| Source | State on a CPU it does not serve | What says why |
|---|---|---|
| IntelMSR | no lane on a vendor other than `GenuineIntel` | the devices line has no `msr=` part |
| IntelMSR, model outside the list | architectural thermal MSRs only (0x19C, 0x1B1; no 0x198, N3B-F04); without their CPUID bits no MSR and the lane absent | the Hardware support card: power limits, limit reasons and core voltages not read on this model |
| IntelMSR, PawnIO absent or module not pinned | no IntelMSR reading | the lane's device detail starts with `NotPinned`; the Hardware support card says that this version does not load the module |
| AMDFamily17 | not loaded on a vendor other than `AuthenticAMD`, or outside families 17h-1Ah | the lane's device detail names the vendor or the family |
| AMDFamily17, CCD layout unknown or not checked | Tctl only | the Hardware support card |
| SmbusPIIX4 on Intel | not loaded, the SMBus mutex never waited for (N3B-F03); Intel DIMMs are CP.4 (SmbusI801) | the lane's device detail |
| EMI, unknown channel names | Supported with the known channels stored | the inventory fact `emi.unknown_channels`, on the Hardware support card and in `doctor`; no reason code (N3 track A, CS-A3) |
| Ryzen Master SDK on Intel | no value (an AMD runtime) | the source's status; the Hardware support card asks an Intel CPU for the IntelMSR reads instead |

## 5. Topology, groups and labels

### 5.1 Grouping rule

The entity tree stays `cpu/pkgP/ccdC/coreK/lpN` (metrics.md §1). `ccdC` is a core group (CS-D1): a CCD on a
multi-die AMD part, the P-cores or one E-core cluster on Intel, the whole CPU on a monolithic or single-CCD part.
`Layout::from_topology` builds the groups:

1. Partition the logical processors of each package by die when die records cover every processor, else by unified
   L3 cache, else one partition (today's rule).
2. Within a partition, when its cores have more than one EfficiencyClass: the cores of the highest class form one
   group; the cores of each lower class are split by the level-2 cache they share (one group per cluster). A partition
   with one class stays one group.
3. Groups are numbered within the package in order of their lowest logical processor (group, number). Core numbers K
   stay global in the package, ranked by lowest logical processor ("core rank"; the broker's per-core indexes use the
   same rank, §4.3).
4. Nothing uses logical-processor numbering to decide a group or a class (Arrow Lake may interleave).

Results for the fixtures of §8.1:

| Fixture | Groups |
|---|---|
| i9-13900K | ccd0 P-cores (8 cores, 16 LPs), ccd1-ccd4 E-core clusters (4 cores each) |
| i5-12400 | ccd0 cores (6 cores, 12 LPs) |
| Core Ultra 9 285K | ccd0 P-cores (8 cores, 8 LPs), ccd1-ccd4 E-core clusters; same groups whatever the LP order |
| Ryzen 7 7700X, 9800X3D, 5 8600G | ccd0 (one group) |
| Ryzen 9 7950X | ccd0, ccd1 |

### 5.2 Inventory facts (contract between tracks A, C and D)

Written by the collector (track A) in each inventory snapshot; read by the classifier (A), advice (C) and the window
(D). Keys use the existing form `cpu.pkgP.ccdC.*`.

| Key | Values | Example |
|---|---|---|
| `cpu.vendor` | `AuthenticAMD`, `GenuineIntel`, other as read | `GenuineIntel` |
| `cpu.family`, `cpu.model`, `cpu.stepping` | hexadecimal with `0x` | `0x6`, `0xB7`, `0x1` |
| `cpu.pkgP.ccdC.kind` | `ccd` (one die of several), `cores` (the only group), `p_cores`, `e_cluster` | `e_cluster` |
| `cpu.pkgP.ccdC.efficiency_class` | decimal | `0` |
| `cpu.pkgP.ccdC.cores`, `cpu.pkgP.ccdC.lps` | decimal counts | `4`, `4` |
| `cpu.pkgP.ccdC.l2_bytes` | decimal bytes, the group's shared L2 (E-core cluster) or per core | `4194304` |
| `cpu.pkgP.ccdC.l3_bytes` | existing | `37748736` |
| `cpu.hybrid` | `yes` when more than one EfficiencyClass exists | `yes` |
| `cpu.smt` | `yes` when any core has two logical processors | `yes` |

A missing `kind` (snapshots written before this change) is read as `ccd` on AMD and `cores` otherwise.

The classifier reads the `l3_bytes`, `kind` and `efficiency_class` facts of the first 64 groups in key order
(`perfy_analyze::mapper::MAX_GROUP_FACTS`, item 517): a package of the largest processors of 2026 holds at most 16
CCDs of one or two L3 caches each, on two packages at most (an estimate from the vendors' specifications). A group
beyond them is classified without its facts.

### 5.3 Labels per family (window, Explain, reports)

| Family | Group label | Core label | Logical-processor hover |
|---|---|---|---|
| AMD, several CCDs | "CCD 0", "CCD 1" | "Core 5" | "CPU 11 · CCD 0 · core 5 · SMT 1" (today) |
| AMD, one group | no group level shown; the package row reads "All cores" | "Core 5" | "CPU 11 · core 5 · SMT 1" |
| Intel hybrid | "P-cores", "E-cores 1" to "E-cores 4" (clusters numbered from 1 in group order) | "P-core 3", "E-core 12" (global core rank) | "CPU 20 · E-core 12 · cluster 2"; P-cores: "CPU 5 · P-core 2 · thread 1" |
| Intel without E-cores | no group level shown; "All cores" | "Core 3" | "CPU 5 · core 2 · thread 1" |

- The word "CCD" never appears for an Intel CPU, and "SMT" is AMD's term; Intel texts say "thread" (Hyper-Threading in
  the inventory text only). A group whose kind is unknown is "Core group N", and so is a `p_cores` or `e_cluster`
  group of a CPU that is not Intel's (an AMD part with compact cores, §5.4; BC-2752), whose kind fact reads "faster
  cores" or "slower cores".
- Group colours follow the group number (`palette::categorical`, UIR-29), now up to 5 groups per package.
- Per-group power: AMD shows "cores power" per CCD from the core channels; Intel has no per-core channel, so the
  group power cell shows "–" and the package shows cores (PP0) and graphics (PP1).
- Temperatures: AMD "Tctl" and "CCD 0 temperature"; Intel "Package temperature", "P-core 3 temperature" and the limit
  as "TjMax 100 °C".
- Tctl and the CCD temperatures (LC-16): Tctl is AMD's control value, which the firmware holds against the HTC
  limit and the platform uses to control cooling, not the reading of one sensor (Linux `k10temp` documentation
  *(unverified wording)*); the CCD temperatures read each die. A CCD a few degrees above Tctl is how the CPU reports
  them (the 0.1.352 audit: Tctl 64.5 °C from the Ryzen Master SDK beside CCD 1 at 69.4 °C, and the SDK's Tctl trails
  PawnIO's by 3.8 °C on average). Perfy shows the values as read: the Tctl hover text and the CCD table's Temp
  heading say so, and the Tctl hover names each source by its display name with its value.

### 5.4 V-Cache marks

- Placement logic (classifier, D5) keeps today's rule: a V-Cache CCD exists only when one CCD's L3 is strictly larger
  than every other CCD's (`inventory::vcache_ccd`). Only CCDs take part (PG-05, `inventory::vcache_group`): a part
  whose groups are `p_cores` and `e_cluster` (an AMD part with Zen 4c or Zen 5c cores that Windows reports in two
  efficiency classes: on a Ryzen AI 9 HX 370 a Zen 5 CCX with 16 MiB of L3 and a Zen 5c CCX with 8 MiB *(from
  knowledge)*) has no V-Cache CCD, so no `x3d_misplaced` and no X3D step; groups without kind facts keep the relative
  rule. Open: the same part reported in one efficiency class gives two `ccd` groups whose L3s still
  differ; applying the 64 MiB bound of the marks to placement too would amend CS-D3 and is not decided.
- D13 on a part with two core types that is not Intel (PG-05) uses neutral names, "two types of core", "the faster
  cores" and "the slower cores", at Medium: the effect of Game Mode and the power plan on AMD's two core types is
  known from Intel's hybrid parts only. The final labels of AMD's two core types are open question Q5 (platform
  gaps); the window's neutral fallback for such groups is "Core group N" (the window's part of PG-05).
- The window and the inventory text mark V-Cache wherever the L3 facts say so: on an AMD CPU (`cpu.vendor` =
  `AuthenticAMD`), a group whose L3 is at least 64 MiB [P] carries "(V-Cache)". No non-X3D Ryzen CCD has more than
  32 MiB; the vendor condition keeps a future Intel part with a large L3 from being marked. Results: 9950X3D "CCD 0
  (V-Cache)"; 9800X3D package row "All cores (V-Cache, 96 MiB L3)"; 9950X3D2 both CCDs marked; 7950X, 8600G and every
  Intel part no mark.

## 6. Classifier

### 6.1 Family-aware inputs (mapper, signals, inventory)

- Per-class busy (`tags::hybrid_busy`): the LP-weighted mean of `cpu.busy` over the groups of the highest
  EfficiencyClass (P) and over the others (E), and the share of P-core logical processors unparked, from the
  per-group busy and unparked values and the group facts. Present only on hybrid parts.
- Group kinds: `Inventory::ccds[i].kind` and `efficiency_class`; `vcache` unchanged.
- Package temperature and its limit: AMD `cpu.tctl` and `cpu.htc.limit` (SDK) or the facts table's TjMax (§7.5);
  Intel `cpu.temp.package` and `cpu.temp.limit`. A limit outside 50-150 °C is ignored and the next source taken;
  a clock reading counts above 0 and at most 20 GHz (`signals::temperature_limit_c`, `signals::clock_mhz`,
  N3C-F04, N3C-F05).
- Measured power limits: AMD SDK PPT and its limit; Intel `cpu.pl1.limit`, `cpu.pl2.limit`, `cpu.pl1.time`, and
  `cpu.throttle`.
- `ppt_prior_w` is removed (CS-F01); `learned_power_plateau_w` is replaced by the in-episode plateau of §6.3.

### 6.2 Existing tags per family

| Tag | AMD | Intel |
|---|---|---|
| `ppt_limit`, `tdc_limit`, `edc_limit` | unchanged (SDK) | never (no SDK) |
| `probable_power_limit` | no SDK: the plateau rule of §6.3 | no PL1/PL2 data: the plateau rule |
| `thermal_limit` | Tctl ≥ cHTC (else facts TjMax) − 2 °C for ≥ 3 samples [P] | `cpu.throttle` bit 0 in ≥ 3 of the last 5 samples [P]; without the broker, never |
| `clock_deficit` | clock below 0.9 × the episode's first 10 s (COOLING-REF, DEC-152) | same |
| `parked_ccd` | unchanged | same condition; Explain gives the unparked processors and the ready threads |
| `x3d_misplaced` | only with a V-Cache CCD (unchanged) | never (no V-Cache CCD) |

### 6.3 New tags

Tag codes are append-only (analytics.md §6); these are codes 38 to 43 of `label.rs`, in the order of this table.

| Tag | Resource | Condition | Provenance |
|---|---|---|---|
| `ecore_misplaced` (inferred) | CPU_1T / CPU_ALL | Intel hybrid part without a V-Cache CCD (N3C-F08: an AMD part with two efficiency classes has no E-cores to name); a GAME process presents frames, is the foreground (not a GAME-FOCUS second with Perfy in front) and uses ≥ 60 % of CPU time; E-class busy ≥ 0.40 and ≥ 2 × P-class busy; P-class busy ≤ 0.30; ≥ 50 % of P-core logical processors unparked; for ≥ 30 s | [P] |
| `ccd_split_game` (inferred) | CPU_1T / CPU_ALL | AMD with ≥ 2 CCDs and no V-Cache CCD; a GAME process presents and uses ≥ 60 % of CPU time; every CCD busy ≥ 0.25 and the least busy ≥ 0.5 × the busiest; for ≥ 30 s; information only (§7.3) | [P] |
| `pl1_limit` | CPU_ALL | `cpu.throttle` bit 3 in ≥ 3 of 5 samples; without 0x64F: bit 2 with package power within ± 3 % of PL1 (inferred; with PL1 and PL2 within 3 % of each other, the one limit counts as PL1 only, N3C-F07) | [P] |
| `pl2_limit` | CPU_ALL | bit 4 in ≥ 3 of 5 samples; without 0x64F: bit 2 with package power ≥ 0.97 × PL2 (inferred) | [P] |
| `current_limit` | CPU_ALL | bit 5 in ≥ 3 of 5 samples | [P] |
| `prochot` | CPU_ALL | bit 1 in ≥ 3 of 5 samples while bit 0 is clear (the board, not the processor's own temperature); not gated by CPU_ALL ≥ 0.6 | [P] |

- Gate: like today's limit tags, `pl1_limit`, `pl2_limit` and `current_limit` are set only while CPU_ALL has S̃ ≥ 0.6.
- Plateau rule for `probable_power_limit` (no measured limit; AMD without the SDK, Intel without the broker): within
  one CPU_ALL episode (S̃ ≥ 0.6), after its first 10 s, when for the last 20 s package power varied by at most 3 %
  (coefficient of variation) and the package actual frequency stayed ≥ 8 % below its median over the episode's first
  10 s, while `u` ≥ 0.9 and, when a package temperature is known, it stayed below its limit − 5 °C [P]. The 8 % keeps
  Thermal Velocity Boost (100-200 MHz at 5.5 GHz, 2-4 %) and AMD's temperature-dependent boost steps out of it. State
  lives in the classifier like `thermal_run` (deterministic; the offline recompute gives the same tags). Confidence at
  most Medium. Without a package temperature against its limit (AMD without the SDK and PawnIO), a part at its
  temperature limit also holds its power steady while its clock falls: the rule is kept, and its Explain line says
  "without a package temperature against its limit, a power or a temperature limit" (N3C-F09, option (a) of the
  review's question 2, 2026-10-15: requiring a temperature would leave such machines without any power-limit
  inference).
- The plateau rule and the RAPL test against the SDK's PPT limit apply only when neither the SDK's PPT value nor
  the broker's Intel limits were read in the last 5 s: one missing sample does not hand the second to the
  inference (N3C-F06).
- `ecore_misplaced` and `ccd_split_game` never fire without the group facts; `x3d_misplaced` keeps priority on parts
  with a V-Cache CCD (the three are mutually exclusive by their conditions).

### 6.4 Explain

Explain lines name the group ("the game in the foreground with E-cores busy 0.62 >= 2 x P-cores 0.18, P-cores
60 % unparked, for 34 s (inferred) [P]"), name the bit that set a measured tag ("the processor reported PL1 limiting in
4 of 5 samples"), and say "inferred" for the plateau rule and for a PL1 or PL2 hit inferred from package power ("the
processor reported a power limit without naming it, with package power within 3 % of PL1, in 5 of the last 5 samples
(inferred)", N3C-F07). Without the SDK and the broker, an Intel CPU's missing source is the broker's IntelMSR reads, not
the Ryzen Master SDK (N3C-F10). Item 116: an Intel CPU never misses the SDK, whose series exist wherever the broker
service is installed, running or not, and give only errors there; it misses the IntelMSR reads when they have no
series, as "this build of Perfy does not include it" whatever the broker's state while the module has no pin
(§4.4), or when their samples gave no usable value over the 300 s up to the second. Item 546: the line names them
"Board sensors (PawnIO), Intel CPU temperatures, throttle reasons and power limits": the row of About, Sources that
holds them with PawnIO's other reads, and what they read as Components says it.

## 7. Advice

### 7.1 Never say

- No X3D, V-Cache, "parked CCD" or V-Cache-driver step on a part without a V-Cache CCD (H1-09 holds); on a single-CCD
  X3D, D5 is not applicable and says why ("V-Cache is on every core; Windows needs no CCD preference").
- No "CCD" for Intel; no "E-core" or "P-core" for AMD.
- No setting values for PBO, Curve Optimizer, undervolting, voltage offsets, PL1, PL2, Tau or ICCmax. Perfy may say
  what an option does and that the user decides; Perfy never changes them and never advises Intel limits above the
  model's default profile in the facts table.
- No advice to disable E-cores, SMT or Hyper-Threading as a step (information only, with its cost).
- No "overheating", "too hot" or "damage" for a temperature at the designed limit (Zen 4 at 95 °C, Intel at TjMax);
  the texts speak of the clock the limit cost.
- No "throttling" for Thermal Velocity Boost bins or the multi-core turbo ratio (`cpu.throttle` bit 8).
- No claim that Perfy saw the scheduler's decision: placement on E-cores or across CCDs is inferred from per-group
  load.
- The rules of advisor.md §12.7 apply to every text below (measured with its denominator, why after a colon, the
  effect as a bound, certainty last; no tag names, codes, formulas or plan IDs).

### 7.2 Day-0 rules

| ID | Inputs | Fires when | Texts (examples of form) |
|---|---|---|---|
| D5 (scope) | unchanged | unchanged; on a single-CCD X3D or 9950X3D2: not applicable | "V-Cache is on every core of the Ryzen 7 9800X3D: Windows needs no core preference, so there is nothing to set." Confidence high; the reason gives the L3 size of the chiplet, read from Windows or from the specification. |
| D1 (Intel microcode) | `cpu.vendor`, `cpu.name`, `cpu.model`, `cpu.microcode`; facts: the fixed revision for 13th and 14th generation desktop parts with ≥ 65 W base power (lower bound, DEC-113) | an affected model runs a microcode below the fixed revision (Warning) | "The processor runs microcode 0x125, older than 0x12F, the revision Intel released for 13th and 14th generation desktop processors to stop a voltage increase that can make them unstable over time" *(list of models unverified, so the confidence is lowered; CS-D6)* |
| D12 iGPU memory | `gpu.<i>.kind`, `gpu.<i>.vram` (dedicated segment of the integrated GPU), `memory.<i>.size`, `mem.total`; telemetry: the integrated GPU's 3D, video codec and compute use over 7 days (249) | an integrated GPU reserves ≥ 1 GiB [P]; with a discrete GPU present, each engine read < 1 % of ≥ 1 h of active time and use on fewer than 2 days [P]: advice at medium confidence at most; integrated GPU in use (any engine, or recurring use): ok; never "turn off" on a laptop (249) | Unused (item 387: the texts of advisor.md D12 since items 249 and 383): "The integrated graphics reserve 2.0 GiB of the 32.0 GiB of RAM: this memory is set aside at start-up, and the integrated graphics did almost no 3D, video or compute work in 7 days (3D 0.1 %, video 0 %, compute 0 % of 9.0 h of active time). Confidence medium: the reservation is read from the graphics driver and the use is measured, but whether a program or a screen needs the integrated graphics later is not known." Step: "Set the integrated graphics memory option in the BIOS (often called UMA Frame Buffer Size on AMD boards, DVMT Pre-Allocated on Intel boards) to its minimum. If no screen is connected to the board's video outputs, you can turn the integrated graphics off instead." In use without a card: "The integrated graphics use 2.0 GiB of RAM reserved at start-up and borrow more as programs need it: memory in dual channel at its rated speed matters more for them than for a graphics card (see Memory profile and Memory slot population). Nothing to change." |
| D13 hybrid scheduling setup | `cpu.hybrid`, `power.plan`, `game_mode`; `power.mode`, which nothing writes yet (LAP-D4); 249: the GAME seconds of the labels and `power.ac` | hybrid part and (plan Power saver, or Game Mode off): Info; information when the labels show no game; Power saver or Best power efficiency on a laptop mostly on battery: a note (249); item 410: Power settings (D18) checks the plan, the power mode and Energy saver on every PC and does not repeat D13's plan and mode steps where D13 gives them ([advisor.md](advisor.md) D18) | Item 387 (the texts of advisor.md D13 since item 383, T2-35): "Game Mode is off on a processor with P-cores and E-cores: Microsoft says Game Mode helps keep a game's frame rate steady, and it may help Windows keep the game's threads on the P-cores (unverified). Confidence high: read from the Windows settings." Step: "Turn Game Mode on in Settings, Gaming, Game Mode." Ok: "Game Mode is on and the Balanced plan is active: Windows can keep games on the P-cores. Nothing to change." |
| D14 Intel power-limit configuration | `cpu.pl1.limit`, `cpu.pl2.limit`, `cpu.pl1.time`, `cpu.throttle` (broker); facts: the model's default profile (§7.5), else its base power (PL1) and maximum turbo power (PL2) (249); REL-F09 (item 403): the K models whose default PL1 Intel's documents do not give (`cpus::PL1_DEFAULT_UNDOCUMENTED`: Core i9-12900K, Core Ultra 5 245K, 7 265K and 9 285K) have no PL1 figure | broker data present: PL1 above the profile's PL1 or the base power, or PL2 above the profile's PL2 or the maximum turbo power (≥ 4000 W reads as "no limit", medium confidence from the register alone): Info (a Warning on the 13th and 14th generation models of D1 only once a facts review confirms Intel's list and profiles, `cpus::INTEL_FACTS_CONFIRMED`, not done); on the K models without a documented default PL1, PL1 is not judged (reviews give PL1 = PL2 = the maximum turbo power as Intel's default for them; Intel's 12th generation datasheet 655258 and its Core Ultra 200S briefing give none, read 2026-11-22): PL1 above the base power with PL2 within the maximum turbo power gives insufficient evidence and no step, with the missing fact "Intel's default PL1 for the <model>"; PL2 above the maximum turbo power or a missing limit still advises, the figure naming PL2 only; without broker data: not applicable (no "insufficient evidence" card, CS-D7) | "The board sets PL1 and PL2 to 4095 W, no effective power limit; Intel's default for the Core i9-13900K is 253 W for both (Performance profile, Intel, 2024): without a limit the processor draws as much power as its cooling and temperature allow, and on this generation Intel advises its default profile for stability. The limits are BIOS settings; Perfy does not change them. Confidence high: read from the processor." Without a documented default PL1 (403): "The board sets PL1 and PL2 (the long- and short-duration power limits) to 241 W; Intel's documents give no default PL1 for the Core i9-12900K to compare PL1 with, and PL2 is within its maximum turbo power, 241 W." ([advisor.md](advisor.md) D14) |

### 7.3 Telemetry rules

Evidence minima of advisor.md §6.1 apply; below the minimum each item is an early signal (Low).

| Rule | Inputs | Fires when | Steps and texts |
|---|---|---|---|
| GAME.ecores (new) | `ecore_misplaced` share of GAME seconds; `game_mode`, `power.plan`, the power source of those seconds, Game Bar listing when known | the processor limited the frames while the game ran on the E-cores in ≥ 5 % of GAME seconds [P] (D-17, item 391); with a rollup stored before the overlap was counted, both shares ≥ 5 % (249) | Title "Game threads ran on the E-cores". Summary: the share of the gaming time with the game's busy threads on the E-cores while the P-cores were mostly idle, the games, the share of that time in which the processor limited the frames, and that E-cores run at a lower clock and do less work per clock. It names no clock difference of the two core types (N3A-F12, decision of 2026-10-15): the per-group clocks are not among the inputs of the telemetry rules. Steps: (1) turn on Game Mode (only if off); (2) in Xbox Game Bar, tick "Remember this is a game" (only if Windows does not list it, or as a check when unknown); (3) select the Balanced power plan, and a power mode other than "Best power efficiency" (only if not already; on a laptop for the time plugged in, and no such step when the game's E-core time was on battery, G-08). No "keep the game in the foreground" step (249, AR-09). Note: "Some boards can turn the E-cores off; this lowers the speed of builds and other multithreaded work, and Perfy does not advise it." |
| GAME.cpu1t (family wording) | unchanged, plus `ccd_split_game` | unchanged | X3D: unchanged. AMD two CCDs without V-Cache: a note "In 40 % of the gaming time the game's threads ran on both core groups (CCDs) of the processor: threads on different groups exchange data more slowly than within one group. Windows puts the busiest threads on the fastest cores first, and a game with more busy threads than one group holds runs on both: nothing to change. Confidence low: inferred from the load of each group." The share is of the gaming time, with no minimum (any `ccd_split_game` second gives the note), and the item keeps its own confidence (N3A-F10). Intel hybrid with GAME.ecores firing: the step "See Game threads ran on the E-cores first" comes first. Every family: the main-thread settings step (H1-09). |
| X.cooling (family wording) | `thermal_limit` share of CPU-bound time, days; Tctl or package temperature peaks; limit; per-family facts | unchanged (≥ 20 % on ≥ 3 days) | AMD Zen 4 and Zen 5 without V-Cache: "In 31 % of 2.4 h of all-core load over 3 days, the processor held 95 °C, the temperature up to which it boosts by design (AMD): at that temperature it runs at the clock its cooling allows, 4.9 GHz here against 5.4 GHz in the first seconds. A cooler that removes more heat raises that clock, by at most the difference seen in the first seconds. Confidence high: ..." X3D: TjMax from the SDK (89 °C on 7000 X3D). Intel: "In 22 % of 1.9 h of all-core load over 3 days, the processor reached its maximum temperature (TjMax 100 °C) and slowed itself to stay below it (it reported thermal limiting): ... Confidence high: the processor reported the reason." Steps (all): cooler mount and paste, fan curves, case airflow, then a cooler with more capacity. Intel note when D14 fires: "The board sets power limits above Intel's figure (see Power limits): the processor reaches its maximum temperature before a power limit applies." Implemented (N3A-F12, kept by the decision of 2026-10-15): one summary for every family, that the cooler could not remove the heat fast enough, with the family's facts in a note (advisor.md states the same). |
| X.power (new) | `pl1_limit`, `pl2_limit`, `ppt_limit`, `probable_power_limit` shares of the time with all cores busy, days (a second at several of them counts once, N3A-F01); limits | ≥ 20 % of that time on ≥ 3 days [P] | Title "Power limit sets the all-core clock". Summary: "In 26 % of the 3 h during which all its cores were busy, the processor held its package power at its long-term limit (PL1): the power limit, not the cooling, set the clock. This is how the processor is designed to run long all-core work: it holds its power at the limit set for it." (PL2 and PPT have their own wording; with the temperature limit reached on the same days, "a power or temperature limit set the clock", REL-F15.) Ceiling on Intel (N3A-F08): with the broker's PL1 below Intel's figure for the model, a higher PL1 up to that figure; at or above it, "PL1 is already at or above ...: Perfy describes no higher limit."; without the reading or the model, none. A higher PL2 is named when PL2 held most (N3V-F09). The inferred limit on Intel without broker reads (N3V-F07) names a higher power limit up to Intel's figure, if the board's limit is below it. Notes: nothing to change if the all-core speed is acceptable; on Intel, PL1 and PL2 are BIOS settings, Intel's figure for the model is the upper bound Perfy describes and Perfy does not change them (on 13th and 14th generation, staying within the default profile is Intel's advice for stability); on AMD with a measured PPT, "Precision Boost Overdrive, a BIOS or Ryzen Master option, raises this allowance. AMD's warranty does not cover a processor run beyond its specifications, which this option does, and the PC needs a stability test after the change. Perfy does not change it." Inferred (plateau): "probably", confidence at most medium, and no PL1 or PPT value named. Inferred without a temperature reading in at least 90 % [P] of its seconds (N3A-F03, decided 2026-10-15): "a power or temperature limit probably held the all-core clock: ... its temperature was not read, so Perfy cannot tell the two apart", confidence low, the ceiling names both changes and a note names the temperature sources. A laptop gets the PC maker's limits and performance mode instead (§1.2). |
| X.vrm (new) | `prochot` seconds with all cores busy, days | ≥ 60 s in all (advice with 30 s or more on each of 2 days) [P] | Title "The board slowed the processor". "On 3 days, for up to 4 min in all while the processor was busy, the board told the processor to slow down (PROCHOT) while the processor itself was below its maximum temperature: the board's voltage regulators were too hot or the board reached its own current limit; Perfy cannot tell heat from a current limit." Steps: check the airflow over the heatsinks next to the processor socket; a BIOS update can change the board's limits (on a laptop: its power adapter and battery, and dust in the vents). A note: Perfy reads this signal from Intel processors only. |
| BUILD.cpu (family wording, socket, N3A-F04) | unchanged, plus the socket of the facts table's row (§7.5) | unchanged, and a bound of at least 10 % more speed (DEC-204) | With the 9950X3D's AM5 line-up fact: unchanged. Otherwise the purchase names a category only when the facts table lists a processor of the same vendor with more cores for the same socket: "a processor with more cores for the same socket (AM5)", on Intel "(LGA1700; E-cores also speed up builds)" when one of those processors is hybrid. When the processor has the most cores of its socket (7950X, 9950X, 5950X, i9-13900K, i9-14900K, Core Ultra 9 285K): no purchase, and the note "Perfy's table of processors lists none with more cores than the Ryzen 9 7950X for its socket (AM5), so no CPU purchase is advised." (N3V-F03) A processor outside the table (socket unknown): no purchase, and a note that the table does not list it. A server processor (§1.1): no purchase, and a note that the table lists it for its figures and that a virtual machine's processor count is its size. A laptop: no purchase. The row's provenance is the item's source; never a model name beyond the line-up fact. |

### 7.4 What stays information only

- Single versus dual CCD for games (Ryzen): one-CCD parts keep every game thread in one L3; two-CCD parts without
  V-Cache split threads across CCDs when the game uses more than one CCD's cores; X3D parts with V-Cache on one CCD
  need placement (D5). Perfy measures the split (`ccd_split_game`) and says what it means; it advises no purchase from
  it before the free fixes and the evidence minima, and the purchase category is "a processor with a larger L3 cache
  for each core group", never a model.
- PBO, Curve Optimizer, Intel limits above the default profile, E-core or SMT disabling: information with cost, never
  a step.

### 7.5 CPU facts table

`perfy_analyze::advice::cpus` (track C), compiled in, one row per model token found in `cpu.name`: vendor,
generation, socket (AM4, AM5, LGA1700, LGA1851; N3A-F04: each desktop socket's processor with the most cores has a
row; LGA3647 for the server rows of §1.1; BGA for the laptop rows of §1.2, listed there),
P-cores, E-cores, threads, CCDs, V-Cache layout (`VCache::None`, `OnlyCcd`, `OneOfTwo`, `EveryCcd`), TjMax
°C, AMD TDP and PPT W, Intel base and maximum turbo power W and Tau s, Intel default profile PL1/PL2 (13th and 14th
generation), Thermal Velocity Boost, iGPU class, the D1 microcode group; each row with source class, as-of date
2026-10-15 and the caveat "offline knowledge, not checked at the vendor page" until a facts refresh. Product
specifications describe released parts and do not expire (CS-D8); default-profile and microcode facts follow the
lower-bound and 120-day rules of advisor.md §6.4.

Rows of the first version *(all values unverified)*; `advice/cpus.rs` is the full list, which also holds other
desktop X3D parts, the Core i5-14600K and the laptop rows of §1.2:

| Model | Socket | Cores | L3 | Limits | TjMax | iGPU |
|---|---|---|---|---|---|---|
| Ryzen 9 5950X (N3A-F04: AM4's processor with the most cores) | AM4 | 16, 2 CCDs | 64 MiB | TDP 105 W, PPT 142 W | 90 °C | none |
| Ryzen 5 7600X | AM5 | 6, 1 CCD | 32 MiB | TDP 105 W, PPT 142 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 7 7700X | AM5 | 8, 1 CCD | 32 MiB | 105 W, 142 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 9 7900X | AM5 | 12, 2 CCDs | 64 MiB | 170 W, 230 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 9 7950X | AM5 | 16, 2 CCDs | 64 MiB | 170 W, 230 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 7 7800X3D | AM5 | 8, 1 CCD, V-Cache | 96 MiB | 120 W, 162 W | 89 °C | 2-CU RDNA 2 |
| Ryzen 9 7950X3D | AM5 | 16, 2 CCDs, one V-Cache | 128 MiB | 120 W, 162 W | 89 °C | 2-CU RDNA 2 |
| Ryzen 5 9600X, Ryzen 7 9700X | AM5 | 6 or 8, 1 CCD | 32 MiB | 65 W, 88 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 9 9900X | AM5 | 12, 2 CCDs | 64 MiB | 120 W, 162 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 9 9950X | AM5 | 16, 2 CCDs | 64 MiB | 170 W, 230 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 7 9800X3D | AM5 | 8, 1 CCD, V-Cache | 96 MiB | 120 W, 162 W | 95 °C | 2-CU RDNA 2 |
| Ryzen 9 9950X3D | AM5 | 16, 2 CCDs, one V-Cache | 128 MiB | 170 W, 200 W (advisor.md §6.4) | 95 °C | 2-CU RDNA 2 |
| Ryzen 5 8600G, Ryzen 7 8700G | AM5 | 6 or 8, monolithic | 16 MiB | 65 W, 88 W | 95 °C | Radeon 760M, 780M |
| Core i5-12400 | LGA1700 | 6P | 18 MiB | 65 W, 117 W | 100 °C | UHD 730 |
| Core i9-12900K | LGA1700 | 8P + 8E | 30 MiB | 125 W, 241 W | 100 °C | UHD 770 |
| Core i5-13600K | LGA1700 | 6P + 8E | 24 MiB | 125 W, 181 W | 100 °C | UHD 770 |
| Core i7-13700K, i7-14700K | LGA1700 | 8P + 8E, 8P + 12E | 30, 33 MiB | 125 W, 253 W | 100 °C | UHD 770 |
| Core i9-13900K, i9-14900K | LGA1700 | 8P + 16E | 36 MiB | 125 W, 253 W, TVB | 100 °C | UHD 770 |
| Core Ultra 5 245K | LGA1851 | 6P + 8E | 24 MiB | 125 W, 159 W | 105 °C | Arc, 4 Xe-cores |
| Core Ultra 7 265K, Ultra 9 285K | LGA1851 | 8P + 12E, 8P + 16E | 30, 36 MiB | 125 W, 250 W | 105 °C | Arc, 4 Xe-cores |
| Xeon Platinum 8259CL (server, §1.1; its own sources) | LGA3647 | 24 | 35.75 MiB | TDP 210 W *(unverified)* | none | none |

`F` and `KF` variants match the same row without the iGPU (desktop rows only). A model outside the table gets the
family's generic texts and no number from the table, and BUILD.cpu names no purchase for it (its socket is unknown). The X3D rows that D5
names (§7.2) carry their sockets as well: the Zen 3 X3D parts AM4, the others AM5.

## 8. Test plan without the hardware

### 8.1 Synthetic layouts

Fixtures in `crates/perfy-collect/tests/fixtures/cpu/<name>.txt`, one per CPU, built from the specifications of §3.1
*(layouts unverified until a tester report, T2)*; an eighth, `ryzen-9-9950x3d`, is a measured
layout:

| Fixture | Cores | LPs | Classes | L2 groups | L3 | Dies | Vendor, family, model |
|---|---|---|---|---|---|---|---|
| `i9-13900k` | 8P with HT + 16E | 32 (P first: 0-15) | P 1, E 0 | P 2 MiB each; 4 E clusters, 4 MiB each | 36 MiB, one index | 1 | GenuineIntel, 6, B7h |
| `i5-12400` | 6P with HT | 12 | all 0 | 1.25 MiB each | 18 MiB | 1 | GenuineIntel, 6, 97h |
| `core-ultra-9-285k` | 8P + 16E, no HT | 24, interleaved: P0 P1, cluster 0, P2 P3, cluster 1, ... | P 1, E 0 | P 3 MiB each; 4 E clusters, 4 MiB each | 36 MiB | 1 | GenuineIntel, 6, C6h |
| `ryzen-7-7700x` | 8 with SMT | 16 | all 0 | 1 MiB each | 32 MiB | 1 | AuthenticAMD, 19h, 61h |
| `ryzen-9-7950x` | 16 with SMT | 32 | all 0 | 1 MiB each | 32 MiB × 2 | 2 | AuthenticAMD, 19h, 61h |
| `ryzen-7-9800x3d` | 8 with SMT | 16 | all 0 | 1 MiB each | 96 MiB | 1 | AuthenticAMD, 1Ah, 44h |
| `ryzen-5-8600g` | 6 with SMT | 12 | all 0 | 1 MiB each | 16 MiB | 1 | AuthenticAMD, 19h, 75h |

- Format: a header line `cpu vendor=... family=0x.. model=0x.. stepping=0x.. name="..."`, `cache l2|l3 id=...
  kib=...` lines, then one line per core: `core lps=0,1 class=1 l2=0 l3=0 die=0`, plus per-LP `parked` and `sched`
  fields. A builder in `perfy-collect` test code turns it into `perfy_win::cpu::Topology` and the CPU-set records; a
  second builder writes the raw `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` and `SYSTEM_CPU_SET_INFORMATION` byte buffers,
  so the parsers of `perfy-win` are tested on the same layouts.
- Goldens (`tests/golden/cpu-layout-<name>.txt`): entity keys, groups, group facts (§5.2), series descriptions.
- Property test (`perfy_testkit::check`): any permutation of the LP order of a fixture gives the same groups (up to
  numbering by lowest LP) and the same class per core; random hybrid layouts (1-4 classes, 0-8 clusters, HT on any
  subset) never panic and every LP is in exactly one group.
- Fault cases: overlapping or missing die records, an LP without a core record, EfficiencyClass values above 3,
  zero-sized caches, 64+ LPs in two processor groups.
- PDH instance names (PG-07, `providers/cpu_tests.rs`): two groups of 64 named by group; one NUMA node over two
  groups named "0,0" to "0,127"; two nodes in one group named by node and index, and by node and number; two
  balanced groups of 56; garbage names (duplicates, missing, too many, numbers beyond their type, totals only); a
  property test over random topologies (1-3 groups, 1-4 nodes that hold whole groups when they span several, any
  core order) and the names of a random scheme.

### 8.2 Fake IntelMSR module

- The PawnIO helper's existing `Exec` and `Locks` seams get a fake that answers `ioctl_read_msr` per (logical
  processor of the calling thread, MSR) from a register fixture, and records the LP of each call; the pinning code is
  tested by asserting that every per-core read ran on the intended LP, and that a read reported on another LP is
  discarded.
- Register fixtures (`crates/perfy-broker/tests/fixtures/intel-msr/<scenario>.txt`, values per MSR and core):
  `idle` (0x19C readout 60 at TjMax 100: 40 °C), `thermal-throttle` (bit 0 set, readout 0), `pl1-sustained` (0x64F
  bit 10, 0x1B1 bit 10), `pl2-burst`, `prochot-vrm` (bit 2 without bit 0), `unlimited-board` (PL1 = PL2 = 4095.875 W,
  lock bit set), `no-64f` (0x64F read fails with an error), `invalid-reading` (bit 31 clear), `all-ones`,
  `arrow-lake-tjmax-105`, `core-count-30` (more cores than `BOARD_VALUES`).
- Decoder tests in `perfy-model` (`board::intel_msr`): worked examples per field (for example 0x19C =
  0x8834_0000: valid, readout 0x34 = 52, 48 °C at TjMax 100; 0x610 = 0x00DC_8FA0_00DC_83E8 with power unit 1/8 W:
  PL1 125 W enabled, PL2 500 W enabled, Tau = 2^14 × 1.75 × 1/1024 s = 28 s with time unit 1/1024 s); a property test that every 64-bit value decodes without a panic and
  that values outside the physical range are kept as read (DEC-125); a `slow` campaign of 10^6 values per decoder.
- Allow-list tests: SG5-03 extended (§4.4); no expressible IntelMSR call names another function or address.
- Fault battery (testing.md §18): the IntelMSR source absent, not pinned, failing every read, hanging, returning
  garbage; the AMD sources, the store and the classifier keep working. On an AMD machine (this one) the IntelMSR
  module is never loaded (test with the real identity).
- `perfy-elevated-tests` gains entries that compile but are not run tonight (AGENTS.md §6).

### 8.3 Classifier and advice fixtures

- Classifier fixtures F16-F21 (analytics.md §13 format): F16 game on E-cores (i9-13900K layout, P-cores 0.15, E-cores
  0.65, 40 s) gives `ecore_misplaced`; F17 the same with Perfy in the foreground gives nothing; F18 PL1 plateau from
  broker bits gives `pl1_limit`; F19 plateau without the broker gives `probable_power_limit` (inferred) and a TVB-only
  drop of 3 % gives nothing; F20 game across both CCDs of a 7950X gives `ccd_split_game` and never `x3d_misplaced`;
  F21 PROCHOT without thermal gives `prochot`. Regression for CS-F01: an Intel all-core load at 240 W without limit
  data and with steady clocks gives no power tag.
- Advice goldens per fixture inventory (`crates/perfy-analyze/tests/fixtures/advice/cpu-<name>.txt`, golden
  `tests/golden/advice-cpu-<name>.txt`): D1, D5, D12, D13 and D14 for each CPU (the seven, the 9950X3D2 and a Xeon);
  telemetry rule goldens from synthetic rollups for GAME.ecores, X.power, X.vrm and the family wording of X.cooling and
  GAME.cpu1t.
- Wording tests: `wording_problems` empty for every new text; for every Intel fixture no text contains "CCD", "SMT",
  "V-Cache" or "X3D"; for every non-X3D fixture no text contains "V-Cache", "X3D" or the D5 configuration step; no text
  contains a number next to "Curve Optimizer", "PBO", "PL1" or "PL2" as an instruction (a list of forbidden forms in
  `words::problems`).
- Window tests (egui_kittest, AccessKit queries; `crates/perfy/tests/ui_cpu_families.rs`): for the keys and facts
  of each of its CPUs, the group labels of §5.3, no
  "CCD" on Intel, V-Cache marks only as §5.4, five distinct group colours on the 13900K, one group shown as "All
  cores", every page rendering with the group facts missing or absurd.

### 8.4 What testers confirm later (C-D7)

`perfy report --hardware` (compatibility.md §5) gains the fields below; each tester report becomes a scrubbed fixture
and a capability record, and turns the matching *(unverified)* marks of this document into measured facts. Format 1
(HR-1) covers T1 in part (the `emi` metrics and `emi.unknown_channels`) and T2 in part (the `cpu.pkgP.ccdC.*` facts);
T3 to T9 need readings or the broker.

| ID | Check | Needed for |
|---|---|---|
| T1 | EMI channel names and counts on Intel desktop | `cpu.power.cores`, `cpu.power.graphics` |
| T2 | CPU sets and SLPI-EX of a hybrid part: EfficiencyClass values, L2 records per cluster, die records, LP order (Raptor Lake and Arrow Lake) | §5.1 |
| T3 | PDH `Processor Frequency` per LP on hybrid parts against the MSR ratio | group frequencies, GAME.ecores ceiling |
| T4 | PDH `% Performance Limit` and its flags while throttling on Intel | possible L0 throttle tag |
| T5 | IntelMSR function name, input layout, per-thread execution; one snapshot of the seven MSRs per core | §4.2, §4.4 |
| T6 | 0x64F bit meanings on Alder, Raptor and Arrow Lake, by a forced PL1 load | `pl1_limit`, `pl2_limit` |
| T7 | Windows placement of a game when its window is covered, minimised or behind Perfy, on a hybrid part | `ecore_misplaced` conditions |
| T8 | SMN CCD readings on Zen 2, Zen 3 and Zen 4 desktop against HWiNFO | the CCD offsets of §3.2 |
| T9 | 8600G: CPU sets, Tctl, iGPU dedicated segment against the BIOS UMA setting | D12 |
| T10 | PDH `Processor Information` instance names on a machine with two NUMA nodes or more than 64 logical processors, the scheme the provider chose (PG-07), and the processor groups that each NUMA node record of `GetLogicalProcessorInformationEx(RelationAll)` lists (N4-COL-12: a node over two groups must list both for the node schemes to map the second group) | `cpu.busy` of every processor |

## 9. Implementation plan (2026-10-15 night)

The plan as written on 2026-10-15; it was carried out (PROGRESS.md #59, #60), and §1 to §8 describe the result.

Four tracks with disjoint file ownership, each in its own worktree and target directory (AGENTS.md §5). The
orchestrator alone edits `docs/dev/PROGRESS.md` and the root `Cargo.toml`, integrates with cherry-pick and runs the
gate on the combined tree (BC-100). Every track repeats AGENTS.md §15 in its brief and runs `cargo xtask check`
before each commit.

### 9.0 Order

1. Step 0 (orchestrator, first): the catalogue rows of §4.3 as `planned CS` in `crates/perfy-model/src/metrics.rs`
   and `docs/design/metrics.md`, and the tag names of §6.3 reserved in analytics.md §6 (no code). Each track later
   flips only its own rows to implemented.
2. In parallel: track A items CS-A1 to CS-A3 (perfy-win, perfy-collect); track B (all); track C items CS-C1 to CS-C3;
   track D (all).
3. After the DEC-150 change to `crates/perfy-analyze/src/label.rs` is committed: track A items CS-A4 to CS-A8 (every
   `perfy-analyze` file of track A waits, not only `label.rs`).
4. After CS-A4 (the new `Tag` variants) is integrated: track C items CS-C4 to CS-C6.
5. Integration: A1-A3, B, C1-C3 and D as they finish; A4-A8 then C4-C6 last; one combined gate before the last
   commit.

### 9.1 Track A: topology and classifier

- Files owned: `crates/perfy-win/src/cpu.rs`; `crates/perfy-collect/src/providers/{cpu,power}.rs` and their tests;
  `crates/perfy-collect/src/inventory_platform.rs` and its tests; `crates/perfy-collect/tests/fixtures/cpu/`,
  `tests/golden/cpu-layout-*`; then `crates/perfy-analyze/src/{label,tags,signals,mapper,mapper_tests,inventory,
  pipeline,explain,synth}.rs` and the classifier fixtures; docs: sensors.md §3.1-§3.3, analytics.md §3, §6, §13.
- Items: CS-A1 grouping rule (§5.1) with the seven fixtures, goldens and the property test; CS-A2 group and CPUID
  facts (§5.2); CS-A3 EMI channels by suffix (PP0, PP1, unknown) and the two PDH limit series; CS-A4 tags of §6.3
  (codes after DEC-150's) and their names; CS-A5 mapper and signals (per-class busy, generic package temperature and
  limits, broker throttle bits); CS-A6 family-aware limit tags and the plateau rule, removing `ppt_prior_w` (CS-F01,
  CS-F02); CS-A7 `ecore_misplaced`, `ccd_split_game`, `prochot`, `pl1_limit`, `pl2_limit`, `current_limit`; CS-A8
  Explain wording and fixtures F16-F21.
- Done when: the seven layouts give the groups of §5.1 and the facts of §5.2 (goldens); this machine's layout, keys
  and stored series are unchanged (golden of that layout, recompute of a stored week gives the same labels);
  F16-F21 and the CS-F01 regression pass; the fault battery passes with group facts missing; gate green.

### 9.2 Track B: Intel broker reads and AMD SMN layouts (security-gated)

- Files owned: `crates/perfy-broker/src/broker/{pawnio_calls,pins,pawnio_helper,pawnio_helper_tests}.rs` and a new
  `intel_msr.rs` beside them; `crates/perfy-model/src/board.rs` (new module `intel_msr`, `zen_thermal` offsets) and
  `board_tests.rs`; `crates/perfy-wire/src/broker.rs`; `crates/perfy-win/src/affinity.rs` (new: pin a thread to one
  LP, read the current LP, core rank) and its `lib.rs` line; `crates/perfy-collector/src/broker_client.rs`;
  `crates/perfy-elevated-tests/` entries; broker fixtures; docs: sensors.md §10, security-architecture.md §6-§7.
- Items: CS-B1 decoders (`board::intel_msr`) with worked examples and property tests; CS-B2 allow-list (`IntelMsr`
  module and calls, `Option<Bus>`, tests of §4.4); CS-B3 helper: vendor and model gating, per-core pinning with
  verification, cadences, failure per MSR; CS-B4 wire groups 7-9 and the collector's mapping to the series of §4.3
  (core rank to `coreK` through the collector layout's LP lookup); CS-B5 SMN CCD offsets for Zen 2-4 behind a
  "checked" flag that stays off until T8 (the code path is tested with the fake, the allow-list gains the 0x154 layout
  only when the flag's source check is done); CS-B6 fault battery entries and the elevated-test entries (compiled, not
  run).
- Security: nothing runs elevated or as a service tonight. Before any staged run: a `security-review` of the whole
  diff (new module, allow-list, wire format), the IntelMSR pin from the official release, and the CP.2 gate items
  (SG5-style checklist). The module stays `Unavailable{NotPinned}` until then.
- Done when: every IntelMSR call is `ioctl_read_msr` on one of the seven addresses (test); no expressible call writes;
  the fake module scenarios of §8.2 give the expected series, bits and failures; per-core reads are proven pinned in
  the fake; on this AMD machine the helper's behaviour and output are unchanged (existing tests and a golden of its
  calls); gate green.

### 9.3 Track C: advice rules

- Files owned: `crates/perfy-analyze/src/advice/` (new `cpus.rs` and `cpu_rules.rs`, plus `rules.rs`, `facts.rs`,
  `workload_rules.rs`, `words.rs`, `mod.rs` and their tests), `crates/perfy-analyze/tests/{advice,workload_advice}.rs`,
  `crates/perfy-analyze/tests/fixtures/advice/` and `tests/golden/advice-*`; docs: advisor.md §3, §6.2, §6.4, §11.
- Items: CS-C1 the CPU facts table (§7.5) with its parser or literal table tests; CS-C2 D5 scope (single-CCD X3D,
  9950X3D2) and D1 Intel microcode (CS-D6); CS-C3 D12 iGPU memory, D13 hybrid scheduling setup and D14 Intel limits
  (D14 reads broker series; without them it is not applicable); CS-C4 GAME.ecores; CS-C5 X.power, X.vrm and the
  family wording of X.cooling, GAME.cpu1t and BUILD.cpu (CS-F03); CS-C6 the never-say tests of §8.3 and goldens for
  the seven fixtures.
- Done when: every rule of §7.2 and §7.3 has fixtures for firing, ok, not applicable and insufficient evidence; the
  seven CPU goldens and this machine's existing goldens pass (this machine's texts unchanged except where a rule is
  new); `wording_problems` is empty for every text; gate green.

### 9.4 Track D: window labels

- Files owned: `crates/perfy/src/ui/cpu_view.rs`, `crates/perfy/src/ui/pages/now/{cpu_card,strip,cards}.rs`,
  `crates/perfy/src/ui/pages/history/{cpu,defaults}.rs`, `crates/perfy/src/ui/pages/{components,sensors,timeline}.rs`,
  `crates/perfy/src/ui/widgets/{heat_strip,tile}.rs`, `crates/perfy/src/ui/{model,fixture,source_names}.rs`,
  `crates/perfy/tests/ui_vcache.rs` and a new `crates/perfy/tests/ui_cpu_families.rs`; docs: ui.md (CPU section).
- Items: CS-D-1 group kinds from the facts (§5.2), with the fallback for old snapshots; CS-D-2 labels and hovers of
  §5.3 at every place that says "CCD" today (about 30 non-test string lines in 15 files at `bee42283`); CS-D-3 V-Cache marks of §5.4;
  CS-D-4 one-group layout ("All cores", no group row), up to five group colours, Intel power and temperature cells;
  CS-D-5 kittest coverage of §8.3 for the seven fixtures, and a dark-theme screenshot check of the Now and History CPU
  views for the 13900K fixture through the existing fixture mode.
- Done when: the seven fixtures render with the labels of §5.3 (AccessKit queries), no Intel fixture shows "CCD" or
  "SMT", this machine's views are unchanged (existing tests), every view renders with facts missing or absurd; gate
  green; the orchestrator audits the live window on this machine (unchanged) and the fixture views.

## 10. Decisions

| ID | Question | Options | Recommendation |
|---|---|---|---|
| CS-D1 | Entity form for Intel core groups | (a) reuse `cpu/pkgP/ccdC` as "core group", kind in facts; (b) a new level `cpu/pkgP/grpG` with its own catalogue entity form | (a): no store, catalogue or UI parser change, and AMD keys stay as they are; the cost is that "ccd" in keys means "core group" (documented in metrics.md) |
| CS-D2 | E-core granularity | (a) one group per cluster of 4; (b) one group for all E-cores | (a): clusters share an L2 and a sensor; the window can still sum them; the classifier uses per-class means either way |
| CS-D3 | V-Cache mark on a single-CCD X3D | (a) absolute L3 threshold (≥ 64 MiB, AMD only) for marks, relative rule for placement; (b) no mark without a second CCD | (a): the user sees the V-Cache fact; placement logic stays strict |
| CS-D4 | `MSR_CORE_PERF_LIMIT_REASONS` 0x64F | (a) read on the model list, failure per MSR handled; (b) not read: only the architectural power-limitation bit | (a): it is the only register that names PL1 and PL2; a model without it degrades to (b) |
| CS-D5 | Per-core VID from 0x198 | (a) read and store `cpu.voltage.core` per core; (b) not read | (a), low cost, read only; decoding marked unverified until T5 |
| CS-D6 | D1 Intel microcode check | (a) facts row with Intel's fixed revision and affected list, lower bound; (b) no Intel microcode check | (a); the revision, 0x12F of May 2025, was read in Intel's announcement on 2027-01-01 (724); the list is not confirmed at a facts review (a network step): since 250 (ADVICE-FACTS) D1 gives a microcode fix one severity, Warning, on both vendors, the unverified fact lowering the confidence; D14 stays Info until then |
| CS-D7 | D14 without broker data | (a) not applicable; (b) insufficient evidence card | (a): most Intel users will not install PawnIO; an always-present "insufficient evidence" card is noise |
| CS-D8 | Expiry of CPU specification facts | (a) never (released specifications do not change); (b) 90 days like other product facts | (a); default profiles and microcode keep the lower-bound rules |

## 11. Next steps

1. Done: step 0, catalogue rows and reserved tag names (§9.0); the broker-read rows are still marked
   `Planned("CS")` in `metrics.rs`.
2. Done: tracks A, B, C, D as §9.
3. Open: CP.2 gate for track B before any staged elevated run: the checklist of
   [../security/gate-checklists.md](../security/gate-checklists.md) §13 (CP2G-01 to CP2G-12: the module's and the
   driver's MSR semantics, the IntelMSR pin from the official release, the staged Intel batch, a security review of
   the diff, the processor check and the restore with more than 64 logical processors).
4. The effective power mode is built: the collector's `power` source stores it as `power.effective_mode`
   (`EFFECTIVE_POWER_MODE_V2`, LAP-03, sensors.md §18; LAP-T16 keeps it in the collector unless session 0 never
   reports Game Mode). Open: the power-mode setting fact `power.mode` that D13 and GAME.ecores read (LAP-09, after
   the choice of its source, LAP-D4, DEC-164); nothing writes it.
5. Open: facts refresh with network (after approval): CPU specifications, Intel default profiles, the list of models of
   the Raptor Lake microcode fix (its revision: done, 2027-01-01); remove the *(unverified)* marks that it confirms.
6. Tester reports T1-T9 (C-D7), first T2 and T5 on a Raptor Lake or Arrow Lake machine, T8 on a Zen 3 or Zen 4
   machine.
7. Intel boards (CP.3: Super I/O chips) and Intel DIMM temperatures (CP.4: SmbusI801) stay separate items.
