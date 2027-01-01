# Perfy

Perfy is a hardware and performance monitor for Windows 11 desktops. While you game, build software, render video or
run a local AI model, it records the PC's sensors and performance counters once per second, works out **which
component limits the workload**, and lists **the changes that would help, free ones first**.

**Support is most complete on AMD Ryzen processors and Radeon graphics cards.** Intel and NVIDIA support is partial;
the Components page shows what Perfy can and cannot read on your PC. Report a missing or wrong value in a GitHub
issue: Components copies the report and opens the "Hardware support" form in your browser, and you paste the report.
Developer guide:
[docs/dev/README.md](docs/dev/README.md).

## Screenshots

### Now: what is my PC doing at this moment?

The processor (CPU), the graphics card (GPU), memory, the frame rate of your game, the drives, the network and the
power used, each in its own tile. Further down the page, bars show how close the processor is to its power and
temperature limits. Tell Perfy which power supply you have, and it also estimates what the whole PC draws and, with
your electricity price, what today has cost.

![Now page](docs/screenshots/now-dark.png)

### Advice: what should I change first?

One list, with the most useful change at the top and free fixes before purchases. Perfy checks how your PC is set up,
for example whether the memory runs at the speed it was sold for, and what slows down your games and your work. Open
an item to read why it is there, what it costs, how sure Perfy is and what to do. **Perfy suggests buying something
only when the same problem keeps coming back.**

![Advice page](docs/screenshots/advice-dark.png)

### Measurements: what happened last night, or last month?

Charts of everything Perfy has recorded, from the last 15 minutes to the whole history. You do not need to know which
values to look at: pick a question, such as "Is it running hot?" or "Is memory running out?", and Perfy shows the
charts that answer it. Where a chart has a hole, Perfy says why, for example because the PC was asleep.

![Measurements page with the memory view](docs/screenshots/history-dark.png)

### Bottlenecks: what was holding my PC back?

A coloured strip shows, second by second, which part set the pace. In this picture it is the graphics card (orange)
during a game, then the processor (blue) while a program is being built. Click any moment, and Perfy explains what
limited the PC just then, how sure it is, and how close the other parts were to their limits.

![Bottlenecks page with one second explained](docs/screenshots/timeline-dark.png)

### Compare: did that change help?

Pick a change, such as a new driver or a faster memory setting, and Perfy puts the time before it and the time after
it side by side: frame rate, temperatures and more. Each result comes with its margin of error, and Perfy warns you
when the two periods are too different for a fair comparison. You can also compare any two periods of your choice.

![Compare page](docs/screenshots/compare-dark.png)

### Know your PC: how do its parts work?

Short explanations of the parts inside your PC, with its own values as examples. The topics that matter most for your
PC come first, and a label marks those that explain an item of your Advice page. Each topic starts with the essentials
and has more detail for the curious.

![Know your PC page](docs/screenshots/learn-dark.png)

### Settings: make Perfy yours

Dark or light colours (or the same as Windows), the size of the text, the way numbers are written, your power supply
and your electricity price. You also choose how long Perfy keeps its history, and see how much disk space each choice
takes. One button stops the recording.

![Settings page](docs/screenshots/settings-dark.png)

### Components: what is in my PC, and what can Perfy read?

One line per part, with its name, its main values and how completely Perfy can read it. Open a line for the details.
When Perfy cannot read something, it tells you why.

![Components page](docs/screenshots/components-dark.png)

### And two more pages

Sessions & events lists your games and longer tasks one by one, and events such as a driver update or the PC going to
sleep. About shows Perfy's version and licence, how much of your PC Perfy itself uses, and whether everything it reads
from is working.

## What Perfy does

- **Finds what sets the pace.** For every second, Perfy works out which part holds the PC back: the graphics card and
  its memory, the processor (all of it, or the one core that does most of the work), the main memory, a drive, the
  network, or a limit on the frame rate. It tells you how sure it is, and why.
- **Measures whether a change helped.** Perfy compares the time before and after a new driver or a new setting, from
  your normal use of the PC: there is no test to run.
