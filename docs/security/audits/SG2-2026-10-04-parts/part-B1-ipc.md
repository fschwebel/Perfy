# SG2 part B1: IPC, wire codec, pipe server and client

Reviewer B1 of the SG2 audit, main at 2bbe1f1, 2026-10-04. Covers SG2-01 to SG2-09 and the wire review that
ipc.md §2.3 requires before SG2. Read-only review: no build or test was run by this reviewer; test results come from
the orchestrator's gate log (`check.log`, 13 steps passed, 1527 tests passed, 44 skipped) and from PROGRESS.md.

Status: complete (all five scope areas reviewed; findings B1-F01 to B1-F09).

## 1. Scope and method

- Code read in full: `crates/perfy-wire/src/{lib,frame,codec,model,ui}.rs`; `crates/perfy-ipc/src/{lib,name,sddl,server,client,conn}.rs`
  and `tests/dacl.rs`; `crates/perfy-collector/src/ipc/{mod,session,handlers,pool,ring}.rs`;
  `crates/perfy-model/src/sanitize.rs`. Read in part: `perfy-win/src/pipe.rs` (create, connect, open, identity),
  `perfy-win/src/token.rs` (`is_sid_text`), `perfy-win/src/reg.rs` (`hklm_strings`), `perfy-win/src/regsetup.rs`
  (`create_key`), `perfy-collector/src/{service,host,logging}.rs` (pipe start, readers, stop order, panic hook),
  `perfy-store/src/{query,reader,seal,rollup,m4}.rs` (arithmetic on request timestamps),
  `crates/perfy-collector/tests/ipc_security.rs`, `crates/perfy-wire/tests/campaign.rs`, `crates/perfy-agent/src/main.rs`,
  `crates/perfy-elevated-tests/src/lib.rs` (test names only).
- Documents: AGENTS.md §6-§9, gate-checklists.md §5, threat-model.md §4 and TM-24 to TM-32, TM-68, ipc.md (all),
  report-style.md §6, bug-classes.md BC-12, BC-17, BC-19, PROGRESS.md rows M3a.1 to M3b.8.
- Claims marked *(reasoned, not run)* follow from the cited code; no reviewer test was run (read-only rule).
- No instruction-like text aimed at agents was found in the files read.

## 2. Checklist

