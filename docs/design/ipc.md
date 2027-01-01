# IPC: wire codec, pipes, authentication and message sets

Perfy processes talk only over local named pipes and inherited anonymous pipes, with an in-house, strictly bounded
binary codec. This document fixes the codec rules, the server and client authentication, the pipe security
descriptors, the quotas and the message sets of the UI, agent, broker and helper channels.

Status: implemented (UI pipe protocol 11, agent protocol 7, broker protocol 2);
checked against the code 2026-12-31 (0.3.485)

Sources: approved plan §4.5; detailed plan §3.4; security review ADV-02, ADV-03, ADV-09, LP-2, LP-6 (`wf_e7219b8e-765`);
design review A5, VR-01, VR-05 (`wf_e72bb429-52a`). Where they differ, the approved plan wins. Related documents:
[architecture.md](architecture.md) (accounts, service DACL, installer), [sensors.md](sensors.md) (sources behind the
agent and broker records), [storage.md](storage.md) (queries, exports), [analytics.md](analytics.md) (Explain,
Timeline), [../security/threat-model.md](../security/threat-model.md). Crates: `perfy-wire` (codec), `perfy-ipc`
(pipe servers and clients, SDDL, authentication), `perfy-win` (FFI).

## 1. Channels

| Channel | Name | Server and pipe owner | Clients | Content |
|---|---|---|---|---|
| UI | `\\.\pipe\Perfy.Ui.v1` | collector, `NT SERVICE\Perfy` | `perfy.exe` UI and CLI, readers only | requests, responses, subscription pushes |
| Agent | `\\.\pipe\Perfy.Agent.v1` | collector, `NT SERVICE\Perfy` | `perfy-agent.exe`, readers only | agent samples and session events; Configure and Shutdown from the collector |
| Broker | `\\.\pipe\Perfy.Broker.v1` | broker, SYSTEM | collector only | fixed-layout sample and status records |
| Helper | anonymous pipe pair per helper | broker | `--helper rmsdk`, `--helper pawnio` | fixed-layout records |
| Console host | `perfy-dev-<pid>-<random>`, `perfy-test-<uuid>` | console host, current user | development clients and tests | UI and agent message sets |

There is no other IPC between Perfy's processes: no HTTP, no sockets, no shared-memory channel. Window messages only
bring the open window to the front ([ui.md](ui.md) §1.1) or ask an agent process to close (`WM_CLOSE`). The collector
also reads the CSV text of its PresentMon child from that child's anonymous output and error pipes, as untrusted input
([sensors.md](sensors.md) §8). The only other named synchronisation objects are the agent's per-session mutex
`Local\Perfy.Agent` (`Local\<pipe name>` for a console host), the window's `Local\Perfy.Ui.<user SID>` and the bus
mutexes `Global\Access_*` that the broker's two helpers share with other tools ([sensors.md](sensors.md) §3.4, §10).

## 2. Wire codec (`perfy-wire`)

### 2.1 Framing

- A frame is a length prefix followed by the payload; the prefix is a `u32` little-endian count of payload bytes (the
  prefix itself not included), proposed by design review A5 and fixed by the M3a.1 golden snapshots. An empty payload is
  refused.
- Size caps are checked before any allocation: request payloads ≤ 64 KiB, response payloads ≤ 16 MiB. Channels with
  tighter limits (agent rate limits, fixed broker records) apply them on top.
- Every request carries a `req_id`, echoed by its response; subscription pushes carry a `sub_id`.

### 2.2 Encoding rules

- No serde, postcard or proc macros. `Encode` / `Decode` are written with `macro_rules!`, with explicit little-endian
  integers.
- Decoders bounds-check every read. The crate denies `clippy::indexing_slicing`, `clippy::arithmetic_side_effects` and
  `clippy::unwrap_used`.
- Counts and lengths are capped before allocating; no recursion.
- Rejected input: trailing bytes, overlong varints, unknown tags, booleans other than 0 or 1.
- Canonical form: for every accepted byte string `b`, `encode(decode(b)) == b`.
- Primitives (M3a.1): unsigned integers are canonical LEB128 varints, range-checked against their Rust type; signed
  integers and timestamps (µs UTC) are zigzag varints; `u8` fields, tags and booleans are one byte; floats are IEEE 754
  little-endian and must be finite; an option is a marker byte (0 absent, 1 present) followed by the value; a list or
  text is a varint count (elements or UTF-8 bytes) followed by its content. A count is refused if it exceeds its cap or
  the remaining input, before anything is allocated. Encoders enforce the same caps and rules, so every encoded value
  decodes.
- Names and keys (metric, entity, source) are validated with the `perfy-model` constructors, which accept only
  canonical forms. Text fields that carry free text (status and error details, inventory values) may contain any
  Unicode; clients pass them through the `sanitize` module before display.
- Tests: round-trip property tests; arbitrary-bytes campaigns of at least 10^6 cases per parser in the `slow` tier
  (V2); golden byte snapshots per message (`perfy-testkit` golden files, rewritten with `PERFY_BLESS=1`). The decoder
  campaigns are rerun at SG6.

### 2.3 Versioning

- The major protocol version is part of the pipe name (`.v1`).
- The first message on every connection is `Hello{proto_version, build_id, client_kind}`, sent within 2 s.
  `proto_version` and `build_id` must equal the server's values exactly, and `client_kind` must be allowed on that
  pipe; otherwise the server answers `Error` and disconnects. All components come from one MSI with one product
  version ([architecture.md](architecture.md) §7.6), so a mismatch means a partial or foreign installation.
- Any wire change bumps `proto_version` and needs a `security-review` of the diff before it runs as a service.
  Exception: a new value of an existing enum (for example a reason code) does not bump it, because the `Hello`
  already requires an identical `build_id` (the commit is part of it), so peers of different builds never talk;
  a peer that meets an unknown value refuses it with `DecodeError::UnknownTag` and does not panic (N2 review I-1).
