# Development conventions

Rules that every change to Perfy follows: commits, code, identifiers, fixture capture and redaction, outbound
requests, PowerShell scripts, units, and time and locale handling. [AGENTS.md](../../AGENTS.md) is authoritative and
is the short version for agents; this file adds the detail and does not repeat it. Tests are in
[testing.md](testing.md), report wording in [report-style.md](report-style.md), bug classes in
[bug-classes.md](bug-classes.md).

Status: v1, revised 2026-11-07, checked against the code 2026-12-31 (0.3.485)

## 1. Commits

The commit rules (unitary commits, the gate, explicit staging, no push, no amend, PROGRESS.md in the same commit,
parallel work in worktrees, long-run records, `security-review` of privileged changes) are in
[AGENTS.md](../../AGENTS.md) sections 2 and 4 to 6 and 12. Additional detail:

- **Subject**: `<item ID> <imperative summary>`. The ID is the key of the row in [PROGRESS.md](PROGRESS.md): a
  milestone item (`M0.3 Add crate skeletons with documented boundaries`) or a numbered next step with its slug
  (`157 NOW-TASK-MANAGER Add Open Task Manager to Now's Processes card`).
- **Body**: what changed and why, then how it was verified (commands run and their result). Plain prose, factual
  wording ([report-style.md](report-style.md)).
- **No conversation in messages or files**: messages and files are published ([publishing.md](publishing.md)
  section 5); in decisions.md a decision's source is `Owner`. `cargo xtask leakcheck`, the commit-msg hook and the
  replay refuse the dated form of a record of the exchange between the owner and the agents: "user" followed on
  the same line by a date, with only a comma, a colon, a parenthesis or a word such as "chose" or "request"
  between (`xtask/src/conversation.rs`, item 240).
- **No install records in messages or files**: a release commit says that a package was built or published, never
  that it is installed somewhere ([AGENTS.md](../../AGENTS.md) section 8). The same three checks refuse the usual
  forms (`xtask/src/installs.rs`, item 737).
- **Author**: the git identity already configured. Commits prepared for publication on GitHub use the GitHub noreply
  address ([publishing.md](publishing.md)).
- **Integration**: the orchestrator gates the combined tree before committing an integration (BC-100): a branch's own
  gate does not cover the commits made on main since it forked. Commits that each passed their branch's gate may be
  integrated as a batch with one gate, in a scratch integration worktree that main fast-forwards to (DEC-191).
  A cherry-pick that stops on a conflict drops, at `--continue`, every message line that starts with `#` (an issue
  number such as `#152`), as a comment: run the pick and its `--continue` both with `git -c core.commentChar=';'`,
  which keeps such a line and still drops git's own note of the conflicts (checked 2026-11-17 in a scratch
  repository; two integrated commits of items 292 and 301 lost such a line, integration security review I4).
- **Bug fixes** state the bug class searched for (an ID from [bug-classes.md](bug-classes.md)), where it was searched,
  and the regression test added. Suggested trailer lines: `Bug class: BC-nn`, `Searched: <scope>`, `Test: <name>`.
- **Golden files** rewritten with `PERFY_BLESS=1` are reviewed as a diff before staging. A golden change that the
  commit's own code change does not explain goes into a separate commit with the reason.
- **Dependency changes** follow [../security/dependencies.md](../security/dependencies.md) (allow-lists, cargo-vet,
  14-day cooldown) and are separate commits.

## 2. Code

### 2.1 Workspace and build

