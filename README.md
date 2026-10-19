# Perfy

**See what would make your PC faster, while you use it.**

Most hardware monitors show hundreds of numbers and leave the conclusion to you. Perfy reaches it for you. It runs
quietly in the background while you play, build or run a local AI model, records every sensor and counter of your
Windows 11 desktop once per second, and tells you which component sets the pace of what you are doing, and what
would help it.

## Why Perfy

- **It names the bottleneck, not just the numbers.** For every second, Perfy decides whether the GPU, one CPU
  thread, all cores, VRAM, memory, storage, the network or a frame-rate cap sets the pace, with a confidence level
  and a plain explanation: click any second on Bottlenecks.
- **It shows whether a change helped, in your normal use.** Update a driver, enable EXPO, change a setting: Compare
  puts the days before and after side by side, with 95 % confidence intervals, and says when the two periods cannot
  be fairly compared. No benchmark to run.
- **It saves you money first.** Advice starts with free fixes (BIOS, memory speed, Resizable BAR, settings) and
  suggests a purchase only after enough sessions of evidence, with the speed-up you can expect.
- **It understands games and local AI.** Frame timing shows whether a game is GPU-bound, CPU-bound or capped by
  vsync; for local LLMs it flags a model spilling from VRAM into system RAM.
- **It remembers.** A year of history fits in about 5 GB, so you can look back at the evening a game started to
  stutter.
- **Your data stays yours.** No data upload, no analytics, no telemetry, no account; only your Windows account can
  read the data.
- **It stays out of the way.** Perfy is designed to use at most 1.5 % of one CPU thread on average, so less than
  0.1 % of an 8-core processor.
- **It is built security-first.** Least privilege, read-only access to the hardware, and a security review of every
  change to the parts that run with elevated rights.

Status: in development, no published release yet: Perfy is installed from an MSI built from source. Support is most
complete on AMD Ryzen processors and Radeon graphics cards. Intel processors and NVIDIA graphics cards get fewer
sensors and have not been tested on real hardware yet. The Hardware support card on Sensors & coverage says what
your PC gets and what is missing; if something is not supported or looks wrong, please open an issue on the
project's GitHub page. To build Perfy or work on it, see the developer guide:
[docs/dev/README.md](docs/dev/README.md).

## Screenshots

**Now**: current values by domain, each with its unit, source and freshness; CPU limits as value / limit (PPT, TDC,
EDC, Tctl); per-CCD and per-logical-processor load; GPU, memory and frame-timing panels; the current limiter.

![Now page](docs/screenshots/now-dark.png)

**Measurements**: stacked charts over a chosen range (15 min to all) with linked cursors and zoom, a per-logical-processor
heat map under CPU load, the PPT, TDC, EDC and HTC limits as lines, min-max bands where samples are aggregated, and
shaded gaps labelled with their cause.

![Measurements page with the CPU load chart](docs/screenshots/history-dark.png)

**Bottlenecks + Explain**: the limiter of every second as lanes per resource, with workload, confidence, episodes,
sessions and marks; a click on a second shows the classifier's trace for it (Explain).

![Bottlenecks page with one second explained](docs/screenshots/timeline-dark.png)

**Sessions & events**: the workload sessions of the last 24 hours, 7 days or 30 days, newest first, each with its
duration, states, limiters and frame rates (an opened session also lists its events and limiter episodes), and the
events of the range: changes, annotations, runs and marks, sleep and wake.

![Sessions & events page](docs/screenshots/sessions-dark.png)

**Compare**: two windows (before and after a change, two runs of a label, or two periods) compared per workload
session or `perfy run` run, with 95 % bootstrap confidence intervals and a warning when the windows are not
comparable.

![Compare page](docs/screenshots/compare-dark.png)

**Components**: what is in this PC, one card per component (BIOS and board, CPU, memory, GPU, display, storage,
network, cooling, operating system), each with its inventory facts and its live values (latest, 15-minute minimum
and maximum).

![Components page](docs/screenshots/components-dark.png)