| Item | Result | Evidence |
|---|---|---|
| SG2-01 | pass for the UI and CLI clients; agent and broker clients deferred (they do not exist) | Every client open goes through `Pipe::open_path` with `FILE_FLAG_OVERLAPPED \| SECURITY_SQOS_PRESENT \| SECURITY_IDENTIFICATION` (perfy-win/src/pipe.rs:341-350) and `CLIENT_ACCESS = GENERIC_READ \| FILE_WRITE_DATA` (pipe.rs:57, 327-330). `authenticate_with` checks the owner from the pipe's descriptor, then the server PID, before any write (perfy-ipc/src/client.rs:149-194); `Hello` is written only afterwards (client.rs:259-270). Production check = owner `NT SERVICE\Perfy` + PID of service `Perfy` via `perfy_win::scm::service_process_id` (client.rs:64-69, 85-87); stopped service, unreadable status or other PID refuse (client.rs:174-192). The UI uses `ServerCheck::collector_service()` (perfy/src/ui/source/pipe.rs:30-35); console endpoints only in debug builds (perfy/src/ui/mod.rs:85, 113). Tests passed: `client::tests::os_a_server_with_another_owner_gets_nothing`, `os_a_server_with_another_pid_gets_nothing`, `os_the_service_pid_check_uses_the_running_service_process`, `os_production_checks_expect_the_service_sids_and_processes`, `os_an_authentic_server_receives_the_hello`. `ServerCheck::broker_service()` exists (client.rs:73-78) but no collector-to-broker or agent client exists at 2bbe1f1. |
| SG2-02 | partial | Passed: `ipc_security::os_a_squatter_before_start_stops_the_host` (squatter = same user, stderr names "pipe in use" and the PID), `os_a_squatter_taking_the_instances_stops_the_running_host` (logs "PID unknown, owner S-1-..." and exits), `os_churn_keeps_the_name_against_a_looping_squatter` (1000 connects, squatter wins 0), `server::tests::os_a_failed_instance_creation_stops_the_listener_with_the_holder`, `os_a_taken_name_is_reported_with_its_holder`; identification level asserted at API level in `pipe::tests::os_bytes_cross_in_both_directions_and_both_ends_identify_each_other` (pipe.rs:619-623). Missing: the "other account" is the test's own token with user and INTERACTIVE deny-only (ipc_security.rs:6-8, 233-238); no test uses a second real account or a service account holding SeImpersonatePrivilege; `perfy-elevated-tests` holds only `v9_*` and `user_*` tests (lib.rs:167-352). See B1-F04. The holder's PID is "unknown" for an instance squatter by OS behaviour (ipc.md §6.5 "Measured"); in production no principal other than `NT SERVICE\Perfy` can add instances (SG2-04). |
| SG2-03 | pass (session id not used, see B1-F09) | Explicit owner in every SDDL (perfy-ipc/src/sddl.rs:249-278). First instance with `FILE_FLAG_FIRST_PIPE_INSTANCE` (pipe.rs:248-251; server.rs:170); `PIPE_REJECT_REMOTE_CLIENTS` on every instance (pipe.rs:252-253; `hw_a_remote_client_is_refused`, hw tier). Listening-instance rule: the next instance is created before the connected one is handed off; failure stops the listener with the holder (server.rs:274-286). Identity: `client_token` = `ImpersonateNamedPipeClient` + `OpenThreadToken(OpenAsSelf)` + `revert_or_abort` (pipe.rs:509-531), called after the first frame; any failure drops the connection without an answer (collector ipc/session.rs:148-151). `GetNamedPipeClientSessionId` is wrapped (pipe.rs:484-492) but not called by the UI session. |
| SG2-04 | pass for the UI pipe (agent pipe absent) | `ui_pipe` builds exactly `O:<o>D:P(A;;FA;;;<o>)(A;;0x0012008B;;;S-1-5-18)(A;;0x0012008B;;;S-1-5-32-544)(A;;0x0012008B;;;<reader>)...` (sddl.rs:256-270), production owner forced to `PERFY_SERVICE` (collector ipc/mod.rs:165-176); test `sddl::tests::descriptors_match_the_design_strings`, OS parse test `os_descriptors_convert_with_the_client_mask`. No INTERACTIVE, NETWORK or Everyone ACE; readers must be `S-1-5-21-*` or `S-1-12-1-*` (sddl.rs:235-242; test `names_aliases_groups_and_injections_are_refused`). Mask arithmetic: 0x0012008B = SYNCHRONIZE 0x100000 + READ_CONTROL 0x20000 + FILE_READ_ATTRIBUTES 0x80 + FILE_READ_EA 0x8 + FILE_WRITE_DATA 0x2 + FILE_READ_DATA 0x1; the low byte 0x8B = 1000 1011b has bit 0x4 (FILE_APPEND_DATA = FILE_CREATE_PIPE_INSTANCE) clear, and 0x0012008B = FILE_GENERIC_READ 0x00120089 \| 0x2. Restricted-token tests passed: `dacl::os_t1_a_non_reader_is_denied`, `os_t2_a_reader_gets_the_client_mask_only` (GENERIC_WRITE denied, extra instance denied), `os_t3_low_integrity_is_denied`, `os_a_non_reader_cannot_add_an_instance`, `ipc_security::os_restricted_and_low_integrity_clients_are_denied_by_the_host`, `pipe::tests::os_generic_write_is_denied_by_the_client_mask_dacl`. Limits: the tests use the test user as owner (a non-elevated process cannot set the service SID; dacl.rs:39-48); low integrity is tested only with the client mask (B1-F07). Recommended at M3b.7: read the live descriptor of `\\.\pipe\Perfy.Ui.v1` after install. |
| SG2-05 | partial | Request set v1 has no write request: Hello, Status, Diagnostics, Catalog, Inventory, QuerySeries, Subscribe, Unsubscribe, Cancel (perfy-wire/src/ui.rs:322-343); Annotate and Mark do not exist (M7b), so their limits are not applicable yet. No request changes configuration (collector ipc/session.rs:264-340). Quotas: 4 per caller SID (mod.rs:115-126; session.rs:177-191; tests `ipc_security::os_a_fifth_connection_of_one_caller_is_refused`, `ipc::tests::os_a_fifth_connection_of_one_caller_is_refused`), Hello within 2 s (session.rs:123-134; `os_a_silent_client_is_dropped_after_2_s`), idle 10 min (session.rs:239-242; `os_an_idle_connection_is_closed`), Hello exact (`Hello::check`, ui.rs:217-230; session.rs:192-205; `os_a_version_or_kind_mismatch_is_refused`, `os_hello_comes_first_and_once`). Export and Explain do not exist in v1 (PROGRESS M3a.2-M3a.7 open note), so the 1-concurrent quota is not applicable yet. Open: the SQLite interrupt on timeout is absent (B1-F05); a request timestamp can panic a query thread (B1-F01); a subscriber can block the service stop (B1-F02). |
| SG2-06 | pass | No request carries a path or free text other than the validated `build_id` (ui.rs:57-87, 322-343); handlers open only `ctx.db_path` set by the host (handlers.rs:122-129, mod.rs:79). No export request exists in v1, so the client-side export test is not applicable yet. |
| SG2-07 | pass | See §3. Crate-wide `#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects, clippy::unwrap_used)]` and `forbid(unsafe_code)` (perfy-wire/src/lib.rs:16-21); clippy step passed in `check.log`. Slow campaigns `slow_client_decoder_survives_a_million_arbitrary_inputs`, `slow_server_decoder_survives_a_million_arbitrary_inputs`, `slow_the_frame_reader_survives_a_million_arbitrary_inputs` reported passing (10^6 and 10^7) in PROGRESS M3a.1 (not rerun by this reviewer); default-tier campaigns of 100 000 cases passed in `check.log`. 24 golden frames (`crates/perfy-wire/tests/golden/*.hex`) and `every_message_type_has_a_golden_example`. |
| SG2-08 | deferred (not applicable at 2bbe1f1) | The agent is a stub: `perfy-agent` calls `stub_main` and exits (crates/perfy-agent/src/main.rs:9-19); no server creates `Perfy.Agent.v1` (the constant only, perfy-ipc/src/name.rs:37); no agent message exists in perfy-wire; `ClientKind::Agent` is refused on the UI pipe (session.rs:37; `ipc_security.rs:63` in `os_a_version_or_kind_mismatch_is_refused`). SG2-08 must be checked by the gate or diff review that precedes the first agent-pipe code (SG3a at the latest). See B1-F09. |
| SG2-09 | pass | Names: `check_console_name` accepts only `perfy-dev-<1-10 digits>-<8-32 lower hex>` and `perfy-test-<lower-case uuid>` and refuses `Perfy.` in any case (name.rs:71-102; test `production_and_malformed_names_are_refused`); enforced in `PipeSpec::resolve` (collector ipc/mod.rs:160-164) for `--pipe` and `PERFY_PIPE`. DACL `O:<user>D:P(A;;FA;;;<user>)(A;;0x0012008B;;;S-1-5-18)` (sddl.rs:249-252). No registration: `attach_event_log` is called only on the production service path (service.rs:234); `rg` finds `CreateServiceW`/`RegisterEventSourceW`/`RegCreateKeyExW` only in perfy-win wrappers used by the custom action and the service. |

