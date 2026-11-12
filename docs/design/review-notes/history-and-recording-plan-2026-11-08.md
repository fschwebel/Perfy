# Implementation plan for #87 (history size) and #88 (stop recording)

Plan for DEC-183 and DEC-184: a Settings choice of how much history the service keeps, and a Settings switch that
stops recording, both through new UI pipe requests from the configured reader. Steps S1-S11 below, each a unitary
commit or a short series, with the parallel tracks, the security review and the decisions taken for it.

Status: steps done, 2026-11-09; decisions RS-1 to RS-5 taken (DEC-185), S10's details reviewed by the user
(DEC-189); S1-S9 committed and reviewed (sections 3.1-3.3; S6 reviewed as 8004b219, integrated as 6d5520e7 with its
fixes dd271934, 70ef1dd7, b48b327f, 9df73f78); S10 committed (885ff348, fea389bf); S11 done for every document but
ui.md, whose part is a separate track; the staged elevated E2E of section 3 is not recorded here.

## 1. What exists

- Wire protocol 6; `StatusReply`'s layout is frozen, so the new state travels in new tags. `GapReason` (values 1-6)
  exists on the wire but `ipc/handlers.rs` always sends `Unknown`; the store has `event::gap_cause` and
  `StoreView::gap_causes`.
- `perfy-collect/src/runtime.rs` has Suspend and Resume for sleep (lanes, `suspend()`, `LifecycleRecord`), which
  assumes a resume within 60 s.
- `jobs::retain` deletes raw data and minute rollups only; `JobPolicy` is fixed when the writer thread starts.
- The broker runs its helpers whether or not a collector is connected and closes a connection on any byte it receives.
- The agent exits on a `Shutdown` other than `Stop` (`perfy-agent/src/link.rs`) with `exit::OK`, so its supervisor
  ends.

## 2. Steps