**Advice**: day-0 checks (BIOS and microcode age, memory below its EXPO rating, Resizable BAR, X3D configuration,
PATH security, ...) and advice per workload, each with its cost, confidence and evidence; free fixes first.

![Advice page](docs/screenshots/advice-dark.png)

**Sensors & coverage**: the Hardware support card (each component supported, partly supported or not supported,
and why), Perfy's own health, the agent of the session, the AMD runtimes and the PawnIO device check, and every
source with its status, the metrics it feeds and its sample count.

![Sensors & coverage page](docs/screenshots/sensors-dark.png)

**Settings**: colour mode (auto, dark, light), number style, the connection to the service, and the About section
(versions, data folder, retention, third-party notices).

![Settings page](docs/screenshots/settings-dark.png)

## Features

- Sampling at 1 Hz for most metrics: CPU (load, clocks, power, PPT/TDC/EDC, Tctl and CCD temperatures, per-core
  voltages), GPU (load, clocks, power, temperatures, VRAM, fan), memory (use, commit, DIMM temperatures), storage
  (throughput, latency, NVMe health), network, motherboard sensors and fans, supported AIO coolers, the
  foreground application and the top processes.
- Frame timing of the foreground game through PresentMon (frame rate, p50 and p99 frame times, CPU and GPU busy per
  frame, latencies).
- A per-second classifier: workload (GAME, BUILD, AI, VR, virtual machine, media, other), state (idle,
  unconstrained, limited, capped) and limiting resource, with a confidence and a trace that explains each decision.
- Advice from stored evidence: checks that apply from the first day (BIOS age, memory speed, Resizable BAR, ...) and
  advice per workload.