## 3. Wire review (ipc.md §2.3)

Primitives (perfy-wire/src/codec.rs):

| Rule | Result | Evidence |
|---|---|---|
| Frame caps before allocation | yes | `payload_len` refuses 0 and > cap (frame.rs:45-59); `read_frame` allocates after the check (frame.rs:101-109); `FrameConn::take` checks the prefix as soon as 4 bytes arrive and buffers at most one frame plus one read (perfy-ipc/src/conn.rs:75-102); server cap 64 KiB (server.rs:296), client cap 16 MiB (client.rs:215). |
| Varints canonical, overflow refused | yes | codec.rs:157-174 (10th byte > 1 refused, final zero byte refused); u16/u32 range-checked (codec.rs:249-267). |
| Counts capped before allocation | yes | `count` checks cap and remaining input (codec.rs:178-192); preallocation at most 256 elements (codec.rs:69, 390; model.rs:249). |
| Trailing bytes | refused | `from_bytes` + `finish` (codec.rs:195-201, 539-544); `ClientMessage::from_payload`, `ServerMessage::from_payload` use it (ui.rs:447-455, 955-963). |
| Unknown tags, bools, option markers | refused | bool and option markers 0/1 only (codec.rs:237-246, 321-330); `wire_enum!` refuses unknown codes (codec.rs:516-524); request tags (ui.rs:422-427), server tags (ui.rs:931-936), SourceStatus, unit, kind, selection, quick_check, catalogue reply tags. |
| Text | UTF-8 validated, byte caps | `decode_text` (codec.rs:416-426); names re-validated by perfy-model constructors (model.rs:125-156); BuildId printable ASCII 1-64 (ui.rs:62-71); InventoryKey grammar (ui.rs:94-107). Free text (details, inventory values) is any Unicode by design; sanitized by the server and again by clients. |
| Floats | finite only | codec.rs:281-304; `Resolution` > 0 (model.rs:159-167). |
| Recursion | none | No type contains itself; `Option<T>` is generic, not nested by input. |
| Lint denies | present | lib.rs:17-21. |
| Timestamps | any i64 accepted | codec.rs:333-341; no range check in the decoder or in `check_query` (handlers.rs:194-202). Leads to B1-F01. |

