# Combined service-side review 6d41ef5..2324476

Read-only security review of the service-side diffs from `6d41ef5` (0.1.113) to `2324476`, in four areas:
privileged code, collector, decoders and analytics, installer and admin scripts. No Critical finding. One Major
finding (R4-F01: the SG4 C4 evidence read of the collector's live log fails with a sharing violation, so the staged
upgrade step exits 1). Findings: 0 Critical, 1 Major, 10 Minor, 16 Info.

Status: review of 6d41ef5..2324476, 2026-10-06; track crfix fixed R4-F01, R1-F01, R2-F01, R2-F02, R3-F01, R1-F03
and R3-F02, track r4fix fixed R4-F02 to R4-F07 (section 6); the other Info findings deferred. Section 7 adds the
R5 memory review (af05a04..4afb589); track r5fix fixed R5-F01 to R5-F03. Section 8 adds review R6 of the R4 fixes;
track r6fix fixed R6-F01 to R6-F03 and R6-F06. Section 11 adds review R9 of the agent restart (BC-185, DEC-111);
track r9fix fixed R9-F01 to R9-F04 and R9-F06. Section 12 adds reviews R10 to R12 for tonight's MSI; track r1012
fixed R10-F01, R10-F02, R11-F01, R11-F02 and R12-F01 and recorded R11-F03 to R11-F05 as residuals. Section 13 adds
reviews R13 to R16 before the 2026-10-07 upgrade; track wedfix fixed R16-F01, R16-F02, R16-F04, R15-F01, R14-F01 and
R14-F03 and documented R13-F01

## 1. Scope and method

- Range: `git diff 6d41ef5 2324476`, split into four reviews run in parallel, each read-only:
  - R1: `perfy-broker`, `perfy-win`, `perfy-agent` (`perfy-gpu-amd` has no change);
  - R2: `perfy-collector`, `perfy-collect`;
  - R3: `perfy-wire`, `perfy-store`, `perfy-model`, `perfy-analyze`, `perfy-replay`;
  - R4: `scripts/admin`, `installer`, `crates/perfy-broker/src/msi_lint`.
- Severity scale: [report-style.md](../../dev/report-style.md) section 6 (Critical, Major, Minor, Info).
- Nothing was built or run elevated. Two non-elevated checks ran: R1 created and closed a
  `Global\perfy-test-<guid>` mutex (TM-57(a), already an accepted residual); R4 reproduced the sharing violation of
  R4-F01 with a throwaway script in `<scratchpad>`, in `pwsh` and `powershell.exe`.
- The four reports follow unchanged except for heading levels; their finding IDs are kept. Section 6 records the
  disposition of every finding.

## 2. R1 Privileged code diff review (6d41ef5..2324476)

No Critical or Major finding in perfy-broker, perfy-win and perfy-agent (perfy-gpu-amd has no change). The SG4 and SG5 fixes in this area close their findings, except for one stale rule text (SG5-F03 class).
Findings: 0 Critical, 0 Major, 1 Minor, 4 Info (scale of report-style.md §6; Major corresponds to High/Medium).