- Before / after comparison with bootstrap confidence intervals; `perfy run` and `perfy mark` label benchmark runs.
- Compact storage: below 1 byte per sample, with summaries kept for a year and more
  ([Data and retention](#data-and-retention)).
- Markdown reports and CSV exports, redacted by default.

Not available yet: the tray icon, and NVIDIA and Intel GPUs.

## Privacy and security

Perfy reads hardware sensors, some of which need administrator rights. It keeps the privileged part small and your
data on your machine.

- **Nothing leaves your PC.** No data upload, no analytics, no telemetry, no account and no update check: Perfy has
  no network access at all, and it stores everything on your machine.
- **Least privilege.** The background service runs without administrator rights. Only the optional broker service
  runs as SYSTEM, and only to host the two sensor readers that need it (Ryzen Master SDK, PawnIO).
- **Only your account reads the data.** The account that installed Perfy is its reader; other users cannot read
  the data or connect to the service.
- **Read-only hardware access.** Perfy reads sensors; it never changes fan curves, voltages or clocks and never
  installs a driver.
- **Optional components** you install from their publishers; Perfy checks each before use:

  | Component | Unlocks | Without it |
  |---|---|---|
  | AMD Ryzen Master Monitoring SDK (tested: 3.1.1.5478), from https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html | CPU Tctl, PPT/TDC/EDC limits, per-core voltages and clocks | those values show "not available" |
  | PawnIO (tested: 2.2.0), from the PawnIO project's signed releases, installed without the "expose to non-administrators" option | motherboard temperatures, voltages and fans, per-CCD and DIMM temperatures | those values show "not available" |

  If PawnIO was installed with the "expose to non-administrators" option, Sensors & coverage warns about it.
- **Reports and exports** leave out personal details by default (user and computer names, profile paths, e-mail
  addresses, serial numbers, network identifiers); the foreground application is recorded by program name only,
  never by window title.

How this is enforced (processes and accounts, pipe checks, the staged administrator flow, import checks):
[docs/dev/README.md](docs/dev/README.md#25-security-model).

## Requirements

- Windows 11 x64 on an Intel or AMD processor. ARM processors are not supported: Windows on ARM (for example
  Snapdragon PCs) and Apple Silicon Macs, including Windows running in a virtual machine on them.
- Microsoft Visual C++ 2015-2022 x64 runtime 14.51.36247.0 or newer (the installer checks it).
- An SSD for the data folder (`C:\ProgramData\Perfy\data`).
- For the AMD-specific sensors: an AMD Ryzen CPU and Radeon GPU, and the optional components above.

## Install

There is no published package yet: the package is built from source on the machine it installs on
([docs/dev/README.md](docs/dev/README.md#44-package-and-install)). Installing, adding the optional sensor components
(Ryzen Master SDK, PawnIO) and uninstalling are done by pasting a short command into an administrator PowerShell
window (`pwsh -NoProfile`, Run as administrator). It installs Perfy with your account as the reader and tells you
where its result is. Step by step: [docs/install.md](docs/install.md).

Double-clicking the package opens a setup dialog instead. It says whether the AMD Ryzen Master Monitoring SDK is in
`C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin`, the only folder Perfy accepts, and, if it is not, shows a link
to AMD's download page. For a first install its Install button stays disabled (the first install uses the pasted
command): use it to check the SDK, then click Cancel. When Perfy is installed already, the dialog upgrades it; check
the package's SHA-256 first ([docs/install.md](docs/install.md#5-upgrade)).

## First run

- The `Perfy` service starts at the end of the install. Open Perfy from the Start menu (shortcut "Perfy") or run
  `perfy`.
- The agent starts at the next sign-in. Until then, Now shows "No Perfy agent in this session" and a
  **Start Perfy agent** button (also on Sensors & coverage); GPU sensors, the cooler, Game Mode and the foreground
  application need it.
- The first sample arrives within 2 s.
- Full advice for a workload needs enough of it: for games, at least 3 sessions and 3 hours; Advice shows how far
  along each workload is.
- Sensors & coverage lists every source and why one is unavailable (component missing, no agent running, ...).

## Command line

`perfy` (run as the reader account; `perfy --help` prints the full text):

```
perfy                       open the window (as the Start-menu shortcut does); one window per user and
                            session: a second start brings the open window to the front
perfy mark start <label>    record the start of a labelled period (a benchmark, a test run)
perfy mark stop <label>     record its end
perfy run --label <label> -- <command> [<argument>...]
                            run a command between a start and a stop mark; record its wall time, exit code
                            and the CPU time of its process tree
perfy report [--out <file>] [--no-redact] [--at <utc>]
                            Markdown report: day-0 checks, advice per workload, changes and runs
perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]
                            CSV of the stored series of a window (at most one day; raw data: last 30 days)
```

The installer does not add Perfy to `PATH`: give the full path, which PowerShell runs only after `&`
(`& "C:\Program Files\Perfy\perfy.exe" report --out perfy-report.md`); Command Prompt takes the quoted path alone.
The Hardware support card of Sensors & coverage saves the redacted report to your Documents folder with one button.

Example (PowerShell): `& "C:\Program Files\Perfy\perfy.exe" run --label build -- cargo build --release` twice, before
and after a change, then compare the two groups of runs on the Compare page ("Runs of a label").

## Data and retention

| Data | Kept |
|---|---|
| Raw samples (1 s for most metrics) | 30 days |
| 1-minute rollups | 365 days |
| 1-hour rollups, events, workload sessions, labels, inventory snapshots | without limit |

The data is in `C:\ProgramData\Perfy\data`, written every 5 seconds: at most about 100 MB per day, and about 5 GB
after a year. Window preferences are in `%APPDATA%\Perfy\ui.toml`; the service settings are in
`C:\ProgramData\Perfy\config.toml` (administrators only).

## Uninstall

Two pasted commands are available: one keeps your data (`C:\ProgramData\Perfy`), so a later install continues with
it; the other also deletes it. Both remove the services and everything Perfy installed. Your own preferences and
logs (`%APPDATA%\Perfy`, `%LOCALAPPDATA%\Perfy\logs`) stay. Details:
[docs/install.md](docs/install.md#6-uninstall).

## Development

Architecture diagrams, the crate map, build and test commands and the console host for trying the window without
the service: [docs/dev/README.md](docs/dev/README.md). Rules for every change: [AGENTS.md](AGENTS.md).

## Licence

Not chosen yet: the licence is decided before the first publication ([DEC-04](docs/decisions.md)). Third-party
components keep their own licences (listed in Settings, About, and in `docs/security/dependencies.md`).