| Step | Crate | Size | Content | Tests |
|---|---|---|---|---|
| S1 | perfy-model | small | `retention.rs`: `Choice` (codes 1-6) and its tiers (raw, minute, rest: `None` = forever); `estimate(profile, choice)` = bytes and the day it is reached, All counted at 730 days plus the yearly growth; `ReasonCode::RecordingStopped` | the tiers of the options document §2; the estimate gives its 507 MB check |
| S2 | perfy-store | large | `JobPolicy.history_days`; `retain` gains `retention/l2` and `retention/history` marks, one day per transaction with a failpoint: hour rollups, label rollups, `proc_day`, `episode`, `workload_session`, events other than inventory changes, unreferenced `proc_image` rows; inventory snapshots kept; tier substitution respects `retention/l2`; `Command::SetPolicy`; events kind 9 `RecordingChange{on, sid}` and 10 `RetentionChange{old, new, sid}`; `gap_cause` gives `RecordingStopped`; per-tier bytes per recorded day and the recording share in `stats.rs` | 400 simulated days per choice, inventory kept, a crash at each failpoint, idempotence, a change applied at the next due run, gap causes, stats on generated data |
| S3 | perfy-collect | medium | `RuntimeEvent::Hold` and `Release`: lanes stop while suspended or held, without a timeout; flush and `LifecycleRecord::Held`/`Released`; a system resume while held keeps the lanes stopped; `StartOptions.held` | fault battery: hold around a suspend, a hung and a panicking provider while held, no frame while held |
| S4 | perfy-wire | medium | protocol 7 (previous 6); requests `Settings`, `SetRetention{choice}`, `SetRecording{on}`; reply `Settings` (choice, deletion due, recording, stopped since, settings error, measured profile); `GapReason::RecordingStopped`, event kinds, `ShutdownReason::RecordingStopped` (agent protocol unchanged), `ErrorCode::NotAllowed` | golden frames, frame limits, decoder campaigns (10^5, 10^6 in `slow`) |
| S5 | perfy-collector | medium | `settings_file.rs`: `<data dir>\settings.toml` (service: `C:\ProgramData\Perfy\data`, writable by the service and administrators only), strict bounded read without reparse points, atomic write (`.new`, `sync_all`, rename); a rejected file gives the defaults (RS-4) with the reason in the reply, the log and an event | garbage, oversize, bad UTF-8, duplicate key, future time, failed write |
| S6 | perfy-collector | large | the pipe: reader SIDs only (`NotAllowed` for SYSTEM and Administrators), 10 changes per minute and 100 per UTC day per SID; the host loop: stop = write the file, hold the runtime, stop frames, stop the agent hub (`Shutdown{RecordingStopped}`), stop the broker client, store the event; start in reverse; a host starts held when the file says stopped; sources report `Disabled{RecordingStopped}`; `JobPolicy` from the file, `set_policy` on a change; gap reasons sent | console-host E2E (stop, restart stays stopped, start), not-reader and quota, corrupt file, failed write |
| S7 | perfy-broker | medium, privileged | without a subscriber for 60 s the supervisor stops its helpers and reports them idle; the next subscriber starts them (RS-3); no new parsed input | scripted supervisor tests |
| S8 | perfy-agent | small | sources start after the first `HelloAck`, so a sign-in start while stopped loads no vendor library | a shutdown before sources start none |
| S9 | perfy-analyze | small | one table of each Advice rule's lookback (days and wording) for the window's warning; denominators over recorded time | a stopped period changes no verdict |
| S10 | perfy | large | protocol 7 client; Settings card "History and recording": six choices with "about 1.8 GB after 2 years", warnings under 1 month (Advice items from S9, Compare's reach), confirmation before a shortening and before a stop; a banner on every page while stopped, with a link to Settings; the pending-deletion notice with Undo; History and Timeline show the new gap reason; the window starts the agent after a start (RS-5) | kittest: sizes, confirmation, Cancel, older service, banner on every page, gap legend, absurd values |
| S11 | docs | medium | ipc.md §6.2-6.4 and §7, storage.md §4 and §10, ui.md, architecture.md, threat-model.md, security-architecture.md | done 2026-11-09, checked against the code of S1-S10 and the S6 fixes: ipc.md §6.2, §6.3, §6.5, §7.2, §8; storage.md §4, §5, §10; architecture.md §4, §6; sensors.md §14; threat model TM-94, TM-95 (TM-28, TM-42, §7, §9.2, §9.3 updated); security-architecture.md §2.2, §4, §10. ui.md: separate track |

Order: S1, then S2, S3, S7, S8 and S9 in parallel tracks; S4; S5 and S10; S6 last; S11 throughout.

## 3. Security review

One diff review of S4-S7 before the collector or broker change runs as a service, then the staged elevated E2E.

- Callers: connections are limited to the readers by the pipe DACL; the new requests additionally refuse any SID
  other than a configured reader, and are rate-limited.
- New capability: a process running as the user can now stop recording or shorten the history, which needed an
  administrator before. Mitigations: the change is stored as an event with the caller's SID and logged; the stop
  shows on every page; a shortening deletes nothing for at least 12 h, during which the window shows what will be
  deleted and offers Undo (RS-1). The window's confirmation is not a control against such a process.
- No new input parsed by the SYSTEM broker (RS-3).
- Settings file: in a folder only the service and administrators can write; bounded, strict read.

### 3.1 Review of S1-S3 and S7-S9 (2026-11-09)

Diff review of the committed steps 4504bf9a (S1), 8e725f90 (S8), 95a80db0 (S9), d71f8b0b (S2), cad2190e (S3) and
ca90477d (S7), before a package built from main runs as a service. Result: nothing blocks installing. S2 and S3 are
not reachable from the installed product yet (`JobPolicy::default()` keeps `history_days: None`; no host sends
Hold or Release); S1 and S9 are pure functions and wording; S8 only changes when the agent's sources start; S7 is
live and showed no defect. No Critical or High finding. Requirements for the remaining steps:

- (Medium) S5/S6: the 12 h grace lives only in memory, and `FrameSender::set_policy` trusts its `not_before`. A
  collector restart within the grace would start the writer with `grace: None` and apply a shortening at the next
  run, with no Undo. The settings file keeps the grace (the old policy `Grace.kept` and `not_before`); S6 computes
  `not_before` from the collector's own clock plus 12 h, never from a pipe value; a settings file whose grace part is
  refused means "no deletion", not "apply now".
- (Low) A wall clock that jumps forward ends the grace early, and the run then cuts relative to the wrong date (the
  raw and minute tiers have the same exposure today).
- (Low) S6: a Hold does not suspend the providers. "Stop recording" must also stop the PresentMon child, the ETW
  sessions and the broker-client subscription (so that the broker idles its helpers), and the console-host E2E
  checks that they are stopped while held.
- (Info) S7: the helpers now stop and start whenever no collector is subscribed for 60 s (collector restarts,
  upgrades, a delayed start at boot), so the side-effect comparison runs more often and can record
  `UnexpectedSideEffect`; the same path as a failure restart.
- (Info) `last_recording_change` fails `gap_causes` with an error (no crash) on a row of the wrong SQL type.

### 3.2 Review of S4 and S5 (2026-11-09)

Diff review of ceaf4790 (S4) and 2e46c237 (S5). Result: a package with them may run as a service. The collector
answers the three new requests with `Unavailable` and changes nothing; their decoders are bounded and strict (codes
1-6, a strict bool, the reply's text capped at 256 bytes); the exact protocol and build check keeps every new value
from an older client; `settings_file.rs` is not reachable yet. No Critical, High or Medium finding. For the next
steps:

- (Low) S6: a settings-file rejection message holds the file path and can exceed the reply's 256 bytes (the reply
  would then fail to encode) or hold a user-profile path under a console host: cut it at a character boundary and
  redact paths before the reply, the log and the event.
- (Info) S6: a clock more than a day behind the stored stop time rejects the file, and RS-4's defaults turn
  recording back on; report it clearly (or treat it apart).
- (Info) S6: the file is opened sharing reads only; run its reads and writes one after the other.
- (Info) S10: send the new requests through `request_since(7, ...)`.

### 3.3 Review of S6 (2026-11-09)

Diff review of 8004b219 (S6). No Critical or High finding; S6 may run as a service. Fixed after it: M1 (a settings
change waited for room in the writer's full queue while holding the lock of the replies, BC-2203), L1 (the broker
client connected at boot before the settings file was read), I1 (a stop or start event refused by a full queue was
lost; it is now sent again), I2 (a comment), I5 (the inventory thread read the machine while recording was stopped).

- (Info, I3, accepted) A change made while the clock is more than a day behind the file's last change dates its
  `changed_at_us` as of that last change, so the file stays valid at the next start with the clock as far behind;
  until the clock catches up, each change stores that same future time again. The time is only informative (the
  store's change events carry the clock's own time) and a clock that catches up ends it
  (`crates/perfy-collector/src/settings_file.rs`).

## 4. Decisions taken (DEC-185)

| ID | Question | Decision |
|---|---|---|
| RS-1 | When a shortening deletes data | the first nightly maintenance at least 12 h after the change; until then the window shows what will be deleted, with Undo (the user, 2026-11-08) |
| RS-2 | What the "hour, events, sessions" tier covers | everything except inventory snapshots and inventory changes: hour rollups, events, annotations and marks, workload sessions and labels, per-day process summaries, episodes, and image names nothing references any more (the user, 2026-11-08) |
| RS-3 | How the broker stops its sources | it idles its helpers when no collector has listened for 60 s and restarts them when one connects; they also stop while the service is down (the user, 2026-11-08) |
| RS-4 | A corrupt settings file | recording on and All, with the reason shown in Settings and the log (technical default) |
| RS-5 | Restarting the agent after a start | the window that sends the start launches the agent; a start from the command line leaves it to the next sign-in (technical default) |