Messages (perfy-wire/src/ui.rs):

| Tag | Message | Decoder checks |
|---|---|---|
| 0x01 | Hello | proto_version u32, BuildId (≤ 64 B printable ASCII), ClientKind (1-3); frozen layout test `hello_has_its_frozen_layout` |
| 0x02, 0x05 | Status, Inventory | empty body |
| 0x03 | Diagnostics | bool 0/1 |
| 0x04, 0x08, 0x09 | Catalog, Unsubscribe, Cancel | u64 |
| 0x06 | QuerySeries | ids ≤ 64, from, to (any i64), px 1-8192 (ui.rs:268-280) |
| 0x07 | Subscribe | tag 1, or tag 2 + ids ≤ 1024 (ui.rs:304-317) |
| 0x81 | HelloAck | u32 + BuildId |
| 0x82 | Status reply | state 1-3, 2 bools, sources ≤ 256 of SourceName ≤ 32 B + SourceStatus (detail ≤ 256 B) |
| 0x83 | Diagnostics reply | as 0x81, option timestamp, QuickCheck 1-3 (detail ≤ 256 B), providers ≤ 256, u64 fields |
| 0x84 | Catalog reply | tag 1/2, entries ≤ 16 384 with ids strictly increasing, counter bits 1-64 |
| 0x85 | Inventory reply | option; items ≤ 4096, key ≤ 96 B grammar, value ≤ 1024 B |
| 0x86 | SeriesData | tier 1-3, envelopes ≤ 64, columns ≤ 8192 with index strictly increasing < 8192, gaps ≤ 1024 with from < to |
| 0x87, 0x88 | Subscribed, Ack | u64, empty |
| 0xC0 | live frame | group u16, tick, samples ≤ 4096, ids strictly increasing, known flag bits, option finite f64 |
| 0xC1 | Lagged | u64 |
| 0xFF | Error | option req_id, code 1-12, detail ≤ 256 B |