- Edition 2024, resolver 3, toolchain pinned in `rust-toolchain.toml`, `Cargo.lock` committed. The build target and the
  hardening flags are set in `.cargo/config.toml` ([AGENTS.md](../../AGENTS.md) section 2), so output is under
  `target\x86_64-pc-windows-msvc\`.
- Lints are set once in `[workspace.lints]` of the root `Cargo.toml`; crates use `[lints] workspace = true`. Cargo
  applies a crate's lints to all its targets and accepts no other key next to `workspace = true` (LINT-2), so the
  crates that ship nothing (`perfy-testkit`, `perfy-elevated-tests`, `xtask`) keep their own tables, the workspace's
  without the panic lints, and the lints that differ between crates (`unsafe_code`, `indexing_slicing`,
  `arithmetic_side_effects`) stay at the crate or module roots. `perfy-model` `tests/lint_guard.rs` keeps these
  tables in step with the workspace table.
- Never build or test with `--all-features`. Feature `rmsdk` (`perfy-broker`) needs `PERFY_RMSDK_DIR` at build time,
  never at runtime, and never `AMDRMSDKPATH`. Feature `failpoints` (`perfy-store`) never reaches a release build.
- The compiler and SQLite environment variables are set in `.cargo/config.toml` alone; `cargo xtask check` fails if
  any name listed in `xtask/src/envpins.rs` is set elsewhere.
- `xtask` is std-only. Every crate's `lib.rs` or `main.rs` states its purpose and allowed dependencies; the graph test
  enforces the per-binary allow-lists ([../security/dependencies.md](../security/dependencies.md)).

### 2.2 `unsafe` and FFI

- `unsafe` is allowed only in `perfy-win` (OS FFI), `perfy-gpu-amd` (ADLX and ADL, agent side), `perfy-gpu-nvidia`
  (NVML, agent side, DEC-123) and `perfy-broker` (Ryzen Master shim, PawnIO helpers, and the MSI custom-action DLL
  `perfy_setup.dll` in `src/setup/`, whose `#[unsafe(no_mangle)]` exports are its only `unsafe` construct). Every other
  crate starts with `#![forbid(unsafe_code)]`.
- Every `unsafe` block carries a `// SAFETY:` comment stating the invariant it relies on
  (`clippy::undocumented_unsafe_blocks = "deny"`). The workspace also denies `unsafe_op_in_unsafe_fn` and
  `clippy::multiple_unsafe_ops_per_block`. The list of changed `unsafe` blocks is reviewed at each security gate.
- OS FFI lives only in `perfy-win`, vendor FFI only in `perfy-gpu-amd`, `perfy-gpu-nvidia` and `perfy-broker`. FFI is
  hand-written (no bindgen, no libclang at build time). Hand-written layouts of undocumented structures
  (NtQuerySystemInformation classes 5, 80, 88) are guarded by an OS-build allow-list (`perfy_win::nt::LAYOUT_BUILDS`);
  every `#[repr(C)]` mirror of a foreign structure has a size assertion and names its source (header and line, or the
  M0b record).
- `main()` of every binary first turns the loader's error dialogs off (`perfy_win::errormode::turn_off_dialogs`,
  item 414), then calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`. No DLL is loaded by
  bare name; vendor DLLs and executables go only through the verified loader
  ([../security/threat-model.md](../security/threat-model.md#94-vendor-code-loading)). `amd-adlx`'s `AdlxHelper` is
  never referenced.
- Child processes are started with `lpApplicationName` set to the full path, a sanitized environment, a handle list
  and the mitigation matrix
  ([../security/threat-model.md](../security/threat-model.md#96-privileges-mitigations-and-jobs)). Perfy's own
  children inherit its error mode; a program of the user is created with `perfy_win::errormode::user_program_flags`
  ([../design/architecture.md](../design/architecture.md) §2).

### 2.3 Errors, panics and status

- Errors are hand-written enums implementing `std::error::Error` (no `thiserror` or `anyhow` in Perfy's crates; they
  may appear only transitively in the UI tree).
- Providers never fail the runtime: they return `Unavailable{reason}`. `SourceStatus {Ok, Degraded, Unavailable,
  Disabled}` carries a stable `u16` `ReasonCode`; codes are append-only and never renumbered.
- `catch_unwind` wraps every provider `sample()` and every Windows callback (service control handler, power and
  WinEvent callbacks, window procedures, MSI custom-action exports): since Rust 1.81 a panic unwinding out of an
  `extern "system"` function aborts the process. Release builds keep `panic = "unwind"`; a panic hook logs panics.
- No `unwrap()` or `expect()` on data that comes from outside the process (AGENTS.md section 15).
  `[workspace.lints.clippy]` denies `clippy::unwrap_used`, `clippy::expect_used` and `clippy::panic` (LINT-2). Each
  shipped crate root allows them in its unit tests (`#![cfg_attr(test, allow(..))]`; the custom-action DLL's unit
  tests deny them too); each root of a target that ships nothing (an integration test, an example, a test helper
  binary, a build script) allows them with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`.
  `perfy-model` `tests/lint_guard.rs` asserts the workspace table, the crates and the shipped roots (BC-810). A new
  shipped crate takes the workspace lints from its first commit; a new test, example or build script root that uses
  them carries the allow line.

### 2.4 Parsers of external input

Every parser of external input carries, at module or crate level:

```rust
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects, clippy::unwrap_used)]
```

This covers at least: the wire decoders (`perfy-wire`), the config TOML subset, the CLI argument parser, the replay
trace reader, agent messages, broker and helper records, PresentMon output, HID reports, and the binary buffers read
from the OS or firmware (SMBIOS, EDID/DisplayID, NVMe and ATA logs, NtQuerySystemInformation, D3DKMT, PDH arrays,
the power manager's battery state and power capabilities, the battery class's information and strings), plus any
MSI CustomActionData parser.

A windows-sys structure with `bool` fields is never filled by Windows. Its buffer is decoded from bytes
(`perfy_win::battery`), or Windows fills a `#[repr(C)]` mirror with a byte in place of each `bool`, whose size,
alignment and field offsets are asserted against the windows-sys type and whose values are checked against their
documented ranges (`perfy_win::tz`). A mirror's BOOLEAN byte is read as Windows reads it (`perfy_win::tz` takes
`DynamicDaylightTimeDisabled` as set for any non-zero byte, `Zone::daylight_adjustment_disabled`); a byte decoder
such as `perfy_win::battery` refuses a BOOLEAN byte other than 0 or 1 (the rule below applies to decoded bytes only).

