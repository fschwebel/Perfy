# Perfy

Perfy is a hardware and performance monitor for Windows 11 desktops. A background service records the PC's sensors
and performance counters once per second while you use it, for example to play a game, build software or run a local
AI model. For each second, Perfy works out which component limits the current workload, and its Advice page lists the
changes that would help, starting with the free ones.

Status: in development. There is no published release package yet; you build the MSI package from source and install
it on the same PC. Support is most complete on AMD Ryzen processors and AMD Radeon graphics cards. Intel processors and
NVIDIA graphics cards get fewer sensors and have not been tested on real hardware yet. The Hardware support card on
the Sensors & coverage page lists what Perfy reads on your PC and what it cannot read. To report a missing or wrong
value, open an issue on the project's GitHub page. The developer guide, [docs/dev/README.md](docs/dev/README.md),
explains how to build Perfy and work on it.

## Screenshots

Now shows the current values by domain, each with its unit, source and age. CPU limits appear as value / limit (PPT,
TDC, EDC, Tctl). The page also shows the load per CCD and per logical processor, the GPU panel and the current
limiter; the memory and frame-timing panels follow further down.

![Now page](docs/screenshots/now-dark.png)

Measurements shows stacked charts over a chosen range, from 15 minutes to all stored data, with linked cursors and
zoom. The CPU load chart has a heat map per logical processor under it. The PPT, TDC, EDC and HTC limits are drawn as
lines, aggregated samples show their minimum-maximum band, and gaps are shaded and labelled with their cause.

![Measurements page with the CPU load chart](docs/screenshots/history-dark.png)

Bottlenecks shows the limiter of every second as one lane per resource, together with the workload, confidence,
episodes, sessions and marks. Clicking a second opens Explain, the classifier's trace for that second.

![Bottlenecks page with one second explained](docs/screenshots/timeline-dark.png)

Sessions & events lists the workload sessions of the last 24 hours, 7 days or 30 days, newest first. Each session
shows its duration, states, limiters and frame rates; an opened session also lists its events and limiter episodes.
The events of the range follow: changes, annotations, runs and marks, sleep and wake.

![Sessions & events page](docs/screenshots/sessions-dark.png)

Compare compares two windows of time per workload session or per `perfy run` run. The windows can be before and
after a change, two groups of runs of one label, or two chosen periods. Each result has a 95 % bootstrap confidence
interval, and the page warns when the two windows are not comparable.

![Compare page](docs/screenshots/compare-dark.png)

Components shows one card per component of the PC: BIOS and board, CPU, memory, GPU, display, storage, network,
cooling and operating system. Each card lists the component's inventory facts and its live values (the latest value,
and the minimum and maximum over 15 minutes).

![Components page](docs/screenshots/components-dark.png)

Advice lists the day-0 checks (BIOS and microcode age, memory running below its EXPO rating, Resizable BAR, X3D
configuration, PATH security and others) and the advice for each workload. Each item states its cost, confidence and
evidence. Free fixes come first.

![Advice page](docs/screenshots/advice-dark.png)

Sensors & coverage starts with the Hardware support card, which marks each component as supported, partly supported
or not supported, with the reason. The page also shows Perfy's own health, the agent of the current session, the AMD
runtimes, the PawnIO device check, and every source with its status, the metrics it feeds and its sample count.

![Sensors & coverage page](docs/screenshots/sensors-dark.png)

Know your PC explains what the parts of this PC are and how they work, chosen by the hardware Perfy has read and
quoting this PC's own values. "For your PC" lists the topics that apply here first, those an Advice item points to
marked so; each topic has its essentials, a "More detail" part and a link to the Advice check it explains.

![Know your PC page](docs/screenshots/learn-dark.png)

Settings holds the colour mode (auto, dark, light), the number style and the text size, the power supply's
certification and rated power for the power estimate, the units, the connection to the service, and further down
the About section with versions, data folder, retention and third-party notices.

![Settings page](docs/screenshots/settings-dark.png)

## What Perfy does

- For every second, Perfy decides which resource sets the pace: the GPU, one CPU thread, all CPU cores, VRAM,
  memory, storage, the network or a frame-rate cap. Each decision has a confidence level and a written explanation;
  click a second on Bottlenecks to read it.
- Compare measures the effect of a change, such as a driver update, enabling EXPO or a new setting, from the data
  recorded during normal use. It puts the days before and after the change side by side with 95 % confidence
  intervals, and says when the two periods cannot be compared fairly.