Assessment: the decoders meet every rule of ipc.md §2.2 and SG2-07. The v1 set is acceptable to freeze for SG2 with
three notes: (1) `QuerySeries` timestamps need a plausible range, at the decoder or in `check_query` (B1-F01); (2)
`build_id` is the workspace version only (B1-F08), so the exact-match rule does not separate two builds of the same
version; (3) the inventory snapshot layout is marked open in ipc.md §6.4, and Export, Explain, Annotate and Mark are
not in v1, so each later addition is a wire change that needs a `proto_version` bump and a security review (ipc.md
§2.3). An unknown `client_kind` in a future `Hello` decodes as `Malformed`, not `ClientKindNotAllowed`; no action is
needed while the major version is part of the pipe name.

## 4. Findings

### B1-F01 A request timestamp near i64::MIN panics a query thread; four such requests disable all store queries (Major)

- Status: fixed in 3efa4e51
- Location: crates/perfy-collector/src/ipc/handlers.rs:194-202 (`check_query`), crates/perfy-store/src/rollup.rs:77-79
  (`day_start`), crates/perfy-store/src/seal.rs:35-37 (`block_start`), crates/perfy-collector/src/ipc/pool.rs:55-64.
- Finding: `QuerySeries.from` and `to` accept any i64 (codec.rs:333-341, ui.rs:268-280) and `check_query` checks only
  `from < to`. Both store paths compute `t.micros() - t.micros().rem_euclid(span)`, which overflows for `from` within
  the first partial day above i64::MIN, and the release profile sets `overflow-checks = true` (Cargo.toml:26-27). The
  query thread runs the job without `catch_unwind`, so the panic ends the thread.
- Evidence *(reasoned, not run)*: for `from = i64::MIN`, `i64::MIN.rem_euclid(86_400_000_000) = 71_945_224_192`, so
  `i64::MIN - 71_945_224_192` overflows. With `to = 0` the span saturates (time.rs:32-34) and `tier_for_span` picks L2
  (query.rs:107-117), reaching `day_start(from)` (query.rs:205); with `to = i64::MIN + 1` the raw tier reaches
  `block_start(from, BLOCK_DAY_US)` (reader.rs:171). The panicking job drops its result sender, so the session answers
  `Unavailable` "the server is stopping" (session.rs:359); after the 4th panic no thread holds the receiver and every
  later `run` fails with `Gone` (pool.rs:89-93). Diagnostics, Catalog and QuerySeries then fail until the service
  restarts; each panic also writes an Error event (logging.rs:160-167). A valid series id is needed; `Catalog` gives it.
- Impact: any process able to open the pipe (reader processes, adversary (f); other readers, adversary (a)) disables
  history and catalogue for every UI client until a restart. TM-27 ("hostile requests ... exhaust threads") is not met.
- Recommended fix: refuse timestamps outside a plausible range (for example 2000-01-01 to 2200-01-01 UTC) in
  `check_query`, and make `block_start` and `day_start` use checked arithmetic returning an error; run each pool job
  under `catch_unwind` and keep the thread alive (or respawn it). Regression test: `QuerySeries` with
  `from = i64::MIN, to = 0` and with `from = i64::MIN, to = i64::MIN + 1` answers `BadRequest`, and five such requests
  followed by a normal query still succeed.
- Bug class: BC-17 (untrusted value accepted without a range). Search the class for other checked arithmetic on wire,
  agent, replay or config values (`rem_euclid`, `- span`, `+ DAY_US`, `* px`); a new class "untrusted value reaching
  checked arithmetic (panic under overflow-checks)" may be worth recording.

### B1-F02 A slow subscriber keeps its session in the push loop and blocks the service stop (Major)

- Status: fixed in 3a3a85ff
- Location: crates/perfy-collector/src/ipc/session.rs:217-247 (`run`) and 385-409 (`push`);
  crates/perfy-ipc/src/server.rs:233-242; crates/perfy-collector/src/host.rs:425-434.