Rules:

- Check sizes before allocating (IPC requests ≤ 64 KiB, responses ≤ 16 MiB; `perfy_wire::frame`); no recursion.
- Reject trailing bytes, overlong varints, unknown tags and bool bytes other than 0 and 1, so that
  `encode(decode(b)) == b` holds for every accepted input.
- Each parser has an arbitrary-bytes campaign of at least 10^6 cases in the `slow` tier ([testing.md](testing.md)).

### 2.5 Other code rules

- In-house components stay small and replace crates that would add proc-macros or dependencies to privileged binaries:
  wire codec (no serde, postcard or proc macros), strict TOML subset, logger, CLI parser, `sanitize` module, CRC32C,
  FOR64 codec. No async runtime: std threads only.
- No network code: no networking crates, no `ws2_32`, `winhttp`, `wininet` or `urlmon` imports in the collector,
  broker or agent; the UI opens URLs only from a compiled-in `https` allow-list and never passes data strings to
  `ShellExecute`.
- Every string that comes from outside (process names, annotations, device and firmware strings) passes through the
  `sanitize` module before it reaches CSV, Markdown, the terminal or a log.
- Logging: one record per line; fields escape C0 and C1 controls, the bidi controls U+202A-U+202E and U+2066-U+2069,
  and CR/LF; user-profile paths are redacted; no per-tick logging; status-transition logs are rate-limited.
- The code never reads the clock, time zone or locale directly (section 7).

## 3. Identifiers

### 3.1 Plan and review IDs

| ID | Meaning | Examples |
|---|---|---|
| `Mx.y` | Milestone item; commit-subject prefix and PROGRESS.md key | `M0.3`, `M0b.5`, `M3b.7` |
| `<n> SLUG` | Numbered next step with its slug; commit-subject prefix and PROGRESS.md key | `157 NOW-TASK-MANAGER` |
| `DEC-nn` | Decision in [../decisions.md](../decisions.md) | `DEC-107`, `DEC-156` |
| `SG#` | Security gate | `SG0`-`SG6`, `SG3a`, `SG3b` |
| `DD#` | Deferred decision | `DD1` (M0b), `DD2` (M8), `DD3` (M3b) |
| `D#` | Day-0 advice | `D1`-`D19` |
| `S#` | Acceptance scenario | `S1`-`S7`, `S3a`, `S3b` |
| `F#` | Classifier fixture | `F1`-`F22`, variants such as `F2b`, `F4b`, `F10c` |
| `V#` | Verification item | `V1`-`V9` |
| `R#` | Risk | `R1`-`R15` |
| `B#` | Backlog item | `B1`-`B10` |
| `BC-nn` | Bug class | [bug-classes.md](bug-classes.md) |

