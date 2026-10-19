# Developing Perfy

How Perfy is built: its processes and trust boundaries, the path of one second of data, the crates and their
dependencies, and the commands to build, check, run and package it. The end-user README is
[../../README.md](../../README.md); the rules every change follows are in [../../AGENTS.md](../../AGENTS.md).

Status: development builds 0.1.x, 2026-10-10; resume point and item status in [PROGRESS.md](PROGRESS.md)

## 1. Before you change anything

- Read [AGENTS.md](../../AGENTS.md): build and gate, tests, unitary commits, privileged execution, dependencies,
  privacy and PowerShell rules. They are strict because parts of Perfy run as a service and as LocalSystem.
- [PROGRESS.md](PROGRESS.md) gives the current item; [../decisions.md](../decisions.md) explains why things are as
  they are (DEC-xx), and the design documents under [../design/](../design/) are the specification.
- The security gates SG0-SG6 ([../security/gate-checklists.md](../security/gate-checklists.md)) and a diff review
  stand between any change to privileged code, the wire format, permissions, the installer or dependencies and its
  first run as a service or elevated.

## 2. Architecture

The diagrams follow the [C4 model](https://c4model.com): system context (level 1), containers, here processes and
the data store (level 2), and components of the collector (level 3). Each diagram has one level of detail, a title
and a key; arrows point from the side that starts the exchange, and each is labelled with what flows and how.
Details are in [../design/architecture.md](../design/architecture.md) and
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
    pawnio["<b>PawnIO</b><br/>[External system]<br/>Signed driver and modules:<br/>Super I/O, SMBus, SMN reads"]
    pm["<b>PresentMon</b><br/>[External system]<br/>Frame timing of one game through ETW"]
    kraken["<b>NZXT Kraken</b><br/>[External device]<br/>AIO cooler on USB HID"]

    user -- "Views pages, marks runs, exports reports<br/>[window and command line]" --> perfy
    perfy -- "Reads counters and system state<br/>[Win32, NT APIs]" --> win
    perfy -- "Reads CPU and GPU sensors<br/>[vendor DLLs, verified before load]" --> amd
    perfy -- "Reads board, DIMM and CCD sensors<br/>[allow-listed module calls]" --> pawnio
    perfy -- "Starts one capture child per game<br/>[process, CSV on stdout]" --> pm
    perfy -- "Reads pump and liquid status<br/>[HID input reports; nothing is sent]" --> kraken

    classDef person fill:#08427b,stroke:#052e56,color:#ffffff
    classDef system fill:#1168bd,stroke:#0b4884,color:#ffffff
    classDef external fill:#6b6b6b,stroke:#4d4d4d,color:#ffffff
    class user person
    class perfy system
    class win,amd,pawnio,pm,kraken external
```

Key: dark blue = person, blue = the system described, grey = systems Perfy depends on but does not ship (AMD, PawnIO
and the Kraken are optional; PresentMon is bundled, pinned and hash-checked). There is no network connection: Perfy
has no network dependency and no network DLL in its collector, broker or agent.

### 2.2 Processes, accounts and trust boundaries

```mermaid
---
title: "Perfy: processes and data store (C4 level 2)"
---
flowchart TB
    user["<b>Reader</b><br/>[Person]"]

    subgraph S1["Reader's session: standard token, reader SID only"]
        ui["<b>perfy.exe</b><br/>[Process: Rust, egui]<br/>Window and command line;<br/>one window per user and session"]
        agent["<b>perfy-agent.exe</b><br/>[Process: Rust, autostart]<br/>GPU sensors (ADLX, ADL), foreground app,<br/>Game Mode, BitLocker state, cooler"]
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
    agent -- "Samples, foreground, session events<br/>[pipe Perfy.Agent.v1]" --> coll
    coll -- "Reads sample and status records<br/>[pipe Perfy.Broker.v1, fixed layout]" --> broker
    broker -- "Starts, limits, reads<br/>[anonymous pipes]" --> rm
    broker -- "Starts, limits, reads<br/>[anonymous pipes]" --> pw
    coll -- "Starts for the foreground game<br/>[process, CSV]" --> pmc
    coll -- "Writes every 5 s, reads for queries<br/>[rusqlite]" --> db

    classDef person fill:#08427b,stroke:#052e56,color:#ffffff
    classDef container fill:#438dd5,stroke:#2e6295,color:#ffffff
    classDef privileged fill:#b8461b,stroke:#7f3012,color:#ffffff
    classDef child fill:#85bbf0,stroke:#5d82a8,color:#000000
    classDef store fill:#438dd5,stroke:#2e6295,color:#ffffff
    class user person
    class ui,agent,coll container
    class broker privileged
    class rm,pw,pmc child
    class db store
```

Key: blue = Perfy processes, orange = the only code running as SYSTEM, light blue = child processes started and
contained by their parent, cylinder = data store. Each box around processes is a trust boundary: an account and a
session.

What crosses each boundary, and how it is checked ([../design/ipc.md](../design/ipc.md)):

| Pipe | Server (owner) | Allowed clients | Checks |
|---|---|---|---|
| `Perfy.Ui.v1` | collector (`NT SERVICE\Perfy`) | the reader's `perfy.exe` | the client checks the server's owner SID and PID before sending; the server's DACL admits the reader SID only; bounded decoders; read-only requests except short annotations |
| `Perfy.Agent.v1` | collector | the reader's `perfy-agent.exe` | as above; the agent's data is untrusted input (for example the foreground is checked against the collector's own process snapshot) |
| `Perfy.Broker.v1` | broker (SYSTEM) | the collector only | fixed-layout records; the broker writes to hardware only what reading needs, through the allow-list of `pawnio_calls.rs` (DEC-107) |

Installed layout: executables in `C:\Program Files\Perfy\` (administrators only), data in `C:\ProgramData\Perfy\`
(closed to users), UI preferences in `%APPDATA%\Perfy\ui.toml`. Everything is installed, upgraded and removed by one
per-machine MSI ([../install.md](../install.md)).

### 2.3 Inside the collector

```mermaid
---
title: "perfy-collector: components (C4 level 3)"
---
flowchart LR
    subgraph COLL["perfy-collector.exe"]
        host["<b>Host</b><br/>[host.rs, service.rs]<br/>Console or SCM entry,<br/>mitigations, start and stop"]
        rt["<b>Runtime</b><br/>[perfy-collect: runtime, schedule]<br/>Lanes poll providers on their period;<br/>watchdog per lane"]
        prov["<b>Providers</b><br/>[perfy-collect: providers]<br/>CPU, memory, processes, power,<br/>GPU, disk, network, inventory"]
        ext["<b>External sources</b><br/>[agent_hub.rs, broker_client.rs,<br/>frametiming.rs]<br/>Agent, broker and PresentMon data<br/>as providers"]
        asm["<b>Assembler</b><br/>[perfy-collect: assembler]<br/>One frame per group and second"]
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

Key: light blue = components of the collector (with their module), grey = outside the process. Threads never wait
on a slower consumer: a full analytics queue drops the second (counted), and a subscriber that falls behind the
ring is told how many frames it missed.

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
    participant U as perfy.exe
    P->>A: samples of the second (each lane on its period)
    A->>C: frame of the 1 s group, with the process section
    C->>C: map, idle gate, foreground check, frame-timing target
    C->>W: frame (quantised to its series resolution)
    C->>R: frame
    C->>C: classify the second (analytics thread)
    C->>W: label frame
    C->>R: label frame
    R-->>U: subscription push (Now, live tails)
    W->>W: every 5 s: commit the staged rows (WAL, full sync)
    U->>W: History or Timeline request (through the pipe server)
    W-->>U: min/max envelopes or labels of the range
```

Storage stages rows every 5 s, seals them into 4-hour chunks, compacts each day at night and keeps 1-minute and
1-hour rollups ([../design/storage.md](../design/storage.md)). The classifier and its rules are in
[../design/analytics.md](../design/analytics.md); the series and their sources in
[../design/sensors.md](../design/sensors.md) and [../design/metrics.md](../design/metrics.md).

### 2.5 Security model

How the promises of the end-user README (no network, least privilege, a named reader, read-only hardware) are
enforced. Details: [../design/security-architecture.md](../design/security-architecture.md) and
[../security/threat-model.md](../security/threat-model.md).

- **No network access.** The collector, broker and agent import no network DLL (`ws2_32`, `winhttp`, `wininet`,
  `urlmon`); `cargo xtask hardening` checks every program's imports against an allow-list, and cargo-deny bans
  networking crates.
- **Processes and accounts:**

  | Process | Runs as | Why |
  |---|---|---|
  | `perfy-collector.exe` (service `Perfy`) | the virtual account `NT SERVICE\Perfy`, not an administrator; member of Performance Monitor Users (and Performance Log Users for frame timing) | collects, stores and analyses; no privilege other than SeChangeNotifyPrivilege |
  | `perfy-broker.exe` (service `PerfyBroker`, optional) | LocalSystem | hosts only the Ryzen Master SDK and PawnIO readers, in child processes with their privileges removed |
  | `perfy-agent.exe` | the reader account, in its session, standard token | GPU sensors (AMD ADLX/ADL), the foreground application, Game Mode, the cooler; exits when started elevated or by another account |
  | `perfy.exe` | the reader account, standard token | the window and the command line |

- **Named reader.** The reader SID is recorded at install (the staged steps record the account that staged them).
  The pipes are owned by `NT SERVICE\Perfy` and admit the reader only; clients check the pipe's owner and server
  process before sending anything (2.2). `C:\ProgramData\Perfy` is closed to users.
- **Hardware writes.** Only the index and select registers that reading needs, through the allow-list of
  `crates/perfy-broker/src/broker/pawnio_calls.rs`, each under its `Global\Access_*` mutex (DEC-107, AGENTS.md §6).
- **Vendor components** (Ryzen Master SDK, PawnIO) are installed by the user and never redistributed; each is checked
  before use (publisher signature, version or hash pin, admin-only folder). A PawnIO device that opens for a standard
  user is reported as `PawnIoExposedToNonAdmins` on Sensors & coverage and by `perfy-collector doctor`.
- **Staged administrator steps.** Install, upgrade and uninstall run through a bundle built and hashed in the user's
  session, a bootstrap of at most 12 lines pasted into an elevated `pwsh -NoProfile` window, a staging folder under
  `C:\ProgramData` that only SYSTEM and Administrators can write, and a result JSON. Nothing elevated runs from the
  repository or another user-writable folder ([../install.md](../install.md)). Step names: `msi-install`,
  `msi-upgrade`, `msi-upgrade-pawnio`, `msi-uninstall`, `msi-uninstall-purge`.
- **Redaction.** Reports and exports redact user and computer names, profile paths, e-mail addresses, SIDs, UUIDs,
  MAC addresses and interface aliases by default; the foreground application is stored by image name only.

### 2.6 Storage in brief

The database is `C:\ProgramData\Perfy\data\perfy.db` (SQLite with its WAL), written every 5 s. Targets: at most
1 byte per sample (measured 0.855 B, DEC-109), 100 MB per day and 5 GB after a year
([../design/storage.md](../design/storage.md)). The process counters are allow-listed for Windows 11 builds 22000,
22621, 22631, 26100, 26200 and 26300; a data folder on an HDD is refused.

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
    class gpu,win unsafeC
```

Key: blue = binary crates with `forbid(unsafe_code)`, light blue = library crates with `forbid(unsafe_code)`,
orange = the three crates allowed `unsafe` (each block carries a `// SAFETY:` comment): `perfy-win` (OS FFI),
`perfy-gpu-amd` (AMD FFI) and `perfy-broker` (Ryzen Master shim and PawnIO). Not shown: `perfy-testkit`
(dev-dependency of most crates), `perfy-elevated-tests` (built for the staged runner) and `xtask` (standard library
only). The graph test of `cargo xtask check` keeps this shape: no UI crate, proc-macro or exempted crate reaches
the collector, broker or agent.

### 3.2 Crate map

| Crate | Role | Third-party crates | Notes |
|---|---|---|---|
| `perfy` | the window (egui pages under `src/ui/pages/`) and the command line (`src/cli/`) | `eframe` (glow), `egui`, `egui_plot` | UI only; tests drive it through AccessKit (`egui_kittest`) |
| `perfy-agent` | per-user agent: GPU sensors, foreground app, Game Mode, cooler; supervised autostart | | exits when elevated or run by another account |
| `perfy-collector` | the service and its console host: runtime wiring, classifier thread, pipe servers, `doctor`, `query` | | no vendor DLL; restricts its DLL search and sets mitigations before anything else |
| `perfy-broker` | optional LocalSystem broker and its two helpers; also the MSI table lint | `cc` (build only, C++ shim) | hardware writes only through `src/broker/pawnio_calls.rs` |
| `perfy-collect` | runtime (lanes, schedule, watchdog), native providers, inventory, PresentMon supervision | | |
| `perfy-analyze` | workloads, scores, limiter labels, Explain, advice rules and facts, Compare statistics | | pure: no OS access, the same code online and offline |
| `perfy-store` | SQLite schema, writer thread, codecs (FOR64, varint, CRC32C), rollups, retention, queries | `rusqlite` (bundled SQLite) | on-disk format: [storage-format.md](storage-format.md) |
| `perfy-gpu-amd` | verified ADLX loader and ADL PMLog | `amd-adlx` (types only, pinned commit) | agent only |
| `perfy-replay` | replay traces and scenario builder for tests and fixtures | | |
| `perfy-ipc` | named-pipe servers and clients, security descriptors, peer authentication | | |
| `perfy-wire` | bounded, canonical, length-prefixed wire codec | | fuzzed (slow tier) |
| `perfy-win` | safe wrappers over Win32 and NT APIs | `windows-sys` | the only crate with OS FFI |
| `perfy-model` | ids, SI units, time base, flags, configuration, reason codes, logger, sanitising | | |
| `perfy-probe` | M0b capability probe | | |
| `perfy-testkit` | golden files, seeded property checks, temporary directories | | standard library only |
| `perfy-elevated-tests` | the elevated test tier | | no dev-dependencies; run by the staged runner |
| `xtask` | gate, packaging, staging, screenshots, facts, scrub and licence tools | | standard library only |

Every third-party crate and version is listed and justified in
[../security/dependencies.md](../security/dependencies.md).

### 3.3 Repository layout

```
Perfy/
├── crates/                  workspace crates (3.2)
├── xtask/                   cargo xtask: check, msi, stage, hardening, screenshots, facts, ...
├── installer/               WiX source (perfy.wxs), expected-table lint data, third-party notices
├── scripts/
│   ├── admin/               staged elevated steps: entry scripts + PerfyAdmin.psm1, Pester tests
│   └── dev/                 non-elevated helpers: facts fetchers, notifications, prechecks
├── tests/
│   ├── fixtures/            scrubbed captures and replay traces
│   └── machines/            the scrubbed profile of the development machine (hw tier)
├── supply-chain/            cargo-vet audits and imports
├── docs/
│   ├── design/              specifications: architecture, sensors, storage, IPC, analytics, advisor, UI
│   ├── dev/                 this guide, progress, conventions, testing, bug classes, runs
│   ├── security/            threat model, dependency policy, tools, gate checklists, audits
│   ├── hardware/            capability results of the development machine
│   └── screenshots/         README images, rendered by cargo xtask screenshots
├── assets/icon/             application icon sources
├── AGENTS.md                rules for coding agents and contributors
└── deny.toml, clippy.toml, rustfmt.toml, rust-toolchain.toml, .cargo/config.toml, .config/nextest.toml
```

## 4. Build, check and run

### 4.1 Requirements

Windows 11 x64; Visual Studio Build Tools with MSVC and the Windows SDK; rustup (the toolchain is pinned in
`rust-toolchain.toml`); for the full gate `cargo-nextest`, `cargo-deny`, `cargo-vet` and PSScriptAnalyzer, plus
Windows PowerShell 5.1 and PowerShell 7. The MSI also needs WiX 7 (`cargo xtask tools wix-fetch`, then
`cargo xtask tools wix-verify`), the pinned PresentMon and PawnIO modules (`cargo xtask tools presentmon-fetch`,
`cargo xtask tools pawnio-modules-fetch`) and the Ryzen Master SDK headers (`PERFY_RMSDK_DIR`). Versions and
hashes: [../security/tools.md](../security/tools.md).

### 4.2 Commands

```
cargo build
cargo xtask check        # per-commit gate, 13 steps: fmt, clippy, tests, doctests, graph, manifests,
                         # PowerShell, cargo-deny, cargo-vet, dependency count, leakcheck, licence
cargo xtask hardening    # release binaries: ASLR, NX, Control Flow Guard, CET, import allow-list
cargo xtask screenshots  # the README images (docs/screenshots/); --gallery renders the UI review gallery
cargo xtask help         # every command
```

The README images (`docs/screenshots/`, dark theme, 1600 × 1000 pixels, times in UTC) are rendered by
`cargo xtask screenshots` from synthetic data (a 16-core / 32-thread desktop with two GPUs, a placeholder game
`game.exe` in the foreground), never from a real machine's data.

Tests run in tiers (default, `hw`, `elevated`, `slow`); which runs when, and how to replay a property-test failure:
[testing.md](testing.md).

### 4.3 Run without the service

A console host is a collector in a normal terminal, non-elevated, on its own data folder and pipe. Point a debug
build of the window at its pipe:

```
cargo run -p perfy-collector -- --console --data-dir <empty folder> --pipe perfy-dev-1-0123abcd --source replay:tests\fixtures\traces\e2e-native-20261004.ptrace
cargo run -p perfy -- ui --pipe perfy-dev-1-0123abcd
```

`--source native` samples this machine instead (without the agent and broker sources unless those run too);
`--source synthetic` generates values. Pipe names starting with `Perfy.` are refused.

Diagnostics on a data folder (on an installed machine `C:\ProgramData\Perfy\data` is closed to users, so these need
an administrator):

```
perfy-collector doctor --data-dir <dir>        sources, store health, inventory, self-cost, gaps of the last 24 h,
                                               AMD runtimes and the PawnIO device check; exits with 1 on a problem
perfy-collector diagnostics --data-dir <dir>   database and WAL sizes, page and freelist counts
```

### 4.4 Package and install

`cargo xtask msi` builds `target\msi\perfy-<version>-x64.msi` from a locked, offline release build and prints its
SHA-256; `cargo xtask stage <step> --payload <file>=<sha256>` prints the bootstrap of a staged administrator step.
The full guide, including upgrades and uninstall: [../install.md](../install.md).

## 5. Documentation map

| Path | Content |
|---|---|
| [../install.md](../install.md) | install, upgrade and uninstall guide |
| [../decisions.md](../decisions.md) | decisions and their rationale |
| [../design/](../design/) | architecture, sensors, metrics, storage, IPC, analytics, advisor, UI, security architecture |
| [PROGRESS.md](PROGRESS.md) | resume point: status of every item and gate |
| [conventions.md](conventions.md), [testing.md](testing.md), [bug-classes.md](bug-classes.md), [report-style.md](report-style.md) | code and commit conventions, test strategy, bug classes, report wording |
| [../security/](../security/) | threat model, dependency policy, tool provenance, gate checklists and audits |