- Finding: `push` loops while each ring read returns a full batch of 64 frames and checks neither the stop flag nor a
  time budget; `run` checks `stopping()` only between iterations. On stop, `IpcServer::stop` joins every connection
  thread before the runtime and the store are stopped and flushed (host.rs:425-434), and `pool.stop()` then runs every
  queued job, because `mpsc` delivers buffered messages after the sender is dropped (pool.rs:103-113).
- Evidence *(reasoned, not run)*: a client that subscribes to All and reads one push every 4 s never hits the 5 s write
  timeout (session.rs:82-87). The runtime adds frames (about 18 per second for 18 groups at 1 Hz, ring.rs:20) faster
  than the client takes them, so every `read_from(cursor, 64)` returns 64 frames (after `Lagged`) and `done` stays false
  (session.rs:396). The connection thread never returns, `Listener::shutdown` waits on its join, and Stop or
  Preshutdown (host.rs:355-356) never reaches `rt.stop()` and `store.shutdown()`.
- Impact: a process running as a reader (adversary (f), or (a) with several readers) keeps the service from stopping:
  at system shutdown the 10 s preshutdown window expires and the process is killed before the final stage flush (data
  since the last stage commit is lost); SCM Stop and MSI upgrade or uninstall wait on a service that does not stop
  *(MSI outcome unverified)*. Without a hostile client the same path bounds the stop by write timeouts of 5 s plus
  1 s per MiB per message.
- Recommended fix: give `push` a per-round budget (frames or time) and check `stopping()` inside it; cap write
  deadlines once stopping is set (for example 1 s); flush the store before or independently of `IpcServer::stop`; let
  `pool.stop()` discard queued jobs (a stopping flag checked before each job). Regression test: a subscriber that reads
  one push every 4 s while the host receives `stop`; the host exits within a fixed bound (for example 3 s) and the final
  stage row is written.
- Bug class: none in bug-classes.md matches; proposed new class "shutdown path waiting on peer-paced work". Search:
  other loops in session threads or providers that write to a peer without checking the stop flag.

### B1-F03 The collector accepts any S-1-5-21 SID as reader, including group SIDs, and does not check the key's DACL (Minor)

- Status: fixed in 842d9711
- Location: crates/perfy-ipc/src/sddl.rs:235-242; crates/perfy-collector/src/service.rs:77-104, 244-249.
- Finding: `readers` trims the `ReaderSid` values (`REG_SZ`, `REG_EXPAND_SZ` expanded, or `REG_MULTI_SZ`,
  perfy-win/src/reg.rs:124-171) and accepts any SID text starting with `S-1-5-21-` or `S-1-12-1-`. That includes group
  and alias RIDs of the machine domain, for example `S-1-5-21-<machine>-513` ("None", which holds every local user on a
  workgroup machine), and duplicates; there is no cap on the number of readers. The custom action validates
  `SidTypeUser` and ProfileList (SG2-33), and `regsetup::create_key` sets a protected DACL on `HKLM\SOFTWARE\Perfy`
  (regsetup.rs:66-100), but the collector verifies neither the account type nor the key's owner and DACL.
- Evidence: code as cited; SDDL injection is impossible because `is_sid_text` allows digits and dashes only
  (token.rs:96-106).
- Impact: writing the value needs administrator rights (HKLM\SOFTWARE grants Users read only; the key DACL is set by
  the custom action), and administrators are out of scope (threat-model §4). A mistaken admin edit or a future writer
  could open the pipe to every local user (the TM-25 exposure). Defence in depth only.
- Recommended fix: at service start, resolve each reader with `LookupAccountSidW` and require `SidTypeUser`; refuse
  more than a small number of readers (for example 4) and duplicates; optionally verify the key owner (SYSTEM or
  Administrators) and that no non-admin ACE grants write.
- Bug class: none matches (BC-15 covers user-controlled input; this value is admin-written). The service relies on
  validation done by another component (the custom action, SG2-33).

### B1-F04 Squatting tests do not cover another real account or a service account with SeImpersonatePrivilege (Minor)

