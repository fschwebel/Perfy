# Proposal: "Know your PC", lessons chosen for the user's own machine

A new window page that teaches what matters about the user's own PC, in plain words and with the user's own
numbers: why half the cores of a 3D V-Cache processor are better for games, what an EXPO profile is and why a BIOS
update resets it, why an NVMe drive at 100 % active time is not full. Each lesson is shown only when it applies to the
hardware Perfy has read (no Intel lesson on an AMD PC, no battery lesson on a desktop), ranked by what the user's own
data shows, and linked to the page where the user can see it. Requested by the user on 2026-11-01 as a "Performance
university".

Status: proposal, 2026-11-01. Decisions L1 to L10 (section 8) are the user's; nothing is implemented.

## 1. Principles

1. **Only what applies.** A lesson has a condition over the facts Perfy reads (inventory, catalogue, source states,
   stored workloads). It is shown when the condition is known to hold, never when it is unknown or false (fail closed),
   so a reader never meets a topic about hardware the PC does not have.
2. **The user's own PC, not a textbook.** Lessons carry the user's values (cores and their caches, the memory's rated
   and running speed, the graphics card's memory and board power, drive buses) and, where it helps, the user's own
   history ("in your games of the last 7 days, the second CCD was parked 92 % of the time"), each with a button to the
   page that shows it.
3. **Ranked by relevance.** First what the user's data points at (an active Advice item, a resource that limits a
   workload often, a part that changed recently), then the essentials not read yet, then the rest.
4. **Explain, never instruct beyond Advice.** Lessons explain; Advice says what to do. A lesson may link to an Advice
   item. It never gives a value to type (BIOS, overclocking, voltages), the rule Advice follows (advisor.md, words
   rules), and never contradicts an Advice item.
5. **Every claim has a source.** Measured by Perfy (a series or fact on this PC), from Perfy's reviewed facts tables
   (per CPU family, GPU model, with their date), or general knowledge reviewed with the lesson; a value Perfy infers is
   marked as inferred, as in Advice. No external link and no network access (Perfy has none by design).
6. **Private and offline.** Content ships with the window; which lessons were read is kept only in the window's local
   settings; nothing is sent anywhere.

## 2. How the selection works

Each lesson is data: an ID, a title, a condition, relevance signals, a body with slots, its sources, and links.

| Part | What it is | Example |
|---|---|---|
| Condition | A predicate over facts: equality, presence, comparisons and counts over fact keys, a source's state, a workload seen in the last 30 days | `cpu.vendor = AuthenticAMD and any(cpu.pkg*.ccd*.l3_bytes >= 64 MiB)`; `battery.count > 0`; `source(presentmon) ok`; `workload(AI) seen` |
| Unknown facts | A missing fact makes the condition unknown: the lesson is hidden, or shown in its general form with "Perfy could not tell whether this applies to your PC" when the lesson says so | a CPU outside the facts table |
| Relevance | Signals with weights: a linked Advice item (Alert, Advised, early signal), a limiter share in a workload above a threshold, an inventory change of the lesson's part in the last 14 days, not read yet | GAME time GPU-limited over 20 % ranks the GPU lessons up |
| Slots | Values filled from facts and stored data, in SI units, through the window's sanitizer; a slot whose value is absent removes its sentence (no "unknown" text) | `{ccd0.l3}` = 96 MiB |
| Variants | One lesson, wording per vendor or platform, chosen by condition | power limits: PPT, TDC and EDC on AMD; PL1, PL2 and Tau on Intel |
| Links | Pages and ranges: History with the series selected, Timeline at a session, the Advice item, Sensors & coverage | "Show in Timeline" |

When a lesson's facts change (a new graphics card, a BIOS update), it is marked "updated for your PC" and ranks up for
14 days. Lessons never appear or vanish while the user reads them: the set is computed when the page opens and when
the inventory changes.

## 3. Curriculum

Ten modules. "Applies when" is the condition; modules 1 to 5 hold the essentials. Lesson IDs are LRN-<module>.<n>.