- Messages are added by the milestone that needs them (§6.3).
- `proto_version` of the UI pipe is 11 (`perfy_wire::ui::PROTO_VERSION`). Its versions: v1 M3a, v2 M7b, v3 track W, v4
  the Sessions page, v5 ADVICE-BG, v6 POWER-COVERAGE, v7 history size and stop recording (#87 and #88), v8
  `HistorySpan` (item 219), v9 `QueryRecords` (item 479), v10 `TimelineNotRead` (item 531), v11 `QuerySeriesNotRead`
  and `QuerySeriesCoverageNotRead` (item 585). The agent pipe (§7.2) and the broker pipe (§8) have versions of their
  own. `build_id` is 1 to 64 printable ASCII characters without spaces (product version and revision). `client_kind`:
  1 UI, 2 CLI, 3 agent. The layouts of `Hello`, `HelloAck` and `Error` (§6.4) are frozen across protocol versions, so
  that a mismatch can always be decoded and reported.
- Since v2 a protocol version only adds tags: the layouts of the earlier messages stay byte for byte (golden frames),
  so a client decodes every message of an older server. The server still accepts only its own version, so a window
  of protocol 10 is refused by a service of protocol 11 with `ProtocolMismatch`, and a window of protocol 11 by a
  service of protocol 10 unless it falls back as follows. The UI (protocol 11) that is refused by a server stating
  protocol 2 to 10 (`OLDEST_PROTO_VERSION` to `PROTO_VERSION` - 1) and the same build id (`ProtocolMismatch` detail
  "the server speaks protocol 3, build <id>") connects again with a `Hello` of that protocol and sends only its
  requests; the newer requests then end as `Unsupported` with a sentence that names the older service (UIR-06),
  each checked against the protocol that brought it, not against the window's own (BC-870). This is the case
  between an upgrade of the files and the service's restart.
- The build id is the package's product version and short commit (`0.1.134+6477df3`), which `cargo xtask msi`
  stamps into every binary of the package (`perfy_model::build`, BC-285); a development build sends the workspace
  version (`0.1.0`), so a development UI is refused by an installed service and reports the mismatch.

## 3. Pipe servers

Rules for every Perfy pipe server:

1. **Security descriptor**: explicit owner (`O:<Perfy SID>`, `O:SY`, or the current user for console hosts) and a
   protected DACL (`D:P`). Clients get exactly `0x0012008B` (FILE_GENERIC_READ | FILE_WRITE_DATA). They never get
   GENERIC_WRITE or FILE_APPEND_DATA, which equals FILE_CREATE_PIPE_INSTANCE. The DACL builder grants full control to
   the token user of the creating process: the service SID or SYSTEM in production (descriptor unchanged), the current
   user for a console host, so that a non-elevated server can create further instances. The UI, agent and
   collector console-host pipes also carry the mandatory label `S:(ML;;NRNW;;;ME)` (item 726, SG2-F11): a program below
   medium integrity has its user's SID, and Windows' default label stops it from writing only, so without this label it
   could open the pipe to read and hold one of the connections of §6.5. Setting it needs no privilege, because the
   server runs at medium integrity or above. Clients need nothing for it: the window, the agent and the command line run
   at medium integrity or above, older versions included, and they read the owner only. The broker pipe has no label
   (§8).
2. **Instances**: the first instance is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`; every instance uses
   `PIPE_REJECT_REMOTE_CLIENTS`; no DACL contains a NETWORK ACE.
3. **Listening-instance rule**: at least one listening instance exists at all times. The server creates the next
   instance before it hands a connected instance to its worker. An instance is deleted when its last handle closes, so
   any gap would let another process create the name.
4. **Squatters**: if the server fails to create an instance of its own name while running, it logs the squatter's owner
   SID (and its PID when it can be read; mid-run it is "PID unknown") and exits; the SCM restarts it. At start, a failed
   first-instance creation (ERROR_ACCESS_DENIED) means the name is taken: the server reports "pipe in use" and exits.
5. **Client identity**: taken only from a checked `ImpersonateNamedPipeClient` + `OpenThreadToken` + `RevertToSelf`
   sequence at identification level (the connection is dropped if any step fails) and from
   `GetNamedPipeClientSessionId`, never from message fields. Identification level needs no SeImpersonatePrivilege,
   which the collector does not have.
6. **Threads**: one accept thread per pipe and one thread per connection, with bounded connection counts and
   overlapped I/O with timeouts; these threads run above normal priority (LOAD-TIMEOUT), a UI connection only
   within its caller SID's request budget of 20 requests a second, 60 at once, shared by the SID's connections and
   kept across reconnects, and at normal priority beyond it (T3-F02, R2-F01; a subscription's pushes take one token
   per 64 ring frames they read, R476-B4). Query
   work runs on the query pool (4 threads, above-normal priority) with an SQLite interrupt on timeout (T3-F01,
   [sensors.md](sensors.md) §14).
   Waits (item 255): `perfy_win::pipe` offers a stop request as a manual-reset event (`StopEvent`) and the waits
   that end on it without waking up meanwhile: `Pipe::connect_until` (a client or the stop, no time-out) and
   `Pipe::read_until` (data, the time-out or the stop). An operation that completed wins over a stop raised at
   the same time. `Pipe::connect` with a stop closure, which looks every 50 ms, remains for callers without an
   event. A thread that also has something to do when another thread says so (a frame to push) waits with
   `Pipe::read_or_wake`: data, an optional time-out, the stop or a wake-up (`WakeEvent`, an auto-reset event that
   the other thread raises after it changed the state the waiting thread reads; the waiting thread reads that state
   after every wake-up and before every wait, so none is lost). Data wins over a stop and a wake-up raised at the
   same time, the stop over the wake-up, and what did not end a wait stays raised for the next one. A read that
   ended on a stop or a wake-up stays pending and is continued by the next call or cancelled when the pipe is
   dropped. `perfy_ipc::conn::FrameConn::read_frame_or_wake` does the same for frames and keeps the bytes of a
   frame received in part, and every connection handed to a handler carries its listener's stop event
   (`Connection::stop_event`, raised after the stop flag is set). The accept thread of `perfy-ipc` waits with
   `connect_until` on its listener's stop event, raised by `request_stop` and by the stop itself; a client that
   connects while the stop is raised is not handed to a handler. The collector's connection threads (UI and agent)
   wait with `read_frame_or_wake` for a request frame, the stop or their wake-up and for nothing else: the live
   ring raises the wake-up of each connection that has a subscription after every frame it takes in, and the
   agent hub that of each agent session after a change of the settings or of the recording switch
   (`ipc::wakers`); each thread reads the ring, the settings and the switch after every wake-up and before every
   wait. Their deadlines are the idle time-out of a UI connection without a subscription, the end of its kept decoded
   blocks (item 506, §6.5), the silence time-out of
   an agent, and 50 ms between two rounds of pushes while a subscription catches up with the ring (the pace of
   before). A thread whose wake-up event could not be created reads with the 50 ms deadline of before. The
   collector's broker client, while connected, waits the same way for the next record, the client's stop event
   (raised by its drop) or a wake-up raised by the recording switch at each change; its only deadline is the
   `HelloAck` wait, and without its events it reads with the 200 ms deadline of before. The accept
   loop of the broker still uses the polled form.

## 4. Pipe clients

Rules for every Perfy pipe client (UI, CLI, agent, collector to broker, tests):

1. Open with `CreateFileW(GENERIC_READ | FILE_WRITE_DATA, …, FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT |
   SECURITY_IDENTIFICATION)`. A squatting server then obtains at most an identification-level token.
2. Before writing any byte, authenticate the server: the owner in the descriptor that `GetKernelObjectSecurity` returns
   for the pipe handle (`perfy_win::pipe::Pipe::owner_sid`) must be
   - `S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743` (`NT SERVICE\Perfy`) for the UI and agent pipes;
   - `S-1-5-18` (SYSTEM) for the broker pipe;
   - the current user's SID for console-host pipes.
3. In production also check `GetNamedPipeServerProcessId` == `QueryServiceStatusEx(Perfy or PerfyBroker).dwProcessId`.
   The service DACL grants interactive users and services the status right for this check.
4. On any mismatch: close the handle, report the error (UI banner, event), retry later with backoff; never
   send data.

Implemented (M3b.8, `perfy_ipc::client`): `ServerCheck::collector_service()` (owner `NT SERVICE\Perfy`, PID of the
running service `Perfy`) and `ServerCheck::broker_service()` (owner SYSTEM, PID of `PerfyBroker`); `ServerPid::Service`
is resolved with `perfy_win::scm::service_process_id` (`QueryServiceStatusEx` through a handle with
SERVICE_QUERY_STATUS only) after the pipe is opened and before any byte is written. A stopped or missing service, an
unreadable status or another PID fails the check. Tests use a fake lookup against a real console-host pipe.

Why: pipe names are free whenever their server is down (at boot, during restarts and upgrades, always for an
uninstalled broker). Without these checks the agent would send the user's foreground and input-idle data to whoever
owns the name and obey its Configure, the collector would ingest fake temperatures and limits from a fake broker, and a
squatter holding SeImpersonatePrivilege (any service account) would obtain an impersonation token for the user or for
`NT SERVICE\Perfy`.

## 5. Console-host pipes

- Names: `perfy-dev-<pid>-<random>` or `perfy-test-<uuid>`, selected with `--pipe` or the environment variable
  `PERFY_PIPE`. Names starting with `Perfy.` are refused; the production names are used only by the installed services.
- Owner: the current user. DACL: the current user and SYSTEM, no INTERACTIVE ACE. Label: medium, no read up and no
  write up (§3), which the current user may set on its own pipe.
- Clients check the owner against the current user's SID; there is no service PID to compare.
- Same codec and message sets as production. Used by every nextest end-to-end test
  ([architecture.md](architecture.md) §5).

## 6. UI pipe `\\.\pipe\Perfy.Ui.v1`

### 6.1 Security descriptor and readers

```
O:<Perfy SID>D:P(A;;FA;;;<Perfy SID>)(A;;0x0012008B;;;SY)(A;;0x0012008B;;;BA)(A;;0x0012008B;;;<reader SID>)S:(ML;;NRNW;;;ME)
```

(The code writes every principal as a SID: `ME` is `S-1-16-8192`.)

- One reader ACE per configured reader SID. Decision (DEC-18): the user's account only. The reader comes from the
  admin-only setting written by the MSI (`READER_SID`, [architecture.md](architecture.md) §7.3), which always sets
  exactly one (DEC-113 item 4). The service also accepts a list of up to 4 user accounts in that setting
  (`ReaderSid` as `REG_MULTI_SZ`, architecture.md §4), which only an administrator writes or an upgrade without
  `READER_SID` keeps. Such readers share everything (R476-B8, 2026-12-06): each reads the others' process rows,
  foreground history and note texts, changes the history size and stops or restarts recording for all (§6.2), and
  their connections share each pipe's (§6.5). Refusing more than one reader at start would enforce DEC-18 in the
  service; it is not done.
- No INTERACTIVE ACE: INTERACTIVE is in every console, RDP and runas token, and a PC may have several enabled local
  accounts, which would otherwise read each other's process history, presence timeline and serial numbers.
- The BA ACE does not help the unelevated UI: Administrators is a deny-only group in the user's filtered token.

### 6.2 Access model and quotas

- Requests are read-only, except `Annotate` and `Mark` (text ≤ 120 characters, ≤ 10 per minute and ≤ 1000 per UTC
  day per SID, stored with the caller SID) and the two configuration changes below.
- Two requests change configuration (protocol 7, DEC-183, DEC-184): `SetRetention` (how much history the service
  keeps, #87) and `SetRecording` (stop or restart recording, #88). Rules:
  - Reader only: accepted only from a caller whose token user SID is a configured reader (§6.1; the console host's
    reader is its own user, the owner of its pipe); SYSTEM, LocalService, NetworkService and Administrators never,
    even when listed (`settings_control::may_change`). Any other caller gets `NotAllowed`, is logged, and nothing
    changes or counts.
  - Rate-limited: at most 10 changes per minute and 100 per UTC day per caller SID, counted in memory apart from
    `Annotate` and `Mark` (`QuotaExceeded` beyond, with a detail that names the limit; nothing changes). The checks
    run in this order: reader, then the host's readiness (`Unavailable` while the service starts and its settings
    are not read yet), then the quota. A change past the three counts once, also when it asks for the state already
    in force (answered with `Settings`, nothing written) or when its write fails. A collector restart starts the
    day's count again.
  - Written first to the service's settings file in its data folder, which only the service and Administrators can
    write ([architecture.md](architecture.md) §4, "Service settings"); a failed write is answered `Unavailable`
    ("the change was not saved, nothing changed") and changes nothing. Then applied, recorded as a store event with
    the caller's SID taken from its token (store event kinds 9 and 10, [storage.md](storage.md) §4) and logged with
    the SID. The SID is never sent back.
  - A shortening deletes nothing for at least 12 h: the first daily maintenance at least 12 h after the change
    deletes (RS-1, DEC-185); until then `Settings` shows what it will delete, and a `SetRetention` back to the kept
    choice undoes it.
  - Both are answered with the `Settings` reply, the state after the change. `Settings` itself is read-only. A
    replay console host refuses a `SetRecording` that would change the state with `BadRequest` (its host ends when
    the trace is played, and it never starts held).
  - Code: `perfy-collector` `ipc/settings_wire.rs` (checks and replies), `settings_control.rs` (the change),
    `settings_file.rs` (the file).
- Every other configuration change is an admin edit of `config.toml` followed by SERVICE_CONTROL_PARAMCHANGE, or a
  staged MSI run.
- The pipe has no export request: `perfy export` and `perfy report` read with the ordinary requests and write their
  file in the client's own security context. The collector
  never opens a client-supplied path. Output is redacted by default and sanitized ([storage.md](storage.md) §12).
- Quotas per Windows session of the client: ≤ 8 connections per pipe, counted from each connection's start, before
  the `Hello` that identifies the caller (R476-B5, §6.5).
- Quotas per caller SID: ≤ 4 connections; `Hello` within 2 s; disconnect after 10 min idle; ≤ 1 concurrent `Explain`;
  ≤ 2 costly store reads running on the query pool (§6.5, CR-R10-F02). Query workers run at above-normal priority, and
  SQLite is interrupted when a query times out.

### 6.3 Message set

v1 (M3a):

| Request | Fields | Response |
|---|---|---|
| `Hello` | `proto_version`, `build_id`, `client_kind` | accepted, or `Error` and disconnect |
| `Status` | – | per-source `SourceStatus` and `ReasonCode` ([sensors.md](sensors.md) §16), service state including `NoAgentInSession` and `ConfigError`. From the moment the pipe opens until the host's first publication, the reply has the state `Starting` and lists no source (the initial `HostView` of `ipc::IpcServer`); from then on it has the state `Running` with every registered source, published on the first pass of the host's loop and every 500 ms after it (`host.rs` `PUBLISH_EVERY`), and `Stopping` once the host stops (item 647; how the window reads the first form: §8) |
| `Diagnostics` | `quick_check` (bool, M3a.1) | protocol version, uptime, time of the last committed stage, WAL size, `quick_check` result (always "not run": the service does not run the check for this request, §6.5), provider status, self-cost, storage efficiency |
| `Catalog` | `epoch` | the series catalogue (series id, metric, entity, source, unit, kind, resolution) when the client's epoch is older |
| `Inventory` | – | the latest inventory snapshot |
| `QuerySeries` | `ids` ≤ 64, `from`, `to`, `px` ≤ 8192 | per pixel column first / min / max / last (M4), the tier used, gaps in parts by cause ([storage.md](storage.md) §5, §11; over 1024 for a series, the parts of one gap, then the gaps around its shortest stretches of data are joined, H3-06, item 311) |
| `Subscribe` | series ids or All | pushes of live samples from the 15-min live ring, tagged with `sub_id`; the ring also holds the online classifier's label frame of each second (group `labels`, after the store's queue: BC-310) |
| `Unsubscribe` | `sub_id` | `Ack` |
| `Cancel` | `req_id` | `Ack`. Requests are answered one at a time per connection, so the request it names is already answered: nothing is cancelled and `Error{Cancelled}` is not sent (§6.5) |
| `Error` | – | error code and detail (response only) |

The later versions below add the other messages. Exports have none of their own (§6.2), and episodes and events come
with `Timeline` and `Sessions` (v4 below).

v2 (M7b.3, `proto_version` 2): `Annotate` and `Mark`, the requests that store notes. Both are answered `Ack`, stored
as events with the caller's SID taken from its token (never from the message), and limited together to 10 per
minute and 1000 per UTC day per caller SID (SG3a decision D3; `QuotaExceeded` beyond, with a detail that names the
limit; nothing is stored). The counts are kept in memory, so a collector restart starts the day's count again. The session hands them to the writer thread
without waiting on its queue (`Unavailable` when it is full or not started yet). An annotation is dated by its
`from`, a mark by the collector's clock when it arrives; `Annotate` ranges outside 2000 to 2200 UTC get
`BadRequest` (BC-66).

| Request | Fields | Rules |
|---|---|---|
| `Annotate` | `from`, `to`, `kind` (1 note, 2 change), `text` | `from ≤ to`; text of 1 to 120 characters (≤ 480 B) without control, bidirectional or invisible format characters (`sanitize::needs_escape`), not blank |
| `Mark` | `action` (1 start, 2 stop), `label`, `run` (option), `root` (option, DEC-99 item 4) | label of 1 to 64 B of ASCII letters, digits, space and `-_.:+`, no leading or trailing space; `run` (wall time µs, exit code u32, process-tree CPU µs option) only on a stop, with a wall time of at most 31 days (R476-B1: a `Compare` by label reads a run without its start mark from its stop minus its wall time; `BadRequest` beyond, before the quota counts it); `root` (PID u32, CreateTime i64: the root of a `perfy run` process tree) must be the calling process (`GetNamedPipeClientProcessId`), else `BadRequest`; a start's root is opened for the process provider only once the mark is queued (R476-B9), and a stop closes the caller's own tree on every answer, refusals included (R476b2) |
| `Advice` (M7b.5) | `at` (option; none: the collector's now) | read-only; `at` within 2000-2200 UTC; reply `AdviceReply`. Without `at` (ADVICE-BG, advisor.md §12.5a): answered at once from the background worker's kept result (its `at` is when it was computed; an evaluation takes turns with the relabel, waiting at most 10 s for its step, analytics.md §11.3). Item 254: the request keeps the result current (evaluated on request and on change, every 60 minutes while a client asks, never without one); `Unavailable` "the advice is being prepared; retry later" (a busy refusal) before the first result, and for the first request after 5 minutes without one that finds the result out of date and more than 10 minutes old or behind a configuration change, until the evaluation it started ended; `Internal` with the error and the minutes until the retry when the evaluations so far failed. Item 502: the 60 s deadline counts awake time (a sleep of the PC counts 1 s), and the result's age counts from the evaluation's end in awake time, so a result evaluated across a sleep is as old as its `at` after the resume. With `at` (ADVICE-PARTS): evaluated by the same worker, one at a time in the order asked, with the 60 s deadline; refused as being prepared until its result is ready, then answered from it, or from its refusal when it failed, for 10 s after it ended (TIMED-SLOT); each time has a slot of its own, at most 4, so a request for another time never replaces one (all four busy: refused as being prepared, without a slot), and a due evaluation of the kept result runs between two of them. An `at` within 5 minutes of the collector's now (Refresh, LC-06) uses a slot of its own shared by every caller (N3L-F03): joined while it waits or runs, answered from its result for 10 s after it ended (in awake time, item 502) whatever `at` within the 5 minutes is asked, never replaced by a request for another time. Without a worker, both are evaluated on the query pool, one of the caller's costly store reads |
| `Compare` (M7b.5) | windows A and B, `workload` code or `label` (option, not both) | each window ends after it starts, within 2000-2200 UTC, and lasts at most 31 days (SG3A-F11), and the two lie within 20 years, from the start of the earlier to the end of the later (item 330: the comparison reads the inventory snapshots over that span); `BadRequest` beyond; reply `CompareReply` |

`AdviceReply` and `CompareReply` (`perfy_wire::advice`) are bounded documents: every text at most 1024 B (cut at a
character boundary with `…`), and every list capped (48 day-0 items, 8 workload sections of at most 12 items, 16
cross-workload items; per item 16 evidence lines, 12 missing inputs, 8 actions, 6 sources, 8 notes; 256 events).
In the text lists (evidence lines, missing inputs, actions, sources, notes) the last kept entry says how many were
left out; the Inputs lines of `AdviceReply` and the notes of `TimelineReply` keep in their place the lines that
clients take back from their text (the counts of the event rows refused and of the events the cap left out, the
relabel's share, the note of merged runs: `perfy_wire::advice::is_read_back`), the last Inputs line (D16 to D19) and the
platform facts line before it (item 559), and leave out the others from the last one back
(`perfy_wire::advice::capped_keeping`, item 597): first the notes of the events read that are not read back, which follow
the paragraph, then the optional lines (the samples not read, the stress hours and the like), which the evaluation writes
just before the platform facts line (item 559). The caveats of an optional line that an item's conclusion rests on
are therefore also evidence lines of that item, placed among its first lines so that the cap of 16 evidence lines,
which keeps the first 15 of a longer list, keeps them: for X.memory's typical daily memory peak, the days left out and
the minutes whose process rows did not read; for D4, the days left out of its workload labels and the seconds above a
day's commit peak whose process rows did not read (items 611 and 575, BC-820, reviews 611-correctness-1 and
611-robustness-1, [advisor.md](advisor.md) §3 D4 and §12.2b). Not yet for every item: the seconds of the AI and game
sessions left out of AI.vram's and GAME.vram's session peaks are named only in their optional Inputs lines (BC-3818,
open). The
reply holds at most 16 Inputs lines in every case: with more than 15 lines to keep, the last Inputs line and the lines
read back are kept first, then the platform facts line, each group cut from its last line back, and "... and n more"
counts the rest (`perfy_wire::advice::Keep`, item 559, BC-3822; before, such a list was cut as any list, its first 15
lines kept). Only a damaged store could give that many, as the stored texts and read errors that the evaluation writes
into its Inputs lines (a quarantine reason, a series' name, an SQLite message) are escaped (`perfy_model::sanitize::text`,
line breaks included) and so start no Inputs line of their own, and a line counts as read back only from its first
words (BC-3821, BC-3823). The lists of structured entries (items, workload sections, states, limiters, metrics) keep their first entries, and the events
their most important (every setting and device change, then the newest 32 runs, then the annotations, the other runs and the newest minor changes; D11, DEC-134, H3-07, `perfy_model::change`), oldest
first; the wire has no count field for them (SG3A-F18), so the count left out is an input line of `AdviceReply`
and a note of `TimelineReply` (H3-07; a count field waits for the next wire version). The event rows the read
refused (a payload that does not decode or longer than its cap) are named the same way, with the newest one's
reason, those of the range apart from the disk-full rows before it; `CompareReply` names those of a side's read of
its run marks among its not-checked lines, and the Inputs line of the inventory changes those of its 400 days (item
519, BC-3329). A reply filled to
every cap fits the 16 MiB frame (test
`replies_filled_to_every_cap_fit_in_a_response_frame`). The texts are the analysis' words plus external strings
(inventory values, image names, labels, annotation texts): clients escape them before display. The SID stored with
an annotation or mark is never sent. Events list inventory changes, annotations and `perfy run` results of the
telemetry window.

v3 (`proto_version` 3, track W of the UI review, docs/design/ui-review-2026-10-06.md §3.5): five read-only
requests. Layouts in §6.4.

| Request | Fields | Rules |
|---|---|---|
| `Processes` (UIR-39) | – | the process rows of the latest tick that the runtime's sink handed to the store (top-N union, "other" bucket, foreground), with the time since the previous tick of the same group; none until a group gave two ticks. Kept in memory only (the live ring), never read from the store. A row's Windows session is never sent |
| `Timeline` (UIR-40) | `from`, `to`, `per` (1 second, 2 minute), `workload` (option, 1-8) | the range is widened to whole seconds or minutes and lies within 2000-2200 UTC, at most 6 h per second and 31 days per minute (`BadRequest` beyond); on the query pool; reply `TimelineReply` |
| `Explain` (UIR-40) | `at` | the second of `at` within 2000-2200 UTC; at most one `Explain` in flight per caller SID (`QuotaExceeded`; the slot is freed when the pool's job ends, also after a timeout); the job reads in its read turn, after the Advice evaluation, another caller's `Explain` or the relabel step that reads, and after the Advice evaluations and other `Explain`s that asked for their turn before it (items 572, 603 and 612, §6.5), and a request whose turn is not free within the query timeout gets `Timeout`; `BadRequest` without stored data, "process rows not read at <second>: ..." naming the block when the process block that holds the stored second does not decode, stored or moved to quarantine (item 513), "measurements not read at <second>: ..." naming the block when the second lies in a stored block whose ticks do not decode (item 528; a second whose samples of a series that can change the label do not decode in its stored block is answered since item 571, explained from the series that decode with a line "explained without <series>: ..." that the window shows as a note), and "labels not read at <second>: ..." naming the label series and the block when the second has no stored process rows and the stored label that tells whether they were thinned does not decode (item 528; the window words each itself, ui.md); reply `ExplainReply` |
| `Health` (UIR-34, SG4-F07, M10.9) | – | page size, page and freelist counts of a fresh view (none when the store cannot be read), the classifier's counters (seconds queued and dropped, label frames written and refused, refused foreground reports and frame targets), the frame-timing capture's gone targets, unconfirmed rows and failed session stops, and the store's disk-full and error flags, as the host last published them (every second); counters count since the start |
| `QuerySeriesMeans` (UIR-D16 (i)) | as `QuerySeries` | the `QuerySeries` reply with each column's mean (raw samples weigh one, rollup buckets their sample count; within the column's f32 min and max) |

`TimelineReply` and `ExplainReply` (`perfy_wire::timeline`) are bounded documents filled by the code of the console
host's `query timeline` and `query explain` (`crate::timeline`): at most 4096 runs in time order without overlap,
each within the reply's range (`seconds` from 1 to the run's length; state, limiter, other resources on, workload,
mean confidence 0-1, reason and tags; over 4096, neighbouring runs are merged under the main label of each bin of
2^k seconds or minutes so that the whole range stays covered, with a note, `perfy_wire::timeline::merged_runs_note`, H3-01), the newest 256 episodes and 256
sessions with the counts of those left out, 256 events (as `AdviceReply`) and 8 notes (with a workload filter, one
names the time of the other workloads and idle time left out, H3-02; per second, one names the first span of labels
left out because their stored block of a series of the runs' fields does not decode, item 514, and per minute one
names the minutes the label rollups left out for such a block, item 531: the reply has no run there; the v10
`TimelineNotRead` below carries those seconds as spans, and a window that asks `Timeline` draws them as a gap); names
of resources, reasons and tags
are 1 to 64 B; image names and Explain lines are external text that clients escape. An Explain trace has at most 512
lines of at most 1024 B (the last kept says how many were left out). A reply filled to every cap fits the 16 MiB
frame (`v3_replies_filled_to_every_cap_fit_in_a_response_frame`, the largest about 13 MB).

v4 (`proto_version` 4, SESSIONS-PAGE, ui.md §3.4): one read-only request. Layout in §6.4.

| Request | Fields | Rules |
|---|---|---|
| `Sessions` | `from`, `to`, `workload` (option, 1-8) | `from < to` within 2000-2200 UTC, at most 31 days (`BadRequest` beyond, before any read); on the query pool, one of the caller's 2 costly store reads; reply `SessionsReply` |

`SessionsReply` (`perfy_wire::sessions`, filled by `perfy-collector` `ipc::sessions_wire`) holds the workload sessions
overlapping the range with their summaries and the events of the range. Caps rank by importance (BC-820): over 1024
sessions the longest are kept (ties: the newest), sent by start, with `sessions_left_out`; over 512 events the
setting and device changes and the store's own records (disk full, clock steps, data set aside) come first, then the
annotations, the runs and marks, sleep and wake, then the newest minor changes, sent oldest first, with
`events_left_out`. A session carries its seconds per state (each state once), at most 8 limiters by seconds, at
most 8 peaks (the highest S̃ per resource, 0-1), 3 top images and the fps p50 and p1 (finite, not negative). Events
reuse `EventLine` with six more kinds of the same enum (4 mark, 5 sleep, 6 wake, 7 clock step, 8 disk full, 9 data
set aside; the Advice and Timeline replies never carry them): their texts are the collector's English words
without local times, and external strings (labels, annotation texts, inventory values) that clients escape. The
episodes of one session come from a `Timeline` per minute over its span, so `Episodes` and `Events` are not
separate requests. The collector has no record of its own starts and stops (the `session` table is never written),
so service restarts are not among the events. The notes name the session rows that could not be read, and the event
rows the read refused with the newest one's reason (item 519, as for `AdviceReply`). A reply filled to every cap fits
the 16 MiB frame (about 5 MB;
`v3_replies_filled_to_every_cap_fit_in_a_response_frame`).

v5 (`proto_version` 5, ADVICE-BG): one read-only request, answered from memory (no store read, no pool). Layout in
§6.4.

| Request | Fields | Rules |
|---|---|---|
| `AdviceStatus` | – | the `at` of the result `Advice` answers with (none before the first), whether an evaluation runs now, the count of evaluations since the start, and the last evaluation of the kept result (an evaluation for a given time is counted and logged, not shown here; ADVICE-PARTS): its start, total and per-part wall times, a sleep of the PC during it left out but for 1 s (item 502; at most 32 parts, in the order they ran: the wait for the relabel or for an `Explain` when there was one, catalogue, inventory and changes, memory (D4), then of the telemetry the label rollups, sessions and episodes, headroom and GAME seconds, memory need, cool-start clock, cross scan, AI VRAM, game VRAM, AI placement and NVMe drives, then VRAM history, X3D placement, game list, network, drive fill and long writes (D11), drive health, power settings, wired links and free space (D16 to D19), SoC voltage, disks and the System log, CPU telemetry (D12, D14), day-0 rules, workload rules, rest), how it ended (1 done, 2 failed, 3 past its deadline, 4 stopped) and the error text of a failed one. The part names are the collector's words; clients escape them. The service log gets one line per evaluation with the same times and the time left out (`advice` key) |

v6 (`proto_version` 6, POWER-COVERAGE): one read-only request. Layout in §6.4.

| Request | Fields | Rules |
|---|---|---|
| `QuerySeriesCoverage` | as `QuerySeries` | the `QuerySeriesMeans` reply with each series' sampling period (1 µs to 1 h) and each column's sample count (raw samples count one, rollup buckets their stored count; at least one, saturated to u32). A rollup bucket with one valid sample is no gap, so the time a column's data covers is its count times the period, which the window takes for energy on every tier; on the query pool, one of the caller's costly store reads |

- A window of protocol 6 connected to a service of protocol 3 to 5 asks `QuerySeriesMeans` instead and marks an
  energy derived from minute or hour columns as approximate (each column then covers its width less its gaps, an
  upper bound).

v7 (`proto_version` 7, #87 history size and #88 stop recording, DEC-183 to DEC-185): one read-only request and the
two configuration changes of §6.2, all answered with `Settings`. Layouts in §6.4 (`perfy_wire::settings`).

| Request | Fields | Rules |
|---|---|---|
| `Settings` | – | read-only; reply `Settings` |
| `SetRetention` | `choice` (u8, 1-7: 1 day, 1 week, 1 month, 1 year, 2 years, Keep summaries, Keep everything; `perfy_model::retention::Choice`) | reader only, rate-limited (§6.2); a shortening waits its grace (RS-1); a choice that keeps at least what the pending change keeps cancels it (Undo); reply `Settings` |
| `SetRecording` | `on` (bool) | reader only, rate-limited (§6.2); a stop persists across service restarts and reboots until a start (DEC-184); reply `Settings` |

- The `Settings` reply carries the stored choice; the shortening in its grace, if any (the choice kept until then,
  the end of the grace, the daily run that deletes, and per tier the UTC midnight before which it deletes: raw,
  minute, and the history tier of hour rollups, events, sessions and the rest; the store's
  `retention::PendingDeletion`; shown until that run); whether recording is on or stopped and since when; the reason
  the settings file read at start was rejected (RS-4; then recording is on and the choice Keep summaries), redacted (data
  directory and profile paths) and cut to 256 B at a character boundary, free text that clients escape, cleared by
  the next successful write (a failed write is the request's error, not this field; a file kept although the clock
  is behind it is logged, not reported here); and the history profile measured on this PC (the store's
  `stats::HistoryProfile`: bytes per recorded day of the raw, minute, hour and rest tiers, the file overhead and the
  recording share of the last 30 days in permille, each unknown until measured, and the days observed), from which
  the window states the size each choice reaches. The profile comes from the store read that also gives the
  stored-sample totals of `Diagnostics` (item 258: one read of the store's totals for both replies, one walk of
  the chunk table per round where each reply read for itself, three walks): at most every 10 minutes, one read
  at a time on a thread of its own, off the query pool; a reply waits for a read that is due or in progress at
  most the query timeout and otherwise carries the last profile read (unknown values before the first). A read
  that failed is retried as the `Diagnostics` totals are (1, 2, 4 and 8 minutes later, then every 10 minutes),
  not by every request.
- New values of earlier enums: `GapReason` 7 recording stopped (the store's `GapCause::RecordingStopped`), event
  kinds 10 recording change and 11 history size change (Sessions only, like 4-9; their text says what changed, never
  the SID; a change the collector recorded on its own, stored with the null SID `S-1-0-0`, or by builds before item
  189 with the service's own account `NT SERVICE\Perfy` (`COLLECTOR_SERVICE_SID`), says so instead of naming
  Settings: a start because the settings file was rejected or missing, a stop because the file says stopped
  without naming who stopped it; both SIDs are refused as readers), `ErrorCode` 13
  `NotAllowed`.
- No request carries a time or a deletion date: `SetRetention` carries only a choice code and `SetRecording` only a
  boolean. The grace's `not_before`, the run `at`, the deletion boundaries and `since` are computed by the collector
  from its own clock (`not_before` = the time it stores the change plus 12 h) and only sent back; a value read from
  the pipe never sets them (plan review 2026-11-09, history-and-recording-plan §3.1).
- A window of protocol 7 connected to a service of protocol 2 to 6 (§2.3) gets `Unsupported` for these requests,
  with a sentence that names the older service (UIR-06).
- Protocol 8 (item 219, DEC-200) adds `HistorySpan` (tag 0x19, no body; any client), answered by `HistorySpan`
  (tag 0x94): the service's clock `now` and, per retention tier, the time of its oldest row as the retention job
  compares it with its cutoff (raw samples and process blocks by block start; minute and hour rollups by UTC day;
  episodes and sessions by end; events, inventory changes left out, quarantined rows and System-log events by time;
  R476-B3: the oldest such event among the 10 000 oldest event rows, else the next row's time, which is earlier, so
  the window asks; item 633: the System-log events that the first read imports from the 30 days before the install
  make the history tier start before Perfy recorded anything, so Advice counts the time recorded from the raw and
  minute tiers only), `None` for an empty tier; every time at or before `now` (a later one is clamped by the service and refused on decode). It is read on the
  query pool as one of the caller's costly store reads. The window asks it with `Settings` and uses it only to leave
  out the shortening question and the pending-deletion notice when nothing stored would be deleted; without it (a
  service of protocol 7, a read that failed) it asks as before.
- The collector serves them since plan step S6 (history-and-recording-plan §2, review §3.3). `Unavailable` comes
  only before the host has read its settings at start, and for a change whose write failed (§6.2).
- Stop recording (`SetRecording{on: false}`, DEC-184), in this order: the file is written, the stop event is queued,
  the runtime is held (its pending frames stored and flushed, no provider called, [sensors.md](sensors.md) §14;
  the analytics thread is asked to label the last 2 s of those frames once it has classified the seconds before
  them, and it has the writer commit them, without the stop waiting for it, item 544, [analytics.md](analytics.md)
  §8 c),
  the store is flushed, the broker client drops its connection (the broker then idles its helpers, RS-3, §8), the
  agents are sent `Shutdown{RecordingStopped}` (§7.2) and PresentMon gets no target (its child and ETW session
  stop). While stopped: `Status` lists every source as `Disabled{RecordingStopped}`; the inventory thread and the
  Advice refresh read nothing from the machine (an Advice evaluation uses the stored snapshot and says so); the
  writer thread keeps running its daily job. A start writes the file, then runs the other steps in reverse (its
  event is committed with the next frames; the providers restart their deltas at the Release, and the inventory
  thread takes a snapshot at once); the window that sent it starts the agent (RS-5, DEC-189). A stop persists: a
  host whose file says stopped starts held, before its pipe serves agents and before the broker client connects
  (the switch counts as stopped until the file is read, S6-L1). No step of a change waits for room in the writer's
  queue (BC-2203): an event or policy a full queue refused is sent again from the host loop.

v9 (`proto_version` 9, item 479, DEC-251): one read-only request, answered with `Records` (`perfy_wire::records`,
filled by `perfy-collector` `ipc::records_wire`). Layout in §6.4.

| Request | Fields | Rules |
|---|---|---|
| `QueryRecords` | groups (1 to 4) of `component` (u8: 1 drives, 2 network adapters, 3 processor and graphics cards) and `ids` (1 to 16 series ids, strictly increasing); at most 32 ids in all | any client; every id in the catalogue (`UnknownSeries` otherwise, before any read); on the query pool, one of the caller's costly store reads, under the query timeout and its interrupt; reply `Records`, one entry per group in the order asked |

- For each group the service finds when its component last changed: the newest inventory change event of the 366
  days up to its clock whose key is one of the component's facts (`perfy_model::inventory`; the drives:
  `disk.count`, `disk.<i>.{model,class,bus}`; the network adapters: `net.count`, `net.<i>.{entity,kind,physical,
  description,speed_max}`; the processor and graphics cards: `cpu.{name,vendor,family,model,stepping}`,
  `gpu.count`, `gpu.<i>.{device,kind,vram}`). An older change is none: the record never reads further back. The
  events of those 366 days are read newest first through the `event_ts` index, at most 100 000 rows of any kind
  (`perfy_store::record`; a component not found among them is given the time of the oldest row read). R479-F1: the
  scan first filtered on `kind`, which no index holds, and walked every event row since the store began when a part
  never changed; an index on `(kind, ts)` would have needed schema v3, which every earlier build refuses to open, for
  a scan the 366 days already bound. Its record is the minute of `[start, now)` whose sum of the group's minute
  means is the highest, `start` being the latest of that change, the group's oldest sample and 366 days before the
  service's clock `now`: the minute buckets of the L1 tier (the stored minute rollups, today's computed from the raw
  samples), a bucket counting when its samples cover at least 30 s, and only minutes that start at or after `start`.
  One second of a burst weighs one second of its minute's mean, so it never sets a record. The read goes one day of
  one series at a time (at most 32 series of 367 days), each step checking the job's interrupt, so its work is
  bounded whatever the size of the store. A group whose minutes cannot be read (a series without its sample group, a
  failed read) gets no record and a warning in the service log, and the other groups are answered (R479-F3); a read
  stopped by the time-out ends the request.
- Measured (release build, the development PC, 2026-12-06; `slow_bench_last_changes_on_two_years_of_events` and
  `slow_bench_records_at_the_cap` in `perfy-store` `record_tests.rs`): over 1 476 620 events of two years (2 000 a
  day, the daily notes and marks of two readers, and 20 inventory changes a day), for a part that never changed, the
  change scan takes 18 ms median (p95 25 ms), against 185 ms for the former `kind` filter. A request at its cap, 32
  series of 367 days of stored minute rollups, each run on a new connection, takes 1.0 to 1.2 s median (p95 1.3 s)
  over the query time-out's 5 s: 11 744 day reads, of which the loads with their decode take 0.8 s and preparing
  their statement again 40 ms, so the statement is not kept across the days (keeping it needs rusqlite's `cache`
  feature, a new dependency, for 3 % of the time).
- Each entry of the reply: `since` (option of the change's time; none when the component did not change in the 366
  days) and `record` (option of `at`, the minute's start, at or after `since`, and `mean`, the sum in the series' SI
  unit as a finite f32, saturated). No field of the request is a time: the range comes from the service's clock and
  the store. The reply tells any client the UI pipe admits (§6.1: the reader SIDs, SYSTEM and Administrators) when
  each part last changed, as the inventory changes among the `Timeline` and `Sessions` events already do.
- A window of protocol 9 connected to a service of protocol 2 to 8 (§2.3) gets `Unsupported` for it and keeps the
  stepped top of its tiles ([ui.md](ui.md), TILE-TOP); the window asks it only while Now is shown, at most every
  30 s and otherwise every 5 minutes, and a time-out is not asked again.

v10 (`proto_version` 10, item 531): one read-only request, answered with `TimelineNotRead` (`perfy_wire::timeline`,
filled by `perfy-collector` `ipc::timeline_wire::timeline_not_read`). Layout in §6.4.

| Request | Fields | Rules |
|---|---|---|
| `TimelineNotRead` | as `Timeline` | the rules of `Timeline` (the same range checks and refusals); on the query pool, one of the caller's costly store reads; reply `TimelineNotRead` |

- Choice: a new request and a new reply, the reply being the `Timeline` reply's body byte for byte followed by the
  spans. A new reply to the existing `Timeline` request would have made the reply to one tag depend on the protocol
  of the connection; a separate request for the spans alone would have read the store twice. The window asks
  `TimelineNotRead` over protocol 10 and `Timeline` over protocol 3 to 9 (an older service would close the connection
  on the new tag): there it gets no span and words those seconds as a gap, as before, with no error (UIR-06, BC-870).
- The spans are the seconds those reads leave out, each cut to the ticks of its block (BC-3577): per second, the
  blocks of the runs' label series that do not decode, in place or moved to quarantine (item 514, item 529), cut to
  their skipped ticks (`timeline::StoredRead::left_out`: each stretch of ticks less than 2 s apart, to the second
  after its last tick; spans that overlap give the union of their pieces, each second once, item 625: the spans past
  the bound of moved blocks first, left out whole under their own cause, then the spans holding skipped ticks and the
  spans of each block, each group cut over the parts of its spans not cut before and filling only the seconds not
  left out yet, so that a second keeps the cause of the first group that leaves it out; past 16,384 pieces the rest
  of each span is left out whole, so a read gives at most about 32,768 pieces plus two per span); per minute, the
  minutes the label rollups left out for a block of a series that places a second in them (`timeline::minute_unread`:
  moved to quarantine, or not decoding in place on a day computed from raw data), only those that hold a tick of the
  block and no second in the rollups, so that a block moved after its day's rollups were written and the time without
  ticks inside a block stay as they were. The ticks of a block are read
  over its whole extent, not the range asked (`timeline::block_ticks`, from the first label series that gives a point
  there), so a range that lies in a block's tail without a tick (the service stopped before the block's end) gives
  no span. When no series gives a point, the block is not read whole if its ticks row does not decode or was moved to
  quarantine (its ticks are unknown); when every label series' chunk of the block does not decode in place, its ticks
  are those of its ticks row (item 592). Once the raw retention has deleted the day of a block whose label chunk was
  moved (30 days by default), the quarantine row and the label rollups remaining, its ticks are taken from the day's
  numeric rollups of the label series (item 592): the buckets in which one of them holds a sample, a minute each while
  the minute rollups are kept (365 days by default), an hour each after (the hour rollups, kept with the rest of the
  history), the block not read whole when such a rollup does not decode, and no span once both are deleted. A
  block whose chunk of every label series failed to decode or was moved before its day's first daily job is counted
  by no numeric rollup (the job rolls the day up before the writer moves the rows it met): once the raw retention has
  deleted its day it gives no span either, and the window words its minutes "Not recorded" instead of "Not read", a
  residual that only a damaged store gives (item 646, `timeline::BlockTicks::None`). Per
  second, such a moved chunk of a deleted day gives no span, as its stretches come from ticks no longer stored. A
  block whose label ticks row was moved keeps its ticks unknown at every age (its quarantine row stays with the
  history): per second it is not read whole, per minute every minute of it without a second in the rollups is named
  (`advice_reads_tests::a_moved_label_ticks_row_whose_raw_day_was_deleted_keeps_its_block_not_read_whole`). Cost: per
  second, a span with skipped ticks costs no other read; a block whose span holds none costs one read of a label
  series over the block (at most one UTC day), more only while a series gives no point there. Per minute, one
  quarantine query per label series, then the same reads for each block left out. In both views, a block without a
  point then costs one test of whether a moved ticks row of any group starts in it (an `EXISTS` that stops at the
  first such row and holds none; the quarantine has no index on the start, so a test that finds none visits every
  quarantine row), and only when one does, up to one listing of at most 1,025 moved blocks per label series (the first
  listing read whole decides, item 646); then, unless that listing finds the label ticks row moved, one ticks row or
  at most two rollup rows per label series and UTC day (the day's minute and hour rows, each read by its key (level,
  series, midnight), one search of the key's index whatever else the store holds: a row stored at a `day` that is not
  a UTC midnight, which no writer stores, is neither read nor stepped through, item 643). All of it runs on
  the query pool under its 5 s time-out; this cost was not measured on a release build. Spans that overlap or touch are merged, cut to the reply's range, sent in time order, the newest 256 kept and the rest counted (`not_read_spans`). The
  per-minute `Timeline` and `query timeline` carry the note that names the first such block, as the per-second ones
  do; a note names a block's seconds left out (from its first span to its last) and counts the other blocks, not the
  spans a block is cut into.
- Each span: `from` < `to` (timestamps, within the reply's range) and a cause (u8: 1 a block that does not decode
  where it is stored, 2 one moved to quarantine; a merged span is 2 only when each of its parts is). The decoder
  refuses a span that does not end after it starts, one outside the range, spans that overlap or are out of order,
  an unknown cause, more than 256 spans, and a count left out with fewer than 256, each with its own error
  (`tests/v10.rs`). The window takes any spans without failing (AGENTS.md §15): it cuts them to the range, leaves out
  the empty and reversed ones, merges the overlapping ones and keeps the newest 256 (`cache::Answered`).

v11 (`proto_version` 11, item 585, BC-3546, BC-977): two read-only requests, answered with `SeriesDataNotRead` and
`SeriesCoverageNotRead` (`perfy_wire::ui`, filled by `perfy-collector` `ipc::handlers::query_series_not_read` and
`query_coverage_not_read`). Layout in §6.4.

| Request | Fields | Rules |
|---|---|---|
| `QuerySeriesNotRead` | as `QuerySeries` | the rules of `QuerySeries` (the same checks and refusals, the connection's kept blocks); on the query pool, one of the caller's costly store reads; reply `SeriesDataNotRead` |
| `QuerySeriesCoverageNotRead` | as `QuerySeries` | the rules of `QuerySeriesCoverage`; on the query pool, one of the caller's costly store reads; reply `SeriesCoverageNotRead` |

- Choice: as for v10, new requests whose replies are the `QuerySeries` and `QuerySeriesCoverage` replies' bodies byte
  for byte followed by the spans, so that the reply to a tag never depends on the connection's protocol and the
  store is read once. `QuerySeriesMeans` has no such form: its reply is the coverage reply without the counts, and a
  client of protocol 6 or later asks the coverage form. The window asks the v11 forms over protocol 11 and the earlier
  requests over protocol 2 to 10 (an older service would close the connection on the new tags): there it gets no span
  and draws that time as a gap of no data, as before, with no error (UIR-06, BC-870).
- The spans of a series are the parts of the range whose stored data the query did not read, as
  `advice_reads::query_known` gives them to Advice's readers (`advice_reads::envelope_unread`): the stored rows the
  query could not decode (`QueryResult::corrupt`: a rollup row of a day, or a sealed block read for a day without
  one), a rollup row over its day and a raw block over its extent, and the raw rows moved to quarantine (item 529)
  within the part of the range the query read from raw data (`QueryResult::raw_from` on, item 584), plus those of a
  rolled-up day whose rollup holds none of their samples (every bucket over the block a gap); a raw row moved after
  its day's rollup was written, which the query reads from that rollup, gives none. A raw block whose chunk does not
  decode or was moved is cut to the time its group's ticks row holds ticks, each tick holding the join of the
  envelope's gaps after it (`QueryResult::gap_slack`, at least 60 s), as the Timeline cuts its spans to the ticks of
  their block (items 531 and 592): a block's extent runs to the next block's start or to its UTC day's end, so a
  block after which the PC was off until midnight would otherwise name those hours as not read, while they are a gap
  of their own cause (review 585-correctness-1). The block keeps its extent when its ticks are unknown: its ticks row
  was moved, does not decode or is not found, more than 64 ticks rows were read for the series, or its ticks give more
  than 1,024 stretches (4,096 for the series). More than 1,024 moved rows in the range
  (`advice_reads::MAX_MOVED_BLOCKS`) give one span over the whole range (item 609). The query returns that data as
  gaps, whose parts and causes stay as they are: the spans are sent beside them, not instead of them. Spans that
  overlap or touch are merged, cut to the query's range, sent in time order, the newest 256 per series kept and the
  rest counted (`timeline_wire::not_read_spans_at_most`). When the spans cannot be read (a quarantine row or a block
  end that does not read), the series' entry holds no span, and the reply keeps its columns and gaps, as before
  protocol 11 (review 585-robustness-2); a job interrupt still ends the request.
- Cost: for each series, on top of the query, the spans of its corrupt rows (one block end each), one bounded read of
  its quarantine rows in the range (`StoreView::quarantined_blocks`, at most 1,024 rows, through its index), for each
  raw block that does not decode or whose chunk was moved one read of its group's ticks row (at most 64 rows of at
  most 8 478 744 bytes per series, each decoded once), and for each moved row two binary searches (against the spans
  of the rows met in place, and in the result's gaps for a rolled-up day); no other read of the series' data. On a
  store without damaged or moved rows the spans are empty, and the added work is one indexed quarantine read per
  series that returns no row. The time this adds to a chart reply was not measured (2026-12-29).
- Each part: the query's range (`from` < `to`, timestamps), then one entry per envelope, in the reply's order: its
  spans (list ≤ 256 of `from` < `to` within the range, in time order without overlap, with the cause of v10: 1 a
  stored row that does not decode, 2 one moved to quarantine) and their count left out (u32, above 0 only with 256
  spans). The decoder refuses a range that does not end after it starts, a count of entries other than the envelopes'
  (or above 64), and each rule of v10's spans, each with its own error (`tests/v11.rs`). The window takes any spans
  without failing (AGENTS.md §15): it cuts them to the answer's range, leaves out the empty and reversed ones, merges
  the overlapping ones and keeps the newest 256 per series (`history::NotRead`), and draws the parts of no data inside
  them as not read ([ui.md](ui.md), UIR-28).

- Each subscription reads the live ring at a position of its own (§6.5). A slow subscriber receives `Lagged` and never
  blocks the assembler. Results have no hole or duplicate at the seam between the live ring and the store.
- `Explain` re-runs the classifier with tracing over raw data, which is kept as long as the history size in Settings
  says (30 days by default; [analytics.md](analytics.md) §12).
- `QuerySeries` results equal direct store reads (M3a test).

### 6.4 Wire layout v1 (M3a.1)

Chosen in M3a.1 where §6.3 left the layout open, as the simplest bounded design; code in `perfy-wire::ui`, golden
frames in `crates/perfy-wire/tests/golden/`. Primitives as in §2.2.

- Client message: `tag, req_id, body`. Reply: `tag, req_id, body`. Push: `tag, sub_id, body`. Error:
  `0xFF, req_id (option), code (u16), detail (text ≤ 256 B)`. Client tags are `0x01-0x7F` and server tags `0x80-0xFF`,
  so a message sent in the wrong direction is an unknown tag.

  | Tag | Message | Body |
  |---|---|---|
  | `0x01` | `Hello` | `proto_version` (u32), `build_id` (text ≤ 64 B), `client_kind` (u8) |
  | `0x02` | `Status` | – |
  | `0x03` | `Diagnostics` | `quick_check` (bool) |
  | `0x04` | `Catalog` | `epoch` (u64) |
  | `0x05` | `Inventory` | – |
  | `0x06` | `QuerySeries` | `ids` (list ≤ 64 of u32), `from`, `to` (timestamps), `px` (u16, 1-8192) |
  | `0x07` | `Subscribe` | selection: `1` all, or `2` and ids (list ≤ 1024) |
  | `0x08` | `Unsubscribe` | `sub_id` (u64) |
  | `0x09` | `Cancel` | `req_id` (u64) |
  | `0x0A` | `Annotate` (v2) | `from`, `to` (timestamps), `kind` (u8), `text` (text ≤ 480 B) |
  | `0x0B` | `Mark` (v2) | `action` (u8: 1 start, 2 stop; 3 start and 4 stop with a root, DEC-99 item 4; 5 start with a root and a workload, DEC-172), `label` (text ≤ 64 B), `run` (option of `wall_us` (u64), `exit_code` (u32), `cpu_us` (option of u64)), with codes 3 to 5 `root` (`pid` (u32), `create_time` (i64)), with code 5 then `workload` (u8 workload code: 8 RENDER only; `perfy run --workload render`; a start without it is BUILD; a new value of an existing message, so no protocol raise: the build ids must match, §2). Codes 1 and 2 keep the M7b bytes, so protocol 2 is unchanged for M7b clients; an M7b collector refuses codes 3 and 4 and `perfy run` sends the mark again without the root |
  | `0x0C` | `Advice` (v2) | `at` (option of timestamp) |
  | `0x0D` | `Compare` (v2) | `a_from`, `a_to`, `b_from`, `b_to` (timestamps), `workload` (option of u8), `label` (option of label) |
  | `0x89` | `Advice` reply (v2) | `AdviceReply`: `at`, `inventory_at` (option), `from`, `to`, versions (≤ 16), inputs (≤ 16 texts), day-0 items (≤ 48), workload blocks (≤ 8), cross-workload items (≤ 16), events (≤ 256 of time, kind u8, text) |
  | `0x8A` | `Compare` reply (v2) | `CompareReply`: filter, sides A and B (name, from, to, units, labelled seconds), metrics (≤ 16 of name, unit, higher-is-better option, estimates A, B and B − A as n, mean, interval bounds options; f64), limiter pairs (≤ 32), warnings (≤ 16), not-checked lines (≤ 16) |
  | `0x0E` | `Processes` (v3) | – |
  | `0x0F` | `Timeline` (v3) | `from`, `to` (timestamps, `from < to`), `per` (u8: 1 second, 2 minute), `workload` (option of u8, 1-8) |
  | `0x10` | `Explain` (v3) | `at` (timestamp) |
  | `0x11` | `Health` (v3) | – |
  | `0x12` | `QuerySeriesMeans` (v3) | as `QuerySeries` |
  | `0x8B` | `Processes` reply (v3) | option of snapshot: group id (u16), tick, `interval_us` (u64, 1 µs to 1 h), rows (list ≤ 32, each (PID, CreateTime) once) of `pid` (u64), `create_time` (i64), `parent_pid` (u64), image (text ≤ 260 B), `cpu_time` (option of i64 ≥ 0), working set, private bytes (u64), I/O read and written (options of u64), threads (u32), busiest-thread fraction (option of finite f64 ≥ 0), busiest thread id (option of u64), saturated threads (u32), `in_run` (bool), GPU use (option of three finite f64 ≥ 0); other bucket (processes u32, CPU time i64 ≥ 0, private bytes, I/O bytes); foreground (option of `pid`, `create_time`, naming one of the rows) |
  | `0x8C` | `Timeline` reply (v3) | `from` < `to`, `per`, `workload` (option), runs (≤ 4096) of `from` < `to`, `seconds` (u32), state (u8: 1 idle, 2 limited, 3 unconstrained, 4 capped), limiter (option of name), resources on (≤ 8 names), workload (option), confidence (option of f32 0-1), reason (option of name), tags (≤ 24 names); runs left out (u32); episodes (≤ 256) of start ≤ end, resource (name), sustained (bool), confidence (f32 0-1), workload (option), tags (≤ 24), top images (≤ 3 of text ≤ 1024 B and share); episodes left out; sessions (≤ 256) of start ≤ end, workload (1-8), seconds, limiters (≤ 8 of name and seconds), top images (≤ 3), fps p50 and p1 (options of f32); sessions left out; events (≤ 256, as `AdviceReply`); notes (≤ 8 texts). A name is 1 to 64 B |
  | `0x8D` | `Explain` reply (v3) | `at`, `from` (≤ `at`, the warm-up start), lines (≤ 512 texts ≤ 1024 B) |
  | `0x8E` | `Health` reply (v3) | option of page counts (page size, page count, freelist count), option of classifier counters (6 × u64), option of frame-timing counters (3 × u64), `disk_full`, `store_error` (bools) |
  | `0x8F` | `SeriesMeans` (v3) | as `SeriesData`, each column followed by its mean (f32, min ≤ mean ≤ max) |
  | `0x13` | `Sessions` (v4) | `from`, `to` (timestamps, `from < to`), `workload` (option of u8, 1-8) |
  | `0x14` | `AdviceStatus` (v5) | – |
  | `0x15` | `QuerySeriesCoverage` (v6) | as `QuerySeries` |
  | `0x92` | `SeriesCoverage` (v6) | as `SeriesMeans`, each envelope's id followed by its `period_us` (u64, 1 µs to 1 h) and each column's mean by its sample count (u32 ≥ 1) |
  | `0x16` | `Settings` (v7) | – |
  | `0x17` | `SetRetention` (v7) | `choice` (u8, 1-7; any other code refused) |
  | `0x18` | `SetRecording` (v7) | `on` (bool) |
  | `0x19` | `HistorySpan` (v8) | – |
  | `0x94` | `HistorySpan` reply (v8) | `now` (timestamp); `raw`, `minute`, `history` (options of timestamp, each ≤ `now`) |
  | `0x93` | `Settings` reply (v7) | `choice` (u8, 1-7); `pending` (option of `kept` (u8, 1-7, a higher code than `choice`: it keeps more), `not_before`, `at` (timestamps, `not_before ≤ at`), `raw_before`, `minute_before`, `history_before` (options of timestamp, each ≤ `at`)); recording (u8: 1 on, or 2 stopped followed by `since` (timestamp)); `error` (option of text, 1 to 256 B); profile: `raw`, `minute`, `hour`, `rest` bytes per recorded day (options of u64), `overhead_permille` (option of u32), `recording_permille` (option of u32, ≤ 1000), `observed_days` (u32). A reply filled to every cap is a 395 B payload, a request at most 12 B |
  | `0x91` | `AdviceStatus` reply (v5) | `computed_at` (option of timestamp), `running` (bool), `evaluations` (u32), `last` (option of `started` (timestamp), `total_us` (u64), `outcome` (u8 1-4), parts (≤ 32 of name (text ≤ 1024 B) and µs (u64)), `error` (option of text ≤ 1024 B)) |
  | `0x90` | `Sessions` reply (v4) | `from` < `to`, `workload` (option; every session is of it), sessions (≤ 1024, by start) of start ≤ end, workload (1-8), seconds (u32), states (≤ 4 of state u8 and seconds, each state once), limiters (≤ 8 of name and seconds), peaks (≤ 8 of name and score f32 0-1), top images (≤ 3), fps p50 and p1 (options of f32 ≥ 0); sessions left out (u32); events (≤ 512, by time, as `AdviceReply`'s with kinds 1-9, and 10-11 since v7); events left out (u32); notes (≤ 8 texts) |
  | `0x1A` | `QueryRecords` (v9) | groups (list of 1 to 4) of `component` (u8, 1-3; any other code refused) and `ids` (list of 1 to 16 u32, strictly increasing); at most 32 ids in all |
  | `0x95` | `Records` reply (v9) | groups (list of at most 4) of `since` (option of timestamp) and `record` (option of `at` (timestamp, at or after `since`) and `mean` (finite f32)). A request at every cap is a payload of at most 180 B, a reply of at most 116 B |
  | `0x1B` | `TimelineNotRead` (v10) | as `Timeline` (`0x0F`) |
  | `0x96` | `TimelineNotRead` reply (v10) | the body of the `Timeline` reply (`0x8C`) byte for byte, then not-read spans (list ≤ 256, in time order without overlap, each within the reply's range) of `from` < `to` (timestamps) and `cause` (u8: 1 does not decode, 2 moved to quarantine; any other code refused), then `not_read_left_out` (u32, above 0 only with 256 spans). 256 spans add at most 5 383 B to the `Timeline` reply, so a reply filled to every cap still fits the 16 MiB frame (`the_timeline_not_read_reply_filled_to_every_cap_fits_in_a_response_frame`) |
  | `0x1C` | `QuerySeriesNotRead` (v11) | as `QuerySeries` (`0x06`) |
  | `0x1D` | `QuerySeriesCoverageNotRead` (v11) | as `QuerySeries` (`0x06`) |
  | `0x97` | `SeriesDataNotRead` reply (v11) | the body of the `SeriesData` reply (`0x86`) byte for byte, then `from` < `to` (timestamps: the query's range), then one entry per envelope in the reply's order (list ≤ 64, of exactly as many entries as envelopes): not-read spans (list ≤ 256, as in `0x96`, each within `from` to `to`) and their count left out (u32, above 0 only with 256 spans). The part adds at most about 345 KB (64 series of 256 spans of the widest times), so a reply filled to every cap still fits the 16 MiB frame (`the_replies_filled_to_every_cap_fit_in_a_response_frame`, the coverage form about 15.9 MB) |
  | `0x98` | `SeriesCoverageNotRead` reply (v11) | the body of the `SeriesCoverage` reply (`0x92`) byte for byte, then the part of `0x97` |
  | `0x81` | `HelloAck` | the server's `proto_version` and `build_id` |
  | `0x82` | `Status` reply | service state (u8: 1 starting, 2 running, 3 stopping), `config_error`, `no_agent_in_session` (bools), sources (list ≤ 256 of source name, `SourceStatus`) |
  | `0x83` | `Diagnostics` reply | `proto_version`, `build_id`, `uptime_us`, `last_stage_commit` (option), `db_bytes`, `wal_bytes`, `quick_check` (1 not run, 2 ok, 3 failed + detail), providers (list ≤ 256 of source, status, samples, CPU µs), process CPU µs, working set, private bytes, stored samples, stored sample bytes (read from the store at most every 10 minutes, N3-CPU-DIAG, by a below-normal thread of its own off the request path, N4-F01-04: a request answers at once with the last totals, and before the first totals of a service start waits for that read instead of answering 0, next step 45, for at most 1 s, then answers 0 with the rest of the reply, N4-COL-05; the read is interrupted after 30 s, N4-DSR-F-03, and one cut short or failed stores no totals, is logged once per run of failures, N4-F01-03, and is retried 1, 2, 4 and 8 minutes later, then every 10 minutes; the service stop interrupts it and starts no other, N4-F01R-02) |
  | `0x84` | `Catalog` reply | `1` unchanged + epoch, or `2` + epoch + entries (list ≤ 16 384, ids strictly increasing) of series id, metric, entity, source, unit (u8), kind (u8), resolution (finite f64 > 0), counter bits (option, 1-64) |
  | `0x85` | `Inventory` reply | option of snapshot: `taken_at`, items (list ≤ 4096 of key, value); key = lower-case dotted words ≤ 96 B, value = text ≤ 1024 B; the latest snapshot's items, then the `gone.*` items of the last-known names (LE-11, below) |
  | `0x86` | `SeriesData` | tier (u8: 1 raw, 2 L1, 3 L2), envelopes (list ≤ 64) of series id, columns (list ≤ 8192 of index (u16, strictly increasing, < 8192), first, min, max, last as f32), gaps (list ≤ 1024 of `from` < `to`, reason u8: 1 unknown, 2 suspend, 3 service stopped, 4 crash, 5 disk full, 6 time step, 7 recording stopped (v7)) |
  | `0x87` | `Subscribed` | `sub_id` (u64) |
  | `0x88` | `Ack` | – |
  | `0xC0` | live frame push | group id (u16), tick, samples (list ≤ 4096, series ids strictly increasing) of series id, flags (u8, known bits only), value (option of finite f64) |
  | `0xC1` | `Lagged` push | frames dropped (u64) |
  | `0xFF` | `Error` | as above |

- `SourceStatus`: u8 tag (1 ok, 2 degraded, 3 unavailable, 4 disabled), then the `ReasonCode` (u16) and, for degraded
  and unavailable, the detail (text ≤ 256 B). Unknown reason, unit, kind and error codes are refused.
- Error codes (u16, append-only, golden `tests/golden/error-codes.txt`): 1 `ProtocolMismatch`, 2
  `ClientKindNotAllowed`, 3 `HelloRequired`, 4 `Malformed`, 5 `TooLarge`, 6 `BadRequest`, 7 `UnknownSeries`, 8
  `QuotaExceeded`, 9 `Timeout`, 10 `Cancelled`, 11 `Unavailable`, 12 `Internal`, 13 `NotAllowed` (v7: a
  configuration change from a SID that is not a configured reader, §6.2).
- Every reply filled to all its caps fits in a 16 MiB frame (the largest is `SeriesCoverageNotRead`, tag `0x98`), and
  every request filled to its caps in a 64 KiB frame (tests of `perfy-wire`).
- The inventory snapshot is a flat key/value list; `QuerySeries` values are f32 (design review A5).

### 6.5 Implementation (M3a.2-M3a.6, console host)

- Crates: FFI in `perfy-win` (`pipe`, `sddl`, `token`, `sched`); names, descriptors, framed connections, the
  `Listener` and the authenticating `Client` in `perfy-ipc`; the UI session, query pool and live ring in
  `perfy-collector::ipc`. The console host serves the pipe with `--pipe <name>` or `PERFY_PIPE`; the pipe is created
  before the runtime starts, so a taken name stops the host before anything runs. `--source synthetic` gives two
  deterministic 1 Hz series for the end-to-end tests.
- Limits: 16 connections in all (an extra connection is closed at once), 8 per pipe and Windows session of the
  client (`Limits::per_session`, R476-B5: counted from the connection's start, `GetNamedPipeClientSessionId` needing
  no byte; beyond, `QuotaExceeded` and the connection closed at once, before the `Hello` wait; one account kept
  every connection of a pipe with silent connections before, each held until its `Hello` time-out; 8 lets a user
  and an administrator's elevated CLI of one session have their 4 each; residual: two sessions of one account fill
  a pipe), 4 per caller SID (counted after the first frame, which identification needs), `Hello` within 2 s, 10 min idle (a live subscription counts as activity), 5 s
  write timeout per message plus 1 s per MiB, 8 subscriptions per connection, 64 KiB pipe buffers. A message is
  written from the pipe's write slot (an overlapped write needs a buffer that outlives a cancelled call); after each
  write the slot keeps at most 64 KiB (`perfy_win::pipe::WRITE_KEPT`, R476-B7: it kept the largest reply, up to
  16 MiB per connection). Item 539: a UI-pipe session encodes each message after its frame prefix in one buffer
  (`ServerMessage::to_frame`; the buffer of a `SeriesData`, `SeriesMeans` or `SeriesCoverage` reply, or of a v11
  not-read form of one, allocated at
  its encoded length, the others grown as they are encoded) and hands that buffer to the slot (`Pipe::write_owned`,
  which ends a write still pending on the slot before it frees the slot's old buffer, SG1A-F10) instead of copying
  it, and drops a reply once encoded, before its frame is written; every other framed write
  (`FrameConn::write_payload`) hands its frame over too. Item 595: a handed-over buffer above 64 KiB is freed whole
  once written, not shrunk to 64 KiB as after `Pipe::write_all`: the next handed-over write replaces the slot's buffer,
  so a shrunk one cost a reallocation and was then freed unused.
- Kept blocks (item 506, `perfy-collector` `ipc::kept_reads`): a connection's `QuerySeries` requests read the raw tier
  through the decoded sealed blocks of each series' last read of sealed blocks (`StoreView::query_series_kept`), so
  `perfy export`'s 2 h windows decode a compacted day once per series instead of once per window while the day's
  blocks fit the connection's budget; past it, the blocks read first stay and the others are decoded at each window
  (16 MiB holds about a quarter of the 67.5 MiB that a compacted day of 488 series takes,
  [overhead.md](../dev/overhead.md) §4.5). A kept block is used only when the request's snapshot holds the bytes it
  was decoded from, so the reply is that of a request without it (BC-99, BC-3300). Bounds (`Limits::kept_*`, set by
  V5): at most 16 MiB per connection and one connection of the pipe server at a time (the others read as before);
  dropped 60 s after the connection's last `QuerySeries` that read sealed blocks through them, as soon as a request
  leaves them empty (a chart that follows the live end reads only the open block), and when the connection ends;
  used by one request at a time. `QuerySeriesNotRead` (v11) reads as `QuerySeries`, through the same blocks;
  `QuerySeriesMeans`, `QuerySeriesCoverage` and `QuerySeriesCoverageNotRead` read as before.
- Requests are answered one at a time per connection, so `Cancel` always finds its request answered and returns
  `Ack`. `Inventory` returns the last stored snapshot, read on the query pool (since track W; before, no snapshot),
  and none before the first snapshot or while the store cannot be read: the UI refreshes it every 5 s and an error
  would cost it the connection. The reply is built once for the snapshots the store holds and kept (item 258): a
  request reads the store's inventory identity (the id and time of the newest snapshot row, through the primary key;
  R476-B2: the number of snapshots it read before counted every row every 5 s) and answers
  with the kept reply while that identity is the one it was built for, without reading a snapshot row; a reply
  whose last-known names are not final is not kept. Its keys include `gpu.N.name` (the D3DKMT adapter string) and `net.N.entity` with
  `net.N.alias` (the interface alias, user text, escaped) for UIR-23. After the snapshot's items come the last-known
  names of the GPUs and network adapters it no longer lists (LE-11, DEC-173; [storage.md](storage.md) §4, read at
  most 250 ms and kept per latest snapshot by `ipc::last_names`; a read cut at 250 ms is used but not final, and it
  or a failed read is read again at a request 60 s later at the earliest): `gone.gpu.N.device` (PCI ids, upper
  case), `gone.gpu.N.name`, `gone.gpu.N.kind` (`discrete` or `integrated`), `gone.net.N.entity` (`net/{guid}` in
  lower case), `gone.net.N.alias`, at
  most 64 devices, each name escaped and cut to 120 B, never past the 4096 items. The layout and the protocol
  version are unchanged: a client that does not know the `gone` family ignores it, and a reply without it (an older
  service, an empty store, a failed read) names a removed GPU by its PCI ids. They are not facts of the snapshot:
  the hardware report and the inventory tables leave them out. `Catalog`'s epoch is the catalogue
  length (the catalogue is append-only). The `Catalog` reply is kept, shared by the connections, with the
  writer's catalogue revision ([storage.md](storage.md) §4, item 258): the revision and its value, read before
  the store read the reply came from; a request answers from it without a store read while both are the same,
  with the bytes of a reply read again. A failed read, or one that finds a series without a valid description,
  is not kept, and before the writer thread runs nothing is kept. A `QuerySeries` reply carries the coarsest tier among its series. Gap
  reasons (plan step S6) come from the stored events around each gap: since item 311 a gap is sent in parts that
  touch, each with the cause of its own time (`StoreView::gap_parts`, [storage.md](storage.md) §5), then merged to
  the wire's cap of 1024 per series, the parts of one gap first (no data lies between them), a merged gap taking the
  highest-priority cause of what it joins (`ipc/handlers.rs` `merge_gaps`): 7 recording stopped, 2 suspend, 5 disk
  full, 6 time step, otherwise 1 unknown; 3 service stopped and 4 crash are not told apart from unknown, and a failed
  event read gives each gap whole as unknown (`ipc/handlers.rs` `gap_reason`, `gap_parts`). `QuerySeriesMeans` and
  `QuerySeriesCoverage`, and the v11 forms, carry the same reasons.
- Store reads run on 4 above-normal threads with a queue of 16 (`Unavailable` when full) and a 5 s timeout
  (`Error{Timeout}`). The SQLite statements of a timed-out read are interrupted (`perfy_store::interrupt`,
  T3-F01: the caller repeats the interrupt for at most 250 ms until the job ends), and a job whose caller was
  answered `Timeout` before a thread took it is dropped unrun (BC-641). The job and its caller share one
  deadline, and a job dropped at it is answered `Timeout`, not `Unavailable` (T3-F03). A job that panics is answered with `Error{Internal}` and its thread takes the next
  job; `QuerySeries` ranges outside 2000-01-01 to 2200-01-01 UTC get `BadRequest` before any read (SG2 B1-F01,
  BC-66).
- Stop (SG2 B1-F02, BC-67): the host sets the pipe's stop flag, stops the runtime and flushes the store first, then
  waits at most 2 s (`Layout::stop_wait`) for the connections and the query pool; sessions check the flag before
  every push, cap their writes at 200 ms once it is set, and send at most 4 ring batches per subscription and round.
  Queued queries are dropped at the stop. A client that reads slowly therefore cannot delay the final flush.
- Live ring: 15 min of frames, at most 16 384 frames and 2^20 samples, fed by the runtime's sink after the writer's
  queue. `Subscribe` starts at the ring's oldest frame (the backlog) and follows it; a client takes the store's data
  before the first pushed tick of a group and the pushes from there (no hole or duplicate, tested with the real
  writer). A subscriber behind the ring receives `Lagged{dropped}` and continues at the oldest frame; frames above
  4096 samples are pushed in parts with the same group and tick. The frames read for the pushes take one token of
  the caller's request budget per 64 (`session::FRAMES_PER_TOKEN`, R476-B4), also with an empty id list: a replay
  of the whole ring is up to 256 tokens, so a caller that subscribes again and again has its replays served at
  normal priority once its budget is spent; live frames, about ten a second, cost a token every few seconds. The
  pushes leave 20 tokens (`budget::PUSH_RESERVE`, one second of the rate) to the caller's requests (R476b2): the
  window subscribes, then refreshes on the same connection, and a full replay (about 9 000 frames, 140 tokens) took
  the whole burst, so its start refresh ran at normal priority. A connection a Windows session holds beyond its 8 is
  logged as a warning, as a caller's fifth.
- Measured: `GetNamedPipeServerProcessId` and the descriptor read through a client handle describe the pipe, that is
  its creator, not the instance that answers: a client connected to an instance that another process added still
  sees the creator's PID and owner. The client checks therefore authenticate the name's creator, and they hold only
  because no client ACE allows adding instances (`FILE_CREATE_PIPE_INSTANCE`). A squatter that fills the instance
  slots of a running server's own name is reported with its PID unknown.
- Free text (M3a.8): every error detail the session sends and every provider status detail in `Status` and
  `Diagnostics` passes through `perfy_model::sanitize` with a `Redaction` of the data directory (`<data>`) and of
  user-profile folders (`%USERPROFILE%`), within the 256-byte detail cap. The CLI client (`client`, `ClientError`) prints
  server text through `sanitize::text`; it never trusts the server's escaping.
- `Diagnostics` (M3a.11): the working set and private bytes of the host (`K32GetProcessMemoryInfo`) and the last
  stage commit (the writer thread's clock time after the command that committed a stage row, read by the host from
  the writer's status every 5 s, so up to 5 s old). `Status.config_error` reports a rejected `config.toml` (M3a.9).
- Protocol 3 (track W): the runtime's sink keeps the latest process rows in the live ring (`LiveRing::set_processes`,
  with the tick of the previous section of each group for the interval); `Processes` answers from memory without
  the pool. `Timeline`, `Explain`, `Health` and `QuerySeriesMeans` run on the query pool; `Explain` holds a per-SID
  slot (`Context::begin_explain`) that the pool job releases when it ends. Costly store reads (`QuerySeries`,
  `QuerySeriesMeans`, `QuerySeriesCoverage`, `Timeline`, `Sessions`, `Compare`, `Advice`, `Explain`, `HistorySpan`,
  `QueryRecords`, `TimelineNotRead`, `QuerySeriesNotRead`, `QuerySeriesCoverageNotRead`) also take one of 2 job slots
  per caller SID
  (`Limits::jobs_per_caller`, `Context::begin_job`), released when the pool job ends, also after its request timed
  out; a third gets `Unavailable` ("2 store queries of this account are still running; retry later") without
  reaching the pool, so one caller that re-sends a slow request on its 4 connections holds at most 2 of the 4
  threads, and `Catalog`, `Inventory` and `Health` keep a thread (CR-R10-F02). Requests are still answered one at a time
  per connection, so `Cancel` cannot interrupt an `Explain`: the 5 s query timeout bounds the wait, and the slot
  bounds the work in the background to one recompute per caller. Since item 572 the job also reads in its read turn
  (`read_turns`, [analytics.md](analytics.md) §11.3): it waits while the Advice evaluation, another caller's `Explain`
  or a relabel step reads, so the process runs one recompute at a time and holds the machine facts of one range (up
  to 54 MB at the caps of `MachineFacts::from_items`); a job still waiting at its request's deadline (the 5 s query
  timeout, counted from the request), or one that starts after it, does not read, and its caller has the request's `Timeout`, which the window's
  Explain panel shows as for any request past the query timeout (its status says "the service took too long to
  answer; try again later"); this happens when what it waits for still holds its turn about 5 s after the request:
  an Advice evaluation (on the 7-day store of analytics.md §14 an evaluation took 0.6 s on a calm PC, and up to
  16.6 s, once more than 35 s, while other builds loaded it), other callers' `Explain`s ahead of it (0.6 to 1.3 s
  each on the store at the caps of `MachineFacts::from_items`), or a relabel step, which also holds its turn while it
  waits for a series registration inside a step (at most 30 s in all, the wait for room in the writer's queue
  included; the full-disk check before each block runs without the turn). When an Advice evaluation or another `Explain` ends while the relabel waits, the relabel has the
  next turn, so that two callers asking again at once cannot hold it off (analytics.md §11.3): an `Explain` that
  waits then also waits for that one step. The Advice evaluations and the `Explain`s that wait take the turn in the
  order they asked for it (item 612; analytics.md §11.3): an evaluation reads before the `Explain`s asked after it,
  not after a stream of `Explain`s that each took the turn first (item 603; a stream that lasted its whole 10 s had
  it read beside one, analytics.md §12), and an `Explain` waits only for the evaluations asked before it, so a
  reader that keeps the background worker's four timed slots busy, or callers asking the pool's `Advice` again at
  once, delay another caller's `Explain` by at most those evaluations (from item 603 to item 612 each new evaluation
  went first, and the `Explain`s asked meanwhile got the `Timeout` above). An `Explain` asked during a long
  evaluation still gets that `Timeout`. An `Advice` evaluated on the pool, when the
  background worker did not start, takes the same turn, and since item 602 waits for it as an `Explain` does: at
  most until its request's deadline (the 5 s query timeout, counted from the request; the worker's evaluations wait
  up to 10 s). A job still waiting at that deadline neither takes the turn (it reads nothing) nor
  evaluates (`AdviceStatus` records no evaluation for it); its caller has the request's `Timeout`, and the job
  leaves its query thread and its job slot at once, where before it waited up to 10 s, so that two reader accounts
  sending two such requests each held the 4 query threads and the other readers' queries timed out. The refusals
  that clear by themselves (the pool queue full, the job slots, a running `Explain`) end with `perfy_wire::ui::RETRY_LATER` ("retry later");
  `ErrorReply::is_busy` is true for them and for a request's `Timeout`, and the window handles such a reply as its own
  time-out (BUSY-1, DEC-134): the busy notice, the values kept, the request or the status refresh asked again on the
  backoff, never a lost connection (H3-03). An error without a request (`idle for too long`) still ends the pipe.
  Not done in v3: `Explain` of an episode id
  (episodes carry no id on the wire; the client explains a second of the episode), gaps per cause in `Health` (no
  machine-level gap series yet).
- Not yet: `quick_check` on demand; per-provider CPU time (the runtime measures call durations, not thread CPU time;
  reported as 0); the owner-only DACL of the console host's data directory.

## 7. Agent pipe `\\.\pipe\Perfy.Agent.v1`

### 7.1 Security descriptor and identity

- Same descriptor as the UI pipe, with the same reader ACEs. A non-reader's agent is refused and exits
  ([architecture.md](architecture.md) §6); a denied open by an agent that still passes its start check is a squatted
  name or a configuration change, retried after a long wait (SG3A-F01).
- The agent authenticates the server as in §4 before sending anything.
- Agent identity = client session id (`GetNamedPipeClientSessionId`) + token user SID (checked impersonation). The
  image path (NtQuerySystemInformation class 88) is logged as a
  diagnostic only: any process of the reader can start the real agent suspended and inject code, so the path is not
  authentication.

### 7.2 Messages

| Direction | Messages | Milestone |
|---|---|---|
| agent → collector | `Hello` (the UI layout, client kind 3), `Heartbeat` | M4a |
| agent → collector | `Gpus` (the series declaration, "SeriesRegister" in the design), `GpuStatus`, `Samples{qpc, values}`, `Foreground` (PID, CreateTime and image name, never a path; M8.18), `InputIdle`, `GameMode`, `BitLocker` | M4a, M8.18 |
| agent → collector | `Cooler`, `CoolerStatus` (protocol 2), `GameListed` (3), `WslConfig`, `Displays` (4), `GameBar` (5), `ForegroundRefresh` (6), `ForegroundDisplay` (7) | M9.9, X3D-PLACEMENT, items 222, 223, 395, 406, 466 |
| collector → agent | `HelloAck` or `Error` (the UI layouts), `Shutdown{reason}` | M4a |
| collector → agent | `Configure` (enumerated settings only, never paths or strings) | M4a |

The agent sends a `Heartbeat` after 5 s without another message, and the collector closes a connection silent for 15 s.
The collector derives the Interactive flag from `InputIdle` and
stores only that flag, never raw idle times. Window titles are never collected.

Implemented (`perfy_wire::agent`, agent protocol version 7; version 1 was M4a.1): the handshake reuses the frozen UI
layouts (the agent's first message is the UI `Hello` with client kind 3, answered by the UI `HelloAck` or `Error`);
later agent messages carry no request id. Agent to collector (tags 0x20-0x27, and 0x28-0x2F of the later versions
below; payload at most 16 KiB): `Heartbeat` (at least every 5 s), `Gpus` (the `SeriesRegister`: at most 8 GPUs by PnP
instance id, each with the supported metrics of
the closed `AgentMetric` enum and the unsupported ones with a `ReasonCode`; at most 256 series; lists in strictly
increasing code order), `Samples{qpc, values}` (at most 256 GPU values in SI units), `Foreground` (agent protocol 2,
M8.18: the foreground process's PID (u32), CreateTime (i64, 100 ns since 1601) and image name of 1 to 260 bytes without
path separator, colon or control character, or none; protocol 1 carried the image name only), `InputIdle{idle_ms}`,
`GameMode` (on, off), `BitLocker` (drive letter and raw `System.Volume.BitLockerProtection` value, or 255 when it was
not read, item 460; letters in increasing order) and `GpuStatus` (the agent's GPU source status; since CP.1 the merged
status of its AMD and NVIDIA sources: `Ok` when either runs, otherwise the most telling reason with each vendor's
detail). Collector to agent (tags 0xA0-0xA1, at most 4 KiB): `Configure{gpu, gpu_interval_ms}` (a multiple of 250 ms in
250-5000; the collector sends 1000) and `Shutdown{reason}` (1 stop: reconnect later; 2 maintenance,
3 duplicate and 4 recording stopped: exit). The collector sends reasons 1 and 4 only: a second agent of a session gets
`QuotaExceeded` (below), and during an MSI upgrade the service stops (reason 1) and Restart Manager closes the agent
([architecture.md](architecture.md) §6). Reason 4 (#88, DEC-184) is sent to a connected agent when recording
stops and in place of the `HelloAck` while it is stopped; the agent's next start is the window's after a restart of
recording (RS-5) or the next sign-in. It was added as a new value, without a new agent protocol: agent and collector of
one build only talk (§2.3), and the agent already exits on every reason but stop. The agent starts its sources at its
first `HelloAck` and keeps them across reconnections;
a `Shutdown` in place of the `HelloAck` is obeyed the same way (stop: retried; any other reason: the agent exits
without having built a source, so it loads no vendor library; #88, DEC-184). Golden frames
`perfy-wire/tests/golden/agent-*.hex`; campaigns of 10^5 cases per decoder in
the default tier and 10^6 in `slow`.

CP.1 (no new agent protocol; agent and collector of one build only, checked at the `Hello`): `AgentMetric` codes
13-26 carry the NVML metrics of NVIDIA GPUs (source `nvml`: utilisation, memory-controller activity, clocks, die
temperature, board power, fan duty up to 2.0, VRAM used, P-state, clock-event reasons, PCIe throughput, generation and
width); the agent declares the AMD GPUs first, then the NVIDIA ones, in its one `Gpus` list (sensors.md §5.7).

GPU-POWER-CAP (#79, no new agent protocol, as for CP.1): `AgentMetric` codes 27 `PowerLimit`
(`gpu.power.limit`, W, 1-2000) and 28 `HotspotLimit` (`gpu.temp.hotspot.limit`, °C, 50-150), source `adlx`: the
manual power limit read with the ADLX tuning getters (never a `Set*` call) and converted with the board-power sensor
range maximum, and the hotspot sensor range maximum. The agent sends a limit only within those bounds
(`monitor::power_cap_w`, `monitor::hotspot_limit_c`); the collector keeps any finite value, and the assembler flags
one outside the catalogue's plausible range (0-3000 W, -40-200 °C; [metrics.md](metrics.md)) IMPLAUSIBLE, as for
every metric (DEC-125); the classifier uses a limit only within 1-2000 W and 50-150 °C (`score::GPU_POWER_CAP_W`,
`signals::temperature_limit_c`). Declared supported when known at open, or at the first re-read
that gives it (a new `Gpus` right before that read's `Samples`; a declared limit is never withdrawn), sent with every
read, re-read every 60 s; after a failed re-read no power limit is sent until a good one, while the hotspot limit, which
needs no tuning read, still is (N4-GPUCAP-02). Review: docs/security/audits/N3-review-2026-10-19-gpucap.md.

Item 411 (G-12, no new agent protocol, as for CP.1): `AgentMetric` codes 29 `NvmlPcieGenerationMax`
(`gpu.pcie.gen.max`, 1-8) and 30 `NvmlPcieWidthMax` (`gpu.pcie.width.max`, lanes, 1-32), source `nvml`: the highest
PCIe link generation and width that the card and the system allow, read with the read-only getters
`nvmlDeviceGetMaxPcieLinkGeneration` and `nvmlDeviceGetMaxPcieLinkWidth` and declared like the other NVML metrics (a
driver without them declares them unsupported). Agent and collector of one build only talk (§2.3), so an older peer
never sees the codes.

Agent protocol version 2 (M9.9): two more agent messages, tags 0x28 and 0x29: `Cooler{qpc, values}` (at most five
values of the closed `CoolerMetric` enum, each metric once: coolant temperature, pump speed and duty, fan speed and
duty, SI units) and `CoolerStatus` (the agent's cooler source status). The collector keeps every finite value (a
value outside the catalogue's plausible range is stored flagged IMPLAUSIBLE, DEC-125; `perfy_model::board::range` is
the wire's documented range, not applied), at most two messages a second, with read times that never go back
(`agent_hub::cooler_in`). Version 1 agents are refused like any other version.

Agent protocol version 3 (X3D-PLACEMENT): one more agent message, tag 0x2A, `GameListed{pid, create_time, listed}`
(u32, i64, u8: 1 yes, 2 no, 3 unknown): whether Windows lists the image of the agent's foreground process as a game
(`HKCU\System\GameConfigStore\Children`, undocumented, read best effort by the agent: at most 4096 subkeys, paths of
at most 8 KiB, only the file name compared). Entries without a path (Store titles) are counted: with any of them, an
image that no path names is "no" only when the process is clearly not packaged (its image not under `\WindowsApps\`
and no package identity, `GetPackageFullName`), else "unknown". The agent sends it after each `Foreground` with a
process and when the answer changes (checked every 30 s). The earlier layouts are unchanged; version 2 agents are
refused at the `Hello`. Golden frame `agent-game-listed.hex`.

Agent protocol version 4 (item 222): one more agent message, tag 0x2B, `WslConfig`, the state of the signed-in
user's `%USERPROFILE%` `.wslconfig` (u8: 1 absent, 2 present followed by the 32-byte SHA-256 of the file, 3 larger
than 1 MiB, 4 not read (a folder or a link in its place, a read error), 5 not checked (no profile folder, or one on a
network path, BC-74); an open error that does not show a file there is 5, as in the service). The agent never sends
the file's content; its own source (`wsl`, so that a held file stalls only this read) reads the state at start and
every 600 s and sends it when it changes. The service runs without a user profile, so its own `wsl.config` is `no user profile`; the
hub replaces that inventory value with the agent's (`absent`, `sha256:<hex>`, `too large`, `unreadable`,
`not checked`), and a later snapshot keeps the agent's value. Version 3 agents are refused at the `Hello`. Golden
frames `agent-wsl-config-absent.hex` and `agent-wsl-config-present.hex`.

Also in protocol 4 (item 223; no release used protocol 4 before it): tag 0x2C, `Displays`, the displays the desktop
is shown on now, primary first: a list of at most 16 `ConnectedDisplay{monitor, connection, primary}`: `monitor` is
u8 0 (none) or 1 followed by the monitor's device instance id (text of 1 to 200 upper-case ASCII bytes,
`DISPLAY\<model>\<instance>`, no control character), `connection` a u8 (1 built-in, 2 HDMI, 3 DisplayPort, 4 DVI,
5 VGA, 6 wireless, 7 USB, 8 virtual, 9 other) and `primary` a u8 0 or 1. The agent reads them with
`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` (the service, in session 0, cannot) in its own source (`displays`) every
15 s; it sends the first read at once and a change once two reads in a row agree; a failed read sends nothing. Golden
frame `agent-displays.hex`.

Agent protocol version 5 (item 395, D-04): one more agent message, tag 0x2D, `GameBar`, a u8: 1 installed, 2 not
installed, 3 unknown: whether a package of the family `Microsoft.XboxGamingOverlay_8wekyb3d8bbwe` (the Xbox Game Bar)
is installed for the agent's user. The agent asks `GetPackagesByPackageFamily` (appmodel.h, `perfy_win::package`)
for the count only (null buffers of size zero, so no package name is written); the query answers for the calling
user, so the service in session 0 cannot ask it, and the registry key Microsoft documents for the user's Store apps
is absent on Windows 11 build 26300. A success with no package is "not installed", a short-buffer answer with 1 to
64 packages "installed", and any other answer or error (an error code, a count that does not match the status)
"unknown"; the API is in kernel32 since Windows 8 and imported statically (R399-F01). A query that hangs sends
nothing, and the service keeps the last value (R399-F02). Its own source (`game_bar`) reads it at start and every 600 s and sends it when it changes. The
hub writes the inventory key `game_bar` (`present`, `absent`, `unknown`), which the service does not write, and a
later snapshot keeps the last value while the agent is away. Version 4 agents are refused at the `Hello`
(`ipc::agent_tests::os_an_earlier_protocol_agent_is_refused_with_a_clear_status`); the earlier layouts are unchanged
byte for byte. Golden frame `agent-game-bar.hex`.

Agent protocol version 6 (item 406, REL-F02): one more agent message, tag 0x2E, `ForegroundRefresh`, an option (u8 0
none; 1 followed by an IEEE 754 double, little endian, finite as every float, §2.2): the refresh rate, Hz, Windows runs
the display that shows the foreground window at, where the inventory's EDID values give only the monitor's preferred
timing. The agent reads it in its own source (`refresh`, so that a display driver slow to answer stalls only this
read) with `perfy_win::display::showing`: `MonitorFromWindow` on the foreground window, that monitor's GDI device
name (`GetMonitorInfoW` with `MONITORINFOEXW`), the active display paths whose source has that name
(`QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)`, `DisplayConfigGetDeviceInfo` with
`DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME`), and their `targetInfo.refreshRate`, a rational. None when a step fails,
when the rational has a zero term, when the path's target is not available (a monitor just removed), or when a cloned
source drives its displays at different rates; no window title is read (DEC-80). It looks at the foreground window
and its monitor every second (`GetForegroundWindow`, `MonitorFromWindow`), reads the rate at once when either changed
and every 5 s otherwise (a read costs about 11 µs on the development PC, so the period bounds the seconds a mode change
goes unseen, not the cost), and sends every read, none without a foreground window on a display or when the read
fails. Version 5 agents are refused at the `Hello`
(`ipc::agent_tests::os_an_earlier_protocol_agent_is_refused_with_a_clear_status`), and an agent of protocol 6 refused
by a collector of protocol 5, between an upgrade of the files and the service's restart, keeps running, builds no
source and asks again (`link::tests::os_a_refusal_by_an_earlier_protocol_collector_is_retried_without_starting_a_source`);
the earlier layouts are unchanged byte for byte. Golden frames `agent-foreground-refresh.hex` and
`agent-foreground-refresh-none.hex`.

Agent protocol version 7 (item 466): one more agent message, tag 0x2F, `ForegroundDisplay`, an
option (u8 0 none; 1 followed by a u8 index of at most 15, `MAX_DISPLAY_INDEX`; a higher index is refused in both
directions): which display shows the foreground window, as its index in the inventory's display list, so that the
GAME advice reads the facts (`display.<index>.*`) of the display the game ran on, not those of the primary one. The
agent reads it with each `ForegroundRefresh`, under the same schedule, and sends it right after:
`perfy_win::display::showing` reads, in the same read as the rate (item 483), the connected displays (the list and order of `connected()`, from
which the `Displays` report is made: primary first, one entry per monitor) together with the position in that list of
the display whose active path has the source of the foreground window's monitor (`MonitorFromWindow`,
`GetMonitorInfoW`, `DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME`); `perfy_wire::agent::inventory_index` turns the
position into the inventory index: the place among the report's displays that are not virtual, as the collector
lists them (`connected_display_items` leaves virtual monitors out). None without a foreground window on a display,
when the read fails, on a virtual display, beyond the report's 16 displays, or when a source cloned to several
displays shows the window (no single display, as the rate read gives no single rate for clones at different rates).
Version 6 agents are refused at the `Hello`, and a protocol 7 agent refused by a protocol 6 collector, between an
upgrade of the files and the service's restart, keeps running, builds no source and asks again (the tests of
protocol 6, unchanged); the earlier layouts are unchanged byte for byte. Golden frames `agent-foreground-display.hex`
and `agent-foreground-display-none.hex`. Item 483 (R466-F2, no wire change): the rate and the index of one report
come from one `showing` read (one `QueryDisplayConfig`, each path's source name read once), so they always describe the
same display; two reads could pair one display's rate with another's index during a change of the displays. The index
is a position in the display list of its second: the GAME advice resolves it to the monitor at that position in the
inventory snapshot in effect then ([advisor.md](advisor.md) §6.2), not in today's list.

Server implemented (M4a.1, `perfy-collector/src/ipc/agent_session.rs`, `agent_hub.rs`): the service serves
`\\.\pipe\Perfy.Agent.v1` next to the UI pipe, with the same descriptor and readers; it accepts only the agent
client kind, and the UI pipe refuses that kind. A console-host pipe serves both message sets (§1). After the `Hello`
(the agent protocol of this build, 7 since item 466, and this build's id; an agent of another protocol or build gets
`ProtocolMismatch` with a detail naming both versions and builds, which the agent logs before it retries, and the
collector logs the refusal with the agent's session and PID) the agent is registered with its pipe client's session
id, token user SID and
PID; its image path is logged as a diagnostic. One agent per session: another one of the same session gets
`QuotaExceeded` before `HelloAck`. Then `HelloAck`, `Configure` (`gpu` follows `[vendors] adlx`; sent again after a
reload that changes it), and the data loop: a byte budget of 64 KiB/s with a one-second burst (`QuotaExceeded`), an
undecodable message (`Malformed`) or one the hub refuses (`BadRequest`) closes the connection, and so does 15 s
without a message (three heartbeats). The stop sends `Shutdown{Stop}`. While recording is stopped from Settings
(#88, `AgentHub::recording_stopped`), a `Hello` is answered with `Shutdown{RecordingStopped}` before the agent is
registered, and a connected agent is sent it at once (the hub wakes the session, item 255). `Status.no_agent_in_session` is
true while the active console session (`WTSGetActiveConsoleSessionId`) has no registered agent.

### 7.3 Agent data is untrusted input

- `SeriesRegister` accepts only a closed, compiled-in metric enum, so an agent cannot add free-form names to the
  append-only catalogue. At most 256 series per agent.
- Rate limits: ≤ 2 samples/s per series, ≤ 64 KiB/s per agent.
- Samples carry raw QPC values; the assembler maps them to ticks and sets LATE or STALE ([sensors.md](sensors.md) §14).
- Hardware series (GPU sensors, the AIO cooler) are used only from the agent of the active console session. They are
  cross-checked against the D3DKMT temperature and the PDH GPU engine data; on disagreement they are marked Degraded
  and excluded from advice.
- `Foreground`, `InputIdle` and `GameMode` apply only to the sending agent's own session; a foreground outside
  that session, or in session 0, is refused (M8.19, TM-81).
- `GameListed` is kept only for the agent's current foreground report (same PID and CreateTime; a listing of
  another process is dropped and counted in `stale_listings`, and a new foreground clears it). It is written as
  `session.game_listed` (1 yes, 0 no, STALE when unknown) and changes only the wording of the GAME.cpu1t advice
  (advisor.md §6.2); a tampered agent can make that advice show or hide its Game Bar step, nothing else.
- `WslConfig` is a closed state or a fixed 32-byte hash; it only sets the inventory value `wsl.config`, which the
  WSL advice compares between snapshots. A tampered agent can make that value say a `.wslconfig` exists, is absent
  or changed, nothing else. Only the active console session's agent is used, so after a user switch the value
  becomes the other user's (a `wsl.config` change in the inventory history), and the previous value is kept until
  the new agent reports. The SHA-256 of a short, common file can be guessed by trying likely contents; it is shown
  only on this PC (doctor report, advice evidence), never in the hardware report.
- `Displays` only narrows the `display.*` inventory family to the monitors the service enumerates itself: an
  instance id is matched against the service's own `DISPLAY` list and never stored; an unknown one gives a display
  with its connection only. A report with no display that is not virtual is ignored. A tampered agent can make the
  inventory list fewer, other or more (at most 16) displays and their connections, nothing else.
- `GameBar` is a closed enum; it only sets the inventory value `game_bar`, which D5 (X3D configuration) reads: `absent`
  adds an Info step to install the Xbox Game Bar, every other value adds nothing. A tampered agent can make that step
  show or hide, nothing else. After a user switch the value becomes the new user's once that agent reports.
- `ForegroundRefresh` (item 406) is a number: the hub keeps it only within `perfy_model::metrics::REFRESH_RANGE`
  (finite, 1 to 10 000 Hz: 0 Hz and below are no rate; ten times the 1 000 Hz monitors sold in 2026), drops any other
  value and counts it in `rejected` (logged at the disconnect), unlike a GPU or cooler value outside its range, which
  is kept flagged IMPLAUSIBLE (DEC-125), because a rate outside the range is no display mode at all. A report of no
  rate or of a refused rate ends the previous one, and a report older than 15 s (three of the agent's 5 s reads,
  `agent_hub::REFRESH_REPORT_MAX_AGE`) is stale, so a read that hangs stops the series rather than repeating a rate.
  The `agent` source writes it as `session.display.refresh` (Hz, 0.01 Hz). A tampered agent can make that series
  show any rate in the range, or none, for its own session's seconds, and so steer what reads it since item 408
  (R412-F06): the classifier's CAPPED and vsync tests (`Inventory::display_of`, and the quantised override that sets
  a resource's score to 1), hence the state, headroom and dominant resource of that session's GAME seconds, and the
  GAME items and their steps (`advice::workload_refresh`); it changes no inventory fact and triggers no snapshot.
- `ForegroundDisplay` (item 466) is an index the decoder bounds to 0-15; the hub keeps the last one with the time it
  came, a report of none ends it, and it is stale after 15 s as the rate it comes with. The `agent` source writes it
  as `session.display.index`. A tampered agent can make that series name any display of the inventory's list, or
  none, for its own session's seconds, and so choose which display's inventory facts (preferred mode, advertised
  rates, VRR range) the GAME items read for its games; the advice checks the index against `display.count` and
  falls back to `display.0`. It changes no inventory fact and triggers no snapshot.
- `Status` reports `NoAgentInSession` when the active console session has no agent connection.
- Implemented (M4a.1, `agent_hub.rs`): a declared GPU is kept only if `gpu/<instance>` is one of the collector's own
  D3DKMT hardware GPUs. The declaration is judged against an enumeration through the settle gate of the
  collector's D3DKMT calls ([sensors.md](sensors.md) §5.3), at most one a second for all agents (item 261,
  BC-784): when none can be made or it fails, the GPUs of the last enumeration that succeeded are kept for now,
  the other declared GPUs wait, neither kept nor counted, and the declaration is judged again at each later message
  of that agent until an enumeration made since it came succeeds; that judgement confirms or withdraws the GPUs
  kept for now (a GPU of the older list may be gone) and alone makes a GPU unknown (counted in `unknown_gpus`).
  GPUs are kept for now only within the hub's window (DEC-241, review R2 L2 and R2-b findings 1 and 3): 64 s
  (`agent_hub::PROVISIONAL_MAX`: the longest settle time, the time of the failing call and the hub's next attempt)
  from the first enumeration that failed or was postponed since the last one that succeeded. The window is the
  hub's, for every agent and declaration: neither a new declaration nor a new connection restarts it, and only an
  enumeration that succeeds ends the episode (a later failure opens a new window). After it, a declaration that
  cannot be judged keeps nothing for now, and a declaration still waiting has the GPUs it kept withdrawn at the
  agent's next message (a new generation, their readings dropped, their later values rejected), not counted; it
  keeps waiting for the first enumeration made since it came, which accepts what it lists. Known gap, kept on
  purpose (the check fails closed): the hub asks for an enumeration only for a declaration, so an episode whose
  agent left while its declaration waited is ended by no one; when an agent declares again later and its first
  enumeration is postponed or fails, nothing is kept for now, and its GPU values are missing until an enumeration
  succeeds (at most a settle time). Starting a new window after a silence would let an agent that stays silent
  for 64 s have a removed GPU accepted for the next 64 s, again and again. The connection is not ended for it, and the wire is unchanged (an agent declares at each
  connection and when its GPU list or a limit changes, not again by itself). Sample QPC times never go back and are at most 1 s ahead of the collector's clock; a value
  of an undeclared or unsupported metric, of an unknown GPU or not finite is rejected and counted, and a finite
  value outside the metric's physical range is kept and stored flagged IMPLAUSIBLE by the assembler (DEC-125,
  IMPL-BOUNDARY collector side, 2026-10-12; cooler values alike); a (GPU, metric) pair twice in one message ends the connection; above 2 values per series and second the
  value is dropped and counted. Only the console session's agent is read by the providers: the `agent` source
  writes `session.interactive` (input within 60 s, from `InputIdle`; a report older than 10 s is STALE),
  `session.game_mode`, `session.game_listed`, `session.display.refresh` (item 406; STALE without a plausible
  report of at most 15 s) and `session.display.index` (item 466; STALE without an index of at most 15 s), and reports `Unavailable{NoAgentInSession}` without an agent. The foreground report is kept
  in memory; the collector's sink takes the row of the reported (PID, CreateTime) in its own process snapshot and
  refuses the report when that row's image name differs, when the row is outside the agent's own session (the
  session of its pipe client), in session 0, or a system process of the session (M8.19) (counted in
  `foreground_refused`, logged with image names only; M8.18); the stored foreground is that row (M8.13). The agent's Game Mode and BitLocker facts go into the
  inventory snapshots ([advisor.md](advisor.md) §3, M4a.2).
- Agent sources (M4a.2, `perfy-agent/src/sources.rs`): `InputIdle` every second; `Foreground` (the foreground
  window's process: its PID, and its CreateTime and image name from a class-5 process snapshot taken when the
  foreground PID changes, M8.18) when it changes, checked every second; `GameMode` (`HKCU\Software\Microsoft\GameBar` `AutoGameModeEnabled`, absent = on) every 30 s when it
  changes; `BitLocker` (shell property, fixed volumes) at each connection and every 10 minutes when it changes;
  `ForegroundRefresh` (item 406, source `refresh`) at each change of the foreground window or its monitor, looked at
  every second, and every 5 s otherwise, every read sent, each followed by its `ForegroundDisplay` (item 466). All are
  sent again after a reconnection.

## 8. Broker pipe `\\.\pipe\Perfy.Broker.v1`

- Owner SYSTEM; DACL: SYSTEM and `NT SERVICE\Perfy` only. Following §3:
  `O:SYD:P(A;;FA;;;SY)(A;;0x0012008B;;;S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743)` (the same
  descriptor as the string below, which spells SYSTEM as `S-1-5-18`). No mandatory label: no account that runs
  low-integrity programs is in the DACL, so the DACL alone refuses them, to read as well
  (`os_the_broker_dacl_admits_only_its_client_sid`). The broker's console host (development) names the developer's
  account as the client and has no label either.
- The broker parses only a fixed-size `Hello` and checks the client SID through a checked impersonation followed by
  `RevertToSelf`; anything else closes the connection.
- Records: fixed-layout sample and status records, so SYSTEM code parses no variable-length data. The collector
  validates every record (sizes, ranges, QPC order) before use.
- New `BoardGroup` codes of the broker channel follow the exception of §2.3 (an identical `build_id`): groups 7-9
  (`IntelPackage`, `IntelCoreTemperature`, `IntelCoreVoltage`) were added without a `proto_version` bump. An MSI
  upgrade cannot mix the builds (the broker admits only its own `build_id`); an older development collector, which
  shares the build id `0.1.0`, refuses a new group with a decode error and reconnects, without a panic (N3B-F08).
- A status record's `code` (`u32`) refines its reason: a helper's exit code, Win32 error, HRESULT or shim code, else
  0. For the broker's safety stop, `Disabled{UnexpectedSideEffect}`, it is `CODE_MARK_NOT_WRITTEN` (1) while the
  broker holds the stop in memory because its mark (`RmsdkDisabled`, `PawnioDisabled`) could not be written, and 0
  once the mark is written (OFF-EDGE, #120, DEC-173; no layout change, protocol 2). The collector
  (`broker_client::absent_reason`) reports that pair alone as `StopNotRecorded`, which reaches the window as the
  source's reason in the UI pipe's status (a new reason code under the exception of §2.3, no UI `proto_version`
  bump); any other code of the stop, unknown ones included, is the recorded `UnexpectedSideEffect`. Only the
  supervisor publishes `Disabled`: a helper's `Unavailable` or `Disabled` is republished as `Unavailable`, so a
  helper cannot produce the pair. `StopNotRecorded` is a reason only the collector derives: received from the
  broker, a helper or an agent (`agent_gpu`, `agent_cooler`) it becomes `Transient` (`ReasonCode::received`,
  review of #120 L-1). So are `RecordingStopped` (#88) and `BrokerNotRunning` (item 648): the collector derives the
  second from its own link to the broker and, with a detail starting with `source_names::BROKER_NOT_QUERIED`, from
  its own failed query of the service manager (item 619). Vendor code in a SYSTEM helper (TM-92) that sends
  `Unavailable{BrokerNotRunning}` therefore cannot make the window say that the service could not query Windows, or
  that the broker service is not running beside a running broker (`absent_reason`; BC-3896). So are
  `NoAgentInSession`, which the collector derives from its own count of the console session's agents (agent_hub),
  and `PartRestarting`, its host's own part that it tries again once the oldest recorded exit is an hour old (D30,
  R28-F02): from a helper or a connected agent they would make the window say that no agent runs in the session,
  or promise a retry that the broker does not make. No producer outside the collector sends any of these five.
- Idle without a collector (RS-3, DEC-185): the broker's supervisors count the admitted connections (those past the
  `Hello` checks; the count only, no byte read from the client). One minute without one stops the helpers and
  publishes `Unavailable{Transient}` with the detail "idle: no collector for 60 s", the first status a collector
  that connects then receives; within about a second the start follows (`Starting`, then `Running`). No message
  type or field is added ([security-architecture.md](security-architecture.md) §4).
- The collector, as client, applies §4: owner `S-1-5-18` and server PID equal to the `PerfyBroker` service PID. A
  squatted broker pipe is refused (V3, M4 test). While the broker is absent or stopped, broker-backed providers report
  `Unavailable{BrokerNotRunning}`. Four cases give the broker's sources (`rmsdk`, `pawnio`) no connection, each with
  its own form in the UI pipe's status (`broker_client::service_providers`, `console_without_pipe`; item 619):
  - the service, when the service manager says that the hardware sensors service is not installed: no entry for
    either source;
  - the service, when that query fails: both listed as `Unavailable{BrokerNotRunning}`, with a detail that starts
    with "the hardware sensors service could not be queried" and gives Windows' error;
  - a console host started without `--broker-pipe`: both listed as `Unavailable{DisabledByConfig}` with the detail
    `BROKER_NOT_CONNECTED`;
  - a console host started with a `--source` other than `native`: no entry, as for every hardware source.

  An unstarted source gets this status at registration, so the first published status already gives it (item 647).
  Before the host's first publication, the UI pipe's status has the state `Starting` and lists no source (§6.3, `Status`): the
  window, the hardware report and `perfy report` then say that the status is not known yet, never that the service is not installed
  (`source_names::status_pending`, item 647). The collector makes no broker connection before it has read its settings file
  (S6-L1) nor while recording is stopped (#88, `broker_client.rs`, `RecordingSwitch`): it drops its connection at a
  stop, so the broker idles its helpers 60 s later, and connects again at once at a start (§6.3).
- Ryzen Master records arrive at most once per second ([sensors.md](sensors.md) §3.4).
- Implemented (M4b.2, `crates/perfy-broker/src/broker/server.rs`): descriptor `perfy_wire::broker::pipe_sddl(SYSTEM,
  NT SERVICE\Perfy)` = `O:S-1-5-18D:P(A;;FA;;;S-1-5-18)(A;;0x0012008B;;;S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743)`
  (the one definition, also used by `perfy_ipc::sddl::broker_pipe`; the SIDs and the client mask come from
  `perfy_model::accounts`, BC-72); first instance with `FILE_FLAG_FIRST_PIPE_INSTANCE` ("pipe in use" stops the
  start), listening-instance rule and squatter exit as §3; at most 2 connections. Per connection: exactly 72 bytes
  of `Hello` within 2 s (fewer, more or none close it), then the token user from the checked identification-level
  impersonation must be the client SID, then the `Hello` (protocol 2 since M9.3, the build id `perfy_wire::BUILD_ID`, the one
  definition both sides use, SG3B-F07); any failure closes
  the connection without a byte. Then `HelloAck`, the current statuses, and every status and sample the
  supervisor publishes, numbered per connection; a byte from the client, a write that takes more than 2 s or a
  subscriber queue of 64 records left full ends the connection. Each helper's samples reach that queue through a
  token bucket (24 a second, burst 24, B1): a helper that floods well-formed samples loses the excess, with one
  error event per run, instead of ending the collector's connection for both sources. Its statuses take a second
  bucket (4 a second, burst 4, T5-F01); a status beyond it ends the run as malformed (one error event, then the
  usual backoff), because a dropped status would leave a stale current status. The PawnIO helper's first start
  uses the whole burst (load, "detecting the devices", the devices line, `Running`), and
  `the_start_fits_the_supervisors_status_burst` keeps it so (N3F-F01, BC-2650). A `Resume`'s start sends three, the
  first of them at least 1 s after the helper's last status (`RESUME_QUIET`, the bucket's refill time), so they fit
  whatever the loop sent just before the command (N4-BRK-03). A run that drops more than 240
  samples (ten bursts) at once ends as malformed too (T5-F02); the allowance refills 4 drops a second (N1r2b-L02),
  so drops spread over a long run never add up to an end: a helper may send up to 28 samples a second (24 delivered,
  4 dropped) for as long as it runs without its run ending, each excess sample costing one decode and one bucket check
  (N1r3-I01); samples discarded while the services settle after a resume
  take from the bucket too (N1r2b-I01); both flood error events take from the 30-an-hour budget of
  the state events (N1r2b-L03), whose statuses of the helper during a run take a second budget of 30 an hour, so a
  status that changes every second cannot leave out the evidence of a verified start, the end of a run, `CrashLoop`
  or `Hung` (item 292 follow-up review I-4), and the supervisor reads its helper's records through a
  queue of 256 events, so a stalled supervisor blocks the helper's pipe instead of growing the broker. The record
  reader stamps each record's arrival, and the buckets and the 3 s heartbeat use that time (N1r2b-L01), so records
  that queued behind a stalled supervisor (a snapshot, an event-log write) are not taken for a flood or a hang. Console host (`perfy-broker --console --pipe
  <perfy-test-<uuid>|perfy-dev-...>`, never a `Perfy.` name): owner the current user, client `--client-sid`
  (default the current user).

- Client implemented (M4b.3, `perfy-collector/src/broker_client.rs`): one connection thread; `connect` opens with
  identification SQOS, runs `perfy_ipc::client::authenticate` (service: owner `S-1-5-18` and the PID of the running
  `PerfyBroker`; console host: the current user) before the 72-byte `Hello` is written; each record must follow
  `HelloAck` (protocol 2) with the next sequence number, statuses and samples must come from the `rmsdk` source,
  statuses and board samples from the `pawnio` source (M9.3), and the sample QPC times of each source must not go
  back nor be more than 1 s ahead of the collector's clock (SG5-F09, as for the agents); any failure drops the connection and the thread retries after 1 s,
  doubling to 30 s. Test: a squatter owning a pipe of the broker's shape gets no byte
  (`broker_client::tests::a_squatted_broker_pipe_is_refused_before_any_byte`).

## 9. Helper pipes

- The broker creates one anonymous pipe pair per helper with an explicit security descriptor. Only the two pipe ends
  are inherited (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`); the helper runs in a job object with the limits of
  [architecture.md](architecture.md) §3.2.