- Status: fixed 2027-01-01 (item 727): both squatters run against the installed package in Windows Sandbox
  (`SG2-pipe-squatters`); 0 bytes received, identification level, no instance added to a running service's pipes
- Location: crates/perfy-collector/tests/ipc_security.rs:6-8, 233-238; crates/perfy-elevated-tests/src/lib.rs.
- Finding: SG2-02 requires a standard user and a service account holding SeImpersonatePrivilege as squatters, with
  every client refusing and nothing above Identification obtained. The tests use the test's own token restricted
  (user and INTERACTIVE deny-only) or the same user unrestricted; the file states that the other two cases "need the
  elevated tier", and no elevated test exists.
- Evidence: test names in §2 SG2-02; `perfy-elevated-tests` contains only `v9_*` and `user_*` tests.
- Impact: the control (SQOS Identification, owner + PID check) is in place and tested at API level
  (`os_bytes_cross_in_both_directions_and_both_ends_identify_each_other` asserts `ImpersonationLevel::Identification`);
  the gap is evidence for the real adversary (d). SG2-02 cannot be marked pass without these tests or a written
  acceptance.
- Recommended fix: add to the M3b.7 staged batch an elevated test that runs a squatter as a separate standard account
  and as a service (for example a one-shot task as `NT SERVICE\<test service>` or LOCAL SERVICE, which hold
  SeImpersonatePrivilege), squatting `Perfy.Ui.v1` while `Perfy` is stopped; the squatter records the impersonation
  level it obtains from the CLI/UI client (expected: Identification, and zero bytes received).
- Bug class: BC-12.

### B1-F05 Timed-out store reads keep running; the SQLite interrupt of TM-27 is absent (Minor)

- Status: fixed 2026-10-12 (N1 round 2, T3-F01): `perfy_store::interrupt` registers each view of a pool job, and
  the caller that timed out interrupts its SQLite statements (repeated for at most 250 ms until the job ends); the
  job slot counts the job until it ends (CR-R10-F02). Since STRESS-Q the pool runs above normal, so the bound matters
  for the service's own collection, not only for query availability. Tests:
  `a_running_job_whose_caller_timed_out_is_interrupted`, `an_interrupt_stops_the_running_statement_of_a_scoped_view`.
- Location: crates/perfy-collector/src/ipc/pool.rs:1-6, 95-99.
- Finding: a request that exceeds the 5 s query timeout is answered with `Timeout` while its read continues on the pool
  thread; the client may send the next request at once. TM-27 and ipc.md §3 rule 6 list "SQLite interrupt on timeout"
  as a mitigation.
- Evidence: pool.rs:4-6 states it; `os_a_query_that_times_out_returns_an_error` covers the answer only.
- Impact: one reader can keep the 4 below-normal threads and the 16-slot queue busy, so other clients get
  `Unavailable`; CPU cost is bounded by 4 below-normal threads. The duration of a worst-case query is not measured
  *(unverified)*. By the report-style definition ("a control required by the plan that is absent") this could be rated
  Major; rated Minor here because the effect is limited to query availability for the reader itself.
- Recommended fix: add the `StoreView` interrupt (rusqlite `get_interrupt_handle`) and call it on timeout; count
  timed-out jobs against the caller's quota until they end.
- Bug class: none matches (BC-09 covers the sampling path); the work is unbounded after its deadline.

### B1-F06 Profile-path redaction leaves the part of a user folder name after a space (Minor)

- Status: fixed in f7440c69 and c63e61d6
- Location: crates/perfy-model/src/sanitize.rs:202-203, 222-247.
- Finding: `users_folder_at` ends the folder name at the first whitespace, so `%USERPROFILE% b` becomes
  `%USERPROFILE% b`; the blessed golden records this (crates/perfy-model/tests/golden/sanitize-corpus.txt:21). The
  explicit profile list matches the whole path, but in the service `USERPROFILE` is the service account's profile, so a
  reader's profile is redacted only by this generic rule.