| Module | Lessons (applies when) |
|---|---|
| 0 Reading Perfy | 0.1 What Perfy measures, how often, and what it estimates (always; the number of sources read on this PC). 0.2 "Limited by": one resource at a time limits a workload (always; this PC's top limiters of the last 7 days). 0.3 Frame time, FPS, 1 % lows and stutter (frame timing available) |
| 1 Processor | 1.1 Cores, threads and the main thread (always). 1.2 Boost, power and temperature limits: AMD PPT, TDC, EDC and Tctl, or Intel PL1, PL2, Tau and TjMax (by vendor). 1.3 3D V-Cache: two kinds of CCD, which suits games, the V-Cache driver and Game Bar, "CCD parked" on Timeline (a CCD with the large L3). 1.4 Performance and efficient cores, Thread Director, games on E-cores (Intel hybrid). 1.5 Two core types on AMD, compact cores (AMD, two efficiency classes). 1.6 SMT (cpu.smt). 1.7 Microcode and the BIOS (cpu.microcode) |
| 2 Memory | 2.1 Capacity, the commit limit and the page file (always). 2.2 Rated and running speed: EXPO on AMD, XMP on Intel (memory speed facts; "your modules are rated 6000 MT/s and run at 6000"). 2.3 Channels and slots (memory.slot facts: two modules in the right slots). 2.4 Bandwidth limits: local AI on the CPU, compiling (MEM_BW seen) |
| 3 Graphics | 3.1 GPU-bound and CPU-bound (a render GPU). 3.2 Graphics memory and a spill (VRAM limits seen, or AI on the GPU). 3.3 Board power limit and hotspot: AMD Software's power slider or NVIDIA's power target (by GPU vendor; GAME.gpupower). 3.4 Upscalers: FSR, DLSS, XeSS by the card's maker. 3.5 Resizable BAR; Smart Access Memory only with an AMD processor and an AMD card. 3.6 Integrated and discrete graphics, which card draws the frames (two GPUs). 3.7 Displays: refresh rate, VRR, VSync and frame caps (display facts; CAPPED seconds) |
| 4 Storage | 4.1 NVMe, SATA SSD and hard disk (disk buses). 4.2 Active time is not saturation on NVMe: throughput and latency (an NVMe drive). 4.3 Fill level, wear and health (health series). 4.4 Antivirus scans and builds (BUILD.defender seen) |
| 5 Power and cooling | 5.1 The wall power estimate and what is measured (always). 5.2 Cooling and lost clock speed; why stress tests are left out of Advice (X.cooling inputs). 5.3 Windows power plans and the effective power mode (power facts). 5.4 Board power delivery (X.vrm seen) |
| 6 Your workloads | 6.1 How Perfy tells games, VR, builds and local AI apart (always). 6.2 Games (GAME seen). 6.3 VR: encoder and wireless links (VR seen). 6.4 Local AI: model in graphics memory, split, or on the CPU; the cache that grows with the context (AI seen). 6.5 Compiling: all cores, the link step, antivirus (BUILD seen) |
| 7 BIOS, firmware and drivers | 7.1 What a BIOS update resets (memory profile, Resizable BAR, fan curves) and how Perfy checks it afterwards (a BIOS change stored). 7.2 Graphics driver installs, the V-Cache driver (driver facts) |
| 8 Laptops | 8.1 Battery wear: design and full-charge capacity, cycles (a system battery). 8.2 Battery and mains, Energy saver, Modern Standby (battery or sleep facts). 8.3 Switchable graphics: a sleeping discrete GPU (two GPUs on a laptop chassis) |
| 9 Windows and background | 9.1 Background work that costs performance: scans, indexing, updates (always). 9.2 Game Mode and Game Bar, and why the V-Cache driver depends on Game Bar (Windows; the V-Cache lesson's condition). 9.3 What Perfy itself costs (always) |

A first release (L10) would hold about 15 lessons: 0.1, 0.2, 1.1, 1.2, 1.3, 1.4, 2.1, 2.2, 3.1, 3.2, 3.3, 4.1, 4.2,
5.2 and 7.1, which cover AMD and Intel desktops with one graphics card of either maker.

## 4. Example: lesson 1.3 on a Ryzen 9 9950X3D

> **Your processor has two kinds of core complex**
>
> Your processor has two CCDs of 8 cores each. CCD 0 has 96 MiB of L3 cache (3D V-Cache); CCD 1 has 32 MiB and
> clocks higher. A game whose working data fits in the larger cache runs faster on CCD 0; work that uses every core,
> such as compiling, uses both.
>
> While a game runs, AMD's V-Cache driver (installed and running on your PC) parks CCD 1, so the game's threads stay
> on CCD 0. It relies on the Xbox Game Bar recognising the game. Perfy's Timeline marks those seconds "CCD parked".
>
> On your PC: in the games of the last 7 days, CCD 1 was parked 92 % of the time. [Show in Timeline]
>
> More detail: what happens when a game is not recognised, and how Advice D5 checks where a game's threads ran.

Every number comes from a fact or the stored labels (`cpu.pkg0.ccd*.l3_bytes`, `cores`, `x3d.driver_state`, the
"CCD parked" tag share). On a Core i9 with performance and efficient cores, lesson 1.4 takes this place instead, and
1.3 is not shown.

## 5. The page

- A side-bar entry (L1, L2) with two sections: "For your PC" (the ranked lessons, essentials first, a dot on unread
  ones) and "All topics" (the lessons that apply, by module).
- A lesson view: the essentials, a "More detail" part (L4), the user's values and history, the buttons to the pages,
  and its sources line ("measured on your PC", "from Perfy's processor table, 2026-10", "general").
- Links into it: "Why?" on Advice items, the Hardware support card's rows, Now's limiter line (later).
- AGENTS.md section 15: the page renders with no connection (lessons whose facts are not read stay hidden; the general
  lessons show), with any subset of facts and with absurd values (slots fail to their sentence's removal).

## 6. Content, wording and tests

- **Storage**: one Markdown file per lesson embedded in the window at build time (`include_str!`), with a small header
  block for the ID, condition, relevance, slots and links, parsed at start with bounded sizes; no new crate. Text
  stays reviewable in the repository like CHANGELOG.md.
- **Wording**: the window's words checks (words::problems) on every text and every filled slot; no item ID, no value
  to type; SI units; vendor names only where the condition holds; the inferred mark where a value is inferred.
- **Tests**: golden lists of the visible lessons for fixture machines (an AMD X3D desktop like this one, an Intel
  hybrid laptop, an NVIDIA desktop, an integrated-graphics mini PC, an NPU laptop); a property test over random fact
  sets that no lesson whose condition names one vendor shows on another; slot filling with absent, NaN, huge and
  hostile values never panics and never prints markup; kittests in both themes and at narrow widths; a test that every
  lesson's links name existing pages and series.
- **Review**: each lesson's claims are checked against the design documents (cpu-support.md, analytics.md,
  advisor.md, sensors.md) and the facts tables; a lesson that cannot cite one is marked general and reviewed as text.

## 7. Phases and effort

| Phase | Content | Effort (agent time) |
|---|---|---|
| P1 | The selection engine (conditions, slots, relevance), the page, the 15 lessons of section 3, tests | about 12 h, in two tracks (engine and page; lessons) |
| P2 | The user's history in lessons (shares, mini-charts), links from Advice and the Hardware support card, "updated for your PC" | about 6 h |
| P3 | The other modules (laptops, VR, local AI, storage health, Windows), about 25 lessons | about 10 h |
| P4 | Lessons from testers' platforms (Intel CP.2, NVIDIA CP.1) once their data is checked | with those gates |

## 8. Decisions for the user

| # | Question | Options | Recommended |
|---|---|---|---|
| L1 | Name in the side bar | A "Know your PC"; B "Learn"; C "Performance university"; D "Your PC explained" | A: short, and says the lessons are about this PC |
| L2 | Where it lives | A a side-bar page plus "Why?" links from Advice and the Hardware support card; B links only, no page; C under Settings, About | A |
| L3 | Topics for other hardware | A hidden, with a line "N topics are for other hardware" and a "Show all topics" switch, off by default; B never shown; C always shown with a "not on your PC" mark | A |
| L4 | Depth | A essentials plus "More detail" in each lesson; B one level | A |
| L5 | The user's own numbers in lessons | A yes, from facts and stored data; B general text only | A |
| L6 | Remember read lessons | A in the window's local settings; B no | A |
| L7 | History mini-charts in lessons | A in P2; B in P1 | A |
| L8 | Tone | A plain second person ("your processor"), each term defined once; B neutral third person | A |
| L9 | Self-check questions or progress badges | A none; B optional questions at a lesson's end | A |
| L10 | First release | A the 15 lessons of section 3 (AMD and Intel desktops, one GPU of either maker); B every module at once | A |
