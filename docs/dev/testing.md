# Test strategy

How Perfy is verified: the per-commit gate, test tiers selected by test-name prefix, the test toolkit, replay and
recovery tests, security, installer and UI tests, the acceptance scenarios S1-S7 and the operational checks V5-V9.
Section 17 lists what "done" means for the open milestones; section 18 describes the fault battery (AGENTS.md §15).
Sources: the approved plan (V1-V9) and the verification review amendments VR-01 to VR-17, as amended by the
security review (ADV-*, LP-*, DEP-*).

Status: v1, revised 2026-11-07, checked against the code 2026-12-31 (0.3.485)

## 1. Principles

- Test behaviour, not implementation; one clear assertion target per test; deterministic inputs; no shared mutable
  state between tests (each test gets its own `TestDir`, pipe name and data directory).
- Avoid mocks. Tests use the real store in a temporary directory, real pipes with random names and real child
  processes (the console host). The only injected inputs are replay traces, the clock, the `FormatProfile` and global
  object names. `ScenarioBuilder` data is allowed only under the policy in section 5.
- Verify by running: a claim about behaviour, cost or compatibility is stated as fact only after a test or a recorded
  measurement shows it. Results that come from the development PC are recorded in [PROGRESS.md](PROGRESS.md) or in
  the run records under `runs/`.
- Tests run in parallel (one thread per logical CPU in the default profile). Global names are random per test, so
  concurrent runs from another session cannot collide.
- No test leaves a modal dialog (item 414). A test process and its children inherit the error mode of whatever
  started the gate, which differs (Git Bash starts programs with the loader's dialogs off, cmd with Windows'
  default); under the default mode a DLL the loader cannot map shows a Bad Image dialog (on the lock screen too) and
  the test waits for its 120 s limit, as in a gate started from PowerShell. So a test that makes the loader fail in
  its own process, or starts a child that may fail before its `main` (a planted file that is not a PE image, a DLL
  whose initialisation fails), first calls `perfy_win::errormode::turn_off_dialogs` (its children inherit it); a test
  of how a Perfy binary handles such a failure itself starts the binary with `CREATE_DEFAULT_ERROR_MODE`, which gives
  it Windows' default whatever started the gate, and kills it after a short limit (`perfy-broker`
  `tests/wksta_diag.rs`); a crate without `perfy-win` (the elevated tests) kills its child after a limit.
- No test shows the window's message box where someone could see it (item 266, [ui.md](../design/ui.md) §1.3).
  `perfy.exe` shows one when eframe cannot start the window or stops it, and waits until someone closes it. Its texts,
  the run and the choice of a box are tested as functions with stand-ins for eframe's run and for the box (`perfy`
  `ui::start::tests`), the window-station check in a process of its own (`perfy-win` `dialog::tests`).
  `perfy_win::dialog::error_box` is called by one test only, on a thread moved to a desktop that the test creates and
  nobody sees, where it must return without a box within 10 s; were its check broken, the box would wait on that
  desktop and the test would fail at the limit. A test that starts the real window (`perfy ui` without
  `--test-instance`) does so only into a refusal that comes before eframe (`tests/cli.rs`).
- No test credentials exist in the design; any credential a test needs is generated randomly per run and never
  committed.

## 2. Per-commit gate (V1)

`cargo xtask check` runs these 16 steps, reports every failure at the end, and every step it runs must pass before a
commit ([conventions.md](conventions.md), AGENTS.md §2). Source: `xtask/src/check.rs`, `xtask/src/gatescope.rs`.

Items 230-234 (decided 2026-11-12, after a measure of the gate: 200-280 s of its 210-340 s were the
tests, 5,900 CPU-seconds on 32 threads; 6 of 12 gate runs that day were reruns):

- **Quick steps first** (230): env pins, fmt, leakcheck, licence, changelog and documents run first; when one fails,
  the gate ends before anything is built and the summary marks the others "not run".