Review IDs from the planning journals and later reviews (`VR-nn`, `A#`, `PA-#`, `ADV-nn`, `LP-#`, `DEP-#`, `MSI-C#`,
`MSI-T#`, finding IDs such as `N4-TLS-07`) are cited as they are.

Rules: an ID is never reused or renumbered. A new item takes the next free number; a split item takes a letter suffix
(`M1a`, `SG3b`, `F10b`). Lists of next steps or options proposed to the user are numbered so the user can refer to
them.

### 3.2 Runtime names

| Object | Name |
|---|---|
| Services | `Perfy` (account `NT SERVICE\Perfy`), `PerfyBroker` (LocalSystem, optional) |
| Production pipes | `\\.\pipe\Perfy.Ui.v1`, `\\.\pipe\Perfy.Agent.v1`, `\\.\pipe\Perfy.Broker.v1` |
| Console-host pipes | `perfy-dev-<pid>-<random>` (development), `perfy-test-<uuid>` (tests); names starting with `Perfy.` are refused |
| ETW session (PresentMon) | `Perfy_PM` (service); `Perfy_PM_<pid>` for console hosts |
| Agent single-instance mutex | `Local\Perfy.Agent` (console-host target: `Local\<pipe name>`) |
| UI single-instance mutex | `Local\Perfy.Ui.<user SID>`; tests `Local\perfy-test-<uuid>` (`perfy ui --test-instance`, debug builds) |
| Install and data folders | `C:\Program Files\Perfy\`, `C:\ProgramData\Perfy\` (`data`, `logs`, `config.toml`) |
| Quarantined data folder | `Perfy.quarantine-<UTC>-<16 random hex>` |
| Staging folder | `C:\ProgramData\PerfyAdmin-<UTC>-<random>` with `results\` |
| Database file | `perfy.db` (the pre-freeze name `perfy.v0.db` is renamed by the host and by `migrate`) |
| Entities | `cpu/pkg0[/ccdN[/coreN[/lpN]]]`, `gpu/<PnP instance id>`, `disk/<model>/<serial>`, `net/<InterfaceGuid>`, `chip/...` |
| Series | `UNIQUE(metric, entity, source)` plus unit, kind, resolution and counter bits; metric names are append-only |
| Processes | `(PID, CreateTime)`; never the PID alone |

GPU LUIDs, PDH instance names, PDH disk numbers and `ifIndex` values are per-boot join keys only, never stored
identities ([bug-classes.md](bug-classes.md), BC-04).

## 4. Fixtures, captures and redaction

- **Capture locally, commit scrubbed.** Raw captures, capture and scenario databases, live renders and scenario
  records stay in gitignored folders (`target\captures\`, `target\scenarios\`, `target\screens\`) or in ProgramData.
  Only scrubbed fixtures and aggregated results enter the repository.
- **`cargo xtask scrub`** runs on every captured fixture before it is committed (VR-04, A11):
  - `scrub <file>...` replaces this machine's identifiers (the categories of `leakcheck` below, read at run time, in
    ASCII and UTF-16 text, in their usual and percent-escaped spellings, and the raw bytes of hexadecimal serial
    numbers) with `X` runs of the same length, so that SMBIOS tables, storage descriptors and other binary structures
    keep their lengths. Binary captures of other machines have no pattern rules: none is committed.
  - `scrub --report <file>...` scrubs a tester's hardware report (`perfy report --hardware`, format 1 or 2,
    [compatibility.md](../design/compatibility.md#5-hardware-report-for-testers)), whose identifiers are not this
    machine's. After the step above it replaces, by their shape: `<root>\Users\<name>` profile folders (the name is
    taken through apostrophes and up to three spaces; `Public`, `Default` and placeholders stay), e-mail addresses,
    UUIDs and GUIDs, MAC addresses, account SIDs (`S-1-5-18` and `S-1-5-32-544` stay), Windows default computer
    names (`DESKTOP-` or `LAPTOP-` and 7 or 8 letters or digits, all in upper case as Windows generates them or all
    in lower case with a digit) and serial numbers (the serial part of a `disk/<model>/<serial>` key, and the value
    of a list item or of a two-cell table row whose name says serial number, S/N, asset tag, service tag, instance ID,
    unique ID or product key), each
    with a placeholder naming its class (`<email>`, `<uuid>`, `<mac>`, `<sid>`, `<computer-name>`, `<serial>`). It
    refuses a file that is not a hardware report of format 1 or 2, a report written with `--no-redact`, a report with a
    part that its writer did not write (a raw control or invisible character, which the writer escapes as `\u{..}`;
    a second report's title, format or redaction line), and a UTF-16 file, with its encoding named (Windows
    PowerShell 5.1 writes the output of `>` as UTF-16; `perfy report --hardware --out <file>` writes UTF-8).
    The parts that format 2 adds (DEC-248) go through the same rules, line by line: the Readings table holds a
    label, a metric name, a source name and numbers with units, and no identifier; a USB product name, an
    adapter's description, a platform device's name, a battery's name and the reason in the chip IDs line are free
    text, checked like the other free text (an e-mail address, a MAC address, a UUID, a SID, a computer name or a
    profile path in them is replaced); the keys that name an identifier (a serial number, an instance ID, a unique
    ID, a product key) lose their values. Format 1, the older report, is read the same way.
  - `--check` writes nothing and fails when a file holds an identifier, named by category (this machine's) or by
    line and class (`--report`), never by value.
  - No pattern finds a name typed as free text (a renamed computer, a device or network adapter name), and these
    shapes are kept (N4-TLS-07; `reportscrub::tests::the_documented_limits_hold`): a computer name in mixed case
    (`Desktop-K3J5L8M`) or in lower case without a digit, a UUID cut by the writer's ellipsis (`…`), a MAC address
    without separators, an e-mail address with a non-ASCII domain, and a serial number in prose or in a table of
    more than two columns. Whoever commits the fixture reads it first.
- **`cargo xtask leakcheck`** (part of V1) reads this machine's identifiers at run time (Windows user name, profile
  folder name, computer name, user and machine SID, machine GUID, SMBIOS UUID, system, board, BIOS, memory, disk and
  volume serial numbers, MAC addresses, network interface GUIDs, device instance IDs, monitor EDID codes, git author
  name and e-mail) and fails if any appears in a tracked or staged file, or in a changed or new file not staged yet
  (BC-2941), in a hex-dump golden also as the bytes it encodes (R477-F6). The identifiers are never written to disk.
  Before any publication it also runs on build
  artefacts (MSI tables, summary information and payload; binaries can embed local paths):
  `cargo xtask leakcheck --artefacts <package or folder>...` reads a package stream by stream and expands its cabinets.
  It also refuses the private terms of `%LOCALAPPDATA%\Perfy-dev\private-terms.txt` (personal activity, kept outside
  the repository; terms under 9 characters match as whole tokens; a `doc: <term>` line applies only to documents
  and commit messages, [publishing.md](publishing.md#1-rules)), and `cargo xtask leakcheck --message <file>`
  checks a commit message the same way. The commit-msg hook `scripts/dev/git-hooks/commit-msg` runs that check on every
  commit once copied to `.git/hooks/commit-msg` (one copy serves every worktree; no git configuration changes).
- **Fixture locations**: replay traces in `tests/fixtures/traces/` with a README giving origin, date, scenario and
  machine profile, at most 1 MB each (VR-09); the machine profile in `%LOCALAPPDATA%\Perfy-dev\machine.toml` (format: `tests/machines/example-desktop.toml`) (VR-02).
  `docs/hardware/capabilities.md` follows the same rules (no serial numbers).
- **Fixture content**: deterministic; a fixture records how it was produced (command, date, machine profile).
  Synthetic fixtures built with `ScenarioBuilder` carry a one-line reason ([testing.md](testing.md)).
- **Outputs of Perfy**: exports and reports are redacted by default (`--no-redact` turns this off); logs redact
  user-profile paths; process image names are kept (decision); window titles and raw input-idle times are never
  collected. README screenshots are rendered by `cargo xtask screenshots` from synthetic data, never from live data.

## 5. Outbound requests and privacy

- No personal identifier goes into any request made by Claude or its agents (web searches, downloads, API queries,
  package registries): [AGENTS.md](../../AGENTS.md) section 8 lists the identifiers. Use a generic User-Agent.
- Tools that send telemetry run with it disabled, for example `DOTNET_CLI_TELEMETRY_OPTOUT=1` for any `dotnet` CLI
  command (it otherwise sends a hashed MAC address and a partial IP address).
- Downloaded tools are pinned and hash-verified; versions and hashes go to [../security/tools.md](../security/tools.md).
- Perfy itself makes no network requests: no telemetry, no update check, no online certificate revocation lookup
  (WinVerifyTrust runs with cache-only retrieval, `perfy_win::trust`).

## 6. PowerShell

The encoding, both-shells, SID, locale and staged-flow rules are in [AGENTS.md](../../AGENTS.md) sections 6 and 9
(see also [../security/threat-model.md](../security/threat-model.md#97-staged-admin-flow)). Additional detail:

- **Locations**: `scripts/admin/` (elevated, staged only: entry scripts in `steps/`, `PerfyAdmin.psm1`, `tests/`) and
  `scripts/dev/` (non-elevated helpers such as `notify.ps1`, `scenarios.ps1` for the acceptance scenarios, `facts/`,
  `tests/`). The MSI table lint is a Rust tool in `perfy-broker` (`perfy-msi-lint`), run by `cargo xtask msi`.
- **Encoding**: write `deg C` or `-` instead of non-ASCII characters in script text.
- **Both shells**: `cargo xtask check` parses every script, tracked or new and not ignored, with
  `[System.Management.Automation.Language.Parser]::ParseFile`, runs every `*.Tests.ps1` in Windows PowerShell 5.1
  and PowerShell 7, and runs PSScriptAnalyzer with `PSScriptAnalyzerSettings.psd1`. Exception: `scripts/dev/notify.ps1`
  runs only under `powershell.exe`, because the WinRT toast API is not available in PowerShell 7.
- **Structure**: thin entry scripts (`#Requires -RunAsAdministrator` for admin scripts, a `param` block, a transcript)
  call functions in `scripts/admin/PerfyAdmin.psm1` declared with `[CmdletBinding(SupportsShouldProcess)]`. Each
  function is tested non-elevated with `-WhatIf` against a temporary layout. Install and uninstall steps are idempotent.