- **Starts with what is free.** Settings of Windows and of the motherboard (its BIOS) come before anything you have to
  buy. When Perfy suggests a purchase, it says how much faster the PC could get at most, or that it cannot tell.
- **Explains games and local AI.** In a game, you see whether the graphics card, the processor or the screen's refresh
  rate limits the frame rate. With an AI model on your PC, you see when the model no longer fits in the graphics
  card's memory and slows down.
- **Keeps the history you want.** Choose how long Perfy keeps its records, so you can go back to the evening a game
  started to stutter.
- **Stays out of the way.** The background parts are designed to use less than 0.1 % of a processor with 8 cores
  and 16 threads, on average. While you play, the tool that measures the frame rate may use as much again.
- **Keeps your data on your PC.** Nothing is sent anywhere ([Privacy and security](#privacy-and-security)). The parts
  that need administrator rights are small, they only read the hardware, and every change to them gets a security
  review before it runs with those rights.

## Features in detail

This part is for readers who know the technical terms.

- Sampling once per second for most metrics:
  - CPU: load, clocks, power, AMD's limits for power (PPT) and current (TDC and EDC), the temperature the processor
    regulates itself by (Tctl), the temperature of each block of cores (CCD), per-core voltages.
  - GPU: load, clocks, power, temperatures, VRAM, fan.
  - Memory: use, commit, DIMM temperatures.
  - Storage: throughput, latency, NVMe health.
  - Network, motherboard sensors and fans, supported AIO coolers, the foreground application and the top processes.
- Frame timing of the foreground game through PresentMon, Intel's open-source tool: frame rate, median (p50) and slow
  (p99) frame times, CPU and GPU busy time per frame, and latencies.
- Estimated power of the whole PC at the wall, from the CPU and graphics card power and the power supply's
  efficiency, with the energy and its cost per day and per session.
- A classifier that labels each second with the workload (game, build, render, AI, VR, virtual machine, media,
  other), the state (idle, not limited, limited, capped) and the limiting resource. Each label has a confidence and a
  trace that explains the decision.
- Advice from stored evidence: checks that apply from the first day (BIOS age, memory speed, Resizable BAR and
  others) and advice per workload.
- Before and after comparison with bootstrap confidence intervals. `perfy run` and `perfy mark` label benchmark runs.
- A budget of 1.5 % of one CPU thread on average for the background processes (15 ms of CPU time per second), and the
  same again for PresentMon while it measures a game. The window is measured separately.
- Compact storage of less than 1 byte per sample, with summaries kept for a year and longer
  ([Data and retention](#data-and-retention)).
- Markdown reports and CSV exports, redacted by default.

Perfy reads NVIDIA graphics cards through NVIDIA's NVML library. Intel graphics get the values that Windows itself
provides, such as load and temperature. The tray icon is planned and not built yet.

## How Perfy is built

```mermaid
---
title: "Perfy's parts"
---
flowchart TB
    subgraph SESSION["Your Windows session"]
        ui["<b>Perfy window and perfy command</b><br/>perfy.exe<br/>Runs while you use it"]
        agent["<b>Perfy agent</b><br/>perfy-agent.exe<br/>Starts at sign-in: graphics card sensors,<br/>the program in front, Game Mode, the cooler"]
    end
    subgraph SERVICES["Background services, no window"]
        coll["<b>Perfy service</b><br/>perfy-collector.exe, service 'Perfy'<br/>No administrator rights. Reads Windows<br/>counters every second, stores them, finds<br/>what limits the PC, writes the Advice"]
        db[("<b>Perfy's data</b><br/>C:\ProgramData\Perfy\data")]
        pm["<b>PresentMon</b><br/>Frame timing of the game in front;<br/>component 'Frame timing', on by default"]
        broker["<b>Hardware sensors service</b><br/>perfy-broker.exe, service 'PerfyBroker'<br/>The only part that runs as SYSTEM;<br/>reads sensors, changes nothing"]
    end
    subgraph OTHERS["From their publishers, used when present"]
        gpu["<b>Graphics driver</b><br/>AMD (ADLX, ADL) or NVIDIA (NVML)"]
        cooler["<b>AIO cooler</b><br/>A supported liquid cooler on USB"]
        rm["<b>AMD Ryzen Master Monitoring SDK</b><br/>CPU temperature, power limits,<br/>per-core voltages and clocks"]
        pawn["<b>PawnIO</b><br/>Motherboard sensors and fans;<br/>on AMD CPUs, CCD and memory temperatures"]
    end

    ui -- "pages, reports, exports" --> coll
    agent -- "sensor values every second" --> coll
    agent -- "reads" --> gpu
    agent -- "reads" --> cooler
    coll -- "writes and reads" --> db
    coll -- "starts for the game in front" --> pm
    coll -- "asks for readings" --> broker
    broker -- "loads in a helper process" --> rm
    broker -- "loads in a helper process" --> pawn

    classDef perfy fill:#438dd5,stroke:#2e6295,color:#ffffff
    classDef perfyOptional fill:#438dd5,stroke:#2e6295,color:#ffffff,stroke-width:3px,stroke-dasharray:6 4
    classDef systemOptional fill:#b8461b,stroke:#7f3012,color:#ffffff,stroke-width:3px,stroke-dasharray:6 4
    classDef otherOptional fill:#6b6b6b,stroke:#4d4d4d,color:#ffffff,stroke-width:3px,stroke-dasharray:6 4
    class ui,agent,coll,db perfy
    class pm perfyOptional
    class broker systemOptional
    class gpu,cooler,rm,pawn otherOptional
```

Key: solid border = always installed with Perfy, dashed border = optional. Blue = Perfy's own parts, orange = the
only part that runs as SYSTEM, grey = software and devices from other publishers. The setup page offers the two
optional components: Frame timing (PresentMon) and the hardware sensors service, which it shows when it finds the
Ryzen Master SDK or PawnIO. Without an optional part, Perfy keeps working with fewer readings, and Components shows
which readings each part gives on your PC. The agent is always installed but runs only while you are signed in.

## Privacy and security

Perfy reads hardware sensors, and some of them need administrator rights. The privileged part is kept small, and the
data stays on the PC.

- **Perfy has no network access. Its data, reports and exports stay on the PC.** There is no online account, and updates
  come from a new package that you install. The one exception that you trigger is the button "Open the issue form" on
  the Hardware support card: it asks Windows to open Perfy's issue form on GitHub in your default browser, and the
  browser makes the connection, not Perfy. Nothing is sent: you paste the report yourself.
- The background service runs under the virtual account `NT SERVICE\Perfy`, without administrator rights. The
  optional hardware sensors service (the broker) is the only part that runs as SYSTEM. It hosts the two sensor
  readers that need it: the Ryzen Master SDK and PawnIO.
- The account that installed Perfy is its reader. The window and the `perfy` command read the data through the
  service, which accepts that account and administrators. Other user accounts can neither read the data folder nor
  connect to the service.
- **Perfy reads sensors and leaves fan curves, voltages and clocks unchanged. It installs no driver.**
- Optional components come from their publishers, and Perfy checks each one before using it:

  | Component | Unlocks | When it is missing |
  |---|---|---|
  | AMD Ryzen Master Monitoring SDK (tested: 3.1.1.5478; AMD CPUs only), from https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html | CPU Tctl, PPT/TDC/EDC limits, per-core voltages and clocks | those values show "not available" |
  | PawnIO (tested: 2.2.0), from the PawnIO project's signed releases, installed without the "expose to non-administrators" option | motherboard temperatures, voltages and fans of boards with a Nuvoton NCT6687D (MSI boards so far); on AMD CPUs also the per-CCD and DIMM temperatures | those values show "not available" |

  Both are read through the hardware sensors service, which setup offers when it finds one of them.

  If PawnIO was installed with the "expose to non-administrators" option, Components shows a warning.
- Reports and exports leave out personal details by default: user and computer names, profile paths, e-mail
  addresses, serial numbers and network identifiers. Perfy records the foreground application by its program name
  only, and does not read window titles.

[docs/dev/README.md](docs/dev/README.md#25-security-model) describes how these rules are enforced: processes and
accounts, pipe checks, the staged administrator flow and import checks.

## Requirements

- Windows 11 x64 on an Intel or AMD processor. Perfy does not run on ARM processors: Windows on ARM PCs (for example
  Snapdragon PCs) and Apple Silicon Macs, including Windows in a virtual machine on them.
- Nothing else to install first: the package carries the Visual C++ runtime it needs.
- An SSD for the data folder (`C:\ProgramData\Perfy\data`).
- For the AMD-specific sensors: an AMD Ryzen CPU, an AMD Radeon GPU and the optional components above.

## Install

Download the installer package, `perfy-<version>-x64.msi`, from the
[Releases page](https://github.com/fschwebel/Perfy/releases), or build it from source
([docs/dev/README.md](docs/dev/README.md#44-package-and-install)); the AMD SDK headers are optional for the build, and
the package does not depend on the PC it was built on. Check the package's SHA-256 against the one that GitHub
shows beside it on the Releases page (in PowerShell: `Get-FileHash <path of the package>`), then double-click it in File
Explorer from your own session.

The package is not code-signed, so Windows names no publisher for it: Microsoft Defender SmartScreen may show
"Windows protected your PC" (click More info, then Run anyway), and the administrator prompt shows the publisher as
Unknown. With Smart App Control on (Windows Security > App & browser control > Smart App Control), Windows blocks
unsigned installers, and Perfy cannot be installed on that PC.

The page "Install Perfy" lists the
optional components as check boxes: Frame timing, and the hardware sensors service when AMD's Ryzen Master
Monitoring SDK (on an AMD CPU) or PawnIO is found (it runs as SYSTEM and only reads sensors). On an AMD CPU without
the SDK, the page says what the SDK adds and links to AMD's download page; other CPUs see nothing about it. Your
account becomes Perfy's reader, and the page names it. Click Install and approve the Windows prompt. A double-click
on a newer package upgrades Perfy and keeps its components, reader, settings and data.

In Perfy's window, About, Installation, **Change components** opens Perfy's setup, where you can change the
components, repair Perfy or remove it; Windows asks for an administrator's approval (an administrator's name and
password on a standard account). Settings > Apps > Perfy > Modify opens the same page, but a standard account can
only repair there.
[docs/install.md](docs/install.md) has the steps, and the staged commands for scripted installs (a short command
pasted into a PowerShell window started with Run as administrator).

## First run

- The `Perfy` service starts at the end of the install. Open Perfy from the Start menu (shortcut "Perfy").
- The window starts the agent by itself, unless the agent is turned off in Windows' Startup apps; the agent also starts
  at each sign-in. While no agent runs, Now shows "No Perfy agent in this session" and a **Start Perfy agent** button,
  which About also has. The agent reads the GPU's power, clocks and fan, the cooler, Game Mode and the foreground
  application.
- The first sample arrives within 2 s.
- Full advice for a workload needs enough data about it. For games, that is at least 3 sessions and 3 hours on 2
  days or more. Advice shows the progress of each workload, and a first finding before that as an early signal.
- About lists every source, and for an unavailable one the reason, such as a missing component or no running
  agent; Components shows the same per component.

## Command line

Run `perfy` as the reader account. `perfy --help` prints the full text.

```
perfy                       open the window (as the Start-menu shortcut does); one window per user and
                            session: a second start brings the open window to the front
perfy mark start <label>    record the start of a labelled period (a benchmark, a test run)
perfy mark stop <label>     record its end
perfy run [--workload render] --label <label> -- <command> [<argument>...]
                            run a command between a start and a stop mark; record its wall time, exit code
                            and the CPU time of its process tree, which counts as Compiling, or as Rendering
                            with --workload render
perfy report [--out <file>] [--no-redact] [--at <utc>]
                            Markdown report: day-0 checks, advice per workload, changes and runs; it names the
                            programs it advises on, so read it before you share it
perfy report --hardware [--out <file>] [--no-redact]
                            Markdown report of this computer's hardware for an issue: hardware support,
                            each source's status and read counts, the sensors' readings of the last 10
                            minutes, vendor file versions and the hardware inventory; no program names
perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]
                            CSV of the stored series of a window (at most one day; raw data is kept 1 to 30 days
                            or forever, by the history size in Settings)
```

The installer does not add Perfy to `PATH`, so give the full path. PowerShell runs a quoted path only after `&`
(`& "C:\Program Files\Perfy\perfy.exe" report --out perfy-report.md`, or
`& "C:\Program Files\Perfy\perfy.exe" report --hardware --out perfy-hardware.md`); Command Prompt takes the quoted
path alone. The Hardware support card on Components has three buttons for a report of what Perfy reads on your PC:
"Copy the report" puts the redacted hardware report on the clipboard, "Open the issue form" asks Windows to open the
"Hardware support" form of Perfy's GitHub project page in your browser (Perfy makes no connection itself), and "Save
the report" writes the same report to a new file in your Documents folder. It is the report `perfy report --hardware`
writes (which also prints the form's address after its "written to" line), and it holds no program names and no
record of what you did (its readings are the sensors' temperatures, clocks, power and fans). To report a missing or
wrong value, copy the report, open the form with the button and paste the report.

Example in PowerShell: run `& "C:\Program Files\Perfy\perfy.exe" run --label build -- cargo build --release` twice
before a change and twice after it, then compare the two groups of runs on the Compare page ("Runs of a label").

## Data and retention

You choose how much history Perfy keeps in Settings, History and recording. The default, 1 year + summaries forever, keeps:

| Data | Kept |
|---|---|
| Raw samples (1 s for most metrics) | 30 days |
| 1-minute rollups | 365 days |
| 1-hour rollups, events, workload sessions, labels | indefinitely |
| Inventory snapshots | always, with every choice |

The shorter choices (1 day, 1 week and 1 month keep everything for that time; 1 year keeps the per-second data 1
month and the summaries 1 year) delete older data at a nightly maintenance, after a confirmation and a 12-hour delay
during which the change can be undone. Everything forever keeps the raw samples and
the 1-minute rollups indefinitely too, so its disk use grows without bound. The size of the history depends on the
PC (its sensors, drives and processes) and on how many hours a day it runs, so Settings shows, next to each choice,
the size it reaches on your PC, estimated from the days Perfy has measured there.

Perfy writes the data to `C:\ProgramData\Perfy\data` every 5 seconds. Window preferences are in
`%APPDATA%\Perfy\ui.toml`. The service settings are in `C:\ProgramData\Perfy\config.toml`, which only
administrators can change.

## Uninstall

Uninstall in Settings > Apps (from an administrator account; from a standard account, Perfy's window, About,
Installation, **Change components**, then Remove Perfy) removes the services and everything else Perfy installed,
and keeps your data in `C:\ProgramData\Perfy`, so that a later install continues with it. To delete the data too,
use Modify, Remove Perfy
with **Also delete Perfy's recorded data and settings** checked (or delete that folder as an administrator
afterwards). Your own preferences and logs (`%APPDATA%\Perfy`, `%LOCALAPPDATA%\Perfy\logs`) stay in place. The
staged uninstall commands do the same for scripted runs. See
[docs/install.md](docs/install.md#6-change-repair-or-remove-settings--apps) for details.

## Development

[docs/dev/README.md](docs/dev/README.md) has the architecture diagrams, the crate map, the build and test commands,
and the console host that runs the window without the installed service. [AGENTS.md](AGENTS.md) has the rules that
apply to every change.

## Licence

Perfy is free software under the GNU General Public License, version 3 or (at your option) any later version (SPDX
`GPL-3.0-or-later`, see [LICENSE](LICENSE)). It comes with no warranty ([DEC-155](docs/decisions.md)). Third-party
components keep their own licences: [docs/security/dependencies.md](docs/security/dependencies.md) lists each crate
with its licence, and About names the UI framework, the bundled fonts and icons and the two crates under BSL-1.0.