- **Scope** (231, 232): the gate checks what the next commit changes (the paths that differ from `HEAD` and the new
  files that are not ignored). The tests are those of each changed package and of every package depending on it
  (nextest `rdeps`); a changed file outside the packages selects the packages whose Rust sources name it (a
  compiled-in document such as `CHANGELOG.md` or `docs/design/storage.md`, a fixture, a document a test reads).
  R477-F4: a test that walks a folder of the repository (`gatescope::EXTRA_READERS`: the lint guard over every
  crate's manifest and sources, the one-copy rule of the privileged account over every crate's sources, the
  script-name check over eight crates' sources and `scripts/`, the committed replay traces) runs, alone (not its
  package's dependents), when a file of that folder changes, inside a package or not; an xtask test requires every
  test file that calls `read_dir` to be such a walker or listed with its reason (`NOT_WALKERS`). Item 341: a
  changed file inside a package also selects every other package whose sources compile it in (`include_str!`,
  `include_bytes!`, `include!` or `#[path]` with a literal relative path, resolved from the including file) or name
  its path in a string literal (a test reading a sibling package's source at run time); the mapping is per file, so
  a neighbouring file selects nothing more. Clippy, doctests, graph, manifests and the elevated-test names run when
  a package is affected; cargo deny, cargo vet and the dependency count when a manifest changes; the PowerShell
  checks when a script changes or a file that a script names by a path (R477-F2: the behaviour tests read broker
  and wire sources, `installer/perfy.wxs` and `installer/expected/tables.txt`; the same named paths as the pass
  record below, `pscache::input_paths`). A docs-only change therefore runs the quick steps and the tests of its
  readers only. A change to the workspace configuration (`Cargo.toml`, `Cargo.lock`, `.cargo/`, `.config/`,
  `rust-toolchain.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `supply-chain/`) runs every step and every
  test; a change to `xtask` runs every step. The summary marks the steps left out "skipped (out of scope)".
- **Full tier** (233): the tests listed in `.config/full-tier.txt` (each took more than 20 s in the gate, 58 on
  2026-11-12, 28 after the re-measurement of item 500 on 2026-12-20, 26 since item 510 on 2026-12-21, whose
  template stores made two Compare tests fast) are left out of the per-commit run. `cargo xtask check --full` runs
  every step and every test, the full tier included, with the nextest profile `full` (a 180 s hang limit), after
  checking that every listed test exists. It is required at the integration of parallel work (DEC-191), at the end
  of each series of commits and before `cargo xtask msi` builds a release package.
- **Optimised test builds** (500): the dev profile, which the test profile inherits, builds the workspace's crates at
  opt-level 1 and every dependency at opt-level 3, with debug assertions and overflow checks on (root `Cargo.toml`,
  where the measurement is). Every test of the `full` profile took 3,730 summed seconds instead of 8,369 (the run
  132 s instead of 279 s on 32 logical processors), and a rebuild of the test binaries after a change in one crate
  about half as long; only a build from an empty target folder is slower (3 min 34 s instead of 1 min 31 s).
- **One gate per PC** (234): a gate holds `%LOCALAPPDATA%\Perfy-dev\gate\xtask-check.lock` too; a second gate (another
  worktree, an agent) prints `waiting for the other gate on this PC (pid N, started <UTC>)` and starts when the
  first ends, instead of sharing the processors and failing its timing tests.
- **Record and gate worktree** (235): a passing gate writes `perfy-gate-pass` in the worktree's git folder: the
  `HEAD` it started from and the blob id of each changed path. The record is taken once the gate holds its locks
  (the wait for another gate is not part of the run), the scope is derived from its paths, and it is taken again
  when the steps have passed: a gate whose checked files changed meanwhile fails with `the checked files changed
  while the gate ran (...)` and records nothing (R477-F11). The pre-commit hook
  `scripts/dev/git-hooks/pre-commit` (copied to `.git/hooks/` by the user) runs `cargo xtask gate-stamp --check` and
  refuses a commit unless `HEAD` is the record's and every staged change has the recorded content, so an edit made
  during or after the gate needs a new gate (BC-20 made mechanical); a commit of part of the checked changes is
  accepted, and the hook names the checked paths it leaves out, since that part was never built alone (R477-F14).
  `cargo xtask check --tree [--full]` copies the changes into the sibling worktree `<checkout>-gate`
  (created when missing, with its own `target`), checks that it holds exactly them, runs the gate there and
  records the result for the checkout, which can be edited meanwhile. It holds `xtask-tree.lock` in the checkout's
  git folder from before the copy until the record is written, so a second `--tree` of the same checkout is refused
  at once (`another cargo xtask check --tree of this checkout is running (pid N, started <UTC>)`) instead of
  refilling the gate worktree under the running gate, and it records the pass only if the gate worktree still holds
  exactly the copied changes when its gate ends (R477-F1).

| # | Step | Command or check |
|---|---|---|
| 0 | changelog | `CHANGELOG.md` follows its rules and every release of `docs/dev/releases.tsv` has its entry (quick step, item 230) |
| 1 | env pins | The variables, Cargo configuration files and toolchain overrides listed in `xtask/src/envpins.rs` are absent or equal to the pin: `CFLAGS_x86_64_pc_windows_msvc` and `CXXFLAGS_x86_64_pc_windows_msvc` are `/guard:cf`, `LIBSQLITE3_SYS_USE_PKG_CONFIG` is `0` and `LIBSQLITE3_FLAGS` holds the SQLite build options (all four forced in `.cargo/config.toml`); `rustc --version` reports the channel of `rust-toolchain.toml`. Also run before `bench-format`, `hardening`, `manifests`, `msi`, `screenshots` and `stage`. In the gate only, no `PERFY_` variable is set but `PERFY_RMSDK_DIR` and `PERFY_MACHINE_PROFILE` (R477-F7: `PERFY_BLESS` would rewrite the goldens instead of comparing them, `PERFY_TEST_CASE` and `PERFY_TEST_SEED` change every property, a child-role variable such as `PERFY_STORE_MIGRATE_DB` turns a test into another's helper). `git`, `pwsh`, `powershell` and `rustc` are started by their full path on `PATH`, never from the target directory or xtask's own folder (R477-F10, `xtask/src/progpath.rs`) |
| 2 | fmt | `cargo fmt --all -- --check` |
| 3 | clippy | `cargo clippy --workspace --all-targets --locked --quiet -- -D warnings` |
| 4 | tests | `cargo nextest run --workspace --locked -E <scope>` (default profile; `--full`: profile `full`, no filter); fails when the filter selects no test |
| 5 | doctests | `cargo test --doc --workspace --locked --quiet` (nextest does not run doctests) |
| 6 | graph | each binary links only its crate allow-list; no proc-macro, UI-only or exempted crate in the collector, broker or agent; no shipped tree enables a test feature (`fault-battery`, `failpoints`) |
| 7 | manifests | each binary embeds its manifest; no `requireAdministrator`, `highestAvailable` or `uiAccess="true"`; each binary imports only the DLLs of its allow-list (`xtask/src/hardening.rs`, checked on the debug build); the icon resource of `perfy` and `perfy-agent` |
| 8 | elevated test names | the name check of `xtask/src/elevnames.rs` on the working tree of `crates/perfy-elevated-tests` (section 9, DEC-169), and the crate's debug test binary `--list` equal to the names it found |
| 9 | powershell | every `.ps1`/`.psm1`/`.psd1` of the working tree (tracked, or new and not ignored: R477-F3, as leakcheck, BC-2941) is ASCII-only, parses with zero errors under `powershell.exe` and `pwsh`, and is clean under PSScriptAnalyzer (`PSScriptAnalyzerSettings.psd1`); every `*.Tests.ps1` behaviour test passes in both shells |
| 10 | cargo deny | `cargo deny --frozen check` |
| 11 | cargo vet | `cargo vet --locked --frozen --cargo-arg=--filter-platform=x86_64-pc-windows-msvc` (only the Windows graph is built; cargo-vet 0.10.2 and 0.10.3 ignore `[build] target`) |
| 12 | dependency count | the count of vetted third-party crates for the Windows target equals `vetted-crates: N` in [../security/dependencies.md](../security/dependencies.md) |
| 13 | leakcheck | `cargo xtask leakcheck`: no machine or user identifier in a tracked or staged file, or in a changed or new file not staged yet (BC-2941); a hex-dump golden (`perfy-testkit` `golden::hex_dump`) is also scanned as the bytes it encodes (R477-F6) |
| 14 | licence | `cargo xtask licence`: no vendor header, stray binary or missing licence text; no C0 control character other than tab, LF and CR in text files (BC-38); each binary under `assets/` is listed with its SHA-256, and the icon files `cargo xtask icon` generates equal a fresh build from the indexed PNGs; `THIRD-PARTY-NOTICES.txt` equals a fresh build of the notices of what the package ships (item 713, `xtask/src/notices.rs`: about 2 s, offline, from the crates' sources and the toolchain). When it differs, the step names the first line and the command to run, `cargo xtask licence --notices` |
| 15 | documents | what the Markdown files point to exists (quick step, item 715, `xtask/src/docrefs.rs`): each relative link and its heading, each section number after a document's name (`file.md §x.y`), each decision `DEC-n`; and, outside the dated records (reviews, audits, run records, `CHANGELOG.md`, `PROGRESS.md`), each bug class `BC-n`, each `cargo xtask` command and each repository path in code marks. A path that a document names although it does not exist is listed with its reason in `ABSENT_PATHS`; a stale entry there fails too. Not checked: names of functions, constants and tests, and what a sentence says |

- The gate checks the working tree. It ends with a note listing every path that differs from the index (unstaged
  edits, untracked files), because a commit of the index alone was not checked (BC-20). Commit only when the command
  itself exits 0.
- One gate runs at a time per target directory (`CARGO_TARGET_DIR`, else the checkout's `target`): the gate holds
  `xtask-check.lock` there until its process ends (the operating system releases it if the process dies). A second
  `cargo xtask check` exits non-zero at once, before any step, with `another cargo xtask check is running in this
  checkout (pid N, started <UTC>); wait for it or stop it`; the details come from `xtask-check.owner`. An orphaned
  gate left by a killed shell is therefore found (stop that process) instead of colliding with the next one (DLL
  initialisation failures 0xc0000142 in test processes; BC-2916). Gates in different worktrees do not block each
  other there.
- Each worktree builds into its own target folder, the integration worktree included (item 512, BC-3293): xtask
  acts on the repository it was built from (`CARGO_MANIFEST_DIR`), and with a shared target folder `cargo xtask`
  runs the `xtask.exe` that another worktree copied there last, so a gate, the pre-commit hook or the replay would
  act on that worktree. xtask refuses to run outside the repository it was built from and says how to build it
  again.
- One gate runs at a time on the PC (item 234): the gate holds `xtask-check.lock` in `%LOCALAPPDATA%\Perfy-dev\gate`
  and the others wait, in the order they arrived (item 489): each waiting gate holds a ticket file in `gate\queue`,
  named by its arrival time, with share mode 0, and tries the lock only when no earlier ticket is still held; the
  ticket of a gate that ended is deleted by the next gate that looks. The waiting gate prints `check: waiting for
  the other gate on this PC (pid N, started <UTC>; K gates ahead in the queue)` once. Before, every waiting gate
  polled the lock every 2 s and the first poll after a release won, so a gate could wait an hour while later gates
  passed it. A gate of an older xtask (another branch) takes no ticket and can still pass the queue.
- Build folder limit (item 362, BC-3066): Cargo removes no output it no longer uses, so at its start, under its
  locks, the gate measures `<target>\x86_64-pc-windows-msvc\debug` and, above 80 GB, empties it and builds from
  scratch. xtask's own outputs (every entry named `xtask`, `xtask-*` or `xtask.*`) stay, because `cargo xtask` runs
  `xtask.exe` from that folder and Cargo must find it up to date; a file another program holds open is left and
  counted. The gate prints `check: the build folder <path> holds <N> GB, above the 80 GB limit (item 362): emptying
  it; this gate builds from scratch`, then what it removed. A `--full` gate from an empty folder leaves 15.8 GB and
  takes 7 minutes (2026-11-20).
- Lanes (#213 GATE-SPEED): the steps run in seven lanes at the same time, the steps of a lane in the table's order,
  the quick steps in a first round and the others in a second one that starts when these passed (item 230):
  (1) env pins, clippy, tests, doctests, manifests, elevated test names (every step that builds into the target
  directory); (2) fmt, graph, cargo deny, cargo vet, dependency count; (3) powershell; (4) leakcheck; (5) licence;
  (6) changelog; (7) documents.
  Each step runs in its own process (`cargo xtask check --step <name>`, internal) whose standard output and error
  are captured together and printed as one block (`check: ---- <step> ----`, the output, `check: <step> ok|FAILED
  (<s> s)`) when the step ends, so outputs never interleave; a summary lists every step with its time, then the
  index note, then the result with the wall time. A failing step fails the gate as before; the others of its
  round still run.
- Time limits (item 333): every step has a time limit (`STEP_LIMITS` in `xtask/src/check.rs`, the one place): env
  pins 120 s, changelog 300 s, documents 300 s, fmt 600 s, clippy 2400 s, tests 3600 s, doctests 1800 s, graph 600 s, manifests
  900 s, elevated test names 1800 s, powershell 1800 s, cargo deny 600 s, cargo vet 900 s, dependency count 300 s,
  leakcheck 900 s, licence 300 s; `--full` doubles them. Each is several times the step's measured duration
  (tests 350-500 s, powershell 75-110 s, a cold clippy build several minutes). A step bounds its own external
  commands first (a PowerShell process 600 s, a tool such as `cargo metadata` or `cargo tree` 300 s, a `git` call
  120 s, `cargo` calls the step's limit) and says which one timed out; the runner adds 60 s and then kills the step's
  whole process tree (`taskkill /T /F` from System32; std has no process tree and xtask forbids `unsafe`). The step
  is reported `FAILED` with `check: <step> timed out after <N> s; its process tree was killed` in its block, the
  other lanes finish, and the gate ends and releases its locks. A step that hangs, such as a PSScriptAnalyzer that
  crashed and then waited at 0 % CPU for 47 minutes (2026-11-18), therefore fails the gate instead of holding it
  and the PC's gate lock (BC-21). The nested gate of `--tree` has a 6 h limit; the wait for another gate on this PC
  is bounded by that gate's own limits. Tests: `gaterun::tests`, `powershell::tests`
  (`a_hung_analyzer_is_killed_at_its_limit_and_fails_the_step`, `a_hung_retry_after_a_crash_is_killed_at_its_limit_and_fails_the_step`).
- PowerShell pass record: step 9 is skipped when its inputs equal those of a run that passed, and prints
  `powershell: unchanged since a passing run (<first 12 hex digits of the key>)`. The key (`xtask/src/pscache.rs`)
  is the SHA-256 of: every `.ps1`/`.psm1`/`.psd1` file and every other file under `scripts/`, tracked or new and
  not ignored (paths and working-tree contents), the files a script names by a path (the behaviour tests read Rust
  sources and `installer/` files), `pwsh` and `powershell.exe` versions, every installed PSScriptAnalyzer (version
  and folder), the Windows version, and the source of the step (`powershell.rs`, `pscache.rs`). A passing run writes
  the key to `xtask-check-powershell.pass` in the target directory (only if the key is the same after the run); a
  failing run removes it; a tool that does not answer or an unreadable input means no key, and the step runs.
  `cargo xtask check --no-cache` always runs the step (and records a pass). State outside the repository that a
  behaviour test reads (installed programs, services) is not in the key: run `--no-cache` after changing it.
- Inside step 9 the two parse checks, four PSScriptAnalyzer processes (each a share of the files, balanced by size)
  and the behaviour tests (up to eight test processes at a time; each test uses its own temporary folders and
  `perfy-test-<id>` names) run at the same time; problems are reported in a fixed order.
- PSScriptAnalyzer (step 9) intermittently throws a `NullReferenceException` on a file that passes on a re-run. A
  throw is not a finding: that file is analysed once more in a new process and the gate prints `powershell:
  PSScriptAnalyzer crashed on <file> (<message>); re-run in a new process`, also when the step passes. A second
  throw on the same file fails the step with both messages; a finding is never retried (BC-2915, BC-2922).
- Leak check (step 13): the identifiers are read in one `pwsh` process (under 1 s) and kept in memory; the files of
  the index are scanned by up to eight threads, each file in one pass that looks up every pattern by its first two
  bytes (`leak::Matcher`). A test checks on 20 000 generated contents that it finds exactly what trying every
  pattern at every offset finds. The step prints how long reading the identifiers and scanning took.
- `cargo deny fetch` and `cargo vet` without `--frozen` (network) run only at sub-milestone ends and gates.
- The gate does not build the MSI. When `installer/` or the setup crates change, run `cargo xtask msi` by hand before
  committing (section 10).
- Start the gate from Bash, not from the Claude Code PowerShell tool: Windows PowerShell 5.1 started there gives
  child processes an input stream that reads as ended, which fails the process-tree tests of `MsiStep.Tests.ps1` and
  `ProbeBatch.Tests.ps1` in 5.1 only (PROGRESS.md, FLAKY-TESTS).

## 3. Test tiers (V2)

All test code always compiles (no cargo features gate tests), so `clippy --all-targets` checks every tier. A tier is
selected by a prefix of the test function's name, or for `elevated` by its crate (DEC-76).

| Tier | Where the tests live | Scope | Runs |
|---|---|---|---|
| default | every test not selected below | pure tests, and `os` tests that hold on any Windows 11 PC | every commit (V1) |
| `hw` | test functions named `hw_*`, in any crate (unit or integration tests) | this machine, non-elevated: physical ranges and cross-source agreement; never exact readings | end of each series of provider commits |
| `elevated` | crate `perfy-elevated-tests`; no dev-dependencies | needs admin or SYSTEM; run only by the staged runner (section 9); its `user_*` tests need neither and also run in the default tier; its `pawnio_*` tests run only in a PawnIO batch | in staged batches, after the gate that covers the code |
| `slow` | test functions named `slow_*`, in any crate | kill harnesses, decoder and sanitize campaigns (≥ 10^6 cases per parser), benchmarks, overhead | end of each milestone |

nextest configuration (`.config/nextest.toml`, which holds the exact filters and timeouts):

- The default profile excludes `hw_*`, `slow_*` and every `perfy-elevated-tests` test that is not `user_*`. Profiles
  `hw` (`cargo nextest run --profile hw`) and `slow` select their own prefix. There is no nextest profile for
  `elevated`: those binaries are never run elevated through cargo or nextest. Overrides in the default profile also
  apply to the custom profiles.
- Test groups with `max-threads = 1` for exclusive resources. `etw` is assigned (the PresentMon ETW tests and the 3D
  window test, which must not run beside each other). `amd-smu`, `superio-smbus` and `aio-hid` (the AIO cooler's HID) are declared, and no
  override assigns a test to them yet; assign one when a test touches that resource.
- Test groups with `max-threads = 1` for the tests that copy template stores (section 4, item 510). Each group runs
  its tests one at a time, and the first test that asks for a template builds it while the others copy it; nextest
  keeps a test that waits for its group out of the test threads, where tests run side by side would each wait for
  the one build in a thread of their own. The groups run beside each other, so the builds of different templates
  overlap:
  - `relabel-template`: perfy-store's relabel tests (`relabel::tests`). 22 copy the template `relabel-36-0.9` (one
    of them also `relabel-0-0.9`), one copies `relabel-34-0.75`, one builds its own template under a long folder,
    and 17 copy none.
  - `compare-builds`: the six Compare tests of perfy-collector that copy only `compare-builds` (the replayed
    builds).
  - `compare-game-then-build`: the two Compare tests that copy `compare-game-then-build`; one of them also copies
    `compare-builds`.
  - `live-f10d` (item 522): the 67 tests of perfy-collector (`relabel::tests`, `relabel_worker::tests`, twelve of
    `timeline::tests`, one of `recompute::tests` and two of `ipc::timeline_wire::tests`) that copy `live-f10d`, the
    live store of F10d across the 04:00 block boundary (`relabel_tests.rs`: `f10d_live`); three of them also copy
    `live-f10d-daily`, the same store after the next day's daily job, and four copy that one alone.
  - `live-f10d-gap` and `live-f10d-open` (item 522): the two tests that copy each of these templates, the live store
    of F10d with a 20 s gap (`f10d_gap_live`) and that of F10d across the 08:00 block boundary with the 08:00 block
    left open (`f10d_open_live`).
  - `heavy-week` and `compare-raise-14-plain` (review of item 522): the two tests that copy each of these templates,
    the store of a week of commit pressure of the Advice tests (`workload_cmd_tests.rs`: `heavy_week`) and the live
    store of two builds across the 04:00 block on a machine whose drive models hold no whitespace run
    (`compare_cmd_tests.rs`: `raise_14_plain_store`).
  - `live-idle`, `live-dpc` and `intel-source-04` (item 528): the tests of perfy-collector that copy each of these
    templates, the live store of an idle desktop without CPU busy time (`relabel_tests.rs`: `idle_live`, four tests),
    that of the timeline scenario with DPC time (`dpc_live`, three tests) and the store of an Intel PC whose IntelMSR
    reads fail from 200 s before the 04:00 block (`timeline_tests.rs`: `intel_source_04`, four tests).

  A new test that copies one of these templates joins its group. A new template gets a group of its own, unless the
  tests that copy it also copy a template of an existing group: a test runs in one group, so the template joins that
  group (`relabel-template` holds three templates, `live-f10d` two). `copy_into` names the groups of its template
  and, under nextest, fails at once a test that runs in none of them (it reads `NEXTEST_TEST_GROUP`; BC-3450), since
  an override that lists its tests by name misses a new or renamed test without an error. A group runs its tests'
  time limits one after another (BC-3451): when a regression hangs every test of a group, the group holds the run
  for its number of tests times their limit. The tests of `relabel-template` and of the three `live-f10d` groups,
  whose longest took 1.2 s and 7.5 s in the gates of 2026-12-21 (templates built), are therefore ended after 60 s
  (two periods of 30 s), except those of the relabel worker (item 601), which get 300 s: the worker runs below normal
  priority, and beside 64 busy processes on 32 logical processors a pass took up to 55 s. Their waits give up after
  120 s (`relabel_worker_tests.rs`: `STATE_WAIT`), at most two in a test, so that such a test fails with the worker's
  status before nextest ends it. The two large groups take at most 41 minutes and, for the 67 tests of `live-f10d`
  with 18 of the relabel worker, 139 minutes. The other groups keep the default 120 s: the Compare groups, whose tests
  that build a template took 11 and 14 s in a gate (at most 12 minutes for the 6 tests of `compare-builds`), and the
  other groups of two to four tests (4 to 8 minutes each).

  Measured on 2026-12-21 with the relabel and Compare tests alone (8 test threads, three interleaved runs, each
  without templates): the run took 8.6 to 8.9 s with a group per Compare template, 11.1 to 12.3 s with one group for
  both, and 8.9 to 9.3 s without groups; the summed test time was 28 s, 22 s and 52 s. Two replays at once share the
  disk's flushes (BC-3334), so the overlap shortens the run and lengthens each build. Measured on 2026-12-21 for
  item 522 (the same method, from nextest archives of the commit before and of the change): the 29 tests of the
  three `live-f10d` groups summed 131 to 139 s before and 28 to 30 s after; alone they took 17.0 to 18.4 s before
  and 20.5 to 20.9 s after, the 25 tests of `live-f10d` running one after another; in runs of the whole
  perfy-collector unit-test binary (1034 tests: 152.5 to 158.3 s before, 145.4 to 164.5 s after) that group ended
  44 to 64 s before the run's last test. For its review (the same method, with the tests of `heavy-week`,
  `compare-raise-14-plain`, `compare-builds` and `compare-game-then-build`, 11 tests): the two pairs summed 8.9 to
  15.5 s before and 4.0 to 6.0 s after; the Compare test that copied `compare-builds` outside its group took 7.6 to
  15.6 s, waiting in a test thread for the build, and 0.2 to 0.3 s in the group; the 11 tests summed 33.1 to 66.1 s
  before and 20.4 to 26.1 s after.
- `threads-required = "num-test-threads"` gives the two heavy-gamer Advice 2 s tests of the `slow` profile every
  thread, so nothing runs beside them (BC-1050).
- Timeouts: the default profile marks a test slow after 60 s and terminates it after 2 periods (120 s); the `slow`
  profile uses 600 s periods and terminates after 6 (1 h). Exceptions: the fsync-bound `perfy-store` crash matrix of
  the daily job terminates after 5 periods (300 s), since its time is disk wait that other writers multiply (BC-87;
  the two oracle tests that shared this limit commit without a flush since item 560); so does the `perfy-agent` test
  of a killed worker, which waits up to 120 s for the agent to be back (SG2-55's bound, item 605); the tests of
  `relabel-template`
  and of the `live-f10d` groups terminate after 60 s, since each group runs them one after another (BC-3451, above).

Rules per tier:

- **Machine profile** (`hw`): the profile of the PC that runs the hw tier is not committed. `tests/machines/profile.rs`
  reads it at run time from `%LOCALAPPDATA%\Perfy-dev\machine.toml` (the environment variable `PERFY_MACHINE_PROFILE`
  overrides the path; no detection) and fails the test with a message naming that path when it is missing;
  `tests/machines/example-desktop.toml` documents the format with the fixtures' reference desktop, and tests outside
  the hw tier read only that example. Only a few `hw_*` tests read the profile (the integrated-GPU state, the
  discrete GPU's board power, the disk buses, the `[power]` facts); the others carry their physical ranges in their
  own code (examples: used VRAM from ADLX within 1 % of D3DKMT; package power between 3 and 300 W; ADLX GPU
  temperature between 15 and 100 °C).
- **Elevated guard**: a `v9_*` or `pawnio_*` test started outside the staged runner (without its variable
  `PERFY_STAGING`) fails at once with a message naming the staged runner.
- **Injected global names**: tests inject every global name as `perfy-test-<uuid>`: pipe names, ETW session names and
  `Global\Access_*` mutex names. Injected mutex names are allowed only with a fake bus, never against real hardware
  (ADV-11). Tests therefore never block board vendor utilities, HWiNFO or AMD's own capture.

## 4. Test toolkit and test doubles

- **`perfy-testkit`** (std only, dev-only, `#![forbid(unsafe_code)]`):
  - `golden::assert_text` and `golden::assert_bytes` compare output with a committed golden file (`hex_dump` for
    binary data); `PERFY_BLESS=1` rewrites the goldens (the gate refuses it). Formats: hex dumps for blobs and wire
    frames, text for reports and `doctor` output. Blessed changes are reviewed as a diff
    ([conventions.md](conventions.md#1-commits)).
  - `TestDir::new(label)`: unique directory under the system temporary folder, named from the label, the process
    id, a per-process counter and the current time; removed on drop. Databases created by tests live there, so
    parallel runs never share a file.
  - `template::copy_into(name, groups, dir, build)` (item 510): a fixture that several tests of one binary share (a
    sealed store, a replayed week) is built once per build of the test executable and copied into each test's own
    directory. The first test that asks builds it under the template's file lock, the others wait for the lock and
    copy its files; the templates live beside the test executable, in a folder named after the executable's size
    and modification time, so a rebuilt binary builds them again. `name` holds every parameter of the build, in
    lower-case letters, digits, `-`, `_` and `.` (Windows compares names without case; device names such as `nul`
    are refused). `groups` names the nextest test groups in which the template's tests run (section 3): under
    nextest, a test that runs in none of them fails at once, before the build (BC-3450). The build runs in a
    `TestDir` under the system temporary folder, whose files are then copied beside the executable: the build
    folder's path grows with the checkout's, and SQLite cannot open a path of 260 characters or more (BC-3335). A
    build that does not finish (a panic, or a test stopped at its time limit) is not tried again in the same run:
    the run's other tests that ask for the template fail at once and name the earlier attempt, and the next run
    builds it (BC-91). A store's copy is opened again like a store after a restart (`Writer::resume`), so a fixture
    whose open block matters stages it before the build returns (perfy-store `relabel_tests.rs`:
    `the_copied_template_holds_what_its_writer_held`); a store copied as one file has its log folded first
    (perfy-collector `relabel_tests.rs`: `copy_folded`, used by the Compare templates, by `live_template` (item 522)
    and by `heavy_week`), since a writer that closes while another connection is open leaves its last commits in
    the log.
  - `check(name, cases, |rng, case| ...)`: deterministic property runner (DEC-77). `Rng` is xoshiro256** seeded
    through SplitMix64, with helpers for ranges, edge-biased integers (`edgy_i64`) and random bytes. The base seed
    is derived from the property name, so runs are reproducible; a failure panics with the seed and the case index.
    The Advice properties (`perfy-analyze` `tests/advice.rs`, `tests/workload_advice.rs`; item 402) check across
    every item, on random inputs that include D12-D14's CPU telemetry and reach the RAM, VRAM and GPU purchases: no
    alert or advised item without a step, a certainty for each day-0 conclusion, plain wording, no "NaN" or "inf" in
    a text, no share above 100 %, and no purchase from an item shown as information or lacking evidence. Every
    ceiling with a figure names its kind, an upper bound, an estimate or a value measured on this PC
    (`tests/workload_advice.rs` since item 405, REL-F04; every day-0 ceiling in `tests/advice.rs` and its golden helper
    since item 410). Since item 410 the random inputs reach D16 to D19 (drive health, the Windows drive's fill, the
    power readings, the wired link speeds) with absurd values. A known defect is left out by a short list in the test
    that names it, until its fix; item 410 emptied the list of `tests/advice.rs`.
- **Dev-dependencies**: only `egui_kittest` (`default-features = false`; no `wgpu`, `snapshot` or `eframe` feature).
  `proptest`, `insta`, `tempfile`, `criterion` and `wgpu` are not used (DEC-77). Dev-dependencies need cargo-vet
  `safe-to-run`; build scripts and proc-macros need `safe-to-deploy` (AGENTS.md §7).
- **Seeds and scale**: `PERFY_TEST_SEED=<seed> PERFY_TEST_CASE=<index>` replays one failing case (outside the gate,
  which refuses them); the runner prints that line for a property that returns an error and for one that panics, in
  its generator or in an assertion (BC-3429);
  `PERFY_TEST_CASES_SCALE=<n>` multiplies every case count (the `slow` campaigns use it to reach ≥ 10^6 cases per
  parser). There is no shrinking: generators bias towards small and edge values instead, and the failure message
  prints the input. A test that asserts what its whole campaign gathered (each kind of input came up, a total
  reached) asserts it only when `perfy_testkit::prop::whole_campaigns()` holds: one replayed case cannot gather it,
  so the replay of a failing case would fail there, also once the property holds again (BC-3412).
- **Benchmarks**: in-house (DEC-77), no criterion. `slow_` tests time a closure over repeated runs with
  `std::time::Instant` and report the median and p95 (for example `crates/perfy-store/src/bench_tests.rs`); the
  harness is per test, not a `perfy-testkit` module. Results that gate a decision are recorded with the method,
  conditions and sample count ([report-style.md](report-style.md#4-evidence-dates-and-numbers)).
- **Stores written by tests**: a test that writes a store to check what it holds, not its durability, commits
  without a flush (BC-3334): `no_flush` sets `synchronous=OFF` on its writer's connection. With the flush of each
  commit that `db::open` sets (`synchronous=FULL`), such a test mostly waits for the disk, longer while other builds
  and tests write to it (BC-87); the rows and what a reader sees are the same, and a killed or crashed test process
  loses nothing it committed either way (the operating system keeps the written pages), only a power loss would. Since
  2026-12-23 (items 523 and 560) every store writer (`Writer`) that a test of perfy-store, perfy-collector or perfy
  makes to check content calls it: perfy-store `testutil::no_flush` and `no_flush_conn`, after each `testutil::fixture`
  and each `Writer::new` or `Writer::resume` of a test; perfy-collector `analytics::tests::no_flush`; a helper of
  its own in each integration test under `tests/` (`query.rs`, `query_advice.rs` and perfy's `power_tiers.rs`), since
  those cannot import a crate-private one. `rg -n "no_flush|\"synchronous\", \"OFF\"" crates` finds each of them.
  Measured for item 560 (nextest archives of the base and the change, three interleaved runs of each, 8 test threads,
  other builds and tests running on the PC; per-test durations from JUnit reports): the 1 906 tests of perfy-store,
  perfy-collector and `power_tiers` summed 3 770 s before and 2 045 s after (run sums 3 610-4 071 s and
  1 287-2 236 s); perfy-store 1 090 s to 436 s, the perfy-collector unit tests 2 433 s to 1 481 s, `tests/query.rs`
  and `tests/query_advice.rs` 112 s to 4.3 s; the two oracle tests 84 s and 69 s to 3.5 s and 1.8 s.

  Writers that keep `FULL`, on purpose or not yet:
  - the tests of durability, a crash or a kill, in the writers that run in or after the kill: the daily job's crash
    matrix (`jobs::tests::a_crash_in_the_daily_job_resumes_exactly` and its template `sealed_fixture`, which also keep
    their 300 s hang limit, section 3), the kill harness (`recovery_tests.rs`: `recovery_child`, `verify` and the
    labels test of a writer dropped without a flush), the crash tests of the blob rewrite, of the relabel and of the
    Ryzen Master repair (their child writers and the writers after the kill; `rmsdk_repair_tests.rs` builds the store
    of its kill test with `store_in_with(dir, true)` and the kill harness's with `days_in`), and the benchmarks of
    `bench_tests.rs` and `bench_replay.rs`, which measure the production commit. The relabel crash test's parent
    takes its store from the relabel template, which is built without flushes: a kill ends the child process, not the
    operating system's cache;
  - writers that store nothing more, or whose connection already commits without a flush: the check that a writer
    resumes after a migration step (`migrate_tests.rs`), two writers of `relabel_worker_tests.rs` that only read the
    floor, and the starts of a test of `stage_rows_tests.rs` whose connection was set before them;
  - the console host's own connection (`host::run_with`), as in the replays of `analytics::tests::replay`: opening it
    without flushes needs a collector setting (item 523, open);
  - the connections that a test opens with `db::open` to write a few rows without a `Writer` (for example
    `recompute_facts_tests.rs` with one transaction, `ipc/last_names.rs` with an `inventory::record`,
    `timeline_tests.rs` with a job-state delete and inventory records, `tests/diagnostics.rs` with one batch): a few
    commits each, so their flushes cost little. The scan below does not look at them.

  A new test writer calls `no_flush` after it is made, unless its test is one of the above. `testutil::fixture` also
  makes the crash matrix's template and the kill harness's child writer, so a writer without flushes is opt-in per
  test, not a default of `fixture`. A test of each crate scans its own test code (`perfy_testkit::sources`, item
  560): perfy-store `testutil::every_test_writer_commits_without_a_flush_or_says_why_not`, perfy-collector
  `analytics::tests::every_test_writer_commits_without_a_flush_or_says_why_not` and perfy
  `power_tiers::every_test_writer_commits_without_a_flush_or_says_why_not` fail on a call of `Writer::new` or
  `Writer::resume` with an argument (and in perfy-store of `fixture`) that `no_flush` does not follow within 12 lines
  of the same test, unless the comment `// keeps FULL: <reason>` stands on its line or one of the 3 lines above.
  `bench_tests.rs` and `recovery_tests.rs` are left out whole: all their writers keep `FULL`.
- **Clock and locale**: a manual clock (`perfy_model::time::ManualClock`) and explicit `FormatProfile` values; tests
  never sleep to wait for time to pass.
- **Runtime test providers**: scheduler and watchdog tests may use purpose-built providers that hang, panic or run
  slowly (`perfy_collect::fault`, the fault battery of section 18). They exercise the runtime, not hardware data, and
  never stand in for a sensor in analytics or UI tests.

## 5. Replay traces, ScenarioBuilder and classifier fixtures

- **Replay traces** (VR-09): in the `perfy-replay` format (`crates/perfy-replay/src/trace.rs` holds the layout and
  the version history): the magic `PERFYTRC`, then length-prefixed records (a header with the origin, a note, the
  sample groups and the series catalogue; frames encoded like the live frame push,
  [ipc.md](../design/ipc.md#64-wire-layout-v1-m3a1), in strictly increasing (tick, group) order; process rows; an
  end record). The writer writes the current version
  (6); the reader still reads versions 1 to 5, pinned by the golden files `trace-*.hex` in
  `crates/perfy-replay/tests/golden/`. The reader caps the header record at 16 MiB and every other record at 64 KiB,
  and refuses trailing data and non-canonical input (round-trip and arbitrary-bytes campaigns: 10^5 cases in the
  default tier, 10^6 in `slow`).
- **Sources of traces**: a recording of a real run (`perfy-collector --console --record target\captures\<name>.ptrace
  [--record-max-mb <n>]`, writing assembled f64 frames and process rows,
  [architecture.md](../design/architecture.md) §5), or the lossless capture. Raw recordings hold this machine's
  identifiers (disk serial numbers, interface GUIDs, image names) and stay under the gitignored `target\captures\`.
  A committed trace is scrubbed ([conventions.md](conventions.md#4-fixtures-captures-and-redaction)), holds only the
  series the classifier uses, is at most 1 MB, and has a row in `tests/fixtures/traces/README.md` with origin, date,
  scenario and machine profile. `perfy export` has no `--trace` option.
- **Scrubbing**: `cargo run -p perfy-replay --example trace -- scrub <in> <out> --note <text> [--keep
  <metric>[@<entity>],...] [--seconds <n>]` replaces GPU, disk and network identifiers with placeholders and image
  names outside a list of Windows and toolchain names with `appNN.exe`, and cuts the trace to the fixture's series
  and window (rules: `tests/fixtures/traces/README.md`). Tests: `crates/perfy-replay/tests/scrub.rs`.
- **Replay in the console host**: `perfy-collector --console --data-dir <fresh dir> --source replay:<trace>
  [--replay-speed recorded|max]` plays the frames and process rows of a trace through the replay provider, the
  lanes, the assembler, the store and the pipe, with the recorded UTC ticks, and stops at the end. At `max` speed the
  clock is a `ManualClock` moved from one trace tick to the next once the lane is idle, so the store receives exactly
  the trace's samples, with no LATE flag and no skipped tick, and two replays give the same store contents; at the
  recorded pace a busy machine may flag LATE or skip a tick. Tests: `perfy-collect` `providers/replay_tests.rs`
  (runtime path, frame for frame), `perfy-collector` `tests/replay.rs` (process, store contents, pace, refused data
  directory, corrupt and foreign files, a replay recorded again gives back its trace bit for bit, a native run is
  recorded and replays).
- **End-to-end replay fixture**: `tests/fixtures/traces/e2e-native-20261004.ptrace`, 90 s of the development machine
  scrubbed to 18 series and the process rows. `crates/perfy-collector/tests/replay_e2e.rs` replays it at `max` speed
  into a `TestDir` and compares `query series`, `now`, `history cpu.busy` and `top --by cpu|memory|io` with the golden
  files `crates/perfy-collector/tests/golden/replay-*.txt`; a subscription receives exactly the trace's frames.
  Re-recording the fixture changes every golden: bless them with `PERFY_BLESS=1` and update the README row and the
  `END` constant.
- **ScenarioBuilder** (`perfy_replay::scenario`): only for states that are unsafe or impractical to produce on this
  machine, each with a one-line reason in code. Named scenarios (1 Hz): `tctl_95c` (F8), `vram_spill_game`
  (F9 shape), `retransmit_storm`, `sensor_dropout` (STALE and SOURCE_ERROR samples, a 30 s slow-lane group) and
  `threshold_flapping`. The reason is stored in the trace note (`<name>: <reason>`) with the origin `Synthetic`;
  jitter is a hash of the scenario name, series id and tick index, so a scenario always gives the same bytes (pinned
  by `crates/perfy-replay/tests/golden/scenarios.txt`).
- **Fixtures F1-F21**: inputs and expected outputs are specified in
  [../design/analytics.md](../design/analytics.md#13-fixtures-f1-f21); F22 and F22b (two discrete graphics cards)
  are in `crates/perfy-analyze/tests/fixtures.rs`. Where each one comes from (VR-09):
  - recorded from a scenario run: F1 (S1), F2 (S2), F3 (S3a), F5 (S5), F6 (S6), F7 (S7), F9 (S4, full offload),
    F10 (S3b), F11 (S4 control run with partial offload);
  - recorded when the user plays such a game: F4;
  - `ScenarioBuilder`: F8 (thermal limit, unsafe to produce);
  - the other variants and fixtures: recorded when a real session produces them, otherwise `ScenarioBuilder` with
    its reason.
- F2 and F7 use the 200 W stock PPT (critic, PA-13). Offline recomputation of a trace must give the same per-second
  records as the online run (M6b).

## 6. Storage and recovery tests (M1)

- **Property tests and oracles**: codec round-trips (`i64::MIN`/`MAX`, constant, monotone, random walk); quantisation
  error ≤ LSB/2, NaN and infinities become invalid, out-of-range values set CLAMPED; blob envelope (bit flips and
  truncation return errors, arbitrary bytes never panic); M4 envelopes (per column min ≤ first, last ≤ max; global
  extremes kept); rollups (count, min, max, sum, p95, histogram merges) and the raw reader across a seal boundary,
  each against a naive in-memory oracle; cumulative-counter wrap and reset handling.
- **CRC32C**: RFC 3720 appendix B.4 vectors and the check value `0xE3069283` for ASCII `123456789`.
- **Pinned SQLite**: `sqlite_build_is_pinned` (`crates/perfy-store/tests/sqlite_build.rs`) compares
  `sqlite_version()` and the full `PRAGMA compile_options` with a golden file. The writer connection reports
  `journal_mode=wal` and `synchronous=2` (FULL).
- **Time**: seal, rollup and retention under a manual clock over 40 simulated days, including the DST change of
  2026-10-25 00:00-04:00 Europe/Berlin: UTC storage unchanged, the local axis shows the repeated hour, daily jobs run
  exactly once. After a wall-clock step back of 1 h, ticks are dropped until UTC passes the last stored one, so the
  stored ticks stay in order, and the step is one `TimeStep` event; a step forward leaves a gap. A sleep of 8 h (UTC
  moves on, the monotonic clock does not) gives no catch-up ticks and no clock step.
- **Failpoints**: named points armed by `PERFY_FAILPOINT=<name>[@<n>]`, compiled only with cargo feature
  `failpoints`, never in release builds. They end the process (exit code 86) before and after a stage commit, between
  the seal insert and the stage delete (one transaction), after a seal's commit, and in the rollups, the retention,
  the compaction, the vacuum, the process aggregates, the label rollups, the relabel, the repairs and the migration
  (`crates/perfy-store/src/failpoint.rs` lists them). The parent test then checks `integrity_check` = ok, that every
  acknowledged sample is readable exactly once, and that a restart is idempotent.
- **Ack-based kill harness** (VR-08): the child writer prints the timestamp of the last committed sample after each
  commit; the parent kills it at seeded random times, waits for the process to exit (`TerminateProcess` is
  asynchronous) and reopens the database. Recovered data must reach at least the last acknowledged sample. 200
  iterations run in the `slow` tier (`crates/perfy-store/src/recovery_tests.rs`).
- **Disk full** (simulated with `PRAGMA max_page_count`): sampling continues in memory, a gap and an event are
  recorded, and writing resumes when the limit is raised. **Damaged rows**: a stage row, ticks row, sample chunk,
  rollup or process block that does not read or decode moves to the `quarantine` table with a `Quarantine` event, or
  stays where it is when it cannot be moved; the start, the daily job and the reads go on with the other rows
  (`stage_rows_tests.rs`, `jobs_tests.rs`, `key_damage_tests.rs`, `writer_full_tests.rs`).
- **Scope of the crash claim**: kill tests prove "≤ 5 s loss on a process crash". On BSOD or power loss the loss is
  bounded by the last fsynced stage commit (synchronous=FULL, a drive that honours flushes); this is not testable
  here.
- **Migrations**: the schema steps v0 → v1 → v2 → v3 and the rewrite of older blobs are tested on databases that the
  tests build, against the golden schemas (`schema-v0.sql` to `schema-v3.sql`) and golden blobs of the older versions
  (`crates/perfy-store/tests/golden/`).
- **Rows held by a read** (items 541 and 543, BC-3496): the bound tests of the store's reads
  (`sealed_read_memory_tests`, `writer::full_tests::the_start_holds_one_stage_blob_at_a_time`) read the peak of the
  bytes that the read's own code declares as held (`capped::Held`, counted per thread in test builds
  only), not what is allocated: a read that keeps rows without declaring them passes. A counting global allocator
  is not used, as it needs `unsafe` (`GlobalAlloc`), which perfy-store forbids (AGENTS.md section 7). So a change to
  a read of stored blobs declares what it keeps through `Held` (a copy as it is made, before it is allocated where
  the copy is bounded, as `label_rollup::RowsCopy` does), and the review of such a change checks that every row or
  copy the read keeps is declared.

- **Damaged row numbers** (BC-3746): `testutil::row_numbers` lists the places of a table's row numbers in a closed
  store's file, leaves and the pages above them, and `set_row_number` or a flipped bit changes one, as a disk does. A
  read that goes on from the last number it read is tested over such a file: it ends, and it reads the other rows.

## 7. Console host and end-to-end tests

- Every end-to-end test runs against the console host, never the installed service:
  `perfy-collector.exe --console --data-dir <TestDir> --pipe perfy-test-<uuid>
  [--source native|synthetic|none|replay:<trace>] [--duration-s <s>]`, non-elevated. Its pipe DACL is the
  creating user plus SYSTEM; broker-backed providers report `Unavailable{BrokerNotRunning}`.
- Native providers: a console-host smoke test; `os` invariants (own PID present in the process snapshot, as many
  logical processors in the topology as CPU sets, a CPU rate that is invalid in the first sample and valid in the
  second).
- Pipe: the real clients (`perfy-collector client <request>`, `perfy report`, `perfy export`) and the UI `DataSource`
  drive the host: Hello, Status, Diagnostics, Catalog, QuerySeries, Subscribe, clean stop; protocol version mismatch;
  oversize frames; slow and silent clients (per-SID quotas of [ipc.md](../design/ipc.md#10-verification)); no hole or
  duplicate at the ring/store seam; a query timeout returns Error.
- **Lifecycle via stdin**: the console host reads `suspend`, `resume`, `preshutdown` and `session-change` commands on
  stdin (never exposed on a pipe, absent under the SCM). Tests check the flush, that no tick runs while suspended, that
  a provider gets the resume (its re-baseline) before its next tick, and the clean stop.
- **Wire and config**: golden byte dumps per message; round-trip and arbitrary-bytes campaigns; the TOML subset
  rejects every construct outside the subset with line and column, checked against hand-written expected outputs (the
  differential test against the `toml` crate is not done: the dependency is not certified for it,
  `crates/perfy-model/src/toml_subset_tests.rs`).
- **Agent**: identity = session id + token user SID; closed metric enum; caps (≤ 256 series, ≤ 2 samples/s per
  series, ≤ 64 KiB/s); hardware series from a non-console session are ignored; `Configure` carries no paths or
  strings. The agent supervisor (`perfy-agent --supervise`) needs no elevation, so the worker's restart with backoff
  (1 s doubling to 60 s, without a limit on the number of restarts), the exit codes that end it and the refusal of a
  non-reader or elevated agent are tested in the default tier.

## 8. Security tests

Specifications of the controls under test:
[../security/threat-model.md](../security/threat-model.md#9-control-specifications) (section 9) and
[../design/ipc.md](../design/ipc.md#10-verification); gate items in `docs/security/gate-checklists.md`.

- **Pipe DACLs with restricted tokens** (default tier, no admin; VR-05 as amended by ADV-03,
  `crates/perfy-ipc/tests/dacl.rs`): the test process runs in the user's session with the INTERACTIVE SID and
  impersonates restricted tokens derived from its own token (`CreateRestrictedToken` + `ImpersonateLoggedOnUser`; no
  SeImpersonatePrivilege needed). Against the UI pipe's DACL built with the test's own SID as reader (a non-reader
  and low integrity also against the console host's DACL):
  - user SID set deny-only (a non-reader, even with INTERACTIVE enabled): open denied;
  - reader with the explicit mask `GENERIC_READ | FILE_WRITE_DATA` (server grants `0x0012008B`): allowed;
  - reader with `GENERIC_WRITE`: denied (`FILE_APPEND_DATA` equals `FILE_CREATE_PIPE_INSTANCE`);
  - `CreateNamedPipe` on the same name: denied, so the pipe cannot be squatted by adding an instance;
  - low integrity: denied, to read and write, to read only and with no data access (the pipe's label, item 726).
- **First instance**: a second server using `FILE_FLAG_FIRST_PIPE_INSTANCE` fails with `ERROR_ACCESS_DENIED` and a
  clear "pipe in use" message. **Remote clients** (`hw`): a connection through `\\127.0.0.1\pipe\<name>` is refused.
- **Pipe squatting** (ADV-02, `crates/perfy-collector/tests/ipc_security.rs`), with squatters of the same user
  (another standard account and a service account with SeImpersonatePrivilege: in Windows Sandbox,
  [msi-tests.md](msi-tests.md) §8): every
  client (UI, CLI, agent, collector to broker) refuses before writing a byte (owner SID check; server PID check in
  production) and nothing above Identification level is obtained (SQOS). A host whose name is taken before its start
  refuses to start ("pipe in use") and names the holder's PID. A host that cannot create an instance of its own name
  mid-run logs the squatter's owner SID and exits (Windows reports the host's own PID for every instance, so the
  squatter's is logged as unknown). Churn: 1000 connects while a restricted token (user SID deny-only) loops
  `CreateNamedPipe` on the name; the squatter never wins it. The collector refuses a squatted broker pipe.
- **ProgramData** (`perfy-collector` `programdata.rs`): the production descriptors equal the design's; an installed
  tree verifies and stays held; a tree owned by a user, created before the install or altered, and a reparse point in
  the tree, are refused and left untouched. Creation with owner Administrators (`O:BA`) is tested in the elevated
  tier. Planting fixtures created by a standard user before install (pre-created root, junction, hard link to a
  protected file, planted `config.toml`): the tree is moved aside untouched and nothing outside it changes (MSI-T10 and
  MSI-T11, [msi-tests.md](msi-tests.md)).
- **Vendor loader**: planted DLL, reparse point, hard link, ancestor ACL, share mode, and hash, version and signer
  mismatch are each refused; a catalog-signed ADLX DLL is accepted, an unsigned copy, a wrong version or a
  user-writable folder are refused; the post-load module audit fails closed on a foreign module; no network access
  during verification; `xtask check` fails if `AdlxHelper` is referenced (`cargo xtask licence`).
- **Ryzen Master helper**: refuses to start when the allow-listed driver service is not RUNNING (`DriverNotRunning`);
  a new service or changed ImagePath/Start value after SDK init kills the helper and persists
  `Disabled{UnexpectedSideEffect}`; the COM security preset is in place before any vendor DLL loads.
- **Staged flow** (SG1, V9): DLLs (`VCRUNTIME140.dll`, `userenv.dll`) planted next to a staged executable are not
  loaded; a payload swapped after the audit and a junction at the results path are refused; a bundle whose hash does
  not match aborts the run and its staging folder is deleted.
- **Output injection**: the `sanitize` module is tested with an injection corpus (Markdown `[]()<>!*_` and backticks,
  links and images from data; C0/C1 and bidi controls; CR/LF inside log fields) and fuzzed in the `slow` tier (≥ 10^6
  cases); CSV cells starting with `= + - @` TAB CR LF and embedded quotes are tested in `perfy export`
  (`crates/perfy/src/cli/export.rs`). PresentMon rows with a wrong column
  count or non-numeric fields are dropped and counted.
- **Store blob and process-name decoders** (SG4-F14): the stage blob, the process blob, the inventory snapshot blob
  (item 330), the event payloads (item 520), the process column codec (`pcol.rs`) and the PDH `GPU Engine`
  instance-name parser each run mutation campaigns of valid inputs (bit flips, edge bytes, extreme varints such as
  the zigzag form of `i64::MIN`, truncation, wrong value counts; mutated grammar tokens and edge numbers for the
  names; an event payload read as another kind or an unknown one) and arbitrary-bytes campaigns: 10^5 cases in the
  default tier and 10^6 in `slow` (`slow_mutated_blobs_never_panic_in_a_million_cases` in `stage.rs`, `procs.rs`
  and `inventory.rs`, `slow_mutated_payloads_never_panic_in_a_million_cases` and
  `slow_payloads_with_arbitrary_bytes_never_panic_in_a_million_cases` in `event_campaign_tests.rs`,
  `slow_arbitrary_instance_names_never_panic_in_a_million_cases`,
  `slow_pcol_arbitrary_bytes_never_panic_in_a_million_cases`,
  `slow_mutated_long_columns_never_panic_in_a_million_cases`). The mutation campaigns and the instance-name
  campaigns guard that both accepted and refused inputs occur. Arbitrary bytes almost never form a valid blob: the
  inventory blob's arbitrary-bytes campaign guards instead that a share of its cases reaches the items' decoder; the
  stage, process and `pcol` ones have no guard (the stage and process ones keep their counts small to reach the
  inner decoders). The event campaigns start from a valid event of each kind or, in one case in 10, the same event
  with one text 1 to 16 bytes over its limit; the mutation campaign also flips one of the low 5 bits of the first byte
  (the kinds' bits and states) in one case in 10, and the arbitrary bytes follow a start of the payload. Both check
  that every payload the decoder accepts is the encoding of a valid event of the row's kind and that a payload that
  holds the length of a text over its limit is refused by that text's size, and guard, kind by kind, that a stated
  share of the cases reaches the kind's decoder past the payload's first field and, text by text, that a stated share
  of the cases with that text over its limit holds its length (the shares measured are in the test file). A panic is
  reported with its replay seed. The event payloads and the inventory snapshots are read
  through a size cap that SQLite applies from the row's header (item 330, BC-3327); the tests
  `event::tests::oversized_event_payloads_are_refused_without_being_read` and
  `inventory::tests::an_oversized_blob_is_refused_without_being_read` run their reads under a SQLite heap limit
  smaller than the oversized value. So are the raw ticks and chunks, rollups, histogram edges, label rollups, episode
  top images and session summaries (item 518): the tests `capped::read_tests::oversized_raw_rows_…`,
  `oversized_label_rows_…`, `oversized_small_rows_are_refused_without_being_read` and
  `rmsdk_repair::tests::oversized_rows_are_refused_without_being_read` run every read of these kinds, and the copy into
  quarantine, the same way, each in a process of its own; each was run once with the caps lifted, and each of its
  reads then failed for lack of memory. The oversized values (8.5 to 10.7 MB for the raw rows, 2.2 MB for the others;
  about 70 MB a run in all) are written once, without a journal (`testutil::oversize`). Each kind's test that a blob
  at or near the largest its writer can write fits under its cap (`ticks`, `chunk`, `rollup`, `label_rollup`,
  `labels`, with the bounds of `for64::max_len` and `validity`) runs in the default tier, except the 65 MB L1 label
  rollup (`slow_the_longest_l1_rollup_fits_under_its_cap`). A value that is no blob, which only a damaged file holds,
  is written with the table's definition loosened for the update and restored after it (`testutil::loosened`):
  `quarantine::tests::values_that_are_no_blob_are_moved_to_quarantine_with_an_empty_blob`. The relabel worker's
  outcome for label rows over their caps is tested in perfy-collector
  (`relabel_worker::tests::blocks_whose_label_chunks_exceed_their_cap_are_kept_and_the_pass_ends`,
  `a_block_whose_ticks_row_exceeds_its_cap_is_skipped_at_once_and_the_pass_ends`).
- **Build hardening**: `cargo xtask hardening` on every release exe (DYNAMIC_BASE, HIGH_ENTROPY_VA, NX and GUARD_CF
  from DllCharacteristics; CETCOMPAT from debug-directory type 20; `DependentLoadFlags` with
  LOAD_LIBRARY_SEARCH_SYSTEM32 from the load configuration, `/DEPENDENTLOADFLAG:0x800`; no test-double code; imports
  and delay imports against the per-exe allow-list; the elevated tests' name check before the release test binaries
  are built, and the record that `cargo xtask stage` requires, section 9; no test binary is run).
  `Get-ProcessMitigation -Id` output matches the mitigation matrix for the agent and the window
  (`scripts/dev/process-mitigations.ps1`, non-elevated); the staged install and upgrade steps read the services, the
  helpers and PresentMon.
- **PawnIO**: buses are touched only under the real `Global\Access_*` mutexes; the non-admin collector cannot open
  the PawnIO device (otherwise `PawnIoExposedToNonAdmins` and SG5 is blocked).

## 9. Staged elevated runner

- Claude, non-elevated, builds the `perfy-elevated-tests` test binaries and the payload with `--locked --offline` in a
  fresh target directory, audits them and records their SHA-256 in the bundle manifest. The user pastes the bootstrap
  ([AGENTS.md](../../AGENTS.md#6-privileged-execution),
  [../security/threat-model.md](../security/threat-model.md#97-staged-admin-flow)); the bootstrap copies the binaries
  into the admin-only staging folder and verifies the hash.
- The staged entry script (`scripts/admin/steps/run-elevated-tests.ps1`) runs each test binary directly with libtest:
  `<test exe> --exact <test name>`, with the staging folder as working folder. Nothing is compiled as admin; cargo,
  nextest and dev-dependencies are never involved (ADV-01, ADV-07). Results (transcript, result JSON, test output) go
  to the staging folder's `results\`, readable by the reader SID; Claude reads the result JSON.
- **Selection** (`Select-PerfyElevatedTestName`): the `v9_*` tests only, by an allow-list of the name's last segment,
  case-sensitive. `user_*` tests are non-elevated by design, `pawnio_*` tests start the staged broker's PawnIO helper
  on real hardware and are selected only by a PawnIO batch after its gate (none does today; each also refuses to start
  the broker unless the staged step is in `PAWNIO_TEST_STEPS`, empty), and a test with any other prefix is not run.
- **Payload refusal** (`Assert-PerfyElevatedTestPayload`, also with `-WhatIf`): before any test is listed, the step
  refuses a payload that holds `perfy-broker.exe`, `rm_probe.exe`, a PawnIO module, an MSI package, a reparse point or
  a file that is neither a test binary nor named by the calling step. A `v9_` test therefore finds no broker, SDK
  probe or PawnIO module in its staging folder. A broker installed under `C:\Program Files\Perfy` stays reachable, so
  the review of each `v9_` test before its batch is staged is the control for that case.
- **Name check** (`xtask/src/elevnames.rs`, DEC-169): reads the crate's source as Rust tokens and keeps every test
  name on one of the three prefixes; names of the broker, PawnIO, the module's step functions and the SDK probe appear
  in a `pawnio_` test only; no test calls another, no name is defined twice, no `impl` block or macro in a test body,
  no `current_exe` outside the planted-DLL test, no process arguments, no value compiled in from another file or the
  build environment (`include_str!`/`include_bytes!` other than the module text of the `user_` tests, `env!`,
  `option_env!`, a build script). The rules in short and the forms the lint cannot see are in the header of
  `crates/perfy-elevated-tests/src/lib.rs`, the complete list in `xtask/src/elevnames.rs`. Where it runs: gate
  step 8; `cargo xtask hardening`, which writes `target\hardening\<file>.names.json` for each release test binary that
  passes (SHA-256, commit, whether the inputs were clean before and after the build); `cargo xtask stage`,
  which accepts a `perfy_elevated_tests*` payload only with that record for its SHA-256 from the current commit and a
  clean tree, and checks the source of that commit again. Neither runs a built binary. The record binds a hash to a
  commit against mistakes, not against a process of the same user.
- `ElevatedRunner.Tests.ps1` checks the step's call of the selection on the parsed module (one call, `-Name` only,
  nothing splatted) and the payload refusals in both shells.
- The crate holds five `v9_*` tests (a planted DLL is not loaded, a swapped payload is refused, a junction at the
  results path is refused, a protected folder is created with owner Administrators and its exact DACL while a
  pre-created one is refused, the staging folder is admin-only), the `user_*` tests of the module calls and one
  `pawnio_*` test (IntelMSR is never loaded without its pin). The PresentMon tests (a test window's frame times, a
  session reclaimed after a kill) are `hw` tests: `crates/perfy-collect/tests/presentmon_hw.rs`.

## 10. Installer (MSI) tests

A table-lint test reads the built MSI through `msi.dll` and asserts exactly the expected custom actions, conditions,
permissions and services; install, major upgrade, repair by a standard user and uninstall are tested in staged runs;
the standard-user repair test proves that nothing runs as SYSTEM besides Windows Installer's own engine. Package and
custom-action rules and the lint rules MSI-C1 to MSI-C21 are specified in
[../design/architecture.md](../design/architecture.md#78-table-lint-and-installer-tests) and
[../security/threat-model.md](../security/threat-model.md#98-msi-package-and-custom-actions); the cases MSI-T1 to
MSI-T16 (procedure, pass criterion, what is scripted) are in [msi-tests.md](msi-tests.md); gate items are in
`docs/security/gate-checklists.md`.

- **When**: `cargo xtask msi` (build, ICE validation, table lint with golden diff, artefact leak check) is run by hand
  when `installer/` or the setup crates change, and always at sub-milestone ends and gates. The MSI-T suite runs
  staged for the first install, for the Broker feature before its gate, for the FrameTiming toggle (admin
  reconfigure), and again at SG6. The T6 silent-repair test is rerun at every gate, because OS servicing changed
  repair behaviour several times.
- **Before every staged MSI run** (MSI-C1): abort if `HKLM` or `HKCU\Software\Policies\Microsoft\Windows\Installer`
  contains `AlwaysInstallElevated`, `EnableUserControl`, `DisableLUAInRepair`, `SecureRepairPolicy`,
  `SecureRepairAllowlist`/`Whitelist`, `AllowLockdownBrowse`/`Media`/`Patch`, `DisableRollback` or `Logging`; record the
  `msi.dll` version and OS build in the result JSON. Only exit codes 0 and 3010 count as success.
- **Lint** (`cargo xtask msi`, `perfy-msi-lint`): the tables are read read-only through `msi.dll` and diffed with
  `installer/expected/tables.txt`; the embedded cabinet is expanded with System32 `expand.exe` and every file compared
  with the build; the hardening check runs on the built executables and on `perfy_setup.dll`; leakcheck runs on the
  package streams and the files it binds. The rules are unit-tested on the golden tables and on forbidden variants of
  them; the custom actions are unit-tested on scratch trees and `HKEY_CURRENT_USER` keys (planted root, junction root,
  junction in `data`, hard-linked `config.toml`, upgrade, injected failure with rollback, purge refusal), and their
  `CustomActionData` parser runs 10^5 cases per commit and 10^6 in the `slow` tier.
- **Condition truth table**: `scripts/dev/msi-truth-table.ps1` evaluates the conditions of every custom action with the
  real engine (`OpenPackage(path, 1)` plus `Session.EvaluateCondition`, one session per process). Every deferred custom
  action runs on first install, major upgrade, admin reconfigure and real uninstall, and never on repair
  (`REINSTALL`), on maintenance with only user-passable properties, or on an uninstall with `UPGRADINGPRODUCTCODE`
  set.
- **Version consistency**: every installed binary reports the MSI product version and commit (`perfy_model::build`,
  BC-285); `xtask msi` stamps a monotonically increasing `0.<minor>.<build>` version, so each development build
  upgrades the previous one; after an upgrade the IPC `Hello` exact-match check never sees mixed versions.

## 11. UI tests and screenshots

- **Behaviour**: `egui_kittest` drives the UI through AccessKit queries only; there are no GPU pixel-snapshot tests
  and no `wgpu` (DEP-5). Details: [../design/ui.md](../design/ui.md#6-accessibility-and-accesskit-testing).
- **Harness** (`crates/perfy/tests/common/`): dark and light themes; fixed pixels-per-point (1.0), window size and
  frame step; bundled fonts only; injected clock and `FormatProfile`. Every widget has an AccessKit label. The
  missing-glyph check stays on, to catch °, µ, ≤ and the U+00A0/U+202F group separators. A test checks that the
  "System" theme preference follows an injected OS theme.
- **Inputs**: UI state built from replay traces, never live data. Separate integration tests run the real pipe client
  against the console host (`crates/perfy/tests/ui_console_host.rs`) and check results through AccessKit queries.
- **Setup and waits** (items 510, 536 and 537): the test windows of `ui_widths`, `ui_learn` and `ui_now_pass` over the
  gallery's hour take the replay of the 15 minutes they keep of each series (`TraceSource::with_live_span`, a
  quarter of the frames, all of it in the window's first pass); `ui_widths`
  `the_windows_over_the_hour_hold_the_live_data_of_its_whole_replay` checks that it leaves them the latest tick,
  rings, latest values and periods of the whole replay. `ui_now_pass`
  `the_places_of_the_cards_follow_the_data` checks over this span that Now places its cards only from a layout of two
  passes in a row at the same shape (item 536): a layout taken from the window's first pass alone left a card short.
  The gallery example's scenes over the hour take it too (item 537): the eight README images are byte for byte those
  of the whole replay, and the example's tests `the_live_hour_scenes_replay_the_live_span` and
  `the_live_span_leaves_each_live_hour_variant_the_live_data_of_its_whole_replay` hold its premise (a variant that
  fails it keeps the whole replay). The scenes over the week keep the whole replay. The width sweep opens one window
  per data set, scale and look and opens its pages in it in turn. Its two waits for the wide forms of Now (`ui_widths`
  `step_until`) step until the page has its first form back, bounded by the 10 s of window time of the 600 passes
  they ran before.
- **Formatting**: three profiles: a custom profile (decimal comma, space grouping), a day-first profile (no-break space
  grouping) and plain en-US; they cover °C, W, MHz and bytes. CSV export always uses `.` and `,` whatever the profile.
- **Screenshots**: `cargo xtask screenshots` runs `examples/gallery --readme` (eframe glow, in-memory synthetic
  sources, 1280 × 800 at scale 1, Advice 1280 × 1300, cropped to the content's height), sends
  `ViewportCommand::Screenshot` and writes PNG
  files with the `image` crate already in the UI tree; eframe's `__screenshot` feature is never enabled. README
  screenshots (eight pages, #205) are dark theme, English, UTC, rendered from the gallery's synthetic data into
  `docs/screenshots/`, reviewed by eye and committed separately from code changes. Renders of live data stay in the
  gitignored `target\screens\`. Procedure: [../design/ui.md](../design/ui.md#7-screenshots-procedure).
  `cargo xtask screenshots --gallery [--only <text>]` renders the UI review gallery (every page and state, dark and
  light, five window sizes including 960 × 1000 at 150 %, the window's minimum width being 640 points) into the
  gitignored `target\ui-review\`; interactions are pointer events injected through `raw_input_hook` at positions found
  by AccessKit queries on a kittest twin; synthetic data only, never committed.
- **Manual checks** (recorded in PROGRESS.md): starting `perfy.exe` from Explorer opens no console; the agent tray
  icon (not built yet).

Live look at the installed window: capture it from a per-monitor DPI-aware process
(`SetThreadDpiAwarenessContext(-4)`, else the capture is clipped) with `PrintWindow(hwnd, hdc, 2)` into a bitmap of
`GetWindowRect`'s size, and only while no other window covers it: `PrintWindow` returns a stale frame of Perfy's
OpenGL window when it is covered. `perfy.exe report --hardware --out <path>` and `perfy.exe export` need an absolute
Windows path.

## 12. Acceptance scenarios S1-S7 (V4)

Protocol (VR-10), driven by `scripts/dev/scenarios.ps1 -Scenario <S1|S2|S3a|S3b|S4|S4c|S5|S6|S7> -Run <A|B>`
(`-List`, `-WhatIf`, `-StartDelay`, `-Unattended`; behaviour tests `scripts/dev/tests/Scenarios.Tests.ps1`):

1. The script guides the user through one scenario: preconditions, a start and a stop mark with the label
   `M10 <id> <run> <UTC>` (`perfy mark`; `perfy run --label` around the S2 build), the timer, then `perfy export` of
   the window as CSV, and writes the result JSON `target\scenarios\<id>-<run>-<UTC>.json` (window, expected labels,
   workload, steps). It starts only the S2 build (after a typed confirmation) and the S6 write (`-CapGb`, the approved
   cap, into a new `-TargetDir`, deleted afterwards); the user starts the other workloads.
2. `cargo xtask calibrate` reads the latest run A of each scenario and writes a proposal
   `target\scenarios\calibration-<UTC>.md` (each expectation met or not, per [P] threshold a decision; analytics.md
   §14). `cargo xtask calibrate --accept` compares the latest run B with run A (`acceptance-<UTC>.md`, exit code 1
   unless every scenario with a run B is accepted).
3. Each scenario runs twice. Run A calibrates the thresholds. Run B is the acceptance run: it must match within ±10
   percentage points, and becomes a committed (scrubbed) regression trace that checks its label shares within ±10
   points. Results are recorded in a run record under `docs/dev/runs/`.

Rules: no stress test writes to an SSD (DEC-108). S6 refuses a `-TargetDir` whose volume is not entirely on physical
HDDs (`scripts/dev/ScenarioDisk.psm1`; exit code 2, also under `-WhatIf`, before any mark or write). S5 and S7 use
stress modes that keep their data in memory (`stress-ng --vm --vm-keep` within physical memory and the WSL VM limit;
the y-cruncher stress test or the Prime95 torture test). `-StartDelay` (0 to 600 s) lets the user switch to a
full-screen workload before the window starts; S3a and S3b default to 45 s in an attended run, and `-StartDelay`
above 0 for S1, S2 or S6 is a failed precondition. Stress tools are dev-only and never part of `perfy.exe`. Claude
runs S1, S2, S4, S5 and S6 once the service is installed; S3 and S7 need the user and the board sensors. The user
picks the benchmark for S3 and the model for S4, approves the write cap on D: for S6, and enables HWiNFO CSV logging
for V7.

| ID | Procedure | Pass criterion |
|---|---|---|
| S1 | Idle 10 min, user away | IDLE in ≥ 90 % of seconds; no episode of 10 s or more |
| S2 | `cargo build --release -j32 --offline` of the Perfy workspace into a separate, freshly cleaned target directory | CPU_ALL in ≥ 60 % of active seconds (CPU_1T allowed while linking); GPU, VRAM, NET or DISK dominant in ≤ 5 % |
| S3a | GPU benchmark at 3840×2160, vsync, FRTC and Radeon Chill off (user present) | GPU ≥ 70 % |
| S3b | The same with vsync on | CAPPED ≥ 70 % |
| S4 | LM Studio or Ollama, full GPU offload of a model plus context larger than 16 GB; control run with partial offload | VRAM ≥ 50 % with more than 1 GB non-local GPU memory; control run CPU_ALL or MEM_BW, never VRAM |
| S5 | Memory stress (WSL or a dev-only tool) keeping available memory below 5 % for 60 s | MEM, plus COMMIT if commit exceeds 90 %; vmmem labelled VM |
| S6 | Sequential write to `D:\perfy-scenario\` until throughput falls below 50 % of its start value or the approved cap; data deleted afterwards | DISK D: dominant; SMR tag only if the cliff appears |
| S7 | Dev-only all-core AVX-512 stress for 120 s, installed service with the SDK, after the capability record confirms PPT reaches its limit | CPU_ALL + power-limit tag |

The shares the table leaves open are recorded as provisional in `scripts/dev/scenarios.ps1` (S4c, S5, S6, S7).

Supplementary sessions, recorded in the same run records: Quest Link game → VR; 60 Hz vsync game → GAME/CAPPED;
Ollama model > 16 GB → AI; `perfy run -- cargo build -r` → BUILD natively and VM inside WSL2; 4K60 video → MEDIA;
which engine (3D or Compute 0) carries Ollama ROCm and LM Studio Vulkan inference, and agreement with ADLX
`GPUUsage`; when the user enables EXPO: a change event and a Compare across it.

## 13. Overhead (V5)

- **Method**: CPU time = `QueryProcessCycleTime` of the collector (the console host), divided by a TSC frequency
  calibrated against QPC over the window; cross-checked with `GetProcessTimes` over at least 10 min. Report
  per-second p50 and p95 and the window mean. The agent, the broker, the helpers and the PresentMon child are
  measured by `scripts/dev/soak-monitor.ps1` during a soak (section 14).
- **Conditions**: idle desktop (S1) and compile (S2), each with 60 s warm-up and a 10 min window.
- **Pass**: mean ≤ 15 ms CPU per second (1.5 % of one core, DEC-81) in both conditions; p95 ≤ 20 ms/s; private bytes
  < 100 MB per process.
- **Separate budgets**: PresentMon ≤ 1.5 % of one core at 60 Hz; the UI is measured but excluded (on demand).
- **Implementation**: `slow_v5_overhead_of_the_console_host` (`crates/perfy-collector/tests/overhead.rs`; settings
  `PERFY_V5_EXE`, `PERFY_V5_WARMUP_S`, `PERFY_V5_WINDOW_S`, `PERFY_V5_LOSSLESS`) runs the console host for 11 min
  without elevation;
  `slow_native_providers_cpu_per_sample` (`crates/perfy-collector/src/runtime.rs`) benchmarks one collection per
  provider. Results and history: [overhead.md](overhead.md). The 24 h run repeats the measurement from the stored
  self-cost series; the figure of 4-6 ms/s from the early research is an estimate from API probes (±50 %), not a
  measurement.

## 14. Elevated end-to-end and soak (V6)

After each staged install, Claude checks without elevation:

- `sc qc|qfailure|qprivs|qsidtype|sdshow|showsid` for `Perfy` and `PerfyBroker`: account `NT SERVICE\Perfy`
  (`S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743`) or LocalSystem; required privileges exactly
  SeChangeNotifyPrivilege; failure actions RESTART only (5 s / 30 s / 60 s, reset 1 day); SID type unrestricted;
  service DACL `D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCLORC;;;IU)(A;;CCLCLORC;;;SU)`
  (no user-defined-control or write right for IU and SU); quoted image path under `C:\Program Files\Perfy\`.
- Tokens of the collector, broker and helpers: the collector's start check refuses any privilege but
  SeChangeNotifyPrivilege, the broker checks its helpers', and the staged steps read the required privileges back;
  SeImpersonatePrivilege anywhere is a gate failure.
- Group membership by SID: `S-1-5-32-558` always; `S-1-5-32-559` only while frame timing (PresentMon) is enabled;
  never Administrators.
- Agent autostart: the HKLM Run value starts `perfy-agent.exe --supervise`; a non-reader session exits at once; the
  supervisor restarts a crashed worker with backoff.

Staged or user-run checks:

| Check | Pass criterion |
|---|---|
| Kill the agent | back within 2 min |
| Kill the collector | last committed sample reported by Diagnostics ≥ kill time − 5 s; `quick_check` ok after the SCM restart |
| Reboot (user) | last sample at most 5 s before the shutdown event in the System log |
| Sleep (user: Start, Power, Sleep, ≥ 60 s; never `rundll32`) | gap marker written; ADLX and Ryzen Master re-initialised within 10 s of resume |
| No network (24 h run, including helper start) | `Get-NetTCPConnection` and `Get-NetUDPEndpoint` filtered by Perfy PIDs stay empty; no DNS lookup by a Perfy PID (`scripts/dev/network-watch.ps1`, below) |
| Process churn script (short GPU-using processes) | PDH GPU Engine instance churn and process interning handled without errors or growth |
| Clean uninstall | no service (`sc query perfy` returns 1060), autostart entry, event source, group membership of the service SID, staging folder, pipe, ETW session, Exploit-protection entry or readers configuration; data kept or removed as requested |

**72 h soak**, criteria after a 24 h warm-up: private bytes grow by less than 5 MB/day; handle and thread counts
flat; WAL ≤ 64 MB; database growth within ±30 % of the estimate and within the storage targets (≤ 1.0 B/sample,
≤ 100 MB on a typical day); V5 met. The 24 h run and the soak each have a run record in `docs/dev/runs/<id>.md`
(template: [runs/M10-soak.md](runs/M10-soak.md)). The agent's handle count and private bytes are part of these
criteria: an agent source that panics is rebuilt once per 10 min for ever, and one whose drop panics too leaks what it
held, so such a source is not built again after `MAX_LEAKS` (6) such drops, and its status says so
(`crates/perfy-agent/src/contain.rs`).

- `scripts/dev/soak-monitor.ps1` samples the Perfy processes once a minute, non-elevated, from the Windows process
  counters into a CSV, and `-Summarize` checks the criteria the counters can show (growth per process by least
  squares, the 100 MB limit, flat handles and threads, restarts except PresentMon's, the CPU of all Perfy processes:
  mean and p95); the storage size comes from the window's About page and data loss from `perfy export`. Behaviour tests:
  `scripts/dev/tests/SoakMonitor.Tests.ps1`.
- `perfy-collector diagnostics --data-dir <dir>` prints the database file and WAL sizes, the page size and the page and
  freelist counts, in the invariant number format (exit code 1 when the folder holds no database). It reads a console
  host's data directory as the user; the installed service's `C:\ProgramData\Perfy\data` is closed to users, so the
  soak reads the database size, WAL included, from the Storage card of the window's About page.
- `scripts/dev/network-watch.ps1` runs non-elevated for 24 h: every 10 s it lists the Perfy processes and the TCP and
  UDP endpoints they own, every 60 s it reads the DNS Client operational log and keeps only the number of events per
  Perfy process, never a name queried. The staged steps `dns-log-enable` and `dns-log-disable` switch the log on and
  restore its recorded state (marker `C:\ProgramData\PerfyAdmin-state\dns-log.json`). Do not run the standard-account
  cases ([msi-tests.md](msi-tests.md) section 7) during the watch: their logon may read the log. `-Summarize`
  requires 24 h covered by one run with no gap of more than two DNS reads (120 s) and no restart, every endpoint and
  DNS read successful, no event lost in the circular log, the log enabled for the whole watch, events that name their
  querying process, no endpoint and no query by a Perfy process. Behaviour tests:
  `scripts/dev/tests/NetworkWatch.Tests.ps1` and `scripts/admin/tests/PerfyAdmin.Tests.ps1`.

## 15. Sensor cross-check against HWiNFO (V7)

`cargo xtask compare-hwinfo <hwinfo.csv> --perfy <export.csv> [--from <utc>] [--to <utc>]` (`xtask/src/hwinfo.rs`)
compares Perfy's series with an HWiNFO 8.22 sensor CSV logged by the user during S2, S3 and S7, and the `perfy export`
CSV of the same window. It reads UTF-8 or Windows-1252, `,` or `;` as separator and either decimal separator, converts
local time with `--tz europe` (CET/CEST with the EU rules, the default), `utc` or a fixed `+hh:mm`, and compares 60 s
buckets under steady load. The pairs and tolerances are the committed table `xtask/src/hwinfo_map.txt` (26 pairs);
`--list-columns` prints the log's header and `--map <file>` takes an edited copy of the table. A pair passes when every
steady bucket (Perfy's 10-90 % range within twice the tolerance, at least 3 samples per side) is within its tolerance;
a pair without column, series or steady bucket is reported as missing; exit code 1 when a pair fails. HWiNFO column
names are *(unverified)* until the first log. The user's part: HWiNFO in sensors-only mode, polling period 1 000 ms,
Logging Start (CSV file) before the scenario and Logging Stop after it. Results go to `docs/hardware/cross-check.md`
(created by the first comparison); Task Manager and the Adrenalin overlay remain manual spot checks. Tests: synthetic
logs in both notations, EU time changes, number and date forms, steady and unsteady buckets (`hwinfo::tests`).

| Pair | Tolerance |
|---|---|
| Tctl | ±2 °C |
| Per-CCD temperatures | ±2 °C |
| GPU edge, hotspot and memory temperatures | ±2 °C |
| DIMM and coolant temperatures | ±2 °C |
| GPU board power | ±5 % |
| SDK PPT vs HWiNFO "CPU PPT" | ±5 % |
| Fan and pump speeds | ±5 % |
| RAPL vs HWiNFO "CPU Package Power" | ratio reported, no pass or fail (they measure different things) |

## 16. Privacy (V8) and security (V9) checks

- **V8**: leakcheck on tracked and staged files and on changed or new ones (identifiers read at run time, never
  stored); captured fixtures scrubbed; captures only in the gitignored `target\captures\`; reports and exports
  redacted by default, tested with fixture inventories that contain fake identifiers; logs redact user-profile paths;
  no personal identifier in any outbound request by Claude or its agents (generic User-Agent); MSI artefacts
  leak-checked before publication.
- **V9**: SG0-SG6 reports with every finding fixed or accepted in writing (`docs/security/audits/`); cargo-deny and
  cargo-vet clean; graph test; no `unsafe` outside the crates allowed by AGENTS.md §7; `cargo xtask hardening` on all
  release exes; `Get-ProcessMitigation` matches the matrix; vendor-loader, staged-flow, squatting and DACL tests;
  SQLite provenance (bundled `sqlite3.c`/`sqlite3.h` byte-identical to sqlite.org's amalgamation of the same version,
  SHA3-256); sanitize campaigns; PATH hygiene re-check; MSI lint and MSI-T results. Gate checklists:
  `docs/security/gate-checklists.md`.

## 17. Done when, per milestone (V3)

Open milestones only; the finished ones (M0, M0b, M1, M3a, M4, M6) are in the Done table of
[PROGRESS.md](PROGRESS.md), whose "Required" column refines these rows.

| Milestone | Done when |
|---|---|
| M2 | parsers on scrubbed captures (SMBIOS, PDH instance names, NVMe log 0x02, ATA statistics, NtQSI buffers); `os` invariants; console-host smoke; `doctor` golden with redacted values; `hw` checks; benchmarks; V5 overhead; M2c: storage targets measured, format v1 frozen with golden and migration tests |
| M3 | console-host E2E; restricted-token DACL tests; squat-before-start and churn tests; ProgramData planting fixtures; agent identity tests; lifecycle via stdin; MSI lint and MSI-T suite; staged elevated E2E (V6) |
| M4 | manual check of the agent tray icon (not built yet); the other criteria are met |
| M5 | kittest behaviour tests; UI against the console host through AccessKit; screenshots rendered and reviewed |
| M7 | day-0 rules on inventory fixtures with an injected date (this machine scrubbed, and variants: EXPO on, 4 DIMMs, no HDD); telemetry rules on rollups produced by the real rollup job from ≥ 7 days of replayed trace under a manual clock; report goldens; sanitize and redaction tests; part-number decoder tables |
| M8 | PresentMon parser on captured output; staged PresentMon run with the test app; session reclaim after a kill; PresentMon budget (≤ 1.5 % of one core at 60 Hz) |
| M9 | nothing is sent to the AIO cooler: the HID handle is read-only and there is no cooler command encoder (source scans `the_agent_and_the_hid_layer_never_write_to_a_device` and `the_cooler_module_has_no_output_encoder`; the agent reads passively, DEC-105 Q6, DEC-107 D4); parsers on captured reports; PawnIO with the real mutexes on hardware (fake bus only for injected names); exposure check |
| M10 | V4-V9: S1-S7 runs A and B; 72 h soak; HWiNFO cross-check within 2 °C (temperatures), 5 % (power) and 5 % (fan and pump speeds); MSI-T rerun; clean uninstall; SG6 closed |

## 18. Fault battery (AGENTS.md §15)

The fault battery shows that one failing source, device, vendor library or helper leaves every other part working:
the other sources keep sampling, the store keeps writing, the classifier keeps labelling and the pipes answer. It runs
in the default tier (every commit); its `os_` tests need any Windows 11 PC, nothing else. The restart, backoff and
watchdog limits are defined in the header of `crates/perfy-collect/src/runtime.rs` (collector),
`crates/perfy-agent/src/contain.rs` (agent: backoff 1 s doubling to 60 s, once per 10 min after 5 restarts without a
quiet 10 min, hang reported after 30 s) and `crates/perfy/src/ui/guard.rs` (window: retry after 1 s doubling to 30 s).

### 18.1 What it covers

| Boundary | Faults | Tests |
|---|---|---|
| Collector runtime (`perfy-collect`) | panic in `sample()`, `on_event()`, `describe()`; hang in `sample()`, `on_event()` and `describe()` (watchdog; a Hung provider comes back once its call returns); each `ProviderError` with every `ReasonCode`; NaN, infinities, largest finite values, negatives, indexes out of range and duplicated; flapping; description churn; a frame sink that panics (given up after repeated panics, then offered one frame per `panic_forget_us`); around the user's hold (#88 "stop recording"): a call hung across the Hold (abandoned, its restarts call nothing while held, back after the Release), a provider waiting for its panic restart over an hour held (not called, samples after the Release), a panic in the `Resume` a Release delivers; a start whose second lane or supervisor thread fails to spawn, and a handle dropped without `stop()`, leave no lane running (BC-2917; the failure is injected through `start_inner`). The hold itself (no call and no frame while held, Hold and Release around a Suspend and Resume in every order, no timeout across an assumed Resume, a start held, the delta restart, a tick cut short by a Hold) is in `runtime_hold_tests.rs` | `crates/perfy-collect/src/runtime_fault_tests.rs`, `runtime_hold_tests.rs` |
| Console host (`perfy-collector`) | this machine's native providers next to providers that panic, hang, write absurd values, flap and are absent: the pipe's `Status` answers with the right reasons, the native sources stay Ok, the store holds the CPU samples and the classifier's records; every optional source absent (no agent, broker, frame-timing target); more hung providers than allowed end the host with an error, and after 3 such exits within an hour (`exits.rs`) the host stays up degraded with the failed part in its status | `host_fault_tests.rs` (`os_faulty_sources_next_to_the_native_ones_leave_the_pipe_the_store_and_the_classifier_working`), `exits.rs` |
| Classifier thread | a panic while handling one message: the following seconds are still labelled | `analytics_tests.rs`: `a_classifier_panic_is_contained_and_the_following_seconds_are_labelled` |
| Disk fill level (`providers::disk_fill`) | a volume that is missing or refused, absurd sizes (no size, more free than size, above 2^60 bytes, a seeded campaign), a disk gone: only that disk's sample is left out with its reason, its free space too (item 419; the campaign checks a free space between 0 and the volumes' sizes), the other disks are written | `providers/disk_fill_tests.rs` |
| Power state (`providers::power_mode`) | on fakes of its OS boundary (`ModeOs`): no callback yet, a registration that fails (retried after 60 ticks), an Energy saver read that fails, both failing, out-of-range codes; the real provider wrapped with `FaultProvider::wrap` on its own slow lane: panic, garbage, flap, every error kind, and a hang (given up after 2 s with `Unavailable{Hung}`); the other source keeps writing | `providers/power_mode_tests.rs`, `runtime_fault_tests.rs`: `a_faulty_power_source_leaves_the_other_sources_sampling`, `a_hung_power_source_is_given_up_and_the_other_sources_keep_sampling` |
| Battery (`providers::battery`) | on fakes of its OS boundary (`BatteryOs`): no battery, a battery that appears and disappears, two batteries, a UPS and a peripheral battery, every sentinel, a drained battery, garbage values, a composite state or power status that fails, a static read refused, a query that fails after the open; the driver behaviours of `providers/battery_fixtures.rs` (replies in bytes: refused strings, a `BatteryInformation` refused with each refusal code, every sentinel, two batteries, a UPS beside a peripheral, a swapped and a removed battery, an interface that cannot be opened) through the real reads, provider and facts, and 3 000 seeded cases of random tags, errors and reply bytes; the real provider wrapped with `FaultProvider::wrap` on its own 5 s lane and a static read that blocks (given up after 10 s with `Unavailable{Hung}`) | `providers/battery_tests.rs`, `providers/battery_behaviour_tests.rs` (`random_driver_replies_never_fail_the_source`), `runtime_fault_tests.rs`: `a_faulty_battery_source_leaves_the_other_sources_sampling`, `a_battery_read_that_blocks_hangs_only_the_battery_source` |
| ACPI thermal zones (`providers::thermal_zone`) | on fakes of its OS boundary (`ZoneOs`): no zone, zones that appear and disappear, a zone without a temperature, items PDH marks invalid, NaN, infinities and the largest finite value, empty, control-character, overlong and duplicate names, more than 32 zones, a collection that fails; the real counter on this PC (`PDH_NO_DATA` without a zone); the provider wrapped with `FaultProvider::wrap` on its own 5 s lane and a read that blocks (given up after 10 s with `Unavailable{Hung}`) | `providers/thermal_zone_tests.rs`, `runtime_fault_tests.rs`: `a_faulty_thermal_zone_source_leaves_the_other_sources_sampling`, `a_thermal_zone_read_that_blocks_hangs_only_the_zone_source` |
| System log (`perfy-collector` `system_log`, G-01) | on a fake of its OS boundary (`LogOs`, a System log in memory) with a real writer thread on a test store: access denied (Unavailable, `NeedsElevation`), an absent channel (`NotPresent`), a refused filter (`NotSupported`), an unreachable event log service, a time-out and another error (Transient, then a normal read), absurd and unrelated records (a time before 2000 or a day ahead, a FILETIME at the end of its range, other providers' IDs), a flood (bounded reads, the per-day cap), a cleared log, a store whose queue is full (the batch sent again first); the source in the collector runtime next to a 1 s source while its read hangs (given up after 60 s with `Unavailable{Hung}`, the other source's samples in the store every second); the reader on this PC's System log (`perfy_win::systemlog`: malformed renders and 20 000 seeded buffers, an absent channel, a refused query, reads within their bounds and after a record) | `system_log_tests.rs` (`a_hung_read_is_given_up_and_the_other_source_keeps_writing`, `each_failure_of_the_event_log_gives_its_status`), `perfy-win` `systemlog.rs` tests |
| GPU adapter placement (`providers::gpu::place`) | adapters whose type, PnP key, entity or PCI base class cannot be read, duplicates, compute-only adapters with and without RenderSupported, an adapter list that changes (an NPU dropped), any list of 0-64 adapters with random flags (20 000 seeded cases; 10^6 in `slow`): each adapter placed once, the GPUs next to them unaffected; the Advice checks raise no alert across the shift; the `doctor` adapter lines print `-` for unknown fields and still print the other sections (golden `crates/perfy-collector/tests/golden/doctor-adapters.txt`) | `providers/gpu_place_tests.rs`, `providers/process_gpu.rs`: `a_compute_only_adapter_adds_nothing_to_a_process`, `doctor_tests.rs`: `unknown_adapters_print_dashes_and_the_other_sections_still_print` |
| Frame timing, inventory | a panic of the frame-timing supervisor (reported `Absent{Panicked}`); a child whose reader thread cannot start (stopped with its job, `Transient`; `frametiming/adopt_tests.rs`, BC-2917); an inventory snapshot that panics (skipped) or hangs (the stop waits at most 5 s); a battery read that blocks or never returns, battery listing and interface errors, hostile battery names, capabilities that cannot be read; bounded reads that panic (each gives its place back); item 419: a network adapter's speed list absent, unreadable at each stage (an error item without the device id), a device id or driver key that cannot name a key, and 3 000 seeded registry answers (a listed speed or none, never a panic) | `crates/perfy-collect/tests/frametiming_child.rs`, `inventory_tests.rs`, `inventory_battery_tests.rs` |
| Broker client | a broker that never answers the Hello; a broken or out-of-order stream; no broker | `broker_client_tests.rs`: `a_broker_that_never_answers_the_hello_is_left_and_reported` and the stream tests |
| Store (`perfy-store`) | absurd values through staging, sealing, rollups, compaction and reads; unknown unit and kind codes and a negative scale in the catalogue | `fault_tests.rs`; the decoders' mutation campaigns (section 8) |
| Classifier and advice (`perfy-analyze`) | random missing and absurd signals; absurd inventory values, unknown keys, change events and telemetry | `tests/properties.rs` (`hostile_and_missing_inputs_never_panic`), `tests/advice.rs` (`absurd_inputs_never_panic_and_give_well_formed_advice`) |
| Agent (`perfy-agent`) | a source that panics (status `Unavailable{Panicked}`, sent again to a new connection while the source is down), hangs (reported `Unavailable{Hung}` past 30 s of awake time, and again to each new connection while it stays in its call; a call frozen across a sleep of the PC is not reported, and one that hangs between two connections is found during the reconnection wait, item 549), cannot be built; a message that cannot be encoded; messages of an earlier connection | `contain_tests.rs`, `link.rs` (`os_a_message_that_cannot_be_encoded_is_dropped_and_the_connection_stays`, `os_a_call_that_hangs_between_two_connections_is_found_during_the_wait`) |
| Xbox Game Bar read (item 395: `perfy_win::package`, the agent's `game_bar` source, D5) | the package API returning an error (access denied, out of memory, any other code; the API is in kernel32 since Windows 8 and imported statically, so a system without it would not start the agent, R399-F01), a garbage answer (a success with packages, a short buffer with none, an implausible count), a malformed family name: an error, sent as unknown, never "not installed"; the agent absent or `unknown`: D5 notes that the state is not known and gives no step for it; the query runs on its own source thread, so a hang stalls only it (the agent's watchdog above) | `package.rs` (`a_missing_failing_or_garbage_answer_is_an_error`, `package_family_names_are_checked_before_the_call`), `sources.rs` (`the_game_bar_is_unknown_on_any_error_of_the_package_query`), `agent_hub_tests.rs` (`the_agents_game_bar_state_is_the_game_bar_key`), `rules_tests.rs` (`d5_gives_a_game_bar_step_only_when_absent_and_says_what_it_checked`) |
| Active refresh rate (item 406: `perfy_win::display::showing`, the agent's `refresh` source, `session.display.refresh`) | a window handle that is no window, no foreground window on a display, a source name that does not read, no path of the monitor's source, a target not available, a rate of 0/0 or with a zero term, clones at different rates: no rate, sent as none; the read on its own source thread, so a hang stalls only it (the agent's watchdog above) and the service lets the rate go stale after 15 s; garbage rates at the hub (NaN, infinities, 0, -0, negatives, below 1 Hz, above 10 000 Hz, 2^32 - 1, the largest double): dropped and counted, the series without a value while Game Mode and the other session values are written; no agent, an agent of the previous protocol (refused at the `Hello`), an agent that never sends the rate, garbage and a failed read through the console host: the CPU source stays Ok and stored; seconds stored before the series existed read as not measured | `display.rs` (`a_source_has_the_rate_of_its_available_paths_when_they_agree`, `a_refresh_rate_needs_a_non_zero_numerator_and_denominator`, `os_a_handle_that_is_no_window_is_on_no_listed_display`), `sources.rs` (`a_failed_or_impossible_refresh_read_is_sent_as_no_rate`), `agent_source.rs` (`the_refresh_rate_is_written_only_when_plausible_and_the_other_values_go_on`, `without_an_agent_in_the_console_session_the_source_is_absent`), `agent_hub_tests.rs` (`a_refresh_rate_needs_a_report_of_at_most_15_s`), `host_fault_tests.rs` (`os_an_agents_missing_or_garbage_refresh_rates_leave_the_other_sources_and_the_store_working`, `os_seconds_stored_before_the_refresh_series_read_as_not_measured`), `link.rs` (`os_a_refusal_by_an_earlier_protocol_collector_is_retried_without_starting_a_source`) |
| Display of the foreground window (item 466: `perfy_win::display::showing`, `session.display.index`) | a handle that is no window, a source no listed display has, a source cloned to several displays, a virtual display, a position beyond the report's 16 displays, a failed read: no index, sent as none, with the rate going on; an index above 15 refused by the codec in both directions; an agent that never sends it through the console host: the series without a value while the rest is stored; no index: the GAME advice reads `display.0`; item 483: an index whose snapshot of the time names no monitor, or a monitor the inventory no longer lists: no EDID fact read; the rate and the index of one report from one read | `display.rs` (`the_window_is_on_the_listed_display_with_its_source_and_on_none_for_clones`, `the_place_and_the_rate_of_one_read_are_those_of_one_display`, `os_a_handle_that_is_no_window_is_on_no_listed_display`), `sources.rs` (`the_foreground_display_is_its_index_among_the_displays_the_inventory_lists`, `the_rate_and_the_index_come_from_one_read`), `perfy-wire` `agent.rs` (`the_foreground_display_carries_an_index_of_the_display_list_or_none`), `agent_source.rs` (`the_foreground_display_is_written_as_its_index_and_the_rate_goes_on`), `host_fault_tests.rs` (`os_an_agents_missing_or_garbage_refresh_rates_leave_the_other_sources_and_the_store_working`), `workload_refresh_tests.rs` (the item 466 and 483 tests), `workload_cmd_tests.rs` (`a_sessions_display_is_the_monitor_at_its_index_when_it_ran`, `a_display_no_snapshot_names_is_unidentified`, `a_seconds_index_names_the_monitor_of_the_snapshot_in_effect`) |
| Broker supervisor (`perfy-broker`) | a helper that crashes (restart, crash loop), hangs before or after Running, sends garbage, a wrong sequence or another source's records; one helper in a crash loop while the other source's helper keeps publishing; the real PawnIO helper loop over a simulated Intel board whose start must fit the status burst | `broker/supervisor_tests.rs`, `broker/supervisor_pawnio_tests.rs` |
| PawnIO helper on Intel (`perfy-broker`) | an IntelMSR module that refuses every read or returns garbage, a model without one MSR, a model outside the list with no MSR to read, an affinity restore that the OS refuses at the start or in the loop, an executor without the AMD modules that refuses every SMN and SMBus call as fatal: the Super I/O cycles keep their period, no Unavailable status, the failure named on the devices line; a Super I/O whose module call fails at the start (item 472): the lane keeps reading, and without the lane the start fails as before | `broker/pawnio_helper_tests.rs`, `broker/intel_msr_tests.rs` |
| Window (`perfy`) | a page that panics (caught at its boundary: a notice with "Try again now" replaces it, the others and the chrome keep working, drawn again after a back-off); a part of a page with a boundary of its own, Measurements' lanes item (`guard::Part::HistoryLanes`, item 298: a notice in its place, the charts keep drawing, the item can still be removed); every page over no connection, no data, any subset of the series, unknown metrics, sources, entities, units, state and tag codes, flags in every combination, absurd values (NaN, infinities, negatives, 1e300, `f64::MAX`), process rows at their extremes, Measurements with and without its estimated wall power chart (DEC-214), advice, comparison, timeline and health replies with absurd numbers, texts and times, timeline answers with not-read spans as no service sends them (overlapping, reversed, outside the range, at absurd times, 1 000 of them, and more than the window keeps inside the reply's range; item 531) with a count of spans left out of 0, 1, `u32::MAX` and random values, with spans and without (item 593), and history and recording settings with any choice and a pending shortening from any longer one (the widgets of each page pressed as a user presses them, whatever their role among egui's input roles (`egui::accessibility::is_input`: buttons, collapsing headers, radio buttons, check boxes, lists, fields), the role pressed least often on the page first, the side bar's entries are known by their place in the `perfy-nav` panel, not by their names, so the range bar's "Now" that Measurements and Bottlenecks share is pressed (both campaigns check it) and `common::open` works from any page (BC-3531); the default tier checks that buttons, collapsing headers, radio buttons and check boxes were pressed; the faults read after each press, since a page's next draw without a panic forgets its fault; at 640, 1 280 and 2 560 points, both themes) | `crates/perfy/tests/ui_faults.rs` (`a_page_that_panics_shows_a_notice_while_the_other_pages_keep_working`, `every_page_draws_hostile_data`, `slow_every_page_draws_hostile_data_campaign`, `every_page_draws_with_no_data_at_all`, `every_page_draws_with_no_connection`, `a_panic_that_one_press_raises_is_reported`, `the_campaign_presses_the_range_bars_now_and_not_the_side_bars_entries`, `open_finds_the_side_bars_entry_while_a_page_has_a_widget_of_the_same_name`); the generator is `tests/common/hostile.rs`, and its settings are checked by `hostile_settings_draw_every_choice_with_and_without_a_pending_change` and `every_hostile_settings_reply_reaches_the_window_as_drawn` (item 526); `ui::guard::tests`; `ui_history_lanes` (`a_failing_lanes_item_shows_a_notice_while_the_charts_keep_drawing_in_both_themes`, `hostile_answers_keep_the_lanes_and_the_charts_drawing`, `hostile_not_read_spans_keep_the_lanes_and_the_charts_drawing`); `ui_timeline` `hostile_not_read_spans_keep_bottlenecks_drawing`, `an_absurd_count_of_not_read_spans_left_out_is_worded_in_both_themes`; `ui_history_lanes` `an_absurd_count_of_not_read_spans_left_out_is_named_under_the_lanes_in_both_themes`, `a_count_near_the_top_of_a_u32_adds_the_windows_drops_and_stops_at_the_top` (the campaigns check that pages draw; these tests check the saturated wording) |

The window's part is extended by adding a field to `tests/common/hostile.rs` (and the page that shows it is then
covered by the same campaign), not by a new harness. The guard hides a panic from a plain test, so the tests read
`App::faults_on(page)`, the page's own fault and those of its parts (BC-2970: `App::page_fault` alone misses a part's
fault), after each action that can raise one, since the page's next draw without a panic forgets it (BC-3430); a
hang cannot be caught and is found by the campaign's time limit (BC-764).

### 18.2 The shared fault provider

`perfy_collect::fault` (test support, never registered by a host) holds the battery's provider. It is compiled only
in `perfy-collect`'s own tests and with the `fault-battery` feature, which only `perfy-collector`'s
`[dev-dependencies]` entry enables; the gate's graph step fails when a shipped tree resolves a test feature
(`fault-battery`, `failpoints`; R28-F01), and a release build with it does not compile. So the battery runs in
the dev and test profiles only: `cargo check --release -p perfy-collector --tests` stops at that `compile_error!`
by design, and nothing in the gate builds those tests in release (R28b-F04).

- `FaultProvider::new(source, cadence, series, fault)` writes `series` gauges of its own source while
  `Fault::None` is set; `FaultProvider::wrap(provider, fault)` wraps a real provider and forwards every call while
  no fault is set.
- `FaultControl` (cloneable) switches the `Fault` while the runtime runs (`set`), counts the `sample()` calls
  (`calls`, `wait_calls`), waits for a hung call (`wait_hanging`) and releases hung calls (`release`; call it before
  the test ends so that abandoned threads exit).
- `Fault`: `Panic`, `PanicInEvent`, `HangInEvent`, `PanicInDescribe`, `Hang`, `Error(ProviderError)`, `Garbage` (the
  `GARBAGE` values, an index out of range, a duplicate), `Flap`, `Churn`.

### 18.3 Extending it for a new source

A new source, device path or vendor library adds its fault tests here, next to the existing ones, instead of copying
a harness:

1. Collector provider: wrap it in the runtime battery (`FaultProvider::wrap(Box::new(real), fault)` in
   `runtime_fault_tests.rs`), or add it next to the faulty providers of
   `host_fault_tests.rs::os_faulty_sources_next_to_the_native_ones_leave_the_pipe_the_store_and_the_classifier_working`
   when its absence or failure changes what the host serves.
2. Its own failure modes, in its module's tests: absent (the factory's `Err` or `ProviderError::Absent`),
   unsupported (`Unavailable` with the reason), error, garbage values from its parser (a seeded `perfy_testkit::check`
   campaign over arbitrary bytes, 10^6 cases in the `slow` tier), and a hang in any call that can block (its
   lane's watchdog, or a bounded wait of its own).
3. Agent source: a `contain::Spec` with the status message it reports through; extend `contain::tests` when it
   adds a call into the source.
4. Broker helper: a mode of the fake helper (`PERFY_T_HELPER`, `PERFY_T_PAWNIO`) for each misbehaviour.
5. Each test asserts what keeps working (the other sources' values on every tick, the store, the classifier or the
   pipe), not only that the faulty source fails.

## 19. Measuring the tests

Two developer tools (item 400, [tools.md](../security/tools.md)) measure whether the tests would notice a wrong
result, rather than how many tests exist. Neither runs in the gate, and neither builds a shipped binary. Their
outputs stay in a scratch folder outside the repository; a result that supports a decision is recorded with its
date, scope and command (report-style.md section 4).

- **Mutation testing** (`cargo-mutants`): it changes the code on purpose (a comparison, a threshold, a removed
  condition, a function body replaced by a default) and runs the tests against each change. A change no test
  notices (`MISSED`) is a candidate for a missing assertion; a text-only change can be covered by the wording
  goldens on purpose, and some changes do not alter behaviour (equivalent mutants). Scope it to one package and to
  the files that matter:
  `cargo mutants --package perfy-analyze --file <path> ... --test-tool nextest --jobs 4 --output <scratch folder>`.
  After a change, `--in-diff <diff file>` tests only the mutants on the changed lines. Cost on the development PC
  (2026-11-22): about 20 s of build and 38 s of tests per mutant, so about 15 s per mutant with 4 jobs; perfy-analyze
  holds 7,286 mutants. Limit runs to pure packages (perfy-analyze, perfy-model): a mutant must never reach a test
  that touches the OS, a pipe, ETW or the registry. Its working copies live in `%TEMP%` and are removed at the end
  of the run.
- **Coverage** (`cargo-llvm-cov` with the rustup component `llvm-tools`): `cargo llvm-cov nextest --workspace --locked`
  runs the tests with instrumentation in `target\llvm-cov-target` (AGENTS.md section 2, the coverage exception) and
  `cargo llvm-cov report --summary-only` lists the lines and branches no test runs. It shows code no test reaches;
  it does not show whether a test checks the result, which is what mutation testing measures.
- **First mutation run** (2026-11-23, item 421): cargo-mutants 27.1.0 on perfy-analyze's classifier (`label.rs`,
  `score.rs`, `tags.rs`, `pipeline.rs`, `session.rs`, `signals.rs`) and Advice (`advice/*.rs`), started at main
  32dc7dbc before items 403 to 420, read at 3,159 mutants tested, every file but the `workload_*` ones: 2,409
  caught, 533 missed, 31 timeouts, 186 unviable. Mapped by function and mutated expression onto main e948b5e5, the
  533 missed are 2 gone (rewritten code), 87 equivalent (nothing a user or a later rule sees changes: a function or a
  Display text nothing calls, a bound the code never reaches, a value never 0 where 0 is tested, two measured floats
  equal only by coincidence) and 444 gaps. Run again by name on e948b5e5 (a `--config` file with an `examine_re`
  list of the names): 3 gaps were already caught by tests of items 403 to 420; with 113 tests added by function and
  rule, 440 more are caught and 1 is left (the wording of D1's first step for a Dell, HP or Lenovo system missing
  from the facts file, a question for a decision). Each new test was run against its mutants: an assertion on a
  state that two branches share, or a fixture that an earlier return takes, catches nothing. Of the 31 timeouts, the
  9 in the classifier are a `while` that trims a window, its bound mutated so that it never ends (expected); the 22
  in Advice are the whole test run outlasting the timeout under load (`rules_without_their_input_family_never_fire`
  took over 60 s), not loops. The `workload_*` files are left to a later run.
- **Mutation run of the `workload_*` files** (2026-11-23, item 426): the first run's 254 mutants of
  `advice/workload_{cpu,device,gpu,history,render,rules}.rs` that no test caught (226 missed, 27 timeouts and one
  without an outcome, the run having been stopped on it), mapped by function and mutated expression onto main
  d458bdff: 18 gone (code rewritten or moved to `workload_refresh.rs`, items 384 to 411), 15 equivalent (no output
  changes: a comparison that a condition just before it already decides, a denominator of 0 that gives infinity
  either way, two measured floats equal only by coincidence, a property of the compiled CPU table that a test now
  states) and 221 gaps. Run again by name on d458bdff (339 mutants: the mapped ones, those of the code the moved ones
  went to, and cargo-mutants' field-deletion extras; every test but the three slowest): 41 gaps were caught already,
  by the tests of items 403 to 425, and with 83 tests added by function and rule (the files' own fixtures, no mock)
  the other 180 are caught on the final tree, none left. The 27 timeouts are function results and comparisons, not
  loops; none of them timed out in the second run, which leaves out the three slowest property tests. The mutant
  without an outcome (`cross_power`, `>` replaced with `==`) is caught when run again, in a run of 3 minutes: the
  90-minute stall was the run's process, not the mutant.