- **Result file**: each staged run writes a result JSON (`Save-PerfyResult`: `ConvertTo-Json -Depth 6`, UTF-8 without
  BOM) with the script name, `startUtc`, `endUtc`, `elevated`, `psVersion`, `steps` `[{name, ok, detail}]` and
  `exitCode`, into the staging folder's `results\` (ADV-01). Exit codes: 0 ok, 1 step failed, 2 precondition failed,
  3010 reboot required. Claude reads this file, not the transcript. Non-elevated dev scripts that write one (for
  example `scripts/dev/capture-task.ps1`) use `target\admin-logs\<script>-<UTC>.result.json`.
- **Well-known SIDs**, never localized names (Windows translates them): `S-1-5-18` SYSTEM,
  `S-1-5-32-544` Administrators, `S-1-5-32-545` Users, `S-1-5-32-558` Performance Monitor Users, `S-1-5-32-559`
  Performance Log Users, `S-1-5-4` INTERACTIVE, `S-1-5-11` Authenticated Users, TrustedInstaller
  `S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`, `NT SERVICE\Perfy`
  `S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743` (`perfy_setup`'s `SERVICE_SID`). SDDL uses SID
  aliases (`SY`, `BA`, `BU`, `AU`, `IU`, `SU`) or literal SIDs.
- **Locale-proof text**: never parse localized command output (counter values print as `35 136,00` on the
  development machine); format numbers, dates and CSV with the invariant culture; write files with an explicit
  encoding. A custom date format without a culture follows the session's calendar (th-TH wrote 2569, ar-SA 1448 for
  2026; R474-F3): stamps go through `Get-PerfyUtcStamp` and `ConvertFrom-PerfyUtcStamp`, or pass
  `[System.Globalization.CultureInfo]::InvariantCulture`; a scan in `PerfyAdmin.Tests.ps1` refuses the others in
  `scripts\`.
- **Error actions**: every CIM and file-system read in `PerfyAdmin.psm1` names its error action, `-ErrorAction Stop`
  unless a missing object is a valid answer there and the code checks for it. The bootstrap runs a step with the call
  operator, so the module's functions get the session's preference (`Continue`), not the step's, and a read error
  would be skipped and read as nothing (SG1S-F02, N4-W2P-02, BC-2711; parser check in `ProbeBatch.Tests.ps1`). Every
  `Copy-Item`, `Remove-Item`, `New-Item` and `New-Service` names `-ErrorAction Stop` (W2PR-F01). In PowerShell 7,
  `Get-ChildItem -Filter` reads a folder it may not list as empty, with no error even under `-ErrorAction Stop`
  (measured 2026-12-06, R474-F2): a listing whose empty answer would pass a check lists without `-Filter` and filters
  the names afterwards (`Get-PerfyStateListing`, `Get-PerfyStagingFolderState`).
- **MSI operations** run `%SystemRoot%\System32\msiexec.exe` on the package in the staging folder, with a verbose log
  (`/l*vx`) in `results\`.
- **Secrets**: scripts never print or log secrets (for example a BitLocker recovery key, or the random password of a
  temporary test account outside the console the user reads it in).
- **No recursive operations on untrusted trees**: no `Remove-Item -Recurse`, `Set-Acl`, `icacls /T` or `takeown /R`
  on content another account could have created (they can follow junctions and hard links). Purge uses Rust
  `std::fs::remove_dir_all`.

## 7. Units, time and locale

### 7.1 Units

- SI units everywhere (storage, UI, exports, reports, logs), whatever `LOCALE_IMEASURE` says.
- Byte prefixes (decision): IEC GiB and MiB for memory and VRAM; SI GB for storage capacity and MB/s for storage
  throughput. Network rates use bit/s with SI prefixes (Mbit/s, Gbit/s).
- Values are converted to SI at the source and stored at the resolution of the storage table: utilisation 0.1 %,
  temperature 0.1 °C, power 0.1 W, current 0.1 A, voltage 1 mV, clock 1 MHz, fan 1 rpm, byte rates 1 KiB/s, memory
  1 MiB, energy deltas 1 mJ. Memory sizes are kept in bytes internally.
- Source units are named in code next to the conversion (Energy Meter: pWh, mW, ms; D3DKMT temperature: 0.1 °C;
  ADLX memory "MB" = MiB, settled against D3DKMT bytes at M0b.6).

### 7.2 Time

- Stored time is `i64` microseconds UTC of the scheduled tick. Ticks are aligned to whole UTC seconds; missed ticks
  are skipped, never replayed; timestamps are strictly increasing per sample group.
- Intervals and rates come from QPC or the source's own clock (PDH, EMI `AbsoluteTime`), never from wall-clock
  differences. Samples crossing a process boundary carry raw QPC values.
- A clock step (|ΔUTC − ΔQPC| > 1 s between two observations, `perfy_model::time::StepDetector`) records a `TimeStep`
  event and re-aligns the grid. After a backward step, ticks are dropped until UTC passes the last stored timestamp.
- Local time is used only for display. Storage, exports and the wire use UTC (exports: ISO 8601). External local
  timestamps (HWiNFO CSV) are converted with the time-zone rules, not a fixed offset.

### 7.3 Injected inputs

- The scheduler, writer, sealer, rollup and retention jobs, hysteresis and episodes, the advisor (as-of dates, BIOS
  age) and the UI take time from an injected `Clock` (QPC for intervals, UTC for timestamps). Tests use a manual clock
  and never sleep.
- Number and date formatting goes through an injected `FormatProfile` (decimal and group separators, date and time
  patterns, time zone). In production the time zone is the system's (`TimeZone::system`); the separators and patterns
  are the user's choice in Settings, because `perfy-win` has no reader of the Windows user locale format
  (`crates/perfy/src/ui/format.rs`). Tests inject the profile and never read the system.
- CSV exports always use `.` as decimal separator and `,` as field separator, whatever the profile: with a decimal
  comma the Windows list separator can equal the decimal separator.
- PDH counters are added with `PdhAddEnglishCounterW` and read as binary values; localized names and text output are
  never parsed.