- Same fixed-layout records as the broker pipe; the broker checks their size and forwards them to the collector only.
- Supervision: a crashed helper is restarted with backoff (V3, M4); repeated crashes give `Unavailable{CrashLoop}`.
  A helper that sends no record for 3 s after `Running` is killed and restarted (design review A5).
- Supervision implemented (M4b.2, `broker/supervisor.rs`): no record within 30 s of the start (or of a
  resume) or within 3 s after `Running` kills the helper; a record of another source, out of sequence, or not
  allowed in the helper's state (a sample before `Running`, a second `Starting` without a resume) kills it too;
  restarts after 1 s, doubling to 60 s; 5 failures in a row give `Unavailable{CrashLoop}` (still retried, every
  10 minutes from then on, #150; a system resume shortens that wait to 60 s); a run of 60 s resets the count; a
  failure the helper explains with a configuration reason (allow-list, signature, ACL, missing file, `Init` false)
  waits 10 minutes and is not a crash. The helper explains its end only with its last status followed by an exit
  code of its own, 0 (`OK`) or 6 (`FAILED`); any other exit code is a crash with that code ("the helper exited with
  code 0x..."), whatever status came before, so a configuration reason reported before a crash neither resets the
  count nor waits 10 minutes (item 292 review L2; `supervisor::ends_itself`); the crash's detail keeps that reason,
  "NotSupported, then exited with code 0x...", as does a hang after it ("NotSupported, then did not exit and was
  stopped": the helper exits right after a configuration reason), so that About's Sources table still names it through
  `CrashLoop` (follow-up review I-1, `supervisor::unexplained_detail`). The helper's statuses are state events
  when their state or reason changes; the end of a run is one when its text differs from the last state event, so a
  crash after the helper's own `Unavailable{Transient}` statuses (records of zeros) keeps its exit code in the
  Application log, and an end that repeats the last event (a configuration retry) writes none (item 292 follow-up
  review L-1, `supervisor::Note`).
- Implemented (M4b.1): `perfy_win::helper::spawn_piped` creates the two pipes (records: helper to broker; commands:
  broker to helper) with the descriptor `O:<broker user>D:P(A;;FA;;;<broker user>)`, non-inheritable, then marks
  only the helper's two ends inheritable (the broker's ends never are, BC-2610) and passes exactly those in
  `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`; their handle values reach the
  helper in its environment (`PERFY_RECORDS_HANDLE`, `PERFY_COMMANDS_HANDLE`; the block is built from scratch, so no
  inherited value can name another handle), and `ChildChannel::from_environment` accepts only open pipe handles,
  once per process. The parent closes its copies of the helper's ends after creation, so its blocking read ends when
  the helper exits. Layouts (`perfy_wire::broker`, protocol 2 since M9.3; protocol 1 lacked the `pawnio` source
  and the board sample): `Hello` 72 bytes (magic `PBH1`, `u32` protocol
  version, build id NUL-padded to 64 bytes); every record 128 bytes (magic `PBR1`, kind, source, reserved zero,
  `u64` sequence, `u64` QPC, then a `HelloAck`, a status with state, reason code, `u32` code and 64 bytes of
  printable ASCII, a Ryzen Master sample with a presence mask, the core count and 16 finite `f32` values, or a
  PawnIO board sample (source `pawnio`, kind 4: group code at 24 (Super I/O temperatures,
  voltages, fan speeds, fan duties, CPU temperatures, DIMM temperatures, then the append-only Intel package values,
  Intel core temperatures and Intel core voltages, codes 7-9, cpu-support.md §4.3), flags at 25 (bit 0: contended, every
  value absent), zero at 26-27, presence mask at 28, 24 `f32` values from 32; a value beyond the group's capacity
  or not finite is refused)); a finite value outside its physical range is carried as read, and the collector
  stores it flagged IMPLAUSIBLE (DEC-125, IMPL-BOUNDARY); commands 16 bytes (`Resume`, `Stop`). Decoders refuse non-zero reserved bytes and anything
  outside the layout, so every accepted record is canonical (round-trip and arbitrary-byte tests; structured
  mutations of valid `Record`, `Hello` and `Command` messages, with bit flips, fields set to edge values and changed
  lengths, 10^5 cases per parser in the default tier and 10^6 in `slow`, each asserting that at least 5 % of the
  mutated inputs decode and that the refusals past the magic and length are reached, SG3B-F06; slow run of
  2026-10-04: 289 750, 248 219 and 184 498 of 10^6 decoded, 18, 3 and 3 distinct refusals, 2.5 s).

## 10. Verification

- DACL tests without admin rights, using restricted tokens derived from the test's own token (`CreateRestrictedToken`
  + `ImpersonateLoggedOnUser`; no privilege needed):
  - T1: user SID and INTERACTIVE set deny-only: opening the UI pipe is denied.
  - T2: a stand-in reader opening with the explicit mask is allowed; GENERIC_WRITE is denied; `CreateNamedPipe` on the
    same name is denied; a non-reader is denied on the agent pipe.
  - T3: low integrity: denied, whether it asks to read and write, to read only or for no data access.
- Squat-before-start: a standard user and a service account holding SeImpersonatePrivilege create the pipe names first;
  every client refuses, and nothing above identification level is obtained.
- Churn: 1000 connects while another user loops `CreateNamedPipe`; the squatter never wins the name.
- A second server using `FILE_FLAG_FIRST_PIPE_INSTANCE` fails with ERROR_ACCESS_DENIED and a clear "pipe in use"
  message. Remote rejection: an `hw` test connects through `\\127.0.0.1\pipe\<name>` and is refused.
- Console-host end-to-end tests with the real CLI clients: `Hello`, `Catalog`, `QuerySeries`, `Subscribe`, clean stop;
  protocol mismatch; oversize frames; slow and silent clients; quotas; agent identity.
- Broker (M4): only the service SID is accepted; the collector refuses a squatted broker pipe; helper crash and
  restart.
- Gate items: SG2 (UI and agent pipes, squatting, quotas, client-side exports) and SG3 (agent identity and limits,
  broker pipe, helpers) in [../security/gate-checklists.md](../security/gate-checklists.md).