- Evidence: golden line 21 `"path 'C:\\Users\\a b' quoted" => path '%USERPROFILE% b' quoted`.
- Impact: the second word of a local account name can reach logs, error details on the pipe and, later, exports
  (TM-68). No security boundary is crossed on the pipe (the reader sees its own name).
- Recommended fix: within a `<drive>:\Users\` match, continue the name through spaces up to the next separator or
  quote; or add the reader profiles from `HKLM\...\ProfileList` for the configured reader SIDs to the redaction list.
- Bug class: BC-19.

### B1-F07 The low-integrity DACL test checks only the client mask; a read-only open is not tested (Minor)

- Status: fixed 2027-01-01 (item 726): the read-only open was allowed; the recommended label and both tests are in;
  confirmed on the installed service (item 727)
- Location: crates/perfy-ipc/tests/dacl.rs:98-109; crates/perfy-collector/tests/ipc_security.rs:313-330.
- Finding: T3 opens with `GENERIC_READ | FILE_WRITE_DATA`; the write bit is what the default medium label's
  no-write-up policy denies. A low-integrity process of the reader opening with `GENERIC_READ` only is expected to pass
  the check *(unverified; the default label has no no-read-up)*.
- Evidence: test bodies as cited; the SDDL has no `S:` label (sddl.rs:256-270).
- Impact: such a client cannot write `Hello`, so it receives at most the `Timeout` error after 2 s (session.rs:125-133);
  it can occupy connection slots (16 in all, the per-SID quota counts only after the first frame, ipc.md §6.5). The
  threat model states that adversary (e) is denied (TM-31), which this test does not show.
- Recommended fix: add a T3 case with `GENERIC_READ` only; if it is allowed, add a mandatory label with no-read-up to
  the UI pipe descriptor (`S:(ML;;NRNW;;;ME)`) and extend the design string of SG2-04 accordingly.
- Bug class: BC-31 (a check narrower than the property it guards; here a test, not a side-effect snapshot).

### B1-F08 `build_id` is the workspace version only (Info)

- Status: fixed in 3ca654bb
- Location: crates/perfy-ipc/src/lib.rs:25.
- Finding: `BUILD_ID = env!("CARGO_PKG_VERSION")`; ipc.md §2.3 defines it as "product version and revision". Two
  builds with the same version but different wire code would pass the exact-match check.
- Impact: none on authentication (owner + PID); mismatch detection relies on bumping `proto_version` for every wire
  change.
- Recommended fix: append the revision (for example the commit hash recorded by the release build) or record in
  ipc.md that the product version is the build id.
- Bug class: none.

### B1-F09 Agent pipe, session id and broker client not implemented; SG2-08 deferred (Info)

- Status: fixed in 49403cf3
- Location: crates/perfy-agent/src/main.rs:9-19; crates/perfy-ipc/src/name.rs:37; crates/perfy-win/src/pipe.rs:484-492.
- Finding: no server creates `Perfy.Agent.v1`, no agent message exists, `GetNamedPipeClientSessionId` is not called by
  any session, and no collector-to-broker client exists. The name `Perfy.Agent.v1` is therefore free at runtime.
- Impact: none at 2bbe1f1 (no client connects to the agent or broker names). When the agent pipe is added, its server
  must create the name with `FILE_FLAG_FIRST_PIPE_INSTANCE` at service start, and the agent client must use
  `ServerCheck::collector_service()`.
- Recommended fix: record SG2-08 as deferred to the gate or diff review before the first agent-pipe code (SG3a), with
  identity = session id + token user SID, and the AR7 entry (squatting while the service is down, availability only)
  in the threat model at SG2.
- Bug class: BC-12.

## 5. Summary

Findings: 0 Critical, 2 Major (B1-F01, B1-F02), 5 Minor (B1-F03 to B1-F07), 2 Info (B1-F08, B1-F09). Checklist: pass
SG2-03, SG2-04 (UI pipe), SG2-06, SG2-07, SG2-09; pass with deferred parts SG2-01; partial SG2-02 and SG2-05;
deferred SG2-08. Wire v1 acceptable to freeze with the range check of B1-F01.
