# SG3a fix series security diff review

The SG3a fix series (`3a10722..cf525a2`, 23 commits) **may be staged with conditions** (C1-C3, §6).

No finding is Critical or Major. There are 3 Minor and 6 Info findings. The most relevant:
- SG3AR-F01 (Minor): a GPU declared with the ADL metric only is never judged by the D3DKMT cross-check, so the
  SG3A-F02 fix does not cover the `adl` source in that case (measured with a probe test).
- SG3AR-F02 (Minor): Game Mode or BitLocker facts of the console session's agent can still store one inventory
  snapshot about every 2 s, kept forever (a missed BC-85 instance).

The D1 signer window, the D2 constant, the D3 cap, the F01 retry and the two new `unsafe` blocks hold as specified.

As of: 2026-10-05. Detached worktree `Perfy-wt-review` at `cf525a2`, diff `3a10722..cf525a2`.
Status: committed 2026-10-05; may be staged with conditions C1-C3; SG3AR-F01 to F03 being fixed before the upgrade (F02 option a: at most one agent-fact snapshot per 10 minutes).

During this review:
- No repository file was edited and nothing was committed. Probes ran in an exported copy and a scratch crate under
  the session scratchpad.
- Nothing ran elevated. No MSI was installed. No service, task or pipe of the installed Perfy or of the running
  capture was opened.
- ADLX and ADL were loaded as the user only, by the hw tests.

## 1. Scope and method

### Scope

`git diff 3a10722..cf525a2`: SG3A-F01, F02, F04, F09, D1 signer window, LS1-LS4, F16, D3 daily cap, D2 restart
registration (off), F03, F05, F06 (agent), F08, F10, F11, F13, F14, F18, the C1 document refresh and SG3A-F06 (broker
`rmsdk` helper). 53 files, 2647 insertions, 333 deletions.

### Inputs

`docs/security/audits/SG3a-2026-10-04.md`; `docs/decisions.md` DEC-93 (corrected in `3a10722`), DEC-100, DEC-101;
`docs/design/security-architecture.md` §3-§5; `docs/security/threat-model.md` §9.4 and §12.5; AGENTS.md §6-§9;
`docs/dev/report-style.md`; `docs/dev/bug-classes.md` (BC-85, BC-86, BC-87).

### Method

- Line-by-line reading of every changed Rust file, the changed PowerShell test fixtures and the changed documents.
- For each new or changed `unsafe` block: the preconditions against the API contract and the `// SAFETY:` text.
- For D1: every caller of `verify_window`, `assess_window` and `SignerWindow` (grep over `crates` and `xtask`), the
  dependency edges of the collector, broker and agent, and the order of the checks in `vendor.rs`.
