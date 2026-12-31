# Developing Perfy

This guide describes how Perfy is built: its processes and trust boundaries, the path of one second of data, the
crates and their dependencies, and the commands that build, check, run and package it. The end-user README is
[../../README.md](../../README.md), and [../../AGENTS.md](../../AGENTS.md) holds the rules that every change follows.

Status: v1; resume point and item status in [PROGRESS.md](PROGRESS.md); checked against the code 2026-12-31 (0.3.485)

## 1. Before you change anything

- Read [AGENTS.md](../../AGENTS.md). It covers the build and the gate, tests, unitary commits, privileged
  execution, dependencies, privacy and PowerShell. Its rules are strict because parts of Perfy run as a service and
  as LocalSystem.
- [PROGRESS.md](PROGRESS.md) gives the current item. [../decisions.md](../decisions.md) records the reason for each
  decision (DEC-xx), and the design documents under [../design/](../design/) are the specification.
- A change to privileged code, the wire format, permissions, the installer or dependencies first passes its security
  gate (SG0-SG6, [../security/gate-checklists.md](../security/gate-checklists.md)) or a diff review. Only then does
  it run as a service or elevated.

## 2. Architecture

The diagrams follow the [C4 model](https://c4model.com) at three levels: the system context (level 1), the
containers, which here are the processes and the data store (level 2), and the components of the collector
(level 3). Each diagram shows one level of detail and has a title and a key. Each arrow points from the side that
starts the exchange and is labelled with what flows and how. Details are in
[../design/architecture.md](../design/architecture.md) and
[../design/security-architecture.md](../design/security-architecture.md).

### 2.1 System context

```mermaid
---
title: "Perfy: system context (C4 level 1)"
---
flowchart LR
    user["<b>Reader</b><br/>[Person]<br/>The one account allowed to read<br/>Perfy's data on this PC"]
    perfy["<b>Perfy</b><br/>[Software system]<br/>Samples the PC every second, stores the series,<br/>works out the limiting component, gives advice"]
    win["<b>Windows 11</b><br/>[External system]<br/>PDH counters, process and system information,<br/>storage IOCTLs, energy meter, SCM, Event Log"]
    amd["<b>AMD software</b><br/>[External system]<br/>Ryzen Master Monitoring SDK and driver;<br/>ADLX and ADL in the Radeon driver"]
    nvidia["<b>NVIDIA driver</b><br/>[External system]<br/>NVML library"]
    pawnio["<b>PawnIO</b><br/>[External system]<br/>Signed driver and modules:<br/>Super I/O, SMBus, SMN reads"]
    pm["<b>PresentMon</b><br/>[External system]<br/>Frame timing of one game through ETW"]
    cooler["<b>AIO cooler</b><br/>[External device]<br/>A supported liquid cooler on USB HID"]

    user -- "Views pages, marks runs, exports reports<br/>[window and command line]" --> perfy
    perfy -- "Reads counters and system state<br/>[Win32, NT APIs]" --> win
    perfy -- "Reads CPU and GPU sensors<br/>[vendor DLLs, verified before load]" --> amd
    perfy -- "Reads GPU sensors<br/>[nvml.dll, verified before load]" --> nvidia
    perfy -- "Reads board, DIMM and CCD sensors<br/>[allow-listed module calls]" --> pawnio
    perfy -- "Starts one capture child per game<br/>[process, CSV on stdout]" --> pm
    perfy -- "Reads pump and liquid status<br/>[HID input reports; nothing is sent]" --> cooler

    classDef person fill:#08427b,stroke:#052e56,color:#ffffff
    classDef system fill:#1168bd,stroke:#0b4884,color:#ffffff
    classDef external fill:#6b6b6b,stroke:#4d4d4d,color:#ffffff
    classDef externalOptional fill:#6b6b6b,stroke:#4d4d4d,color:#ffffff,stroke-width:3px,stroke-dasharray:6 4
    class user person
    class perfy system
    class win external
    class amd,nvidia,pawnio,pm,cooler externalOptional
```

Key: dark blue = person, blue = the system described, grey = systems that Perfy reads from; dashed border =
optional. AMD, NVIDIA, PawnIO (its driver and library) and the cooler come from their vendors. PresentMon and three
PawnIO modules are bundled, pinned and hash-checked, and their installer features (Frame timing, Hardware sensors
service) can be left out. Perfy works entirely offline: it uses no network service, and none of its programs imports a
network DLL.

### 2.2 Processes, accounts and trust boundaries

```mermaid
---
title: "Perfy: processes and data store (C4 level 2)"
---
flowchart TB
    user["<b>Reader</b><br/>[Person]"]

    subgraph S1["Reader's session: standard token, reader SID only"]
        ui["<b>perfy.exe</b><br/>[Process: Rust, egui]<br/>Window and command line;<br/>one window per user and session"]
        agent["<b>perfy-agent.exe</b><br/>[Process: Rust, autostart]<br/>GPU sensors (ADLX, ADL, NVML), foreground app,<br/>Game Mode, BitLocker state, cooler"]
    end

    subgraph S0["Session 0: virtual account NT SERVICE\Perfy, no administrator rights"]
        coll["<b>perfy-collector.exe</b><br/>[Windows service 'Perfy']<br/>Native sensors, assembler, classifier,<br/>store writer, pipe servers"]
        pmc["<b>PresentMon</b><br/>[Child process, job object]<br/>Frames of one target process"]
        db[("<b>Store</b><br/>[SQLite with WAL]<br/>C:\ProgramData\Perfy\data")]
    end

    subgraph SYS["Session 0: LocalSystem, optional Broker feature"]
        broker["<b>perfy-broker.exe</b><br/>[Windows service 'PerfyBroker']<br/>Supervises two helpers, forwards records"]
        rm["<b>--helper rmsdk</b><br/>[Child process, job object]<br/>Ryzen Master SDK"]
        pw["<b>--helper pawnio</b><br/>[Child process, job object]<br/>PawnIO modules"]
    end

    user -- "Uses" --> ui
    ui -- "Requests, live subscription<br/>[pipe Perfy.Ui.v1, wire protocol]" --> coll
    agent -- "GPU and cooler samples, foreground,<br/>input idle, Windows settings<br/>[pipe Perfy.Agent.v1]" --> coll
    coll -- "Reads sample and status records<br/>[pipe Perfy.Broker.v1, fixed layout]" --> broker
    broker -- "Starts, limits, reads<br/>[anonymous pipes]" --> rm
    broker -- "Starts, limits, reads<br/>[anonymous pipes]" --> pw
    coll -- "Starts for the foreground game<br/>[process, CSV]" --> pmc
    coll -- "Writes every 5 s, reads for queries<br/>[rusqlite]" --> db

    classDef person fill:#08427b,stroke:#052e56,color:#ffffff
    classDef container fill:#438dd5,stroke:#2e6295,color:#ffffff
    classDef privileged fill:#b8461b,stroke:#7f3012,color:#ffffff,stroke-width:3px,stroke-dasharray:6 4
    classDef child fill:#85bbf0,stroke:#5d82a8,color:#000000,stroke-width:3px,stroke-dasharray:6 4
    classDef store fill:#438dd5,stroke:#2e6295,color:#ffffff
    class user person
    class ui,agent,coll container
    class broker privileged
    class rm,pw,pmc child
    class db store
```

Key: blue = Perfy processes, orange = the service running as SYSTEM, light blue = child processes started and
contained by their parent, cylinder = data store; dashed border = optional (the Broker feature, and PresentMon
through the Frame timing feature). Each box around processes is a trust boundary, made of one account and one
session. The broker's helpers run as SYSTEM like their parent; the only other Perfy code that does is the
custom-action DLL `perfy_setup.dll`, while Windows Installer runs.

What crosses each boundary, and how it is checked ([../design/ipc.md](../design/ipc.md)):

| Pipe | Server (owner) | Allowed clients | Checks |
|---|---|---|---|
| `Perfy.Ui.v1` | collector (`NT SERVICE\Perfy`) | the reader's `perfy.exe` | the client checks the server's owner SID and PID before sending; the server's DACL admits the reader SID, SYSTEM and Administrators (the reader's unelevated token gets no access through Administrators); bounded decoders; read-only requests except annotations and marks, and the history size and the recording switch, which only a configured reader may change |
| `Perfy.Agent.v1` | collector | the reader's `perfy-agent.exe` | as above; the agent's data is untrusted input (for example the foreground is checked against the collector's own process snapshot) |
| `Perfy.Broker.v1` | broker (SYSTEM) | the collector only | fixed-layout records; the broker writes to hardware only what reading needs, through the allow-list of `pawnio_calls.rs` (DEC-107) |

Installed layout: executables in `C:\Program Files\Perfy\` (administrators only), data in `C:\ProgramData\Perfy\`
(closed to users), UI preferences in `%APPDATA%\Perfy\ui.toml`. One per-machine MSI installs, upgrades and removes
everything ([../install.md](../install.md)).

### 2.3 Inside the collector

```mermaid
---
title: "perfy-collector: components (C4 level 3)"
---
flowchart LR
    subgraph COLL["perfy-collector.exe"]
        host["<b>Host</b><br/>[host.rs, service.rs]<br/>Console or SCM entry,<br/>mitigations, start and stop"]
        rt["<b>Runtime</b><br/>[perfy-collect: runtime, schedule]<br/>Lanes poll providers on their period;<br/>watchdog for hung calls"]
        prov["<b>Providers</b><br/>[perfy-collect: providers]<br/>CPU, memory, processes, power, GPU,<br/>disk, network, battery, own cost"]
        ext["<b>External sources</b><br/>[agent_hub.rs, broker_client.rs,<br/>frametiming.rs]<br/>Agent, broker and PresentMon data<br/>as providers"]
        asm["<b>Assembler</b><br/>[perfy-collect: assembler]<br/>One frame per group and tick"]
        an["<b>Frame sink and online classifier</b><br/>[analytics.rs, perfy-analyze]<br/>Foreground, frame-timing target;<br/>workload, state, limiter, tags"]
        wr["<b>Writer thread</b><br/>[perfy-store: writer_thread]<br/>Stage, seal, roll up, compact"]
        ring["<b>Live ring</b><br/>[ipc/ring.rs]<br/>Last 15 min of frames and labels"]
        srv["<b>Pipe servers</b><br/>[ipc/]<br/>UI and agent sessions,<br/>queries, subscriptions"]
    end
    db[("Store<br/>[SQLite]")]
    uiP["perfy.exe"]

    host -- "starts" --> rt
    rt -- "polls" --> prov
    rt -- "polls" --> ext
    prov -- "samples" --> asm
    ext -- "samples" --> asm
    asm -- "frames" --> an
    an -- "frames and label frames" --> wr
    an -- "frames and label frames" --> ring
    wr -- "writes" --> db
    srv -- "history, timeline, explain<br/>[read-only views]" --> db
    srv -- "reads from each<br/>subscriber's cursor" --> ring
    uiP -- "requests, subscription<br/>[Perfy.Ui.v1]" --> srv

    classDef comp fill:#85bbf0,stroke:#5d82a8,color:#000000
    classDef ext2 fill:#6b6b6b,stroke:#4d4d4d,color:#ffffff
    class host,rt,prov,ext,asm,an,wr,ring,srv comp
    class db,uiP ext2
```

Key: light blue = components of the collector (with their module), grey = outside the process. The frame sink never
waits for the classifier or for a subscriber: when the analytics queue is full, the second is dropped and counted, and
a subscriber that falls behind the ring receives the number of frames it missed. The sink waits only for room in the
writer's queue (1,024 commands).

### 2.4 One second of data

```mermaid
---
title: "From sensors to the window: one second"
---
sequenceDiagram
    autonumber
    participant P as Providers and sources
    participant A as Assembler
    participant C as Online classifier
    participant W as Writer thread
    participant R as Live ring
    participant Q as Query pool
    participant U as perfy.exe
    P->>A: samples of the second (each lane on its period)
    A->>C: frame of the 1 s group, with the process section
    C->>C: map, idle gate, foreground check, frame-timing target
    C->>W: frame (the writer quantises it to each series' resolution)
    C->>R: frame
    C->>C: classify the second (analytics thread, settled 2 s later)
    C->>W: label frame
    C->>R: label frame
    R-->>U: subscription push (Now, live tails)
    W->>W: every 5 s: commit the staged rows (WAL, full sync)
    U->>Q: series or timeline request (through the pipe server)
    Q->>Q: read the store through a read-only view
    Q-->>U: min/max envelopes or labels of the range
```

Storage stages rows every 5 s, seals them into 4-hour chunks (daily chunks for groups sampled more slowly than every
1.4 s), compacts each day from 00:05 UTC of the next and keeps 1-minute and 1-hour rollups
([../design/storage.md](../design/storage.md)). [../design/analytics.md](../design/analytics.md) describes the
classifier and its rules, and [../design/sensors.md](../design/sensors.md) and
[../design/metrics.md](../design/metrics.md) describe the series and their sources.

### 2.5 Security model

This section describes how the code enforces the rules stated in the end-user README: offline operation, least
privilege, a named reader and read-only hardware access. Details are in
[../design/security-architecture.md](../design/security-architecture.md) and
[../security/threat-model.md](../security/threat-model.md).

- Offline operation: no Perfy program imports a network DLL (`ws2_32`, `winhttp`, `wininet`, `urlmon` and others).
  `cargo xtask hardening` checks every program's imports against an allow-list, and cargo-deny bans networking crates.
- Processes and accounts:

  | Process | Runs as | Why |
  |---|---|---|
  | `perfy-collector.exe` (service `Perfy`) | the virtual account `NT SERVICE\Perfy`, not an administrator; member of Performance Monitor Users (and Performance Log Users for frame timing) | collects, stores and analyses; no privilege other than SeChangeNotifyPrivilege |
  | `perfy-broker.exe` (service `PerfyBroker`, optional) | LocalSystem | hosts only the Ryzen Master SDK and PawnIO readers, in child processes that keep no privilege but SeChangeNotifyPrivilege |
  | `perfy-agent.exe` | the reader account, in its session, standard token | GPU sensors (AMD ADLX/ADL, NVIDIA NVML), the foreground application, input idle, Game Mode, BitLocker state, the displays, the cooler; exits when started elevated or by another account |
  | `perfy.exe` | the reader account, standard token | the window and the command line |

- Named reader: the install records the reader SID: the account that staged a staged install, or the signed-in user
  who double-clicked the package. The UI and agent pipes are owned by `NT SERVICE\Perfy` and admit the reader, SYSTEM
  and Administrators; the reader's unelevated token gets no access through Administrators. Clients check the pipe's
  owner and server process before they send anything (2.2). `C:\ProgramData\Perfy` is closed to users.
- Hardware writes: the broker's PawnIO helper writes only what reading needs (configuration-mode keys, index and select
  registers, the SMBus controller's read handshake), through the allow-list of
  `crates/perfy-broker/src/broker/pawnio_calls.rs`, each under its `Global\Access_*` mutex (DEC-107,
  [AGENTS.md](../../AGENTS.md) section 6).
- Vendor components: the user installs the Ryzen Master SDK and PawnIO (its driver and library) from their publishers,
  and Perfy does not redistribute them; the package carries three pinned PawnIO modules with their licence text. Perfy
  checks each one before use: publisher signature, version or hash pin, and an admin-only folder. A PawnIO device that a
  standard user can open is reported as `PawnIoExposedToNonAdmins` by `perfy-collector doctor` and in the service's log;
  the window says it on Components, in the motherboard's details.
- Staged administrator steps: a scripted install, upgrade or uninstall uses a bundle built and hashed in the user's
  session, a bootstrap of at most 12 lines pasted into an elevated `pwsh -NoProfile` window, a staging folder under
  `C:\ProgramData` that only SYSTEM and Administrators can write, and a result JSON. No staged code runs from the
  repository or another user-writable folder. The step names are `msi-install`, `msi-upgrade`, `msi-upgrade-pawnio`,
  `msi-uninstall` and `msi-uninstall-purge`. The user can also double-click the package and use Settings > Apps
  ([../install.md](../install.md)).
- Redaction: by default, reports and exports redact user and computer names, profile paths, e-mail addresses, SIDs,
  UUIDs, MAC addresses and interface aliases; exports and hardware reports name a disk by its model, without its
  serial number. The foreground application is stored by image name only.

### 2.6 Storage in brief

The database is `C:\ProgramData\Perfy\data\perfy.db` (SQLite with its WAL), written every 5 s. The targets are at
most 1 byte per sample (0.855 B in the measurement of DEC-109, 2026-10-06), 100 MB per day and 5 GB after a year
([../design/storage.md](../design/storage.md)). The process counters are allow-listed for Windows 11 builds 22000,
22621, 22631, 26100, 26200 and 26300. The service's data folder is the fixed `C:\ProgramData\Perfy\data`
(DEC-41). A console host's `--data-dir` must be an absolute path on a local drive; whether that drive is an SSD or an
HDD is not checked.

## 3. Codebase

### 3.1 Crates and their dependencies

```mermaid
---
title: "Workspace crates: dependencies (direct edges implied by another path are omitted)"
---
flowchart TB
    subgraph BIN["Binaries"]
        perfy["perfy<br/><i>perfy.exe</i>"]
        agent["perfy-agent<br/><i>perfy-agent.exe</i>"]
        collector["perfy-collector<br/><i>perfy-collector.exe</i>"]
        broker["perfy-broker<br/><i>perfy-broker.exe</i>"]
        probe["perfy-probe<br/><i>perfy-probe.exe</i>"]
    end
    subgraph DOM["Domain"]
        collect["perfy-collect<br/>runtime and providers"]
        analyze["perfy-analyze<br/>classifier and advice"]
        store["perfy-store<br/>SQLite and codecs"]
        gpu["perfy-gpu-amd<br/>ADLX and ADL"]
        nvml["perfy-gpu-nvidia<br/>NVML"]
        replay["perfy-replay<br/>traces and scenarios"]
    end
    subgraph FND["Foundation"]
        ipc["perfy-ipc<br/>named pipes, peer checks"]
        wire["perfy-wire<br/>wire codec"]
        win["perfy-win<br/>OS FFI"]
        model["perfy-model<br/>ids, units, time, config"]
    end

    perfy --> analyze
    perfy --> ipc
    perfy --> replay
    agent --> gpu
    agent --> nvml
    agent --> ipc
    collector --> analyze
    collector --> collect
    collector --> ipc
    collector --> store
    broker --> win
    broker --> wire
    probe --> win
    collect --> replay
    collect --> win
    analyze --> model
    store --> model
    gpu --> model
    gpu --> win
    nvml --> model
    nvml --> win
    replay --> wire
    ipc --> win
    ipc --> wire
    wire --> model

    classDef bin fill:#1168bd,stroke:#0b4884,color:#ffffff
    classDef safe fill:#85bbf0,stroke:#5d82a8,color:#000000
    classDef unsafeC fill:#b8461b,stroke:#7f3012,color:#ffffff
    class perfy,agent,collector,probe bin
    class broker unsafeC
    class collect,analyze,store,replay,ipc,wire,model safe
    class gpu,nvml,win unsafeC
```

Key: blue = binary crates with `forbid(unsafe_code)`, light blue = library crates with `forbid(unsafe_code)`,
orange = the four crates allowed `unsafe`, where each block carries a `// SAFETY:` comment: `perfy-win` (OS FFI),
`perfy-gpu-amd` (AMD FFI), `perfy-gpu-nvidia` (NVIDIA FFI, DEC-123) and `perfy-broker` (Ryzen Master shim and
PawnIO). The graph leaves out `perfy-testkit` (dev-dependency of most crates), `perfy-elevated-tests` (built for the
staged runner) and `xtask` (standard library only). The graph test of `cargo xtask check` keeps this shape: the
collector, broker and agent stay free of UI crates, proc-macros and exempted crates.

### 3.2 Crate map

| Crate | Role | Third-party crates | Notes |
|---|---|---|---|
| `perfy` | the window (egui pages under `src/ui/pages/`) and the command line (`src/cli/`) | `eframe` (glow), `egui`, `egui_plot` | UI only; tests drive it through AccessKit (`egui_kittest`) |
| `perfy-agent` | per-user agent: GPU sensors, foreground app, Game Mode, BitLocker state, displays, cooler; supervised autostart | | runs only as the reader, with a standard token |
| `perfy-collector` | the service and its console host: runtime wiring, classifier thread, pipe servers, `doctor`, `query` | | no vendor DLL; turns the loader's error dialogs off, restricts its DLL search and sets its mitigations before anything else |
| `perfy-broker` | optional LocalSystem broker and its two helpers; also the MSI custom-action DLL `perfy_setup.dll` (`src/setup/`), the MSI table lint `perfy-msi-lint` and the staged `rm_probe` | `cc` (build only, with feature `rmsdk`: C++ shim) | hardware writes only through `src/broker/pawnio_calls.rs` |
| `perfy-collect` | runtime (lanes, schedule, watchdog), native providers, inventory, PresentMon supervision | | |
| `perfy-analyze` | workloads, scores, limiter labels, Explain, advice rules and facts, Compare statistics | | pure: no OS access, the same code online and offline |
| `perfy-store` | SQLite schema, writer thread, codecs (FOR64, varint, CRC32C), rollups, retention, queries | `rusqlite` (bundled SQLite) | on-disk format: [storage-format.md](storage-format.md) |
| `perfy-gpu-amd` | verified ADLX loader and ADL PMLog | `amd-adlx` (types only, pinned commit) | agent only |
| `perfy-gpu-nvidia` | NVML loaded through the verified loader, with Perfy's own declarations of the read-only calls; probe report | | agent only (DEC-123); tested against a first-party fake `nvml.dll` |
| `perfy-replay` | replay traces and scenario builder for tests and fixtures | | |
| `perfy-ipc` | named-pipe servers and clients, security descriptors, peer authentication | | |
| `perfy-wire` | bounded, canonical, length-prefixed wire codec | | fuzzed (slow tier) |
| `perfy-win` | safe wrappers over Win32 and NT APIs | `windows-sys` | the only crate with OS FFI |
| `perfy-model` | ids, SI units, time base, flags, configuration, reason codes, logger, sanitising | | |
| `perfy-probe` | M0b capability probe (`perfy-probe.exe`) | | |
| `perfy-testkit` | golden files, seeded property checks, temporary directories, template fixtures that tests copy | | standard library only |
| `perfy-elevated-tests` | the elevated test tier | | no dev-dependencies; run by the staged runner |
| `xtask` | gate, packaging, staging, publishing, screenshots, facts, scrub and licence tools | | standard library only |

Every third-party crate and version is listed and justified in
[../security/dependencies.md](../security/dependencies.md).

### 3.3 Repository layout

```
Perfy/
├── crates/                  workspace crates (3.2)
├── xtask/                   cargo xtask: check, msi, stage, hardening, screenshots, facts, ...
├── installer/               WiX source (perfy.wxs), expected tables (expected/), hashes of WiX's files,
│                            third-party licence texts (third-party/)
├── scripts/
│   ├── admin/               staged elevated steps (steps/), PerfyAdmin.psm1, reader-sid.ps1, tests (tests/)
│   └── dev/                 non-elevated helpers: facts fetchers (facts/), git hooks (git-hooks/), scenarios,
│                            installer and Sandbox tests, long-run watches, notifications, prechecks, tests (tests/)
├── tests/
│   ├── fixtures/            the scrubbed replay trace of the end-to-end tests (traces/); the crates' own fixtures
│   │                        are in their tests/ folders
│   └── machines/            the machine profile of the hw tier: documented example and reader (the profile of the
│                            PC that runs the tests stays outside the repository)
├── supply-chain/            cargo-vet audits, configuration and imports
├── docs/
│   ├── design/              specifications and design reviews (section 5)
│   ├── dev/                 this guide, progress, conventions, testing, formats and records (section 5)
│   ├── security/            threat model, dependency policy, tools, gate checklists, audits
│   ├── decisions.md, install.md
│   ├── hardware/            capability results of the development machine
│   └── screenshots/         README images, rendered by cargo xtask screenshots
├── assets/                  application icon sources (icon/) and the cut-down fonts (fonts/)
├── .github/                 the "Hardware support" issue form (ISSUE_TEMPLATE/)
├── AGENTS.md                rules for coding agents and contributors
├── README.md, CHANGELOG.md, LICENSE
├── Cargo.toml, Cargo.lock   workspace members, lints and profiles; locked dependency versions
└── deny.toml, clippy.toml, rustfmt.toml, rust-toolchain.toml, PSScriptAnalyzerSettings.psd1, .gitattributes,
    .gitignore, .cargo/config.toml, .config/ (nextest.toml, full-tier.txt)
```

## 4. Build, check and run

### 4.1 Requirements

- Windows 11 x64, Visual Studio Build Tools with MSVC and the Windows SDK, and rustup. The toolchain is pinned in
  `rust-toolchain.toml`.
- For the full gate: `cargo-nextest`, `cargo-deny`, `cargo-vet` and PSScriptAnalyzer, plus Windows PowerShell 5.1
  and PowerShell 7.
- For the MSI: WiX 7 (`cargo xtask tools wix-fetch`, then `cargo xtask tools wix-verify`) and an installed .NET
  runtime 8 or later that runs it, the pinned PresentMon and PawnIO modules (`cargo xtask tools presentmon-fetch`,
  `cargo xtask tools pawnio-modules-fetch`) and, optionally, the Ryzen Master SDK headers (`PERFY_RMSDK_DIR`; without
  them the package has no AMD CPU sensors through the SDK, item 211).

[../security/tools.md](../security/tools.md) lists the versions and hashes.

### 4.2 Commands

```
cargo build
cargo xtask check        # per-commit gate, 16 steps: env pins, changelog, documents, fmt, clippy, tests, doctests,
                         # graph, manifests, elevated test names, PowerShell, cargo-deny, cargo-vet, dependency
                         # count, leakcheck, licence; --full runs every step and test, the full tier included
cargo xtask hardening    # release binaries: ASLR, NX, Control Flow Guard, CET, import allow-list
cargo xtask screenshots  # the README images (docs/screenshots/); --gallery renders the UI review gallery
cargo xtask help         # every command
```

`cargo xtask screenshots` renders the README images (`docs/screenshots/`, dark theme, a 1280 × 800 window, 1280 × 1300
for Advice, cropped to the content's height, times in UTC) from synthetic data only: a 16-core / 32-thread desktop with
two GPUs and a placeholder game `game.exe` in the foreground.

Tests run in tiers (default, full, `hw`, `elevated`, `slow`). [testing.md](testing.md) says which tier runs when and
how to replay a property-test failure.

### 4.3 Run without the service

A console host is a collector that runs in a normal, non-elevated terminal, with its own data folder and pipe. Point
a debug build of the window at its pipe:

```
cargo run -p perfy-collector -- --console --data-dir <empty folder> --pipe perfy-dev-1-0123abcd --source replay:tests\fixtures\traces\e2e-native-20261004.ptrace
cargo run -p perfy -- ui --pipe perfy-dev-1-0123abcd
```

`--source native` samples this machine instead; the agent's sources appear once an agent connects to the pipe
(`perfy-agent --supervise --pipe <name>`), and the broker's two sources report `DisabledByConfig` until the host is
started with `--broker-pipe` and a console broker serves that pipe. `--source synthetic` generates values. The console
host refuses pipe names that start with `Perfy.`.

The diagnostics below read a data folder. On an installed machine `C:\ProgramData\Perfy\data` is closed to users, so
they need an administrator there:

```
perfy-collector doctor --data-dir <dir>        sources, store health, inventory, self-cost, gaps of the last 24 h,
                                               AMD runtimes and the PawnIO device check; exits with 1 on a problem
perfy-collector diagnostics --data-dir <dir>   database and WAL sizes, page and freelist counts
```

### 4.4 Package and install

`cargo xtask msi` builds `target\msi\perfy-<version>-x64.msi` from a locked, offline release build and prints its
SHA-256. `cargo xtask stage <step> --payload <file>=<sha256>` prints the bootstrap of a staged administrator step.
[../install.md](../install.md) is the full guide, including upgrades and uninstall.

## 5. Documentation map

| Path | Content |
|---|---|
| [../install.md](../install.md) | install, upgrade and uninstall guide |
| [../decisions.md](../decisions.md) | decisions and their rationale |
| [../design/](../design/) | architecture, sensors, metrics, storage, IPC, analytics, advisor, UI, security architecture, hardware compatibility, CPU support, AI inference, workload coverage; the UI review of 2026-10-06 and the other reviews in `review-notes/` |
| [PROGRESS.md](PROGRESS.md) | resume point: status of the items and gates, next steps, known limitations, pending user actions |
| [conventions.md](conventions.md), [testing.md](testing.md), [bug-classes.md](bug-classes.md), [report-style.md](report-style.md) | code and commit conventions, test strategy, bug classes, report wording |
| [storage-format.md](storage-format.md) | the on-disk format of the store and of the replay traces |
| [msi-tests.md](msi-tests.md), [overhead.md](overhead.md), [runs/](runs/) | installer test plan and results, measured cost of Perfy's processes, records of long runs |
| [publishing.md](publishing.md) | how main's commits reach the GitHub remote (`cargo xtask snapshot`), pushed by the user |
| `releases.tsv`, `github-releases.txt` | versions built with their commits; versions published as GitHub releases |
| [../security/](../security/) | threat model, dependency policy, tool provenance, gate checklists and audits |
| [../hardware/](../hardware/) | capability results of the development PC and the ADLX and ADL dumps they cite |