Status: complete, 2026-10-06. Read-only review of `git diff 6d41ef5 2324476` for the four crates (37 files, +5898/-189).
Nothing was built or run elevated. One non-elevated check was run: a `Global\perfy-test-<guid>` mutex was created
and closed to test TM-57(a). It confirmed that a standard user can create a `Global\` mutex. This is already an
accepted residual under TM-57(a) and AR7, so it is not reported.

### Scope and method

- Read line by line: `pawnio_calls.rs`, `pawnio_helper.rs`, `pawnio.rs`, `host.rs`, `hub.rs`, `server.rs`,
  `settings.rs`, `supervisor.rs`, `pins.rs`, `main.rs`, `setup/jobs.rs`, `setup/plan.rs`, `msi_lint/*` (skimmed),
  `perfy-win` `busmutex.rs`, `hid.rs`, `exposure.rs`, `etw.rs`, `secdesc.rs`, `vendor.rs`, `helper.rs`, `cpu.rs`,
  `selfproc.rs`, `perfy-agent` `cooler.rs`, `sources.rs`, `main.rs`.
- Also read, outside the diff where needed:
  - `supervisor.rs`: the record handling (lines 930-1030);
  - `vendor.rs`: `ancestors`, `check_acl`, `os_folder`;
  - `perfy-wire` `broker.rs`: the source and body rules and the detail rules (lines 551-554, 689-690, 700, 733).
- Unsafe code: every new `unsafe` block (bus mutex, HID, PawnIO FFI, job read-back, process times) has a
  `// SAFETY:` comment that matches the code:
  - `Held` is neither `Send` nor `Sync` (`PhantomData<*const ()>`);
  - the overlapped HID read waits for completion or cancellation on every path;
  - the PawnIOLib export types match the documented signatures;
  - output cells are capped with `written.min(output.len())`.
- Call allow-list: every `Call` encodes one of the 10 functions. The only writes are:
  - the configuration keys 0x87 and 0xAA to 0x2E or 0x4E;
  - the device select 0x07/0x0B;
  - page 0xFF or 0x01 to base+4, and an index to base+5;
  - the SMN index (inside `ioctl_read_smn`);
  - the SMBus read handshake (`read = 1`, protocol 2 or 3, addresses 0x50-0x57).

  This list equals AGENTS.md §6 and DEC-107. `ModuleExec::call` checks the function list again, and `execute` has
  one call site.
- Mutex discipline:
  - a `Session` exists only inside `Locks::with_bus`;
  - module loads run under their bus mutex;
  - a call of another bus, a call outside a sequence or a call beyond the reservation is fatal.
- Records from a helper:
  - the decoder accepts `Sample` only from `rmsdk` and `Board` only from `pawnio`;
  - the supervisor kills a helper whose record source differs from its own;
  - status details are printable ASCII, so no line can be injected into the console output that the staged batch
    parses.

### Findings

#### R1-F01 PawnIO executors are closed without their bus mutex (Minor, unverified)

- Location:
  - `crates/perfy-broker/src/pawnio.rs:171`: `Drop for Executor` calls `pawnio_close`;
  - `crates/perfy-broker/src/broker/pawnio_helper.rs:1193`: `drop(hw)` after `run`;
  - the error path of `load`: executors already opened are dropped when a later module fails.
- Failure scenario: the helper ends and drops its executors while no `Global\Access_*` mutex is held. It ends this
  way after Stop, a fatal call, 5 failed cycles or a module load failure. If a module's unload code touches its bus,
  that access is not serialised against HWiNFO or a board vendor's utility. An example would be a SmbusPIIX4 cleanup of the host
  status or of the port selection.
- Not checked: whether any of the three modules at tag 0.2.11 has an unload routine with port or PCI access. The
  module sources are not in the repository, and SG5 §2 lists only the load-time `main`.
- Impact: none if the modules have no unload hook with I/O. Otherwise there is a bus access outside the mutex rule of
  AGENTS.md §6 ("each write only while its mutex is held").
- Fix, one of:
  - check the three module sources at the tag for an unload routine and record the result in SG5 §2;
  - close each executor inside `locks.with_bus(bus, ...)` with a bounded wait (on timeout, close anyway and log it),
    and add a simulated test that the close runs under the mutex.

#### R1-F02 The foreground process is cached by PID only (Info)

- Location: `crates/perfy-agent/src/sources.rs:101-105`.
- Failure scenario: the foreground process exits, and its PID is reused by a new process that becomes the foreground
  before the next 1 s poll. The agent then sends the cached `(pid, create_time, image)` of the old process. The
  foreground image stays wrong until the foreground PID changes.
- Impact:
  - the analytics attribute the foreground to the wrong application;
  - no wrong process is traced: the collector checks (PID, CreateTime) before a PresentMon start (SG4-F02 fix), and
    that check fails closed.

  This needs PID reuse while the PID stays in the foreground, which is rare.
- Fix, one of:
  - take a new snapshot when the cached entry is older than a few seconds;
  - before reusing the cache, compare `create_time` with `selfproc::creation_time` on an
    `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` handle.

#### R1-F03 Stale rule texts after DEC-107 (Info)

- `crates/perfy-broker/src/broker/pawnio_calls.rs:26` says: "(the SPD5118 page register, the one write the design
  allows, is not needed ...)".
  - AGENTS.md §6 and DEC-107 now allow no SPD5118 page register write at all.
  - This is the SG5-F03 class (a safety rule text that differs from the decision). A later session could read it as
    permission to implement that write.
  - Fix: "no SPD5118 page register write (DEC-105 Q3, DEC-107)".
- `crates/perfy-broker/src/broker/pawnio_helper_tests.rs:957` says "(decision D2 pending)", but D2 was decided
  (DEC-107).

#### R1-F04 Owner of the extracted staged files is not checked before the batch (Info, unverified)

- Location: `crates/perfy-win/src/secdesc.rs` `held_only_by`, whose owner must be SY, BA or TrustedInstaller.
  `vendor::HeldFile::check_acl` (from `pawnio_helper.rs` `read_module`) applies it to
  `<staging>\bundle\payload\pawnio\*.bin` and to the folders `bundle`, `payload` and `pawnio`.
- Failure scenario:
  - the staging folder is created with `O:BA`;
  - `bundle\` and the module files are created by System32 `tar.exe` in the elevated session, so they get the
    token's default owner;
  - under Administrator protection, the elevated session runs as a separate system-managed account;
  - if that account's default owner is its own SID rather than S-1-5-32-544, `read_module` refuses with
    `UnsafeDirectoryAcl`, and the one staged batch fails. This fails closed, with the same impact as SG5-F01.
- The SG5-F01 test (`os_the_staged_modules_folder_ancestors_pass_the_ancestor_check`) checks only `%ProgramData%` and
  the volume root. The owner was not verified either way.
- Fix: before the run, have the staged entry script read back the owner of every extracted file and folder (or set
  `O:BA` on them), and record it in the result JSON. This belongs to the PowerShell area. It is listed here because
  the check that would fail is in `secdesc.rs`.

#### R1-F05 The `%ProgramData%` exception applies to every vendor ancestor check (Info)

- Location: `crates/perfy-win/src/vendor.rs:513-531` (`check_folder` uses `folder_place` for every ancestor of every
  `HeldFile`); `secdesc.rs:333-339`.
- Scope: the exception is not limited to the staged modules folder. It applies whenever an ancestor is
  `<Windows drive>:\ProgramData`, for:
  - the Ryzen Master SDK DLLs;
  - PawnIOLib;
  - the driver images;
  - PresentMon in the collector;
  - ADLX in the agent.
- The exception is narrow:
  - SID S-1-5-32-545 only;
  - mask exactly 0x116 (no DELETE, no delete-child, no WRITE_DAC);
  - flags exactly CONTAINER_INHERIT (an inherited copy is refused);
  - `%ProgramData%` itself only, and the folder's final path must equal it.
- Effect: a user can create entries in `%ProgramData%` but cannot rename or delete a protected child folder, and
  every lower ancestor keeps the full rule.
- Conclusion: this matches DEC-107 D2 as worded ("the ancestor ACL check"). No change is needed. The threat model
  (TM-57 or the vendor-loader row) can state the scope.

### SG4/SG5 fixes verified (this area)

| Finding | Closed | Evidence |
|---|---|---|
| SG4-F06 | yes | `etw.rs:131`: `stop_session` refuses any name outside `session_allowed` before `ControlTraceW`. Allowed names: `Perfy_PM`, `Perfy_PM_<1-10 digits>`, and `perfy-test-` followed by letters, digits or dashes, up to 64 characters. `session_exists` only queries. Test: `a_foreign_session_name_is_never_stopped` |
| SG4-F16 (perfy-win part) | yes | `helper.rs` `Job::limits` reads back `JobObjectExtendedLimitInformation` and `JobObjectCpuRateControlInformation`. Used by `perfy-collect/tests/frametiming_child.rs:428`. `JOB_LIMIT_FLAGS` and `JOB_CPU_CONTROL` are shared with `Job::new` |
| SG4-F15 | not in this diff | Scheduled for SG6 (SG4 report §5); the pipe inheritance in `helper.rs` is unchanged |
| SG5-F01 | yes | `secdesc.rs:333-339`: exact-entry exception. `vendor.rs:520`: `folder_place` uses `GetSystemWindowsDirectoryW`, not the environment. Tests in `secdesc.rs` refuse other masks, flags, SIDs and owners; the `os_` test in `pawnio_helper_tests.rs` reads the real `%ProgramData%` descriptor. Residual: R1-F04 |
| SG5-F03 (code texts) | partly | The `pawnio_calls.rs` table and the `pawnio_helper.rs` header match DEC-107; `pawnio_calls.rs:26` is still stale (R1-F03) |
| SG5-F04 | yes | `pawnio_helper.rs:190`: the budget is reserved per sequence (`SLOT_CALLS` 8, `EC_READ_CALLS` 20, CPU 9, DIMM 18, each equal to the calls the sequence makes). `:340`: once the slot is selected, the exit key is sent on every path. `:387`: once the page register reads free, it is freed again on every path. `restore` (`:230`) accepts only `ConfigKey(_, Exit)` and `EcPage(_, Free)`, outside the budget. The fuse can now trip only between sequences |
| SG5-F05 (helper part) | yes | `pawnio_helper.rs:456`: a floating image is not decoded; the cycle counts as an error and the chip is detected again. The decoder (`perfy_model`) is outside this area |
| SG5-F07 | yes | `hid.rs:170` opens with `GENERIC_READ` only. `hid.rs` has no write, output report, feature report or `DeviceIoControl`, and the cooler module's `Query` is removed. The scan test (`cooler.rs:348`) covers every agent module (it fails when a new module is not listed) and `hid.rs`. It cuts each file at the first `#[cfg(test)]`, which is the test module in every scanned file (checked) |
| SG5-F13 | yes | `host.rs:347` `watch_lines`: the end of input sends `Quit` only when there is no `--duration-s` (`:428`). A disconnected channel sleeps 100 ms per loop, so there is no busy loop. Test: `the_end_of_input_quits_only_an_unbounded_run` |
| SG5-F15 | yes | `settings.rs:89`, `:103`: `PawnioDir` and `RmsdkDir` must equal `pins::PAWNIO_DIR` and `RMSDK_DIR` (ASCII case-insensitive; a trailing backslash is refused). A `pins.rs` test keeps them equal to `setup::plan` |
| SG5-F16 | yes | `pawnio_helper.rs:553`: `detect_dimms` propagates a fatal error |
| SG5-F17 | yes | `pawnio_helper.rs:655`: a cycle that read nothing because the page register stayed selected is `Contended` |
| SG5-F19 (broker part) | yes | `pawnio_helper_tests.rs` `without_test_items` balances braces. Test: `the_source_scan_drops_whole_test_items` |
| SG5-F06 | not in this diff | DEC-107 D3 B is scheduled for the end of M9; `rmsdk_helper.rs` is unchanged |
| SG5-F08, F09, F14 | outside this area or scheduled | Collector and installer |

No regression from these fixes was found in this area:
- the restoring calls cannot be used for any other call;
- the budget refund cannot exceed what was reserved (`saturating_sub` of the unused count only);
- `Broker::start` failures after the first supervisor started are cleaned up by `Drop for Supervisor`;
- the newly published `Starting` details are printable ASCII and write no event.

## 3. R2 collector/collect security diff review (6d41ef5..2324476)

Summary: the service-side changes in `perfy-collector` and `perfy-collect` hold up. The frame-target binding to (PID, CreateTime, session), the per-start and per-take checks, the ETW session rules, the refusal hold, the `[vendors] presentmon` reload, the run-root rule and the broker time bound match their findings' fixes. No Critical or Major issue was found.
Findings: 0 Critical, 0 Major, 2 Minor, 3 Info. SG4-F07 is only partly closed (R2-F01). The rest are robustness and test-strength items.

Status: complete, 2026-10-06. Scale: report-style.md section 6 (Critical, Major, Minor, Info). Method: read `git diff 6d41ef5 2324476 -- crates/perfy-collector crates/perfy-collect`, the surrounding code at `2324476`, and the tests named below only to check claims. Nothing was built or run.

### Findings

#### R2-F01 SG4-F07 partly closed: gone targets and the refusal counters do not reach the service's log or Diagnostics (Minor)

- Location: `crates/perfy-collect/src/frametiming/supervisor.rs:152-158` (`mark_gone`: counts, no `Note`); `crates/perfy-collector/src/host.rs:580-601` (counters only in the status line); `crates/perfy-collector/src/service.rs:261` (the service host writes its status line to `std::io::sink()`).
- Scenario: a tampered agent, or PID reuse, makes the capture find targets gone. The service sees `Totals::targets_gone` and the `foreground_refused` / `targets_refused` counters only in the status line, and the service discards that line. A gone target produces no log line. The analytics counters are logged at the first refusal, then every `DROP_LOG_EVERY`th, and at stop. Neither counter is in the IPC `Diagnostics` reply, which SG4-F07's fix asked for. A gate run therefore cannot see from the service log how often targets were found gone.
- Fix: push a `Note` from `mark_gone` (the first one, then sampled), and add the four counters (`targets_gone`, `unconfirmed`, `foreground_refused`, `targets_refused`) to the Diagnostics reply or to a periodic log line.

#### R2-F02 `migrate` does not keep the installed service out (Minor)

- Location: `crates/perfy-collector/src/migrate_cmd.rs:38` (`capture::lock`); `crates/perfy-collector/src/host.rs:148-152` (only the console host takes `perfy.lock`); `crates/perfy-store/src/migrate.rs:315-358` (each batch is read outside its `BEGIN IMMEDIATE` transaction).
- Scenario: an administrator runs `perfy-collector migrate --data-dir C:\ProgramData\Perfy\data` while the `Perfy` service runs. The lock file does not exist for the service, so the command proceeds. It rewrites rows that the service writer may change or delete in between, and it creates an administrator-owned `perfy.lock` in the service's data folder. The module documentation ("the installed service must be stopped first") is the only control.
- Fix: refuse when the `Perfy` service is running and the data directory is the service's (`scm::query_service` plus a comparison with the service layout), or make the service hold `perfy.lock` too. Read each batch inside its write transaction.

#### R2-F03 A run root's CreateTime is not checked; the run opens before the event is queued (Info)

- Location: `crates/perfy-collector/src/ipc/handlers.rs:191-226`.
- Observation: only `root.pid == client_pid` is enforced. `root.create_time` is the client's own value. Online this has no effect, because a root whose (PID, CreateTime) is not in the snapshot is dropped at the next tick (`runs::retain`). The stored `Mark` event, however, keeps an unverified CreateTime next to a PID that was verified. `runs::open` runs before `try_event`, so a full store queue answers `Unavailable` while the run is already open. Bogus roots can also evict other callers' open roots from the 64-entry table, but only when the table is full. The rate limit of 10 marks per minute per SID bounds this.
- Fix: compare `root.create_time` with the caller's CreateTime in a class-5 snapshot (no process is opened), and open the run only after the event is queued.

#### R2-F04 The SG4-F16 test compares the job with the constants that build it (Info)

- Location: `crates/perfy-collect/tests/frametiming_child.rs:432-435`; `crates/perfy-win/src/helper.rs:209-215`.
- Observation: the test checks that the kernel holds `JOB_LIMIT_FLAGS` and `JOB_CPU_CONTROL`. These are the same constants that `Job::new` uses. If a flag such as `KILL_ON_JOB_CLOSE` were dropped from the constant, the test would still pass. The memory limit (256 MiB) and the rate (100) are literals and are covered.
- Fix: assert the four `JOB_OBJECT_LIMIT_*` flags and the two CPU-control flags by name or value in the test.

#### R2-F05 A configuration reload can block the sink thread (Info)

- Location: `crates/perfy-collector/src/analytics.rs:554` (`self.tx.send(Msg::Config(..))`, blocking).
- Observation: the sink otherwise drops a second when the analytics queue is full. On a reload it waits for room. If the analytics worker is waiting on the writer's queue (a slow disk), sampling stalls until the worker takes one message. Only an administrator's edit of `config.toml` triggers this, so no client or agent can drive it.
- Fix: `try_send`, and keep the pending configuration to retry from the next second.

### Checked without a finding

- SG4-F02 binding: `check::check_seen` requires the same CreateTime, the target's (non-zero) session and no session-system image. `step` runs it on a fresh snapshot right before `launch`. `take` runs it after the rows were read and drops them otherwise. `set_target` refuses the last gone key. The sink forgets the target at once on reuse or gone. The console `--frame-target` refuses session 0 and system images. Tests exist: `a_reused_pid_of_session_0_is_never_launched`, `a_reused_pid_while_running_stops_the_child_and_drops_its_rows`, `a_reused_pid_of_session_0_or_another_session_drops_the_target_at_once`.
- Lock order: `take` never holds `inner` while it holds `check`, and `step` does not either. No deadlock was found.
- Resource bounds the agent or a client can drive: notes are bounded per child start and per 60 s summary; `runs` is at most 64 roots and `MAX_DEPTH` 64; `boards` holds one per group; cooler values are filtered by range and at most two messages per second; marks are rate-limited per SID (10/min, 1000/day); log keys are rate-limited by `Logger`.
- Agent refusal log (`agent_session.rs`): `build_id` is 1-64 printable ASCII (wire), and the logger sanitizes and rate-limits it.
- `diagnostics`: a CLI command only. It opens a read-only `StoreView` of the data directory given to it, and no pipe handler reaches it.
- No new process creation in non-test code of either crate (`Command::new` occurs only in test modules). SG4-F15 is unchanged.

### SG4/SG5 fixes verified

| Finding | Closed | Evidence |
|---|---|---|
| SG4-F02 | yes | `check.rs:65-133`; `supervisor.rs:280-318` (rows only after a passing check), `:449-460` (check before each launch); `analytics.rs:591-603` (forget on reuse or gone); `targeting.rs` `forget`; tests listed above. PresentMon still filters by bare PID until the next check (at most about 1 s while rows flow, at most 5 s debounce without rows); rows from that window are dropped, not stored. |
| SG4-F03 (test part) | yes | `analytics_tests.rs` checks all six `SESSION_SYSTEM_IMAGES` as foreground and as frame target, in mixed case, with an `assert_eq!` on the count |
| SG4-F05 | yes | `FrameTiming::start` stops the launcher's session once and records a `Note`; `service.rs` and `main.rs` log the notes. Removing FrameTiming still leaves a stale session until reboot (the optional part, not done) |
| SG4-F06 (collector part) | yes | `FrameTiming::start` refuses a launcher session outside `session_allowed` (`supervisor.rs:204-209`); the rule moved to `perfy_win::etw` (other reviewer) |
| SG4-F07 | partly | First and sampled target-refusal logs (`analytics.rs:606-640`), failed session stops counted and logged (`supervisor.rs:633-641`), counters in the stop line. Gaps in R2-F01 |
| SG4-F13 | yes | `frames_on` switch set at start and on reload (`host.rs`); the sink resets `Targeting` and calls `set_target(None)` each second while it is off |
| SG4-F14 (process_gpu) | yes | Mutation campaign of 10^5 cases by default and 10^6 in the slow tier, with kept and skipped guards (`process_gpu.rs` tests) |
| SG4-F16 | yes, weak | `Job::limits` read back in `frametiming_child.rs`; see R2-F04 |
| SG4-F17 | yes | `refused_until` is separate from `hold_until`, and a target change clears only the latter (`supervisor.rs:410-447`, `:493-495`) |
| SG4-F24 (reduce part) | yes | `reduce.rs:125-127` caps `fps` at `MAX_FRAME_FPS`, test `the_fps_is_bounded`; the p99 filter is in `perfy-analyze` (other reviewer) |
| SG4-C4 (collector part) | yes | Job limits logged at each start (`supervisor.rs:522-540`); one `frame.fps` summary after 60 s per target (`provider.rs` `wrote_fps`); PID and session only, no image name |
| SG4-F15 | not in this diff | No guard added; no new process creation either (see above) |
| SG4-F26 | not in this diff | Info in SG4; unchanged |
| SG5-F08 | not in this diff | `doctor.rs` still does not detect an elevated token; the exposure line reads "EXPOSED" when run elevated |
| SG5-F09 | yes | `broker_client.rs` `Stream::accept(.., not_after)` refuses rmsdk and board samples more than `MAX_QPC_AHEAD` (1 s) ahead, with `not_after` from `qpc_now()` per record |

## 4. R3 Decoders and analytics: security diff review 6d41ef5..2324476

Summary: no Critical or Major issue in perfy-wire, perfy-store, perfy-model, perfy-analyze and perfy-replay. Every decoder in scope caps its counts before allocation and checks versions, and no input can reach a panic. The SG4/SG5 fixes in this area close their findings; one Minor residual of SG5-F05 and six Info items remain.
Status: final, 2026-10-06. Range `git diff 6d41ef5 2324476` limited to the five crates; read-only review, no build or test run. Severity scale: report-style.md section 6 (Critical, Major, Minor, Info). Line numbers are at 2324476.

### Scope covered

- perfy-wire: agent protocol 2 (`ForegroundProcess`, `CoolerSample`, `CoolerStatus`, duplicate-metric check), broker protocol 2 (`Source::Pawnio`, `decode_board`: group, flags, reserved bytes, mask against capacity, absent values zero, range check), UI `Mark` codes 3 and 4 with `RunRoot`.
- perfy-store: stage blob v3 (`decode_stage_ticks` with version-gated presence bits, foreground), process blob v2 (`decode_proc_block`: GPU validity and columns, `in_run` column 0 or 1, foreground column), session summary v2 (`decode_summary` means), event `Mark` bit 3 (root), `migrate` (version checks, SQL, rewrite), `db::probe`, `StoreView` snapshot (BC-99), writer foreground mapping.
- perfy-model: `board` decoders (NCT6687, Zen thermal, SPD5118, AIO cooler), `[analytics]` parsing and `fold_name`, `ProcessTick::bound` foreground, `MAX_FRAME_FPS`.
- perfy-analyze: mapper (agent session facts, GPU values, foreground, per-process GPU with `ANY_ADAPTER`, `in_run` label, SG4-F24 filters), workload rules (`never`, map overrides, PresentMon target), session means and rule severity.
- perfy-replay: trace v3-v6 (`decode_gpu`, session, `in_run`, foreground; `check_rows`).

Checked and found sound (no finding):

- All new counts are capped before allocation (`MAX_ROWS`, `MAX_BLOCK_TICKS`, `MAX_LIST`, `MAX_COOLER_VALUES`, `MAX_APPS`); column lengths are verified (`get_column`).
- Shifts in `decode_board` stay below 32 bits (capacity at most 16, `BOARD_VALUES` 24); all 128 record bytes are covered by checks.
- Unknown presence bits are refused per stage version; the foreground of a stage tick, a process block and a trace record must name one of its rows (`valid_tick`, `check_rows`).
- Float values are refused when not finite or out of range (`BoardGroup::accepts`, `CoolerMetric::in_range` in the collector, `is_gpu_use`).
- Migration SQL is built only from compile-time table and column names; values are bound parameters. A blob newer than the build fails to decode and stops the migration before any write of its batch. `migrate` is a manual command (`perfy-collector migrate`), not run by the installer.
- The UI mark root must equal the pipe client's PID (collector `ipc/handlers.rs:197`, read only to judge the trust boundary), so a reader can tag only its own `perfy run` tree BUILD.
- `ANY_ADAPTER` (`usize::MAX`) is never used as an index: it is only compared (`gpu_on`) or mapped to the dGPU (MEDIA rule).
- The stored foreground is resolved against the second's rows (`mapper.rs` `with`, `stored_second`), and `ProcessTick::bound` clears a foreground whose row was dropped; the writer maps it to an instance id only on an exact (PID, CreateTime) match.

### Findings

#### R3-F01 A Super I/O image that floats part-way through a cycle still decodes 0xFF bytes to plausible values (Minor)

- Location: `crates/perfy-model/src/board.rs:207-250` (`is_floating`, `decode`); caller `crates/perfy-broker/src/broker/pawnio_helper.rs:441-459` (read only to establish the scenario).
- Finding: the SG5-F05 fix refuses an image only when every byte read is 0xFF. If the monitor's I/O range stops answering during a cycle (the SG5-F05 scenarios: an EC hang, a decode lost at resume), the page register reads 0xFF ("free"), so `ec_read` keeps returning 0xFF data for the remaining registers. The image then mixes valid bytes (lower registers: temperatures) with 0xFF bytes (higher registers), `is_floating` is false, and `decode` turns the 0xFF pairs into values that pass the range checks: temperature -0.5 °C, voltage 4.095 V (factor 1) or 8.19 V (factor 2), duty 1.0. Fan speeds (65 535 rpm) and the x5 and x12 inputs (20.5 V, 49 V) are refused by range.
- Scenario: the EC stops answering after the temperature registers of one cycle; that cycle stores up to 10 voltage inputs and 8 duties as valid wrong values. The next cycle is fully floating and triggers detection again, so the effect lasts one cycle per event.
- Fix: in `decode`, treat an input whose raw bytes are all 0xFF as absent (temperature pair 0xFF 0xFF, voltage pair 0xFF 0xFx), in addition to the whole-image rule. A duty of 0xFF stays ambiguous, so also drop the duties of a cycle in which any multi-byte input read all ones. Add a decoder test with an image that turns to 0xFF from register 0x120 on.
- Bug class: plausible-looking sentinel values (the SG5-F05 class).

#### R3-F02 The mapper's fallback frame rate `1 / p50` is not bounded by `MAX_FRAME_FPS` (Info)

- Location: `crates/perfy-analyze/src/mapper.rs:1302-1305`.
- Observation: SG4-F24 bounds the stored `frame.fps`, and the mapper drops a stored rate outside 0 to `MAX_FRAME_FPS`. It then falls back to `1.0 / p50` without the same bound. `frame.time.p50` has a resolution of 1e-5 s and only a `> 0` filter, so the fallback can reach 100 000 fps. The fallback is used only when the stored rate is missing or out of range, which needs rows written before the fix or crafted PresentMon output (the executable is hash-pinned).
- Fix: apply the same bound to the fallback (`.filter(|f| *f <= MAX_FRAME_FPS)` or `min`).

#### R3-F03 The GameMode rule still labels GAME and ignores `never`; it is unreachable from stored or live data (Info)

- Location: `crates/perfy-analyze/src/workload.rs:352-353`.
- Observation: `tag` still treats `session.game_mode == Some(true)` as `WorkloadRule::GameMode`. Its members are the foreground's tree even when the foreground is mapped `never`, which contradicts the module rule that a `never` process counts for no rule. In the analytics path, the mapper (`mapper.rs:1277-1286`) is the only producer of `SessionSignals::game_mode`. It yields only `Some(false)` or `None` (DEC-100 item 8), so the branch cannot fire today. If a later producer of `Some(true)` is added, the SG4-F04 class would come back through the label instead of through the target.
- Fix: remove the branch, or require `effective_mapping(fg)` to be `None` or GAME, with a test.

#### R3-F04 Mutation campaigns skip the intermediate versions; some version comments are stale (Info)

- Location: `crates/perfy-store/src/stage.rs:618, 639`; `crates/perfy-store/src/procs.rs:1016, 1037`; `crates/perfy-replay/src/trace.rs:835`.
- Observation: the SG4-F14 campaigns seal mutated payloads only as the current version or the oldest ones. Stage blobs are sealed as versions 3, 0 and 1 (never 2), process blobs as versions 2 and 0 (never 1). The current version also exercises the code paths of the skipped versions, so only coverage is affected. Some comments are stale: `stage_pool` says "format version 2" (it is 3), `block_pool` says "version 1 process blobs" (they are 2), and `TraceReader::version` says "1 to 5" (it is 1 to 6).
- Fix: draw the version uniformly from `ACCEPTED_VERSIONS` and `BLOCK_VERSIONS`; correct the comments.

#### R3-F05 Stored frame rows still join their process by PID only (Info)

- Location: `crates/perfy-analyze/src/mapper.rs:1351-1361`.
- Observation: this is the analytics part of the SG4-F02 location list, and it has not changed. The stored `frame.pid` maps to the instance with that PID that was created last among the second's rows. After the collector part of SG4-F02 (d3eae27, outside this area), the capture is bound to (PID, CreateTime) and session. The residual case is a second in which the target exited and a new process reused its PID: that second's frames are attributed to the new instance.
- Fix: store the target's CreateTime with the frame data, before the format freeze; otherwise record this as a residual.

#### R3-F06 A `StoreView` holds one read transaction for its whole life (Info)

- Location: `crates/perfy-store/src/view.rs:101-113` (BC-99 fix).
- Observation: the fix is correct for consistency, but an open view pins the WAL: no checkpoint can pass it, so the WAL grows while the view lives. The current service users open a view per request (`perfy-collector/src/ipc/handlers.rs:236`, `advice_wire.rs:249`) and drop it at the end, so the WAL stays pinned only for one query. A pool job that outlives its timeout keeps the snapshot until it finishes. No unbounded case found.
- Fix: none needed now. Keep the per-request pattern; a long-lived cached view in the service would make this a disk-growth issue.

#### R3-F07 `decode_summary` does not bound the stored shares; the consumers clamp them (Info)

- Location: `crates/perfy-store/src/labels.rs:251-264` (peaks, existing before this range; means, new).
- Observation: a version 2 summary decodes any varint, so a mean S̃ can be above 1, and so can a peak, as before. `SessionRow::valid` is checked at write, not at decode, and `migrate::reencode` rewrites such a blob unchanged. The readers clamp (`workload_rules.rs` `severity`: `m.clamp(0.0, 1.0)`), so no wrong result follows.
- Fix (optional): refuse a mean or peak above 1 in `decode_summary`, consistent with `share_ok`.

### SG4/SG5 fixes verified

| Finding | Closed | Evidence |
|---|---|---|
| SG4-F01 instance id `i64::MIN` panic | yes | `procs.rs:178` checks `r.instance < 1` before any arithmetic; the `instance - 1` term is gone. Both decoders reach `valid_tick` (end of `decode_proc_block`; `stage::validate`). The regression tests `an_instance_id_of_i64_min_is_refused_without_a_panic` in `procs.rs` and `stage.rs` cover the block decoder (ids MIN, -1, 0) and the stage section (zigzag delta `u64::MAX`). Class search: no other subtraction on a decoded value in the new decoders (`board.rs` uses `checked_add`; `decode_board` uses `saturating_*`). |
| SG4-F02 PID-only join (analytics part) | partly: the analytics part is unchanged; the collector part was not judged here | The collector part is in d3eae27 (another reviewer's area). The mapper still joins by PID (R3-F05, Info). |
| SG4-F04 Game Mode names a target | yes | `presentmon_target` (`workload.rs:538`) no longer reads `game_mode`, and a `never` mapping returns `None` first. Test: `game_mode_alone_names_no_target`. The label path has an unreachable residual: R3-F03. |
| SG4-F14 10^6-case campaigns | yes for the stage and process blobs | `slow_mutated_blobs_never_panic_in_a_million_cases` in `stage.rs` and `procs.rs`: 1 000 000 cases that mutate encoder output with extreme varints (including `u64::MAX`), with guards on accepted and refused counts. Engine names are in perfy-collect (not judged here). Version coverage gap: R3-F04. |
| SG4-F18 ASCII-only case folding | yes | `perfy_model::config::fold_name` (simple one-to-one case mapping) is used by both the duplicate check (`app_stem`) and the match (`inventory.rs` `names`, `mapping`). The map's only consumer is `ClassifierConfig::mapping` (filled at collector `analytics.rs:119`). Tests: `app_map_folds_case_beyond_ascii`, `names_fold_case_beyond_ascii`, `an_app_listed_twice_is_rejected_case_insensitively`. |
| SG4-F24 unbounded fps, negative p99 | yes, with an Info residual | `MAX_FRAME_FPS` (`metrics.rs:457`). The mapper filters the stored fps to 0..=MAX and the p99 with `ms()` (`>= 0`) at `mapper.rs:1302-1307`. The fallback `1/p50` is not bounded: R3-F02. |
| SG4-F25 image-name wire cap | unchanged (Info, no action required) | `MAX_IMAGE_NAME` is still 260 (`agent.rs:46`); fails closed. |
| SG5-F05 all-0xFF Super I/O image | yes for a fully floating image | `nct6687::is_floating` and the early return in `decode` (`board.rs:207-232`); the helper returns `Floating` and detects the chip again (`pawnio_helper.rs:456`). `spd5118::temperature` refuses `0xFFFF`. A partly floating image is still decoded: R3-F01 (Minor). |
| SG5-F07 / SG5-F21 AIO cooler encoder | yes (model part) | `board.rs` has no output-report encoder; `board_tests.rs:276` checks that `Query`, `fn report(` and a zeroed report buffer are absent from the module. The HID write path is outside this area. |
| SG5-F27 agent protocol history | yes (Info) | `agent::PROTO_VERSION` is 2 at 2324476 and covers both the cooler messages and the new `Foreground` layout. 0.1.113 (6d41ef5) speaks version 1, so the `Hello` refuses a mixed pair. The broker's `PROTO_VERSION` is 2 as well. |

Accepted residuals, not re-reported: TM-81 (the foreground is chosen by user-level code of the console session), SG4-F25, SG4-F26.

## 5. R4 security diff review: installer, admin scripts, msi_lint (6d41ef5..2324476)

Summary: no change in this area lets a non-administrator reach admin or SYSTEM. The elevated scripts keep to the AGENTS.md §6 rules (module autoloading off, only System32 binaries and staged executables run, nothing written outside the staging folder). The MSI and msi-lint changes are consistent. One Major defect: the new SG4 C4 evidence code reads the collector's open log file in a way that always fails with a sharing violation, so the staged upgrade step exits 1 before it records the C4 evidence. The rest are Minor and Info items.
Status: review of commit 2324476 against 6d41ef5, 2026-10-06. Read-only: the only code run was a throwaway sharing-mode reproduction in `<scratchpad>` (non-elevated). Severity scale: docs/dev/report-style.md §6 (Critical, Major, Minor, Info).

Scope: `scripts/admin` (PerfyAdmin.psm1, steps msi-install, msi-upgrade, msi-upgrade-pawnio, m9-pawnio-batch, tests read only to check claims), `installer` (perfy.wxs, expected/tables.txt), `crates/perfy-broker/src/msi_lint` (main.rs, rules.rs). The Rust code in other areas was opened only where a script relies on its output format.

### Findings

#### R4-F01 The C4 evidence reads the collector's live log with a share mode that the open log refuses (Major)

- Location: `scripts/admin/PerfyAdmin.psm1:4615` (`[System.IO.File]::ReadAllLines` in `Get-PerfyCollectorLogLine`), called at `:4741` and `:4746` from `Invoke-PerfyFrameTimingEvidence`.
- Scenario: the user runs `msi-upgrade.ps1` over 0.1.113 with FrameTiming installed. After the upgrade the new collector service keeps today's `C:\ProgramData\Perfy\logs\perfy-collector-<day>-<nn>.log` open. It opens the file with `FILE_APPEND_DATA` and share mode `FILE_SHARE_READ` (`perfy-win/src/outfile.rs:207-208`, `perfy-model/src/log.rs:471-480`, where the handle is kept in `current`). The file passes the `LastWriteTimeUtc >= since - 1 min` filter because it was written after `$since`. `File.ReadAllLines` opens with `FileShare.Read` only. Windows refuses that open while another handle has write (append) access. An IOException is thrown before `Stop-Service` (line 4748). `Invoke-PerfyMsiUpgradeStep` propagates it, and `msi-upgrade.ps1` records `exception` and exits 1. The `frame-timing` step is never added, so none of the C4 items (ETW names after the stop, no PresentMon after the stop, the 559 members, the restart) are recorded. Gate condition C4 cannot be met, and the staged run is used up.
- Evidence: reproduced in both `pwsh` and `powershell.exe` in `<scratchpad>`, non-elevated. A file was held with `CreateFileW(FILE_APPEND_DATA|FILE_READ_ATTRIBUTES|SYNCHRONIZE, FILE_SHARE_READ)`, and `ReadAllLines` failed with "The process cannot access the file ... because it is being used by another process". After the handle was closed, the same call returned the line. The test `MsiUpgrade.Tests.ps1:521` reads files that nothing holds open, so it does not catch this.
- Fix: open each file with `New-Object System.IO.FileStream($path, 'Open', 'Read', ([System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete))` and read it through a StreamReader. Delete sharing lets the collector rotate or prune the file during the read. Catch an IOException per file and record it as a problem. Add a regression test that holds the file open with a `FileStream` opened for `Append` with `FileShare.Read` while `Get-PerfyCollectorLogLine` reads it. Bug class: a read of a file that a live process holds open. Search the other evidence readers too. `ReadAllText($log)` and `ReadAllText($output)` read files whose writers have exited, so they are safe today.

#### R4-F02 An exception between the service stop and restart leaves Perfy stopped (Minor)

- Location: `PerfyAdmin.psm1:4748-4759`.
- Scenario: after `Stop-Service -Name 'Perfy'`, any of `Get-PerfyEtwSessionName` (CIM, `-ErrorAction Stop`), `Get-PerfyPresentMonProcess` or `Get-PerfyGroupMemberSid` throws, for example because the WMI service is busy. `Start-Service` is then never reached. The collector stays stopped until the next boot or a manual start, and the result shows only `exception`.
- Fix: wrap the code from the stop to the last read in `try { ... } finally { Start-Service ... }`, and record the restart state in `finally`.

#### R4-F03 `-RemoveFrameTiming` in a major upgrade takes the SG4-F08 path, and nothing refuses it before msiexec (Minor)

- Location: `steps/msi-upgrade.ps1`, `steps/msi-upgrade-pawnio.ps1`, `steps/msi-install.ps1` (new switches); `PerfyAdmin.psm1:3993` (`Resolve-PerfyFrameTimingFeature`). `Get-PerfyFeatureDropProblem` still covers Broker only.
- Scenario: the administrator stages `msi-upgrade.ps1 -RemoveFrameTiming` over a product with FrameTiming. ADDLOCAL omits FrameTiming. SG4-F08 (still open) means neither FrameTimingOn nor FrameTimingOff runs, so `NT SERVICE\Perfy` stays in S-1-5-32-559 without the feature. The post-check `machine-state` reports this only after the upgrade is committed. SG4-F08 rated its impact Minor because "the staged steps ... always name FrameTiming". That statement no longer holds.
- Fix: until SG4-F08 is fixed, refuse `-RemoveFrameTiming` when FrameTiming is installed, extending `Get-PerfyFeatureDropProblem` to FrameTiming as SG4-F08 proposes. Alternatively, run the removal only through a `PERFY_RECONFIGURE=1` feature-change step.

#### R4-F04 The install step does not stop on an unreadable feature state (Minor)

- Location: `steps/msi-install.ps1:34`; `PerfyAdmin.psm1:4041`. Compare the upgrade step's guard at `:4809`.
- Scenario: a Perfy product is installed, but `Get-PerfyInstalledFeature` reports no feature (`FeatureState` is not 3 for Core, for example on a damaged registration). `Resolve-PerfyFrameTimingFeature` treats an empty list as "a machine without Perfy" and adds FrameTiming. An administrator's opt-out is then reversed without notice. This is the case SG4-F10 describes, now reachable on the install path only.
- Fix: apply the upgrade's rule in the install step and in `Invoke-PerfyMsiInstallStep`. When `Get-PerfyRelatedProduct` returns a product and Core is not reported, require `-AddFrameTiming` or `-RemoveFrameTiming`.

#### R4-F05 The job-limit and frame-rate evidence is not tied to the observed child or the new build (Minor)

- Location: `PerfyAdmin.psm1:4666` (any job line containing the limits), `:4741`, `:4746` (`-Since $Since`, where `$since` is taken before msiexec).
- Scenario: the 0.1.113 collector already has the capture path (SG4-F19). If a 3D app is in front while msiexec runs, the old collector can log "PresentMon child PID ... job limits ..." or "frame.fps written ..." between `$since` and its stop. Those lines satisfy the checks even if the new collector logs neither. The C4 record would then attribute the old build's evidence to the new one.
- Fix: keep only lines written after the new service's start time. Require the job line `PresentMon child PID <child.id> started` for the observed `child.id`, and an fps line for the PID in the child's `--process_id`.

#### R4-F06 The full list of ETW session names is written to the result JSON (Minor)

- Location: `PerfyAdmin.psm1:4836` (`etwBefore`), `:4727` (`etwDuring`), `:4756` (`etwAfter`); `Get-PerfyEtwSessionName` returns every session.
- Scenario: three complete lists of the machine's trace sessions (other vendors' tools, Defender, and possibly GUID-named sessions) go into `results\*.json`, which the reader reads. AGENTS.md §10 says to filter listings to the target and "never dump a full list ... into ... a file". C4 needs only the presence of `Perfy_PM` and `RSXTraceSession` and whether the other names changed.
- Fix: record the presence of `Perfy_PM` and `RSXTraceSession` at each point, plus the added and removed names between "before" and "after" (as `Compare-PerfyServiceDigest` does for services). Do not record the lists themselves.

#### R4-F07 A process that exits by itself during the cleanup counts as "left", which turns a completed run into a failure (Minor)

- Location: `PerfyAdmin.psm1:2092` (`Stop-PerfyStagedProcess`: `GetProcessById` fails, and the ID is still added to `$ended`). `Wait-PerfyTaskRun` now runs `-Kill` after every finished run.
- Scenario: the run ends normally. When the cleanup's CIM query runs, a helper or the console broker is still listed because it is exiting, and it is gone by `GetProcessById`. The ID is reported as ended, so the state becomes `finished with processes left`. `Test-PerfyStagedTaskRecord` then fails `pawnio-task` and `Get-PerfyTaskStopReason` stops the batch. This fails safe, but it can use up the one staged batch of the sub-milestone. *(Unverified that the window is reachable in practice.)*
- Fix: count a vanished process as "left" only when it was reached through a wrapper whose tree this call ended. Otherwise skip it, as the PID-reuse branch already does.

#### R4-F08 New seams are not refused when elevated (Info)

- Location: `Invoke-PerfyMsiUpgradeStep -InstalledFeatures` (`:4801`), `Invoke-PerfyMsiInstallStep -InstalledFeatures`, `Get-PerfyBrokerPipeProblem -BrokerService`, `Get-PerfyCollectorLogLine -Folder` (`:4609`), `Get-PerfyPresentMonProcess -Name`, `Get-PerfyPawnioLibProblem -Folder/-Sha256`, `Get-PerfyPawnioPayloadProblem -Expected`, `Install-PerfyPawnioModuleFolder -Expected`.
- Scenario: none of them can be reached from the staged entry scripts, which STAGE.txt hashes. A future entry script that passes one of them would change what an elevated check judges, for example `-InstalledFeatures @('Core')` hiding an installed FrameTiming. `-BrokerService` on the upgrade step and `-TestSeam` on the batch are refused. Same class as SG5-F23.
- Fix: refuse each one when `Test-PerfyElevated` is true, as `-BrokerService` does at `:4807`.

#### R4-F09 `msi-upgrade-pawnio` passes with the PawnIO driver stopped (Info)

- Location: `steps/msi-upgrade-pawnio.ps1:35` (precondition: `PawnIOLib.dll` only); `PerfyAdmin.psm1:4899` and `Get-PerfyHelperRunningProblem` (no problem when the driver is not Running).
- Scenario: if the PawnIO driver is stopped, the step sets `PawnioDir`, records the driver state and passes `pawnio-helper-running`. Nothing proves that PawnIO works after the step that turns it on. The batch step checks this as a precondition (`Get-PerfyPawnioDriverProblem`).
- Fix: in `msi-upgrade-pawnio`, require the driver to be Running with the pinned image before msiexec (exit code 2), or fail `pawnio-helper-running` when the driver is not Running.

#### R4-F10 The devices line may never be printed under the console host's 100 ms poll (Info, unverified)

- Location: `PerfyAdmin.psm1:5738` (`pawnio-devices` requires the line); the line is printed by `perfy-broker/src/broker/host.rs:439-447`, outside this area.
- Scenario: the host prints a source's current status only when the status has changed at a 100 ms poll. If `Starting devices ...` is replaced by `Running` within one poll interval (the side-effect snapshot runs between the two), the line is never printed and `pawnio-devices` fails. *(Unverified: depends on how long the snapshot takes.)*
- Fix: have the host print every Starting detail as it is published, or have the step read the devices line from the broker's state event.

### SG4/SG5 fixes verified

| Finding | Closed | Evidence |
|---|---|---|
| SG4-F10 | partly | The installed FrameTiming state is kept: `Resolve-PerfyFrameTimingFeature` (`:3993`), the upgrade's unreadable-state guard (`:4809`), the switches in the three steps, tests at `MsiUpgrade.Tests.ps1:564-570` and `MsiStep.Tests.ps1:409-411`. Not done: the staged feature-change step with `PERFY_RECONFIGURE=1` and the 559 read-back. The install step has no unreadable-state guard (R4-F04). `-RemoveFrameTiming` reaches SG4-F08 (R4-F03). |
| SG4 C4 | no (as written) | The evidence code exists (`Invoke-PerfyFrameTimingEvidence`, `Get-PerfyFrameTimingProblem`, `msi-upgrade.ps1` header), but the log read fails while the collector runs (R4-F01). Evidence binding (R4-F05), restart on error (R4-F02) and the full ETW lists (R4-F06) also need work. |
| SG4-F27 (msi-lint `--pinned` tests) | yes | `msi_lint/main.rs` `pin_problem` and `unpacked_pins` are extracted unchanged in behaviour. The tests cover the argument form, the hash comparison (case-insensitive name) and a pin absent from the File table. |
| SG5-F02 | yes | The scheduler limit is `TimeoutSeconds+30+30+60`, above the step's wait and stop window (`Invoke-PerfyStagedTask`). `-Kill` runs after every wait, and a finished run with processes left is no longer `finished` (`Wait-PerfyTaskRun`), so `Test-PerfyStagedTaskRecord` fails it and `Get-PerfyTaskStopReason` stops the batch. `Stop-PerfyStagedProcess` ends the System32 cmd.exe wrapper's tree and the staged image's processes, with a PID-reuse check. Tests: `ProbeBatch.Tests.ps1:357, 388, 417, 470`. Residual false-failure race: R4-F07. |
| SG5-F10 | yes | The console regex is anchored with `\z` and allows only the budget suffix. `afterStart` lists every Unavailable or Disabled line after the verified start. The last state must be Running (`Get-PerfyPawnioRunningProblem`). The event path filters by source and requires the newest state to be Running (`Get-PerfyHelperRunningProblem`). Checked against `supervisor.rs:500-528, 961-1004` (state texts and the `note` budget suffix). |
| SG5-F11 | yes | The role comes from the command line (`Get-PerfyHelperRole`, `Get-PerfyBrokerHelper`). `PawnioHelper` requires `BlockDynamicCode` and the Win32k disable and no longer forbids the Win32k disable. With `-WithPawnio`, `pawnio-helper-running` requires the pawnio verified start while the PawnIO driver runs. Gap when the driver is stopped: R4-F09. |
| SG5-F12 | yes | `Get-PerfyPawnioPlausibilityProblem` requires SuperIoVoltage 0, 1, 2 and 8, CpuTemperature 0 and at least one DIMM, and judges the minimum and maximum. |
| SG5-F23 | partly | `-BrokerService` is refused when elevated (`:4807`). The seams listed in SG5-F23 and the new ones are not (R4-F08). |
| SG5-F20 (cmd.exe refusal text) | yes (in code) | The `Get-PerfyTaskDefinition` synopsis now states the full refusal set (`ConvertTo-PerfyCommandLine -Expanding`, the output-path pattern, `[&|<>^()!]`). Other documents were not checked (outside this area). |

### Checked without findings

- Elevated-script rules (AGENTS.md §6): the new steps `m9-pawnio-batch.ps1` and `msi-upgrade-pawnio.ps1` set `$global:PSModuleAutoLoadingPreference = 'None'`, import only the bundle's module, and run Assert-PerfyHost, Assert-PerfyStaging, the `<staging>\bundle` location check and Assert-PerfyBundle before writing anything. They run only System32 `cmd.exe` and `msiexec.exe` and the staged `perfy-broker.exe`. `Stop-Service` and `Start-Service` use the SCM. Microsoft modules are imported from `$PSHOME`. No git, cargo or user-writable path is executed or written. Under user-writable paths the steps only read: `C:\ProgramData\Perfy\logs` is read as data, and PawnIOLib.dll and the driver image are hashed.
- All `.ps1` and `.psm1` files under `scripts/admin` are ASCII-only (checked with grep).
- `Get-PerfyTaskDefinition -OutputFile`: the path pattern, the metacharacter refusal over the command line and the file, and the `/d /s /c` quoting add nothing but the redirection. `Invoke-PerfyStagedTask` requires a new file directly in `<staging>\results`.
- `Get-PerfyMsiexecArgument`: `PAWNIO_DIR` is passed only with Broker and only as the pinned folder. `Get-PerfyExpectedFile` refuses a lint record whose module hash differs from the script's pins. `Get-PerfyFileProblem` checks the pawnio subfolder one level deep, with the reparse-point refusal applied before descent.
- `Get-PerfyMutexState` opens the bus mutexes with READ_CONTROL only and never waits on them.
- perfy.wxs: the four PawnIO files are in their own components under `INSTALLFOLDER\pawnio` (inherited admin-only ACL), in the Broker feature only. `PAWNIO_DIR` appears only in `SetPerfyBrokerOn`'s CustomActionData. The msi-lint `rmsdk_property` rule now covers `PAWNIO_DIR`, with negative tests (Property row, another setter). `features`, `layout` and `tables.txt` pin the new rows. Directory `PAWNIOFOLDER` as a public property is an accepted residual (SG5-F26).

## 6. Dispositions

Track `crfix` fixed the Major finding, five Minor findings and R1-F03 and R3-F02; commits are named by their
subject prefix (`CR-<finding>`). The other Info findings are deferred with the reason given. Track `r4fix`
fixed R4-F02 to R4-F07 (admin scripts). R1-F01 (privileged code, the PawnIO helper), R2-F02 (service host) and
the elevated functions changed by R4-F02 to R4-F07 (listed in each commit message) need a diff review before
they run elevated or as a service (AGENTS.md section 6).

| Finding | Severity | Disposition |
|---|---|---|
| R4-F01 | Major | fixed in `CR-R4-F01`: `Read-PerfySharedText` (FileShare.ReadWrite and Delete) for the collector log, the msiexec log and the redirected broker output; BC-128 |
| R1-F01 | Minor | fixed in `CR-R1-F01`: each executor closes under its bus mutex (at most 10 waits, then closed and reported); BC-10. Not checked: whether the modules at tag 0.2.11 have an unload routine with I/O |
| R2-F01 | Minor | fixed in `CR-R2-F01`: gone targets are notes (first, then every tenth); the refusal counters are logged on change at most once a minute; no wire change, so the Diagnostics reply still lacks them; BC-129 |
| R2-F02 | Minor | fixed in `CR-R2-F02`: the service host holds `perfy.lock` too, so `migrate` refuses while it runs; reading each batch inside its transaction is not needed with the writers excluded; BC-131 |
| R3-F01 | Minor | fixed in `CR-R3-F01`: two-byte inputs that read all ones, and duties of 0xFF in such a cycle, are absent; BC-08 |
| R4-F02 | Minor | fixed in `CR-R4-F02`: `Invoke-PerfyServiceStopWindow` starts the service in `finally` and records `stopped`, `restartAttempted`, `restarted` and `restartError`; the evidence is in the result before the stop; BC-145 |
| R4-F03 | Minor | fixed in `CR-R4-F03`: `Get-PerfyFeatureDropProblem` refuses dropping an installed FrameTiming before msiexec, with no override, until SG4-F08 is fixed; BC-75 |
| R4-F04 | Minor | fixed in `CR-R4-F04`: `Get-PerfyFeatureReadProblem` in the install step's precondition, `Invoke-PerfyMsiInstallStep` and `Invoke-PerfyMsiUpgradeStep`; over an unreadable state only `-AddFrameTiming` is accepted; BC-146 |
| R4-F05 | Minor | fixed in `CR-R4-F05`: log lines count only after the new collector process's creation time, for the observed child PID and its `--process_id` target; the class search also bound the broker events to the new broker's start; BC-73 |
| R4-F06 | Minor | fixed in `CR-R4-F06`: presence of `Perfy_PM` and `RSXTraceSession` at each point and the names added or removed; the class search also replaced the 559 member list with the service's membership read by SID; BC-147 |
| R4-F07 | Minor | fixed in `CR-R4-F07`: a gone process counts as ended only when its listed parents lead to a tree this call ended (`Get-PerfyStagedProcessList`, `Stop-PerfyListedProcess`); BC-148 |
| R1-F03 | Info | fixed in `CR-R1-F03`: the two texts, and three AIO cooler encoder texts the class search found (TM-60, SG5-06, testing.md M9); BC-130 |
| R3-F02 | Info | fixed in `CR-R3-F02`: the fallback rate is used only up to `MAX_FRAME_FPS`; BC-17 |
| R1-F02 | Info | deferred: needs PID reuse while the PID stays in the foreground; a PresentMon start still fails closed on the (PID, CreateTime) check, so only analytics attribution is affected |
| R1-F04 | Info | deferred: the owner can only be read in the elevated session; the check fails closed (no unsafe load), so it belongs to the staged batch's preflight before the next PawnIO batch |
| R1-F05 | Info | deferred: no code change needed (matches DEC-107 D2); state the scope in the threat model at the next gate |
| R2-F03 | Info | deferred: no online effect (an unverified root is dropped at the next tick); bounded by the mark rate limit of 10 per minute per SID |
| R2-F04 | Info | deferred: test strength only; the memory and CPU-rate literals are covered and the constants are reviewed with `Job::new` |
| R2-F05 | Info | deferred: only an administrator's `config.toml` edit triggers the blocking send, and the stall ends when the worker takes one message |
| R3-F03 | Info | deferred: unreachable today (the only producer of `game_mode` yields `Some(false)` or `None`); to remove with the next `workload.rs` change |
| R3-F04 | Info | deferred: coverage and comment accuracy only; the current version exercises the skipped versions' code paths |
| R3-F05 | Info | deferred: needs a store format change (the target's CreateTime with the frame data), to decide before the format freeze |
| R3-F06 | Info | deferred: no unbounded case; views are per request |
| R3-F07 | Info | deferred: every consumer clamps the shares, so no wrong result follows |
| R4-F08 | Info | deferred: none of the seams is reachable from a staged entry script (hashed in STAGE.txt); same class as SG5-F23, to close together |
| R4-F09 | Info | deferred: the batch step checks the driver as a precondition; the upgrade step's gap affects only its evidence |
| R4-F10 | Info | deferred: unverified; depends on the duration of the device snapshot, to observe in the staged batch |

## 7. R5 memory review (V5.1-V5.9, af05a04..4afb589)

Read-only diff review of the collector memory work V5.1-V5.9 (`perfy-store` open block, packed process ticks, seal,
day compaction, process jobs and queries, SQLite pragmas, the live ring in `perfy-collector`). No Critical or Major
finding: every packed form examined round-trips the old values exactly. Findings: 0 Critical, 0 Major, 3 Minor,
6 Info. Track `r5fix` fixed the three Minor findings; the Info findings need no change or are deferred.

As of: 2026-10-06 (commit range af05a04..4afb589, branch wt/memint at review time)

### Scope and method

- Diff `git diff af05a04 4afb589`, 9 commits: `open_column.rs`, `open_procs.rs` (new), `open_block.rs`, `seal.rs`,
  `writer.rs`, `compact.rs`, `procs.rs` (encoder), `proc_jobs.rs`, `proc_query.rs`, `proc_catalogue.rs`, `db.rs`,
  `reader.rs`, `perfy-collector/src/ipc/ring.rs`, the test helpers and BC-150, BC-151.
- Code reading of the new code, the changed call sites and their unchanged callees. Nothing was built or run for
  the review; the full report is kept in `<scratchpad>`. Focus order: silent loss or corruption, panics or
  unbounded allocation, concurrency, SQLite pragmas, tests.
- Round-trip checks without a finding: `PackedColumn`, `OpenBlock::push`, `OpenProcs` segments (exact except
  `foreground == Some(0)`, which becomes `None`; unreachable, instance ids start at 1), `pending`, `mark_staged`,
  `remove_through`, the seal, the batched process-block encoder, day compaction, `aggregate_day`, the live ring
  `PackedFrame`, `reader::read_samples` and `latest`.

### Findings

#### R5-F01 A packed process segment that fails to decode is read as empty, and the seal would then drop its ticks (Minor)

- Location: `open_procs.rs` `Segment::unpack` (`.unwrap_or_default()`), used by every walk of `OpenProcs`; consumed
  by the seal (`proc_range`, `visit`, `encode_proc_block_from`, `take_front`).
- Finding: every walk of the seal skipped the same ticks, so the process block would commit without them and the
  covered stage rows would be deleted in the same transaction, with no error and no quarantine entry. Not
  reachable with the current codec (inferred: `pack` writes only what `decode_stage_ticks` accepts); the risk is a
  later stage-codec change that does not update `pack`.

#### R5-F02 `OpenBlock::restore` pads or truncates a misaligned stage series without an error (Minor)

- Location: `open_block.rs` `restore`.
- Finding: `restore` is `pub` and relied on `stage::validate` for alignment. A short series was padded; a series
  given twice grew its column by `2n`, so every later sample landed one stage interval late. Not reachable through
  `replay_stage_row` (inferred).

#### R5-F03 The paths that guard against loss have no direct test (Minor)

- Untested: the re-based tail mark of a re-packed column (the start of `pending()` after a seal), the unpacked
  segment path of ticks above `MAX_ROWS`, compaction that ends early after earlier series were encoded (corrupt
  later series; SQLite error mid-read), and byte equality with the pre-V5 encoder over several batches (one golden
  block of one batch).

#### R5-F04 Compaction no longer records corrupt chunks when the tick encoding fails first (Info)

- `compact.rs`: if `encode_ticks` fails, no chunk is read and no `CorruptRow` is recorded for that group-day. The
  group-day is kept unchanged in both versions; only the quarantine report differs.

#### R5-F05 `iter_from` at the end of a column decodes the whole column when the length is a multiple of 1,024 (Info)

- `open_column.rs` `iter_from`: correct result, but up to 14,400 samples of a 4 h 1 Hz column are decoded to
  return an empty iterator (`reader::read_samples` creates `iter_from(first)` even when no open tick is in range).

#### R5-F06 SQLite pragmas: no security risk, mmap 0 is a small hardening (Info)

- `db.rs`: `mmap_size = 0` (the compiled default, now set and read back), `cache_size` -2,000 (writer) and
  -512 KiB (readers) bound the page cache per connection; `temp_store = MEMORY` remains the unbounded part of a
  query's memory. Every value is read back and asserted in `db::tests`.

#### R5-F07 Live ring concurrency and allocation are bounded (Info)

- `ipc/ring.rs`, `ipc/session.rs`: `push` packs under the mutex (writer side only); `read_from` clones `Arc`s under
  the lock and unpacks after; at most `BATCH` = 64 frames per read, no size from the client; every index is
  bounds-checked.

#### R5-F08 Snapshot rule (BC-99) holds for the changed read paths (Info)

- Client reads rebuild the open block inside the `StoreView` transaction; `aggregate_day` and day compaction run on
  the writer's connection in the writer thread, the only writer. If the daily job moves off the writer thread,
  these reads need a read transaction.

#### R5-F09 The seal now walks the packed process ticks several times (Info)

- `writer.rs`, `procs.rs` `encode_in_batches`: about 15 walks over 225 segments per sealed 4 h block at 24
  instances and 1 Hz *(estimated from the code; CPU not measured)*, once per 4 h block per group.

### Dispositions

Track `r5fix`, commits named by subject prefix (`CR-R5-F0n`). The service-side changes are in `perfy-store`
only (collector code; no privileged code, wire format, permission or dependency change).

| Finding | Severity | Disposition |
|---|---|---|
| R5-F01 | Minor | fixed in `CR-R5-F01`: `Segment::unpack` returns an error, also for unused bytes or a wrong tick count; `ProcTicks::visit`, `OpenProcs::for_each`, `for_each_in`, `range` and `to_vec` propagate it, so the seal, the daily job's keep set and the open-block process reads fail; `remove_through` keeps a segment it cannot decode. Regression test: the seal fails and the stage rows stay. BC-152 (new). Not done: refusing `foreground == Some(0)` in `attach_procs` (unreachable) |
| R5-F02 | Minor | fixed in `CR-R5-F02`: `restore` refuses series not aligned with their ticks, given twice or out of id order (`BlockError::MisalignedSeries`), and ticks that do not increase; the class search found `seal::encode_block_from` encoding a series given twice as two chunks, now refused (`SealError::SeriesOrder`). BC-153 (new) |
| R5-F03 | Minor | fixed in `CR-R5-F03`: tests for the four items (the column property test, `pending_after_a_seal_is_the_part_not_staged`, `a_tick_above_max_rows_stays_unpacked_and_reads_back`, two compaction tests, `a_block_in_several_batches_matches_the_pre_v5_encoder`), each checked against a mutant it must catch; the read-error test uses a test-only seam (`cfg(test)`) that interrupts the connection before a chunk read; the multi-batch golden `proc-block-v2-batches.hex` was written by the encoder at af05a04 |
| R5-F04 | Info | deferred: no data lost (the group-day stays unchanged); only the quarantine report differs |
| R5-F05 | Info | deferred: correct result; the cost is bounded by one column decode per read, to handle with the per-request open-block rebuild (overhead.md 4.7 P1) |
| R5-F06 | Info | no action: no security risk; the values are read back and asserted |
| R5-F07 | Info | no action: bounded, and frames come from the host's own pipeline |
| R5-F08 | Info | no action: holds while the daily job runs on the writer thread |
| R5-F09 | Info | deferred: once per 4 h block per group; measure the seal's CPU time at the next overhead measurement |

## 8. R6 review of the R4 fixes

Summary: a read-only security diff review of the R4-F02 to R4-F07 fixes (`git diff 392cc0e 34ec9e8 -- scripts/admin`)
found that all six close their findings and keep to AGENTS.md sections 6, 9 and 10, with no privilege effect. It
left three Minor gaps (R6-F01 to R6-F03) and four Info items. Track r6fix fixed the three Minor findings and R6-F06;
R6-F04, R6-F05 and R6-F07 are deferred.

Status: review R6 2026-10-06 (line numbers refer to 34ec9e8); fixes on branch `wt/r6fix`, each gated with
`cargo xtask check` (exit 0) and a behaviour test that failed against the previous module in both shells. The
elevated functions changed by the fixes (listed in each commit message) need a diff review before they run
elevated (AGENTS.md section 6).

### Findings

| Finding | Severity | Summary |
|---|---|---|
| R6-F01 | Minor | With `-AddFrameTiming` over an unreadable feature state, the install step (ADDLOCAL=Core,FrameTiming, no `-DropBroker`) would drop an installed Broker that `Get-PerfyFeatureDropProblem -Installed @()` cannot see, leaving RmsdkDir behind (SG3B-F15); a gap in the R4-F04 fix, not a regression. |
| R6-F02 | Minor | `Stop-Service` without `-NoWait` waits for Stopped without a limit while the collector stays StopPending, so the 60 s poll, the evidence read and the restart in `finally` (R4-F02) are never reached and the staged run can be used up. |
| R6-F03 | Minor | When the new broker's start time cannot be read, the broker events silently count from before msiexec again, so the old broker's events can satisfy `helper-running` and `collector-admitted` (the R4-F05 case on the broker path). |
| R6-F04 | Info | A medium-integrity process can start a System32 cmd.exe whose command line holds the quoted staged path; the elevated cleanup then ends that tree and reports processes left, which stops the batch. No escalation path; the worst outcome is one used-up batch. Predates the R4 diff. |
| R6-F05 | Info | The PID-reuse check of the cleanup allows 1 s between the listed and the found creation time; a PID reused within that second by an unrelated process would pass. Predates the R4 diff. |
| R6-F06 | Info | New test seams (`-Products` of the install step, `-List` of `Stop-PerfyListedProcess`, `-Read` of `Invoke-PerfyServiceStopWindow`) are not refused when elevated; same class as R4-F08 and SG5-F23. |
| R6-F07 | Info | `ProbeBatch.Tests.ps1` failed under Windows PowerShell 5.1 in the review session (`$wrapper.Kill()`: the fixture tree had exited); it passed under PowerShell 7. Not caused by the R4 diff. |

### Dispositions

| Finding | Severity | Disposition |
|---|---|---|
| R6-F01 | Minor | fixed in `CR-R6-F01`: `Get-PerfyFeatureReadProblem -BrokerNamed`; only the upgrade steps, whose ADDLOCAL always holds Broker, accept `-AddFrameTiming` over an unreadable state; the install step's precondition and `Invoke-PerfyMsiInstallStep` stop whatever the switches and point at msi-upgrade; BC-146 |
| R6-F02 | Minor | fixed in `CR-R6-F02`: `Stop-Service -NoWait`, the poll limited to `-StopSeconds` (60) with `stopState` recorded, the restart through `ServiceController.Start` (Start-Service also waits without a limit) with a bounded poll, a failed start recorded as `restartError`; the class search also removed an unbounded `WaitForExit()` after a failed tree stop in `Invoke-PerfyProcess`; BC-170 (new). Test: a state read reporting StopPending and a Stop-Service stand-in that waits as the cmdlet does unless `-NoWait` is given (the service cannot be stopped non-elevated) |
| R6-F03 | Minor | fixed in `CR-R6-F03`: step `broker-start` fails when the start time is missing (`Get-PerfyBrokerStartProblem`), as the collector side reports it in `frame-timing`; BC-73 |
| R6-F06 | Info | fixed in `CR-R6-F06`: `Assert-PerfyNoTestSeam` and value comparisons refuse every test seam of `PerfyAdmin.psm1` in an elevated session (29 functions, listed in BC-171); `Stop-PerfyListedProcess -Path` and `Read-PerfyStoppedServiceEvidence` make the production values the defaults, so `-List` and `-Read` are only overrides. This also closes R4-F08 and SG5-F23. BC-171 (new). Correction to the commit message: the test makes 49 refusal checks, of which 47 failed against the previous module in each shell (the two already refused, `-BrokerService` and `-TestSeam`, passed), not 50 and 47 |
| R6-F04 | Info | deferred: no escalation path, the outcome is a used-up batch that the batch's stop reason reports; an owner check (SYSTEM or the elevated account) belongs with the next change of the staged cleanup |
| R6-F05 | Info | deferred: needs a listed process to exit and its PID to be reused by a process started within the same second; to tighten to about 1 ms with the next change of `Stop-PerfyListedProcess` |
| R6-F07 | Info | deferred: as observed by other tracks, the test fails under Windows PowerShell 5.1 only when the gate is started from the PowerShell tool and passes when it is started from the Bash tool; every gate of this track, run from the Bash tool, passed it in both shells. Observed, not proven; the cause (the fixture's `set /p` on a redirected standard input) is not confirmed |

Also noted by R6 and unchanged: `msi-upgrade.ps1` runs the feature read and drop refusals inside
`Invoke-PerfyMsiUpgradeStep` rather than in its precondition block, so such a refusal ends with exit code 1 and a
result JSON instead of exit code 2; nothing is changed before it.

## 9. R7 review of the R6 fixes

Read-only review of `git diff 77c7fb9 7e9b0a6 -- scripts/admin` (CR-R6-F01, F02, F03, F06) against AGENTS.md
sections 6, 9 and 10. Verdict: may run elevated. The four fixes close R6-F01, F02, F03 and F06; all 17 production
calls tried with the elevation check forced on went through in both shells; the 10 behaviour test files pass in
both shells; PSScriptAnalyzer reports nothing. 0 Critical, 0 Major, 1 Minor, 3 Info.

| Finding | Severity | Disposition |
|---|---|---|
| R7-F01 the restart is tried once; a collector still StopPending after the read stays stopped | Minor | fixed in `CR-R7-F01` (BC-170 instance): bounded poll, start when Stopped, retry, no start when Running or StartPending; failing-before test |
| R7-F02 CIM reads in the stop and start polls have no `-OperationTimeoutSec` | Info | deferred: already listed in BC-170 as not handled; a hung WMI service also blocks the SCM reads it would replace; SG6 |
| R7-F03 `ElevatedSeams.Tests.ps1` does not cover production calls that pass a compared value | Info | deferred: the reviewer ran those calls with the elevation check forced on and none was refused; a test is added at SG6 |
| R7-F04 `Get-Service -Name 'Perfy'` also matches a display name; steps after a failed `broker-start` can read the old broker's events | Info | deferred: only an administrator can create a service, and a failed `broker-start` already fails the run (exit 1) |

## 10. R8 review of the shared open block

Read-only diff review of V5.10-V5.12 (`git diff ddd20be bc4cfea`, branch `wt/openview-int`): the store readers'
shared copy of the open block (`perfy-store` `shared_open.rs`, `view.rs`, `open_column.rs`, `open_procs.rs`,
`open_block.rs`) and its use by the collector's pipe requests (`ipc/mod.rs`, `session.rs`, `handlers.rs`,
`advice_wire.rs`). Verdict: may run as a service. For every interleaving the writer can produce, a request reads
the open block of its own snapshot (BC-99), and failures are not cached. 0 Critical, 0 Major, 3 Minor, 4 Info.
The reviewer ran the store tests and nine mutations of `shared_open.rs`; the full report is kept in
`<scratchpad>`.

As of: 2026-10-06 (review at bc4cfea; fixes V5.13-V5.15 on `wt/openview-int`, each gated with
`cargo xtask check`, exit 0).

| Finding | Severity | Summary |
|---|---|---|
| R8-F01 | Minor | A request on a snapshot older than the shared version (a stage commit between its view's start and its first open-block read, while another request read first) rebuilt the whole block, at the pre-V5.11 cost, and stored that older version over the newer one. No wrong result. |
| R8-F02 | Minor | The row identity (id, t0, t1, length) rests on writer invariants that nothing enforces or tests: the writer deletes stage rows only through the seal (covered rows) and the resume-time quarantine. A second writer or a future rewrite of stage rows could replace a row under the same id and key, and the copy would serve the old content. Mutations of the key and order checks survived the suite. |
| R8-F03 | Minor | No test held a kept stage row with the tick equal to a raised mark (a row spanning the block boundary, possible after a seal that fails with a full disk while the stage commit succeeds); the off-by-one mutations `last <= mark` (covered rows) and `t <= mark` (`take_front`) survived. |
| R8-F04 | Info | Writer path after V5.10: one copy of 1-2 kB per 1,024 samples when an interval is frozen; stage blobs and sealed blocks unchanged; no shared segment is modified. |
| R8-F05 | Info | The mutex guards only the pointer to the current version; the writer thread never takes it; at most 4 versions besides the current one (pool of 4 threads), about 5 full copies in the worst case after a seal. |
| R8-F06 | Info | A stage row that does not replay disables the cache until the writer restarts (correct results, cost growing back towards a rebuild). |
| R8-F07 | Info | Errors return before anything is stored; no panic path from stored data. |

### Dispositions

| Finding | Severity | Disposition |
|---|---|---|
| R8-F01 | Minor | fixed in `V5.13`: `plan` tells an older snapshot (a mark lower, or an uncovered row missing) from rows changed otherwise; an older snapshot's rebuild goes to its request only and the newer version stays current. Test `an_older_snapshot_reads_its_own_block_and_keeps_the_newer_version` (pointer equality, then a `same` read); it failed at the pointer check before the fix |
| R8-F02 | Minor | fixed in `V5.14`: `job_state` row `writer/epoch`, incremented by `Writer::resume` before anything else and by `quarantine::move_row` for a stage row, read by each request; a version is reused only within its epoch. Test `stage_rows_changed_outside_the_seal_are_rebuilt` (a second writer starts and a row is replaced under the same id, t0, t1 and length; then a direct deletion and a rewrite); it failed before the fix ("the shared open block differs from a rebuild"). BC-99 extended with the cache variant and the search `rg "DELETE FROM stage\|UPDATE stage\|Origin::Stage"` (result: the seal, the resume quarantine, `migrate`'s blob rewrite under the data directory lock, tests). Lock order, checked at ddd20be: `host::run_with` takes `<data-dir>\perfy.lock` without sharing (CR-R2-F02, 5428a4e) before `db::open` and `Writer::resume` and before the pipe is created, and `migrate` takes the same lock, so a second host or `migrate` is refused before it resumes a writer; the review's "no exclusive lock" holds for `db::open` only, and its "resume before the pipe-name check" is correct but follows the lock |
| R8-F03 | Minor | fixed in `V5.15`: `a_kept_row_with_the_tick_at_a_raised_mark_keeps_that_tick` (stage rows written in the stage format, the mark raised and the covered row deleted in one transaction); each of the two mutations fails it and no other test |
| R8-F04 | Info | no action |
| R8-F05 | Info | no action |
| R8-F06 | Info | no action: caching a skip is not safe, since whether a row replays depends on the marks |
| R8-F07 | Info | no action |

## 11. R9 review of the agent restart

Read-only review of the agent's restart after an MSI upgrade (`git diff 2a1fd23 2035749`: `supervisor.rs`,
`perfy_win::rstmgr`, `PerfyAdmin.psm1` agent step, `AgentRestart.Tests.ps1`, `ElevatedSeams.Tests.ps1`, design
documents) against DEC-111 and AGENTS.md sections 6, 7, 9 and 10. Verdict: `PerfyAdmin.psm1` may run elevated; the
agent may ship after R9-F01. DEC-111 holds: no elevated code starts a process for the user and no task runs as the
reader. 0 Critical, 0 Major, 3 Minor, 4 Info. The full report is kept in `<scratchpad>`.

As of: 2026-10-06 (review at 6155601; fixes on branch `wt/r9fix`, each gated with `cargo xtask check`, exit 0, and
a test that failed before the fix). The elevated functions changed by R9-F02 to R9-F04 (listed in each commit
message) need a diff review before they run elevated (AGENTS.md section 6).

| Finding | Severity | Summary |
|---|---|---|
| R9-F01 | Minor | `perfy-agent` built its logger (creating `%LOCALAPPDATA%\Perfy\logs`, listing, pruning and appending its log files) before `checks::this_process`, so a refused start (a Restart Manager restart as another account or elevated) wrote under a user-writable folder before exiting 3. |
| R9-F02 | Minor | The agent step identified the agent by `ExecutablePath` and `CommandLine`, which a process of the reader can rewrite, and accepted any collector "agent connected" record for that PID without its kernel-sourced image, so a reader process could make `agent-restart` and `agent-connected` pass (false MSI-T14 record, no privilege effect). |
| R9-F03 | Minor | Every installed agent whose owner was not the single `-ReaderSid` counted as foreign, so another configured reader's agent (fast user switching) failed a correct run. |
| R9-F04 | Info | `how = user` cannot tell a Restart Manager restart later than 20 s from the user's start; `waitedSeconds` stayed 0 in the Restart Manager branch. |
| R9-F05 | Info | When the new collector's start time cannot be read, the agent records count from before msiexec without saying so; a false pass needs PID reuse. |
| R9-F06 | Info | `perfy_win::rstmgr` is compiled into every consumer of perfy-win; the linker drops it, and a call from shipped code would fail only at `cargo xtask hardening` (staging). |
| R9-F07 | Info | `Get-PerfyAgentSummary -Path` is not a refused seam; it is pure and no elevated caller passes it. |

### Dispositions

| Finding | Severity | Disposition |
|---|---|---|
| R9-F01 | Minor | fixed in `CR-R9-F01` (2889523): `logging::after_check` runs the start check first; a refused start logs to standard error only. Test `logging::tests::a_refused_start_creates_no_log_folder` (failed before: the folder was created). BC-191 (new); the search of the collector (service, console host, client), the broker and `perfy.exe` found no other instance |
| R9-F02 | Minor | fixed in `CR-R9-F02` (4771efb): `Test-PerfyAgentImage` requires the record's image to be `\Device\<one component>\Program Files\Perfy\perfy-agent.exe` (without case); fixtures use the collector's real line format. Residual: the same folder on another volume passes the image check. Test: 4 cases failed before in each shell. BC-192 (new) |
| R9-F03 | Minor | fixed in `CR-R9-F03` (24f842f): foreign means an owner outside `-ReaderSid` and the installed `ReaderSid` list (`Get-PerfyInstalledReaderSid`, REG_SZ or REG_MULTI_SZ); `-Readers` is a test seam refused elevated. BC-193 (new); open instance found by the search: `setup::jobs::configure` journals only the first entry of a stored reader list, so a rollback restores a list as one entry (privileged installer code, left for its own diff review) |
| R9-F04 | Info | documented and evidence added in `CR-R9-F04` (bc0be14): the record holds the supervisors' parent images (`parents`) and the wait of both branches; `how = user` is documented as "back after the request". BC-148 instance |
| R9-F05 | Info | deferred: a false pass needs PID reuse and no later "disconnected" record; to add the fallback to `agent.detail` with the next change of the step |
| R9-F06 | Info | fixed in `CR-R9-F06` (bd60711): per-commit test `hardening::tests::no_binary_may_import_the_restart_manager` keeps `rstrtmgr.dll` off every allow-list (shown to fail with the DLL added for perfy-agent); the binary check stays at `cargo xtask hardening`. A compile-time feature gate was not added |
| R9-F07 | Info | no action |

## 12. R10-R12 reviews for tonight

Three read-only reviews of the changes that go into tonight's MSI: R10 the wire protocol 3 diff (`git diff 6155601
abc3717`, perfy-wire, collector IPC, inventory, store queries), R11 the privileged diff of SG5-F06 (DEC-107 D3 B),
SG4-F08 and SG5-F14 (`git diff 93ea474 d85cc26`), and R12 the R9 agent fixes (`git diff 93ea474 6ac6cb3`). Each
verdict: may run elevated / as a service tonight: yes. 0 Critical, 0 Major, 8 Minor, 9 Info. The full reports are
kept in `<scratchpad>` (`combrev\R10-wire.md`, `R11-priv.md`, `R12-agentfix.md`).

As of: 2026-10-06 (fixes on branch `wt/r1012` from `7ff6cd2`, each gated with `cargo xtask check`, exit 0, and a
test that failed before the fix where code changed). Diff review before the MSI build: `rmsdk_helper.rs` (CR-R11-F01,
privileged) and the two functions of `PerfyAdmin.psm1` changed by CR-R12-F01 (elevated script).

| Finding | Severity | Summary |
|---|---|---|
| R10-F01 | Minor | A network alias (`net.N.alias`, the user's free text) reached the change events of a redacted `perfy report` with class-based redaction only; the inventory.rs comment claimed a redaction of every inventory value that did not exist; the first snapshot after the upgrade wrote one `(absent) -> value` event per interface and GPU. |
| R10-F02 | Minor | `Timeline` had no per-caller in-flight bound: a timed-out job keeps its pool thread, so one caller re-sending a 31-day `Timeline` on its 4 connections could occupy the 4 query threads. |
| R10-F03 | Info | Store and SQLite error text, and through `unavailable(db, e)` the database path under `C:\ProgramData`, reach the reader in `Explain` and `Timeline` error details. |
| R10-F04 | Info | `Explain` reads `config.toml` from the data directory before the root; a file in `data\` would shadow the service configuration for `Explain` only (who can write `data\` depends on the installer DACL). |
| R10-F05 | Info | New tests in `ipc/tests.rs` were inserted between the notes-quota doc comment and its test. |
| R11-F01 | Minor | The rmsdk helper sent no record while `Global\Access_PCI` was held, so a hold longer than the 3 s heartbeat became a hung kill and, repeated, `CrashLoop` instead of `Contended`. |
| R11-F02 | Minor | Skipped-sample counts were written to the standard error of a detached helper without standard handles, so they were lost. |
| R11-F03 | Minor | The SDK's `Init`, `Resume` re-initialisation and shutdown run without `Global\Access_PCI`, with no stated reason. |
| R11-F04 | Minor | A PCI mutex the helper cannot open is reported as `NotPresent`; the broker does not log a pre-existing `Global\Access_*` object or its owner. |
| R11-F05 | Minor | Test gaps: the `Broker::start` wiring of `mutex_buses`, a truth-table row for a major upgrade without `ADDLOCAL`, the real `remove_member` "not a member" path. |
| R12-F01 | Minor | `AgentRestart.Tests.ps1` failed on any machine without `HKLM\SOFTWARE\Perfy` `ReaderSid` (an empty list is emitted as nothing), and the reader-list parsing had no deterministic test. |
| R12-F02 | Info | An agent under `\Program Files\Perfy` on another volume (a mounted ISO, a USB drive) still passes the image check (R9-F02 residual). |
| R12-F03 | Info | The recorded parent of the supervisor is a bare image name the reader can choose. |
| R12-F04 | Info | The step trusts the installed reader list without the key owner and DACL check the agent applies. |
| R12-F05 | Info | The `readers` field differs between the shells when the list is missing (`null` in 5.1, `[""]` in 7); the summary is the same. |
| R12-F06 | Info | Each poll makes two CIM calls per process named `perfy-agent.exe`, copies outside the install folder included. |
| R12-F07 | Info | An agent started through an 8.3 path would fail the image check (a safe false failure) *(unverified)*. |

### Dispositions

| Finding | Severity | Disposition |
|---|---|---|
| R10-F01 | Minor | fixed in `CR-R10-F01` (9f3c0f5): `Redactor::change_event` replaces both values of a `*.alias` change event by `<interface-alias>` (keeping `(absent)`), `redact::CLASSES` and the report header name "interface aliases"; exports carry no alias. Decision on the first-snapshot events: suppressed for indexed fields that no key of the previous snapshot had (`perfy_store::inventory::new_field`); `net.count` still writes one `(absent) -> n` event once, and a first device of a kind is recorded by its count. Comment corrected. Tests: `identifiers_are_redacted_by_default_and_kept_with_no_redact` (failed before: "Marie Curie" in the redacted report), `fields_new_to_the_inventory_write_no_event` (failed before: 4 events instead of 1). BC-247 and BC-248 (new); `power.plan` (a plan a user can rename) is recorded and kept |
| R10-F02 | Minor | fixed in `CR-R10-F02` (4a0dbec): at most 2 running costly store reads per caller SID (`QuerySeries`, `QuerySeriesMeans`, `Timeline`, `Compare`, `Advice`, `Explain`), counted until each pool job ends; a third gets `Unavailable` without reaching the pool. ipc.md §6.2 and §6.5 and TM-82 updated. Tests `a_caller_runs_at_most_two_costly_store_jobs`, `os_a_caller_with_two_running_store_jobs_is_answered_unavailable` (failed before: the `Explain` was not refused). BC-249 (new). The SQLite interrupt remains the full fix; the cost of a 31-day `Timeline` is still not measured |
| R10-F03 | Info | no action (the reader is the only recipient; the same pattern as `advice_wire`) |
| R10-F04 | Info | no action here; the `data\` DACL belongs to the installer review |
| R10-F05 | Info | deferred (cosmetic): move the doc comment back above the notes-quota test with the next change of `ipc/tests.rs` |
| R11-F01 | Minor | fixed in `CR-R11-F01` (3ee665d): `Status{Unavailable, Contended}` (existing wire values) at the first skipped sample and then once per second while the hold lasts, `Running` before the next sample. Tests: `supervisor::tests::os_a_pci_mutex_held_for_5_s_is_contended_not_hung` (real helper process, real mutex code, production heartbeat; failed before: no `Contended` within 30 s, the source cycled through restarts) and `rmsdk_helper::tests::a_pci_mutex_held_for_5_s_is_reported_as_contended_within_the_heartbeat`. BC-245 (new). Follow-up found by the search: a PawnIO helper whose three devices are all absent would send no record after `Running` (`Cycle::Nothing`); whether `start` allows that state is not verified |
| R11-F02 | Minor | fixed in the same commit: the count travels in the `Contended` detail, count first within the 64-character limit; the stderr lines are removed; security-architecture.md §6 corrected. BC-246 (new); the PawnIO helper's `close_executors` stderr line (after its loop, when the channel may be closed) is recorded and unchanged |
| R11-F03 | Minor | accepted residual recorded in TM-57 (`CR-R11-F03`, e198c5d) with the reason: D3 B covers the periodic reads, `Init` reaching the SMU or SMN is unverified, it runs once per start and resume, and a held mutex would fail the start; to decide with the next rmsdk change, measured at a staged batch |
| R11-F04 | Minor | residual recorded in TM-57 (same commit): logging the owner SID needs a second handle with `READ_CONTROL` (a new `perfy-win` FFI path), not a few lines; the access-denied mapping to `Contended` is left for the next broker change |
| R11-F05 | Minor | truth-table gap recorded in msi-tests.md §5 (same commit) with the expected result, to check at the next MSI change with a real installed product; the `Broker::start` wiring test and the SDK-only staged check are deferred to the next batch without PawnIO |
| R12-F01 | Minor | fixed in `CR-R12-F01` (f6b208f): pure `ConvertTo-PerfyReaderList` tested with REG_SZ, REG_MULTI_SZ with blank entries, a blank string, an empty list and `$null`; the installed-list check accepts any list of strings. Both shells pass; ASCII and CRLF. BC-97 instance |
| R12-F02 | Info | deferred with R9-F05 to the next change of the collector's agent record (`installed` or `other` image word) |
| R12-F03 | Info | deferred to the same change (record `parentId` and compare it with the step's msiexec) |
| R12-F04 | Info | deferred to the same change |
| R12-F05 | Info | deferred to the next change of the agent step (record format only) |
| R12-F06 | Info | deferred to the next change of the agent step (skip the owner and parent reads outside the installed image) |
| R12-F07 | Info | no action |

## 13. R13-R16 review before the 2026-10-07 upgrade

Four read-only reviews of `6477df3..f494dcf` (0.1.134 to the build of 2026-10-07): R13 the installer (MSI,
setup DLL, `regsetup`), R14 the collector (SMBIOS type 1, OEM update-tool probe, embedded facts databases), R15 the
frame ingestion (V5.16-V5.21, SG4-F02, TM-63) and R16 the privileged and elevated diff (BC-275, BC-276). Each verdict:
may ship in the next staged upgrade: yes. 0 Critical, 0 Major, 4 Minor, 11 Info. The full reports are kept in
`<scratchpad>` (`combrev\R13-installer.md`, `R14-collector.md`, `R15-frametiming.md`, `R16-privileged.md`).

As of: 2026-10-07 (fixes on branch `wt/wedfix`, cherry-picked onto `wt/wedfix-int` from `6b1c8de`; each commit gated
with `cargo xtask check`, exit 0, and a test that failed before the fix where code changed). Diff review before the
staged upgrade: `pawnio_helper.rs` (CR-R16-F01, privileged: the PawnIO helper's schedule, no new call, write or
allow-list entry), `ConvertTo-PerfyCanonicalDacl` in `PerfyAdmin.psm1` (CR-R16-F02, elevated script), and the
collector code that runs as the service: `inventory.rs`, `inventory_oemtool.rs` and `inventory_platform.rs`
(CR-R14-F01, CR-R14-F03) and `frametiming/check.rs` (CR-R15-F01).

| Finding | Severity | Summary |
|---|---|---|
| R13-F01 | Minor | A double-clicked upgrade has no MsiRMFilesInUse dialog, so Windows Installer does not close applications through Restart Manager; the agent has only a hidden window, is likely not listed, and its executable is replaced at the next restart, so the old agent runs with the new collector until then, without notice *(unverified)*. |
| R13-F02 | Info | The handoff of migrated feature states from the user-interface process to the elevated server is not exercised by the truth table. |
| R13-F03 | Info | `READER_SID` is not a secure custom property; the dialog-script rows "READER_SID given" model a full-UI run that the server may refuse (a first install fails safely in `PerfyConfigure`). |
| R13-F04 | Info | The search-result properties can be preset on the command line (cosmetic); an unterminated string value rolls back equivalent, not byte-exact; a `ReaderSid` of more than 2048 bytes fails early. |
| R14-F01 | Info | The OEM tool executables were opened with `File::open`: reparse points and hard links followed, and the open could wait on an oplock break; `driver_version` and `.wslconfig` had the same pattern. |
| R14-F02 | Info | `oem::parse` lacks the bounds and the mutation test of `boards::parse` (it parses only the embedded, xtask-validated file). |
| R14-F03 | Info | `system.sku` (integrator-defined text) was stored, shown and exported on every machine; only the Dell catalog key uses it. |
| R15-F01 | Minor | The sighting API that confirms a frame target (SG4-F02) was public: any code linking `perfy-collect` could record a made-up sighting and confirm every pending row (no such caller). |
| R15-F02 | Info | `take_before` relies on `read_at` being sorted (`partition_point`); it is today. |
| R15-F03 | Info | Rows held after the confirming snapshot are discarded uncounted at a child start (accounting only). |
| R15-F04 | Info | One process-wide watch slot: two `FrameTiming` instances fall back to their own snapshots (correct, one extra snapshot per tick). |
| R16-F01 | Minor | Start and Resume ran two Super I/O cycles in one budget second; with the board's 82-register list the 2000-call fuse could trip and the helper exit (availability only). |
| R16-F02 | Minor | `ConvertTo-PerfyCanonicalDacl` turned `D:NO_ACCESS_CONTROL` into `D:_ACCESS_CONTROL` and `D:PNO_ACCESS_CONTROL` into `D:P_ACCESS_CONTROL` (decisions unaffected; wrong detail). |
| R16-F03 | Info | The BC-275 regression test does not read a real NULL-DACL mutex, although a non-elevated P/Invoke one can be created. |
| R16-F04 | Info | Stale call counts for the Super I/O cycle (about 450 port calls; now 82 registers, about 492). |

### Dispositions

| Finding | Severity | Disposition |
|---|---|---|
| R13-F01 | Minor | documented in `CR-R13-F01` (768eb98): `docs/install.md` §5.2 states the behaviour *(unverified)*, how to avoid it (end `perfy-agent.exe` before the double-click) and how to recover (sign out and in; Perfy > Sensors > Start Perfy agent when no agent serves the session); `docs/dev/msi-tests.md` §6 step 4 adds the manual check (FilesInUse list, reboot request, agent version before and after a sign-out, under `msiexec /l*vx`). The FilesInUse text and the absence of an MsiRMFilesInUse dialog are unchanged (such a dialog needs a lint exception and its own review) |
| R13-F02 | Info | added to the same manual check (the "Switching to server" line and the feature states); pending, run by the user |
| R13-F03 | Info | no action (safe failure; `docs/install.md` §5.2 already says the first install is always staged) |
| R13-F04 | Info | no action |
| R14-F01 | Info | fixed in `CR-R14-F01` (cb49e75): `probe_file` and `.wslconfig` open through `fsobj::open_file` (reparse point, second link, other final path refused); the three inventory reads (tools, `.wslconfig`, `driver_version`) run on a worker with a 5 s wait, at most two left waiting. `driver_version` keeps its open by path (inbox drivers have a WinSxS link; administrator-only folder). Tests `os_a_tool_behind_a_junction_or_with_a_second_link_is_not_read` and `os_a_wslconfig_behind_a_junction_or_with_a_second_link_is_not_read` (failed before: a version and the hash read through the junction), `a_blocked_file_read_is_given_up_and_waiting_reads_are_bounded`. The oplock case is not reproduced (simulated by a blocked read). BC-14 instance and oplock variant |
| R14-F02 | Info | deferred to the next change of `oem.tsv` or `oem.rs` (apply the `boards.rs` bounds and a mutation test) |
| R14-F03 | Info | fixed in `CR-R14-F03` (667ef3e): `system.sku` stored only when the manufacturer is Dell. Tests `the_system_sku_is_kept_only_on_a_dell_system` and the Lenovo case of `the_oem_system_keys_come_from_smbios_type_1_without_serial_or_uuid` (both failed before). BC-292 (new) |
| R15-F01 | Minor | fixed in `CR-R15-F01` (da9aef0): the sighting API is `pub(crate)`, `Sighting`'s fields are private (built only by `sight`), and `record` drops a sighting dated after now. A `compile_fail,E0603` doctest on `perfy_collect::frametiming::check::record` (compiled before) and the check test's sighting from the future (failed before). BC-291 (new) |
| R15-F02 | Info | deferred to the next change of `reduce.rs` (clamp `at` to the last `read_at` in `Second::add`) |
| R15-F03 | Info | no action (accounting only) |
| R15-F04 | Info | no action (nextest runs each test in its own process, as AGENTS.md requires) |
| R16-F01 | Minor | fixed in `CR-R16-F01` (a8e8c7c): after start and Resume each bus's next cycle is one period later, and Resume waits until the budget second that holds calls has ended; the first samples arrive one period after `Running`. Tests on the 82-register profile: `start_and_resume_read_the_super_io_once_per_budget_second` (failed before: two Super I/O cycles in one budget second), `a_busy_controller_at_start_and_resume_stays_within_the_budget` (failed before: `Unavailable` at three busy polls), `the_busiest_budget_second_keeps_a_margin_below_the_fuse` (445 calls idle, 1101 at 8 busy polls, 1675 at 15, of 2000; below 80 % up to half the poll limit, and room for one more EC read at every level). The worst case (every register free only at its 16th poll) is 84 % of the fuse: 80 % there would need a fuse of at least 2100 or fewer polls, not changed. BC-290 (new) |
| R16-F02 | Minor | fixed in `CR-R16-F02` (85e2ca6): a NULL DACL is recognised on the parsed descriptor before any pattern (`D:NO_ACCESS_CONTROL`, `D:PNO_ACCESS_CONTROL` when protected). `PawnioBatch.Tests.ps1` covers five forms and the `sdshow` path (all failed before), in PowerShell 7 and Windows PowerShell 5.1. BC-275 instance; the other SDDL patterns fail closed |
| R16-F03 | Info | deferred to the next change of `PawnioBatch.Tests.ps1` (a P/Invoke NULL-DACL mutex on a `Local\perfy-test-<uuid>` name) |
| R16-F04 | Info | fixed in `CR-R16-F01` (the `SUPERIO_PERIOD` comment: 82 EC registers, about 492 port calls when idle); the SG5 report keeps its date-stamped figure |

## 14. R17-R19 reviews before the 2026-10-11 upgrade

Three read-only reviews of the service, privileged and elevated diffs made after 0.1.143 (`5dd5f34`):
R17 `5dd5f34..1f01410` (broker console feed, PresentMon supervision and the capture hold of DEC-117, the UI single
instance in `perfy-win`, `PerfyAdmin.psm1`, `xtask stage`), R18 `15e3dbe..49119e1` (live audit service fixes: label
frames in the live ring, frame verdict, paging tag, inventory change events, agent facts carried while the agent
is absent, NVMe temperature, advice texts) and R19 `49119e1..329fa81` (session drop of a held capture target, one
contended PawnIO cycle carried as ESTIMATED, inventory keys read once per writer, D5 alerts across values not read).
Each verdict: may run as a service as is. 0 Critical, 0 Major, 5 Minor, 4 Info. The full reports are kept in
`<scratchpad>` (`combrev\R17.md`, `R18.md`, `R19.md`).

As of: 2026-10-11 (each fix gated with `cargo xtask check`, 13/13, with a test that failed before the fix where code
changed). The broker retry of track brokerretry gets its own review (R20) before the build.

| Finding | Severity | Summary | Status |
|---|---|---|---|
| R17-F01 | Minor | TM-81 still said a process is captured only while it uses the 3D engine at least 30 %; since DEC-117 a qualified target is held while the agent reports it in front. | fixed a098764 |
| R17-F02 | Minor | No test covered the hold's session check or a PID reused while held. The tests found that a held target failing the session check ran on for the 5 s tail. | fixed b777c38 (BC-341) |
| R17-F03 | Info | `Token::of_process` was public in `perfy-win`, which the collector and broker link; its only caller is the UI. | fixed 739b4a4 |
| R18-F01 | Minor | `first_seen` decoded the whole `inventory_snapshot` table, without a limit, on the writer thread inside the write transaction, for each new key without an index. | fixed c963efa (BC-343) |
| R18-F02 | Minor | D5 change alerts needed both values, so `running` -> (not read) -> `stopped` raised no alert. | fixed c6a7d9f (BC-313) |
| R18-F03 | Info | Agent facts carried across agent absence and collector restarts: a tampered agent can plant only Game Mode and BitLocker states; after a user switch D5 reads the previous user's Game Mode until the new agent reports. | accepted |
| R18-F04 | Info | The new-key rule also hid the first `*.error` key of a family. | fixed 9112c1e (BC-248) |
| R19-F01 | Minor | The R18-F01 fix read every stored snapshot once per writer, at each service start, on the first changed snapshot even without a new key. | fixed c442e4f (BC-343) |
| R19-F02 | Info | A carried PawnIO value is stored and logged as ESTIMATED, but the UI shows it without a marker. | fixed in the UI (BC-371) |

## 15. R20-R21 reviews before the 2026-10-11 upgrade

Two further read-only reviews: R20 the broker retry and the rmsdk carry (`9112c1e..500892a`: a PawnIO cycle whose bus
mutex wait times out is retried once within its period, BC-350; the collector carries the latest rmsdk sample
through a Contended status, flagged ESTIMATED, BC-351) and R21 the collector inventory and Explain wording
(`6b119c4..22d1a1f`: drive letters and the system disk from `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` on `\.\X:`
opened with zero access, a new allow-listed control code; Explain names). Each verdict: may run as a service and
elevated as is. 0 Critical, 0 Major, 1 Minor, 4 Info. The full reports are kept in `<scratchpad>`
(`combrev\R20.md`, `R21.md`).

As of: 2026-10-11. The R20-F01 fix (two commits, privileged schedule only: no new call, write or allow-list entry)
was diff-reviewed by the orchestrator before integration and gated with `cargo xtask check`, 13/13.

| Finding | Severity | Summary | Status |
|---|---|---|---|
| R20-F01 | Minor | The rule that a retry's wait ends before the bus's next cycle was checked only when the retry was scheduled; after a loop stall a late Super I/O retry and the next cycle could share one budget second (the R16-F01 condition; availability only). | fixed 2467a7a, 9170791 (BC-350) |
| R20-F02 | Info | Carried rmsdk values are stored as ESTIMATED but were shown as fresh (as R19-F02). | fixed in the UI (BC-371) |
| R21-F01 | Info | A hung volume driver stack would block the inventory thread and a service stop would wait for its join (the existing `PhysicalDriveN` probes share this exposure). | accepted |
| R21-F02 | Info | That a network drive is never opened rests on `GetDriveTypeW` behaviour for unusual mappings (a `subst` of a UNC path); the service does not see per-logon mappings. | accepted |
| R21-F03 | Info | Removable-drive letters enter the local inventory history, recording when USB media were attached (`disk.count` and `disk.N.model` already do). | accepted |