- Probes (scratchpad, not in the repository):
  - `probe\`: a scratch crate linking `perfy-model` at `cf525a2`, calling `Redaction` on ten rooted path forms.
  - `probe2\`: a scratch crate calling `perfy_collect::inventory::snapshot` on this machine to size a snapshot.
  - `copy\`: `git archive cf525a2` with one added test in `agent_gpu_tests.rs` (SG3AR-F01).
- A byte search of the release and debug `perfy-agent.exe` for the import name `RegisterApplicationRestart`.

### Runs

Non-elevated, `CARGO_TARGET_DIR=target\review`, `CARGO_BUILD_JOBS=12`, `NEXTEST_TEST_THREADS=12`. Logs in the session
scratchpad `sg3arev\`.

| Run | Result | Log |
|---|---|---|
| `cargo xtask check` | `check: all 13 steps passed`, exit 0. Nextest: 2057 passed, 75 skipped (61.2 s). `cargo vet`: 99 fully audited, 1 partially, 48 exempted. Graph: collector 22 allowed crates, broker 6 and 9 | `gate.log` |
| `cargo nextest run --profile hw -p perfy-agent -p perfy-gpu-amd -p perfy-win` (hw tests except the remote-pipe and EMI tests) | 8 of 8 passed, among them `hw_the_runtimes_pass_the_signer_window` (both runtimes `Audited`), `hw_the_pinned_runtimes_verify_without_loading`, `hw_adlx_opens_and_samples_every_gpu` (PnP ids of a read equal those at open), `hw_adl_opens_and_reads_the_memory_activity` | `hw.log` |
| `cargo nextest run --profile slow -p perfy-wire -p perfy-model` (agent, collector, client, server, client v2, server v2 decoders; sanitize text and Markdown) | 8 of 8 passed, 10^6 cases each | `slow.log` |
| `cargo xtask hardening --list-imports` | exit 0. Release `perfy-agent.exe` SHA-256 `090BD2B7...2C6CAC`; imports kernel32, user32, advapi32, wintrust, crypt32, ntdll, bcryptprimitives, VC runtime, api-ms-win-crt-*, api-ms-win-core-synch. Release `perfy-collector.exe` imports wintrust.dll (SG3AR-F05) | `hardening.log` |
| Byte search for `RegisterApplicationRestart` | 0 occurrences in the release and in the debug `perfy-agent.exe` | console |
| Probe test `review_probe_adl_only_declaration_is_never_excluded` (copy at `cf525a2` plus the test) | passed: 30 ticks, memory activity written as valid each tick (SG3AR-F01) | console |
| Redaction probe | 4 of 10 rooted forms not redacted (SG3AR-F04) | console |
| Inventory size probe | 124 items, about 3736 B of keys and values on this machine | console |

## 2. Requested checks

| Check | Verdict | Evidence |
|---|---|---|
| New `unsafe` | pass | Two blocks in the diff (grep of `+.*unsafe`). `perfy-win/src/session.rs` `RegisterApplicationRestart`: the argument is a NUL-terminated UTF-16 buffer that outlives the call; the API copies it; an HRESULT below 0 is returned as an error. `perfy-gpu-amd/src/adlx.rs` `Gpu::pnp`: the same `PNPString` slot as `Gpu::info`, `this` borrowed from a live `Gpu<'_>`, the out pointer from `read_string` (bounded copy to `MAX_STRING`). Both SAFETY texts state these facts. No `unsafe` was added in the broker or in `helper`/`process` code. Clippy `undocumented_unsafe_blocks` passes in the gate |
| D1 signer checked on the held handle | pass | `verify_window_held` (`vendor.rs:812-823`): `HeldFile::open_with` (share-read only), `check_acl`, `read_all` through the handle, `check_window`, then `check_signature`, which calls `trust::verify` with the same handle (catalog hash by `CryptCATAdminCalcHashFromFileHandle2`). `load` maps the path while the file and folder handles are held |
| D1 window bypass | pass | `check_window` (`vendor.rs:781-801`): refused after `ends_unix_s`; refused without a version resource; refused when major.minor differ from `branch` or the version is below `min` (`FileVersion` derives a lexicographic `Ord` over four `u16`). Tests: `a_signer_window_refuses_older_builds_other_branches_and_signers_and_ends`. The end date is read from the wall clock; moving it needs `SeSystemtimePrivilege` (administrators) |
| D1 end date | pass | `amd_runtime.rs`: `WINDOW_ENDS` 2027-10-04T00:00:00Z, `WINDOW_AUDITED` 2026-10-04; a const assertion keeps the window at most 366 days and a test checks both dates (BC-49) |
| `signer_path_allowed` | pass, with SG3AR-F06 | Allowed only for `S-1-5-21-*` and `S-1-12-1-*` without an elevated token. SYSTEM (S-1-5-18), LocalService (S-1-5-19), NetworkService (S-1-5-20) and `NT SERVICE\*` (S-1-5-80-*) are refused (test `the_signer_path_is_refused_to_system_service_and_elevated_processes`). `verify_window` reads the process token (`token_dump`) before any file access |
| No SYSTEM-side loader reaches the signer path | pass | `verify_window` callers: `perfy-gpu-amd` `monitor.rs`, `dump.rs`, `pins.rs` tests. `perfy-gpu-amd` is a dependency of `perfy-agent` only (Cargo.toml grep; graph test `only_the_agent_may_link_the_adlx_bindings`). The collector calls `assess_window` (reads and hashes, no load, no signer). The broker names none of the three symbols (test `the_broker_never_uses_the_signer_path`); its `rmsdk` helper keeps `load_all` with hash pins. A SYSTEM or service caller would still be refused at run time |
| D3 daily cap | pass (acceptable) | `ipc/mod.rs` `Notes::admit`: per SID, per UTC day of `Context::now`, 1000 a day on top of 10 a minute; the map keeps only SIDs seen today or in the last minute. Memory-only: a collector restart resets the day count. Restarts are not a client action, and the minute limit still bounds one SID to 14 400 a day. See SG3AR-F08 |
| F11 Compare cap | pass | `advice_wire.rs` `compare`: windows longer than 31 days get `BadRequest` before the database is opened; an inverted window is refused by `compare_cmd.rs:337`. The SQLite interrupt on timeout stays open (threat-model §12.5) |
| F03 debounce bounds | pass, with SG3AR-F02 | `inventory.rs:793-806`: the wait ends at most `MAX_SETTLE` (30 s) after the first trigger. `agent_hub.rs:351`: only a change of the console session agent's facts calls the listener. `known_now`: one D3DKMT enumeration per second at most, none for an empty declaration |
| F04 redaction | pass for the logged form, with SG3AR-F04 | The NT device form that `process_image_name` returns (`\Device\HarddiskVolumeN\Users\<user>`) is redacted (probe and test `nt_device_and_unc_profile_paths_are_redacted`); the fast path now also enters on `\` and `/`. The logger redacts every message and field (`log.rs:269-272`) |
| F09/F10 sanitizer and decoders | pass | Every Default_Ignorable_Code_Point is escaped (test over the Unicode 16 list); `is_visible` excludes U+2800. `markdown` escapes a leading `-`, `+`, `=`, a list number of 1-9 digits before `.` (`)` is escaped everywhere), trims leading spaces and escapes `$` (probe: `"  - a"` gives `\- a`, `"1. a"` gives `1\. a`, `"10000000000. a"` stays, as CommonMark allows at most 9 digits) |
| Wire compatibility (v2 client of the same release) | pass | The decoders now refuse more input only in `AnnotationText` (client `Annotate`) and `ImageName` (agent `Foreground`). Both sides build these types through the same constructors, so a client or agent of the same release cannot encode a refused value (`sources.rs:33` drops an invalid image name). No server message carries `AnnotationText` (grep), so annotations stored before the fix cannot make a reply undecodable. Golden frames are unchanged |
| F01 retry | pass | `link.rs` `run`: after `Denied` the start check runs again (`checks::this_process`, which re-reads `ReaderSid` through the protected key); a failure ends the agent (exit 3); a pass waits 60 s doubling to 600 s for the service target, 1 s doubling to 30 s for a console target. The smallest wait on any path is 1 s; a successful connection resets both waits. The server check still runs before the first byte on every attempt, and the target name is fixed, so no data reaches a squatter and no privilege changes |
| D2 off | pass | `supervisor.rs`: `pub const REGISTER_RESTART: bool = false`, a compile-time constant with no configuration input; a `const` assertion in `the_restart_is_off_and_restarts_the_supervisor_of_the_same_target` fails if it is switched on. The import is absent from both agent binaries (byte search) |
| F06 agent audit | pass, with SG3AR-F09 | `gpu.rs` `audit_if_due`: every 600 s while ADLX is open; a foreign module closes ADLX and ADL, reports `UnsafeDirectoryAcl` and retries after 600 s (the audit at open then refuses while the module stays). No new input or interface |
| F06 `rmsdk` helper audit (SYSTEM) | pass | `rmsdk_helper.rs` `sample_loop`: `sdk.audit()` every 600 s while sampling, reset after `Resume`; a foreign module sends the failure and exits `FAILED`, and the broker restarts with its backoff. It adds a call to the existing audit only; no new input, no new privilege. Test `the_modules_are_audited_while_sampling` (fake clock: 4 audits in 1230 s, no sample after a failed audit) |
| `Win32_System_Recovery` and allow-lists | pass | One feature of the pinned `windows-sys 0.61.2`; `Cargo.lock`, `deny.toml` and `supply-chain/` unchanged; recorded in `dependencies.md`. The hardening allow-lists are per DLL; kernel32 was already allowed; the function is not imported (constant off) |
| LS1-LS4 test changes | pass | LS1 raises the hang limit of three named fsync-bound store tests to 300 s; assertions unchanged. LS2 is a product change in the replay clock (below). LS3 models in the oracle the invalid sample the store already writes for a series missing from a frame, and adds a test that pins that store behaviour. LS4 counts the host tests' run time from the first stop-condition call and drives the suspend script by observed ticks; assertions unchanged |
| LS2 replay clock | pass | `replay/mod.rs` `PacedClock`: stands at `start_utc` until `start()` (called from `ReplayHost::timebase`, first call counts, CAS from 0), then advances with QPC; it never steps back. Used only by `--source replay` in the console host. Test `the_paced_clock_waits_for_the_runtime_start` |
| F05 measured guarantee | pass | Comment `vendor.rs:569-573`, threat-model §9.4 step 2 and DEC-93 (corrected in `3a10722`) now match; test `the_held_handle_blocks_writes_through_every_name_but_not_new_names` pins it |
| F13, F14, F18, F16 | pass, with SG3AR-F03 for F14 | First restart 1 s (`next_backoff(None, _)`). PnP ids checked at each read (`same_gpus`). ipc.md corrected. The MSI fixture releases its COM objects and retries the hash only on HRESULT 0x80070020 |

## 3. Findings summary

| ID | Severity | Title | Bug class |
|---|---|---|---|
| SG3AR-F01 | Minor | A GPU declared with the ADL metric only is never judged by the cross-check | BC-21 |
| SG3AR-F02 | Minor | Agent facts can store an inventory snapshot about every 2 s, kept forever | BC-85 |
| SG3AR-F03 | Minor | A GPU-order mismatch reopens ADLX and ADL without a backoff | new: retry without backoff on a persistent condition |
| SG3AR-F04 | Info | `Redaction` does not match `\\?\UNC\`, `\??\UNC\`, `\Device\Mup\` and `\\?\Volume{...}\` roots | BC-19 |
| SG3AR-F05 | Info | `doctor` says "accepted by signer" without checking the signer, on a false premise | BC-21 |
| SG3AR-F06 | Info | `signer_path_allowed` does not check the integrity level | - |
| SG3AR-F07 | Info | Document and test-comment inconsistencies | - |
| SG3AR-F08 | Info | The D3 day count restarts at a collector restart | BC-85 |
| SG3AR-F09 | Info | The periodic module audit has not run in a real session | BC-31 |

## 4. Findings

### SG3AR-F01 A GPU declared with the ADL metric only is never judged by the cross-check (Minor)

- Status: open.
- Location: `crates/perfy-collector/src/agent_gpu.rs:92-111` (`refresh` keeps only the provider's own metrics) and
  `:120-133` (`excluded`); `agent_hub.rs:500-520` (`declare` accepts any subset of metrics).
- Finding: the `adlx` provider judges only GPUs for which the agent declared at least one `adlx` metric. A declaration
  of a D3DKMT-known GPU with `MemoryActivity` alone gives the `adlx` provider no series for it, so no verdict is
  stored, and the `adl` provider (no reference of its own) writes the values as valid.
- Evidence: measured. The probe test `review_probe_adl_only_declaration_is_never_excluded` (exported copy at
  `cf525a2`) declares `[MemoryActivity]`, sets a D3DKMT reference of 30 °C, sends no temperature, and gets
  `(0, Some(0.25), NONE)` from the `adl` provider in each of 30 ticks. The SG3A-F02 test
  `the_adl_series_of_an_excluded_gpu_is_a_source_error` declares `Usage` and `Temperature` too.
- Impact: TM-29. A process of the reader that is the console session's agent stores in-range fake GPU memory activity
  (an input of `vram_bw` and the advice). Integrity of advice only; no privilege. This is the residual of SG3A-F02.
- Fix: judge every declared GPU that D3DKMT has a temperature for, whatever metrics it declares. For example, give
  the `adl` provider the D3DKMT reference too (`excluded` already reads the edge temperature from the hub), or let the
  hub judge each declared GPU once per tick.
- Regression test: the probe above, asserting `SOURCE_ERROR` after `DISAGREE_TICKS`. Bug class: BC-21.

### SG3AR-F02 Agent facts can store an inventory snapshot about every 2 s, kept forever (Minor)

- Status: open.
- Location: `crates/perfy-collector/src/agent_hub.rs:351` (listener called on each change of `GameMode` or
  `BitLocker`); `runtime.rs:329-353` (each snapshot merged with the agent facts and sent to the store);
  `perfy-collect/src/inventory.rs:793-806`; `perfy-store` stores a snapshot whenever its facts differ
  (storage.md: inventory snapshots kept forever).
- Finding: SG3A-F03 bounded the debounce from above (30 s), but a trigger spaced just over `SETTLE` (2 s) still ends
  each burst after 2 s. A console session agent that alternates `GameMode` every 2.1 s therefore produces one
  snapshot per about 2.1 s, each differing from the previous one, so each is stored with its change event.
- Evidence: inferred from the code paths above and the tests `facts_of_another_session_do_not_call_the_listener` and
  `inventory_snapshots_sent_to_the_thread_are_stored_when_they_change`. Measured input: a snapshot of this machine
  has 124 items, about 3736 B of keys and values. Estimated: about 41 000 snapshots a day, about 150 MB a day of
  snapshot data before SQLite overhead, plus one event per snapshot. Not measured end to end.
- Impact: TM-29 ("grows the append-only catalogue"), AR7. A process of the reader that is the console session's
  agent slowly fills the data volume; this is 15 times the SG3A-F12 rate that D3 capped. The BC-85 search of D3
  recorded "agent messages are kept in memory only", which misses this path. The upgrade under review is the first
  to ship the agent pipe (SG3a report §8), so the path becomes reachable with it.
- Fix: bound fact-triggered snapshots, for example at most one per 10 minutes outside the periodic, resume and
  device-change ones, or store a facts-only change at most N times per UTC day. Add the instance to BC-85.
- Regression test: facts alternating every 2.1 s for 10 min of fake time store at most the bounded number of
  snapshots. Bug class: BC-85.

### SG3AR-F03 A GPU-order mismatch reopens ADLX and ADL without a backoff (Minor)

- Status: open.
- Location: `crates/perfy-agent/src/gpu.rs:392-399`.
- Finding: on a mismatch the source sets `open = None` and `next_open = now`, so the next poll (at most 100 ms later,
  `link.rs` `POLL`) reopens, and `try_open` sets `next_read = now`. If the mismatch persists (a GPU whose
  `PNPString` fails at reads but not at open, or a list order that ADLX does not keep stable), the agent verifies
  both runtimes (about 7.7 MB read and hashed, two catalog lookups), frees and loads them, and initialises ADLX and
  ADL up to about 10 times a second. A failed read, by contrast, waits `RETRY_FAILED` (5 s).
- Evidence: code (inferred). Not observed: the hw test shows a stable order on this machine.
- Impact: CPU load in the reader's agent and repeated vendor initialisation, driven by the driver, not by a client.
  Availability only.
- Fix: after a mismatch, wait `RETRY_FAILED` before reopening, or reopen at once only for the first mismatch of a
  streak.
- Regression test: a source fed a mismatching read twice reopens once within 5 s (with a fake monitor, or by testing
  the scheduling function). Bug class: new, proposed "retry without backoff on a condition that can persist".

### SG3AR-F04 `Redaction` does not match four other rooted path forms (Info)

- Location: `crates/perfy-model/src/sanitize.rs:281-297` (`users_root_at`).
- Evidence: measured with the redaction probe at `cf525a2`. Redacted: `\Device\HarddiskVolume3\Users\<user>\x`,
  `\Device\HarddiskVolumeShadowCopy1\...`, `\\host\C$\Users\<user>\x`, `\\?\%USERPROFILE%\x`. Not redacted:
  `\\?\UNC\host\share\Users\<user>\x.exe`, `\??\UNC\host\C$\Users\<user>\x.exe`,
  `\Device\Mup\host\share\Users\<user>\x.exe`, `\\?\Volume{GUID}\Users\<user>\x.exe`.
- Impact: `process_image_name` gives the `\Device\Mup\` form for an agent image on a network share; the collector
  then logs the user name. The installed agent lies in `Program Files`.
- Fix: also match `\\?\UNC\`, `\??\UNC\` and `\Device\Mup\[;<redirector>\]` before `<host>\<share>\`, and
  `\\?\Volume{...}\`; or log only the image file name (DEC-80), which the SG3a report also proposed.

### SG3AR-F05 `doctor` says "accepted by signer" without checking the signer, on a false premise (Info)

- Location: `crates/perfy-collector/src/doctor.rs:98-101` and `:480-485`; `crates/perfy-win/src/vendor.rs:841-845`.
- Finding: both comments say that the collector does not link `WinVerifyTrust`. The release `perfy-collector.exe`
  imports `wintrust.dll` (hardening log; allow-list since M8 for PresentMon). `doctor` skips the signature step and
  prints "accepted by signer and version window" for a newer build whose signer it did not check.
- Impact: diagnostic text only; the agent checks the signer before loading.
- Fix: run `HeldFile::check_signature` in `amd_runtimes` (no load), or change the text to "within the version window;
  the agent checks the signer", and correct both comments.

### SG3AR-F06 `signer_path_allowed` does not check the integrity level (Info)

- Location: `crates/perfy-win/src/vendor.rs:808-810`.
- Finding: the predicate uses the user SID prefix and `TokenElevation` only. `token_dump` already returns the
  integrity SID. Whether `TokenElevation` is 1 for an administrator with UAC turned off (`EnableLUA=0`) is
  *(unverified)*. The agent's start check refuses an elevated token as well.
- Fix (defence in depth): also require an integrity level of at most medium (`S-1-16-8192`).

### SG3AR-F07 Document and test-comment inconsistencies (Info)

- DEC-101 D2 says "the agent worker is registered"; the code and architecture.md §6 register the supervisor.
- threat-model.md §12.5, SG3A-F05 row: "DEC-93 wording to correct in the decision log"; it was corrected in
  `3a10722`.
- `vendor.rs:1564-1570`: the doc comment of `a_user_hard_link_is_refused_under_the_driver_store_rule` now sits above
  the new SG3A-F05 test, which has two doc paragraphs; the older test has none.
- `the_broker_never_uses_the_signer_path` scans `perfy-broker/src` only; the collector is covered only by the run-time
  refusal (`S-1-5-80-*`) and by not linking `perfy-gpu-amd`. Extending the scan to the collector's sources for
  `verify_window` would make that explicit.

### SG3AR-F08 The D3 day count restarts at a collector restart (Info)

- Location: `crates/perfy-collector/src/ipc/mod.rs:51-104`.
- Assessment: acceptable for now. A client cannot restart the service; the minute limit bounds one SID to 14 400
  notes a day across any number of restarts, the SG3A-F12 rate. Seeding the day count from the store (events 7 and 8
  of the SID since 00:00 UTC) at the first request would make the cap exact.

### SG3AR-F09 The periodic module audit has not run in a real session (Info)

- Location: `crates/perfy-agent/src/gpu.rs` `audit_if_due`; `perfy-gpu-amd/src/monitor.rs` `audit`.
- Finding: the tests run the audit in a test process and with a fake clock. No run kept ADLX and ADL open for more
  than 10 minutes with the BitLocker shell read in the same process. A module loaded later from a System32
  subfolder (for example the DriverStore) would turn the AMD sources off for the session (fail closed). The audit
  runs only while ADLX is open, so a shell property handler loaded while the GPU source is off is not audited.
- Fix: check it in the staged upgrade (C2).

## 5. Residual risks after the series

1. TM-29: SG3AR-F01 and SG3AR-F02 until fixed; the PDH cross-check is deferred (DEC-100 item 6).
2. D1: any WHCP-catalog-signed file of version 32.0.x at least 31041.3013 named `amdadlx64.dll` or `atiadlxx.dll` in
   System32 is loaded by the agent until 2027-10-04. Placing it needs an administrator (accepted in DEC-101).
3. SG3A-F11: a timed-out query keeps its pool thread (SQLite interrupt open, ipc.md §6.5).

## 6. Verdict and conditions

**The SG3a fix series may be staged with conditions.**

- **C1.** Record SG3AR-F01, SG3AR-F02 and SG3AR-F03 as fixed or scheduled with a target milestone (report-style §6).
  Recommended before the upgrade: SG3AR-F01 and SG3AR-F02, because both are small, lie in the shipped collector code,
  and SG3AR-F02 becomes reachable with this upgrade. A fix to collector code that runs as the service needs its own
  diff review (AGENTS.md §6).
- **C2.** Add to the staged-upgrade checks of the SG3a report §8:
  1. after at least 25 min of the installed agent with ADLX and ADL open, the agent log has no "periodic module
     audit" refusal, and `Status` shows `adlx` and `adl` ok (SG3AR-F09);
  2. `perfy-collector doctor` lists both AMD runtimes as the audited build, or as the expected newer build if the
     driver changed;
  3. the installed `perfy-agent.exe` hash equals the staged one built from the reviewed commit.
- **C3.** The SG3a conditions C2 (staged-upgrade checks) and C4 still apply. Under D1, C4 becomes: if the AMD driver
  changes before the upgrade, run `hw_the_runtimes_pass_the_signer_window`.

## 7. Actions

1. Fix SG3AR-F01 with the probe test as regression test (BC-21 search: other providers without a reference).
2. Fix SG3AR-F02 and add the instance to BC-85, with a search of every path from agent messages to the store.
3. Add a backoff after a GPU-order mismatch (SG3AR-F03).
4. Correct the comments and the `doctor` text of SG3AR-F05 and the items of SG3AR-F07.
5. Optionally: SG3AR-F04 root forms, SG3AR-F06 integrity check, SG3AR-F08 day count from the store.
6. Run the C2 checks in the staged upgrade and record them with the SG3a §8 results.

## 8. Open questions

1. SG3AR-F02 bound. Options: (a) at most one fact-triggered snapshot per 10 minutes; (b) a daily cap on stored
   snapshots; (c) agent facts stored as their own capped events instead of inventory snapshots.
   Recommendation: (a), the smallest change; Game Mode and BitLocker changes then appear within 10 minutes.

## 9. Evidence appendix

Session scratchpad `sg3arev\`:
- `gate.log`: `cargo xtask check`, 13 of 13 steps, exit 0.
- `hw.log`: hw tier, 8 of 8.
- `slow.log`: slow campaigns, 8 of 8.
- `hardening.log`: release builds, imports and hashes.
- `probe\`, `probe2\`: scratch crates of the redaction and inventory-size probes.
- `copy\`: export of `cf525a2` with the SG3AR-F01 probe test in `crates/perfy-collector/src/agent_gpu_tests.rs`.
- `progress.txt`: review progress notes.