- Advice starts with free fixes: BIOS options, memory speed, Resizable BAR and Windows settings. It suggests a
  purchase only after enough sessions of evidence, and gives the largest speed-up to expect from it.
- In games, frame timing shows whether the GPU, the CPU or a vsync cap limits the frame rate. For local language
  models, Perfy reports when a model spills from VRAM into system RAM.
- A year of history takes about 5 GB, so you can go back to the evening a game started to stutter.
- The background processes are designed to use at most 1.5 % of one CPU thread on average (15 ms of CPU time per
  second; the window is measured separately). On an 8-core, 16-thread processor, that is less than 0.1 % of the
  processor.
- The data stays on the PC ([Privacy and security](#privacy-and-security)). The parts that need administrator rights
  are small, they only read the hardware, and every change to them gets a security review before it runs elevated.

## Features

- Sampling once per second for most metrics:
  - CPU: load, clocks, power, PPT, TDC and EDC, Tctl and CCD temperatures, per-core voltages.
  - GPU: load, clocks, power, temperatures, VRAM, fan.
  - Memory: use, commit, DIMM temperatures.
  - Storage: throughput, latency, NVMe health.
  - Network, motherboard sensors and fans, supported AIO coolers, the foreground application and the top processes.
- Frame timing of the foreground game through PresentMon: frame rate, p50 and p99 frame times, CPU and GPU busy time
  per frame, and latencies.
- A classifier that labels each second with the workload (GAME, BUILD, AI, VR, virtual machine, media, other), the
  state (idle, not limited, limited, capped) and the limiting resource. Each label has a confidence and a trace
  that explains the decision.
- Advice from stored evidence: checks that apply from the first day (BIOS age, memory speed, Resizable BAR and
  others) and advice per workload.
- Before and after comparison with bootstrap confidence intervals. `perfy run` and `perfy mark` label benchmark runs.
- Compact storage of less than 1 byte per sample, with summaries kept for a year and longer
  ([Data and retention](#data-and-retention)).
- Markdown reports and CSV exports, redacted by default.

Perfy reads NVIDIA graphics cards through NVIDIA's NVML library. Intel graphics get the values that Windows itself
provides, such as load and temperature. The tray icon is planned and not built yet.

## Privacy and security

Perfy reads hardware sensors, and some of them need administrator rights. The privileged part is kept small, and the
data stays on the PC.

- Perfy has no network access. Its data, reports and exports stay on the PC. There is no online account, and updates
  come from a new package that you install.
- The background service runs under the virtual account `NT SERVICE\Perfy`, without administrator rights. The
  optional broker service is the only part that runs as SYSTEM. It hosts the two sensor readers that need it: the
  Ryzen Master SDK and PawnIO.
- The account that installed Perfy is its reader. The window and the `perfy` command read the data through the
  service, which accepts that account and administrators. Other user accounts can neither read the data folder nor
  connect to the service.
- Perfy reads sensors and leaves fan curves, voltages and clocks unchanged. It installs no driver.
- Optional components come from their publishers, and Perfy checks each one before using it:

  | Component | Unlocks | When it is missing |
  |---|---|---|
  | AMD Ryzen Master Monitoring SDK (tested: 3.1.1.5478), from https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html | CPU Tctl, PPT/TDC/EDC limits, per-core voltages and clocks | those values show "not available" |
  | PawnIO (tested: 2.2.0), from the PawnIO project's signed releases, installed without the "expose to non-administrators" option | motherboard temperatures, voltages and fans, per-CCD and DIMM temperatures | those values show "not available" |

  If PawnIO was installed with the "expose to non-administrators" option, Sensors & coverage shows a warning.
- Reports and exports leave out personal details by default: user and computer names, profile paths, e-mail
  addresses, serial numbers and network identifiers. Perfy records the foreground application by its program name
  only, and does not read window titles.

[docs/dev/README.md](docs/dev/README.md#25-security-model) describes how these rules are enforced: processes and
accounts, pipe checks, the staged administrator flow and import checks.

## Requirements

- Windows 11 x64 on an Intel or AMD processor. Perfy does not run on ARM processors: Windows on ARM PCs (for example
  Snapdragon PCs) and Apple Silicon Macs, including Windows in a virtual machine on them.
- Microsoft Visual C++ 2015-2022 x64 runtime 14.51.36247.0 or newer. The installer checks it.
- An SSD for the data folder (`C:\ProgramData\Perfy\data`).
- For the AMD-specific sensors: an AMD Ryzen CPU, an AMD Radeon GPU and the optional components above.

## Install

You build the installer package from source on the PC where it will be installed
([docs/dev/README.md](docs/dev/README.md#44-package-and-install)). To install Perfy, add the optional sensor
components (Ryzen Master SDK, PawnIO) or uninstall, you paste a short command into a PowerShell window started with
Run as administrator (`pwsh -NoProfile`). The install command makes your account Perfy's reader and prints where it
wrote its result. [docs/install.md](docs/install.md) has the steps.

Double-clicking the package opens a setup dialog. The dialog checks whether the AMD Ryzen Master Monitoring SDK is in
`C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin`, the only folder Perfy accepts, and links to AMD's download page
when it is missing. For a first install, its Install button stays disabled, because the first install uses the
pasted command; use the dialog to check the SDK, then click Cancel. When Perfy is already installed, the dialog
upgrades it. Check the package's SHA-256 before upgrading ([docs/install.md](docs/install.md#5-upgrade)).

## First run

- The `Perfy` service starts at the end of the install. Open Perfy from the Start menu (shortcut "Perfy") or run
  `perfy`.
- The agent starts at the next sign-in. Until then, Now shows "No Perfy agent in this session" and a
  **Start Perfy agent** button, which Sensors & coverage also has. The agent provides the GPU sensors, the cooler,
  Game Mode and the foreground application.
- The first sample arrives within 2 s.
- Full advice for a workload needs enough data about it. For games, that is at least 3 sessions and 3 hours. Advice
  shows the progress of each workload.
- Sensors & coverage lists every source, and for an unavailable one the reason, such as a missing component or no
  running agent.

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
                            Markdown report: day-0 checks, advice per workload, changes and runs
perfy report --hardware [--out <file>] [--no-redact]
                            Markdown report of this computer's hardware for an issue: hardware support,
                            each source's status and readings, vendor runtimes and the hardware inventory
perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]
                            CSV of the stored series of a window (at most one day; raw data: last 30 days)
```

The installer does not add Perfy to `PATH`, so give the full path. PowerShell runs a quoted path only after `&`
(`& "C:\Program Files\Perfy\perfy.exe" report --out perfy-report.md`, or
`& "C:\Program Files\Perfy\perfy.exe" report --hardware --out perfy-hardware.md`); Command Prompt takes the quoted
path alone. The Hardware support card on Sensors & coverage also has a button that saves the redacted hardware report
to your Documents folder.

Example in PowerShell: run `& "C:\Program Files\Perfy\perfy.exe" run --label build -- cargo build --release` twice
before a change and twice after it, then compare the two groups of runs on the Compare page ("Runs of a label").

## Data and retention

| Data | Kept |
|---|---|
| Raw samples (1 s for most metrics) | 30 days |
| 1-minute rollups | 365 days |
| 1-hour rollups, events, workload sessions, labels, inventory snapshots | indefinitely |

Perfy writes the data to `C:\ProgramData\Perfy\data` every 5 seconds. A typical day takes up to about 100 MB, and a
year about 5 GB. Window preferences are in `%APPDATA%\Perfy\ui.toml`. The service settings are in
`C:\ProgramData\Perfy\config.toml`, which only administrators can change.

## Uninstall

There are two uninstall commands. One keeps your data in `C:\ProgramData\Perfy`, so that a later install continues
with it; the other deletes the data as well. Both remove the services and everything else Perfy installed. Your own
preferences and logs (`%APPDATA%\Perfy`, `%LOCALAPPDATA%\Perfy\logs`) stay in place. See
[docs/install.md](docs/install.md#6-uninstall) for details.

## Development

[docs/dev/README.md](docs/dev/README.md) has the architecture diagrams, the crate map, the build and test commands,
and the console host that runs the window without the installed service. [AGENTS.md](AGENTS.md) has the rules that
apply to every change.

## Licence

Perfy is free software under the GNU General Public License, version 3 or (at your option) any later version (SPDX
`GPL-3.0-or-later`, see [LICENSE](LICENSE)). It comes with no warranty ([DEC-155](docs/decisions.md)). Third-party
components keep their own licences: [docs/security/dependencies.md](docs/security/dependencies.md) lists each crate
with its licence, and Settings, About names the UI framework, the bundled fonts and the two crates under BSL-1.0.
