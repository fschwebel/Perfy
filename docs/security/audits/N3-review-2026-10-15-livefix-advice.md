# N3 review: live-fix advice (LC-06, LC-07, LC-08, ADVICE-ACTION)

Diff review of `30220b88~1..28cc6fea` before it runs as the collector service (AGENTS.md section 6). Verdict: no new
privilege, process or executed user-writable path; two Medium findings (unbounded refresh threads, unpaced inventory
writes) and four Low findings, none of which crashes the service or crosses a privilege boundary.
The Medium findings were reproduced with probe tests in a scratch copy.

Status: review of 2026-10-15; F01 to F07 and F09 fixed on branch `wt/n24-refresh` (commits named per finding, each
after `cargo xtask check`), F08 and F10 (Info) open; the delta re-review of action 6 is not done yet.
Severity scale of the request: High, Medium, Low, Info (Medium corresponds to Major and Low to Minor in
[../../dev/report-style.md](../../dev/report-style.md#6-findings-and-severity)).

## 1. Scope and method

- Range: `git diff 30220b88~1..28cc6fea` (45 files, +1085/-49): LC-08 `ee719634..`, LC-07 `84cf558e`, LC-06 `20c63e36`,
  ADVICE-ACTION `28cc6fea`. Read in full: `perfy-collector` (`advice_refresh.rs`, `advice_cmd.rs`, `ipc/advice_bg.rs`,
  `ipc/session.rs`, `ipc/mod.rs`, `host.rs`), `perfy-collect/inventory.rs`, `perfy-model/inventory.rs`,
  `perfy-analyze/advice/{mod,rules,workload_rules}.rs`, the Advice page and `perfy report` changes.
- Read for context: AGENTS.md sections 6 and 15, threat-model.md (TM-25, TM-29, TM-82, TM-88, TM-89, TM-90),
  advisor.md, storage.md (retention), the unchanged callees (`refresh_volatile` sources, `read_with_wait`,
  `Writer::record_inventory`, `FrameSender`, `FactsCarry`, `Schedule` of the inventory thread).
- Probes (2026-10-15): `git archive HEAD` copy in a scratch folder, two `#[test]` functions appended to
  `advice_refresh.rs`, run with `cargo test -p perfy-collector --bin perfy-collector review_probe` (2 passed in 2.4 s).
  The copy and its target folder were deleted afterwards. The installed service was not run; claims about it are
  marked *(unverified)*.

## 2. Findings

### N3L-F01 Refresh read threads are not limited to one in flight (Medium)

- Status: fixed in 40d874f3 (one reading at a time; while one past its wait runs, evaluations use the stored
  snapshot and the Inputs paragraph says why; the stop counts the reading still running; no Health or doctor
  counter, which would be a wire change; no minimum interval of reuse, the F03 gap bounds the rate). BC-2201.
- Location: `crates/perfy-collector/src/advice_refresh.rs:42-50` (`make`), called from `advice_cmd.rs:1067` and set
  up in `host.rs:497-507`.
- Finding: each call of the refresh spawns a thread `perfy-advice-refresh` and gives up after `READ_WAIT` (4 s), but the
  thread is not joined, counted or guarded. A read that hangs stays blocked after the evaluation moved on, and the next
  call starts another thread on the same hung call. The sources are registry reads, SCM queries, a driver image read
  (`inventory_platform.rs:482-515`), a power-scheme call and the DACL read of every PATH folder and of the nearest
  existing parent of each missing one (`inventory.rs:699-728`). Only the file reads have a cap
  (`MAX_WAITING_READS` = 2, `inventory.rs:462-465`).
- Evidence: probe `probe_hung_reads_pile_up`: a read that sleeps 30 s, 50 calls of the refresh with a 20 ms wait:
  every call returned `None` and 50 threads were still blocked afterwards.
- Impact: a hung source (a stalled local volume that holds a PATH folder, a stuck SCM) adds one thread per
  evaluation: every 10 minutes (kept run), after each inventory change (at most one per 60 s), and without a limit for
  `Advice { at }` requests (F03). Each thread holds a stack reservation and kernel handles; thousands of them exhaust
  the service's resources over hours. Precondition: a source that hangs, which AGENTS.md section 15 treats as a
  normal state. The test `a_reading_that_hangs_or_panics_leaves_the_stored_snapshot` checks one call only.
- Fix: keep a process-wide `AtomicBool` (or counter, cap 1) set before the spawn and cleared by a guard dropped at the
  end of the thread; while it is set, skip the refresh and use the stored snapshot (same pattern as
  `WAITING_READS`). Add a minimum interval (for example 10 s) after which the previous fresh snapshot is reused.
  Test: a hanging read called 50 times leaves at most one thread.
- Regression test: `advice_refresh::tests::a_hung_reading_called_50_times_leaves_one_thread_and_the_next_reads_once_it_ends`,
  `the_inputs_paragraph_says_whether_the_facts_were_read_again`; bug class BC-2201 (the search found no other
  spawn-and-forget wait).

### N3L-F02 Refresh snapshots are stored without the inventory thread's pacing (Medium)

- Status: fixed in daa8c330 (open question 1 answered with option B, paced storing: at most one stored reading per
  `FACTS_INTERVAL` on the monotonic clock; 200 alternating readings in one interval store 1 row and 1 event).
  BC-85 instance.
- Location: `advice_refresh.rs:55-57` (`store.inventory(fresh.clone())`), `perfy-store/src/inventory.rs:182-234`
  (`record_with`), retention in storage.md (inventory snapshots kept forever).
- Finding: the inventory thread paces agent-fact snapshots to one per `FACTS_INTERVAL` (600 s, SG3AR-F02:
  `perfy-collect/src/inventory.rs:53`, `Schedule::trigger`). The refresh path writes a snapshot at every evaluation
  whose facts differ from the last stored one, with no interval. `power.plan` can be changed by a standard user
  (`powercfg /setactive`); `game_mode` and `bitlocker.*` change with the console session.
- Evidence: probe `probe_flapping_fact_stores_every_snapshot`: 200 snapshots alternating `power.plan` between two
  values: 200 rows stored, 199 `InventoryChange` events. Evaluation rate is limited only by F03; the cost of one
  evaluation on a small store was not measured (TM-90: about 8.7 s on a synthetic 14-day store).
- Impact: a user-level process that flaps the power plan while a reader sends `Advice { at: now }` with changing `at`
  appends snapshots and events to the store without end; both are kept forever and are read by every later history and
  change query (`MAX_HISTORY` 1000 truncates what the History page shows, so real changes can be hidden). Same class
  as SG3AR-F02.
- Fix: do not store from the refresh when the last refresh-triggered store is younger than `FACTS_INTERVAL`; or send
  the fresh facts to the inventory thread (`InventoryTrigger::facts()`), which already paces them. The evaluation uses
  the fresh snapshot in memory either way.
- Regression test: `advice_refresh::tests::two_hundred_alternating_power_plans_within_the_interval_store_one_snapshot`,
  `alternating_power_plans_store_at_most_one_snapshot_per_interval`.

### N3L-F03 Advice evaluations for a given time have no minimum gap and share one slot (Low)

- Status: fixed in 8c5dfe95 for times within `LIVE_WITHIN` (open question 2: result reuse): one live slot shared by
  every reader, joined while it waits or runs, answered from its result for 10 s after it ended; a request for
  another time no longer replaces it. Kept (TM-90 residual): requests for ever new past times still replace their
  own slot and run back to back, one at a time, without a machine reading or a store write. BC-2204.
- Location: `ipc/advice_bg.rs:422-446` (`Worker::timed`), `:225-240` (`LIVE_WITHIN`, `is_live`), `ipc/session.rs:374-390`.
- Finding: `min_gap` (60 s) applies to kept evaluations only. Every `Advice { at }` with a new `at` replaces the single
  timed slot and starts a full evaluation as soon as the worker is free. Within 5 minutes of now each of them now also
  runs the refresh (F01) and may write a snapshot (F02). The per-SID budget (20 requests/s) does not limit this,
  because requests only replace the slot. The "Refresh advice" button is re-enabled while the service answers
  "being prepared" and each click sets a new `at` (`ui/pages/advice.rs:205-209`, button at `:1114-1124`).
- Impact: any reader can keep the below-normal worker evaluating without pause (CPU, store reads, F01/F02 effects),
  and can replace another reader's pending slot so that the other reader's Refresh stays at "Reading the machine
  again" without end. Bounded to one evaluation at a time; the slot design is from ADVICE-PARTS, but LC-06 makes
  Refresh depend on it. TM-90 still says an `Advice` with a time "stays a costly pool read".
- Fix: answer a live request whose last timed evaluation ended less than 10 s ago with that result; round a live `at` to
  the minute so that equal requests share the slot; keep one pending slot per caller SID or accept the starvation in
  writing.

### N3L-F04 The evaluation thread can block on a full writer queue beyond every bound (Low)

- Status: fixed in 4309c81d (`FrameSender::try_inventory_families`, dropped on a full queue). BC-2203.
- Location: `advice_refresh.rs:56`, `perfy-store/src/writer_thread.rs:389-393` (`inventory` uses the blocking `send` on
  a `sync_channel` of 1024), `ipc/advice_bg.rs:722` (`handle.join()`).
- Finding: `FrameSender::inventory` blocks while the queue is full. It runs on the evaluation thread, outside the 4 s
  read wait and not interruptible by the 60 s deadline (the interrupt acts on SQLite only). The control thread then
  waits in `handle.join()`, so Advice stops answering until the writer drains. `FrameSender::try_event` exists for
  callers that must not block.
- Impact: when the writer is stalled (slow disk, maintenance), the Advice worker stalls with it; a service stop waits
  for `stop_within` and leaves the thread running. Sampler threads block in the same situation, so the service is
  already degraded.
- Fix: add `try_inventory` (non-blocking, drop on full) and use it here.

### N3L-F05 The fresh snapshot is built on a base that the inventory thread may have replaced (Low)

- Status: fixed in 58bbf8ff (`FamiliesReading` merged onto `latest(&tx)` in the writer's transaction, stamped with
  the reading's time; nothing stored when the latest snapshot is newer than the reading). BC-2202.
- Location: `advice_cmd.rs:1066-1069` (stored snapshot read), `advice_refresh.rs:40-57`, `perfy-store/src/inventory.rs:188-212`.
- Finding: the refresh replaces the volatile families of the snapshot read at the start of the evaluation and sends the
  whole result. If the inventory thread stores a newer full snapshot between that read and the write (a window of up to
  4 s plus the read), the writer compares the refresh snapshot with the newer one and stores the old non-volatile
  facts again, with `InventoryChange` events that revert them; the next full snapshot reverts the revert. The
  snapshot's `taken_at` is also taken before the read, so its `ts` can be older than the preceding row.
- Impact: false change events. D2's stability watch starts from a rising `memory.<i>.configured_speed` or
  `configured_voltage` event (`advice/watch.rs`, `starts_watch`), so a reverted memory fact followed by the real one can
  start a watch or post-BIOS check that did not happen. Needs a memory or device change landing in the window.
- Fix: send only the volatile items and merge them in the writer transaction onto `latest(&tx)` (`with_families_replaced`),
  stamping `ts` at the write.

### N3L-F06 ADVICE-ACTION shows an alert without a step as information (Low)

- Status: fixed in fc450746 (only advised items are lowered; an alert without a step stays an alert, without the
  note, and `Advice::without_step` names it so the golden helper fails; `bios_first` after `settle_steps`).
  BC-2200.
- Location: `perfy-analyze/src/advice/mod.rs:346-348` (`advised_without_step` uses `State::fires`, which includes
  `Alert`), `:557-563` (`settle_steps`), test `an_advised_item_without_a_step_is_information_and_not_counted`
  (asserts that a Critical `Alert` becomes `Ok`/`Info`); `:621-633` (`bios_first` computed before `settle_steps`).
- Finding: the central rule is fail-open for alerts. An alert whose action list is empty disappears from "To act on"
  and from the side-bar badge.
- Evidence: the three alert producers all set actions today: `soc_alert` (`rules.rs:972`), post-BIOS regression
  (`watch.rs:205`, non-empty in that branch), stability watch (`watch.rs:312`). No instance exists in the golden
  fixtures, so no wrong output now.
- Impact: a later change to an alert's wording or branches that leaves its list empty (for example a regression list
  filtered to nothing) hides a WHEA or memory-regression alert. Also, D2 and D3 receive `after: [D1]` before the rule
  runs; a D1 that is demoted would leave them pointing at an information item.
- Fix: demote only `State::Advised`; keep an `Alert` as an alert and add the note; add a golden helper assertion that no
  alert is without a step; compute `bios_first` after `settle_steps`.

### N3L-F07 `.wslconfig` is not refreshed by the service (Info)

- Status: fixed in ce955d2c (Refresh no longer reads it; the Inputs paragraph says it is as of the snapshot; the
  snapshot keeps reading `USERPROFILE` of the process's account; BC-2102 corrected). Reading it through the agent
  stays open (sensors.md §12).
- Location: `perfy-collect/src/inventory.rs:945-948`, `wslconfig_value_with` (`is_windows_folder`).
- Finding: the refresh reads `USERPROFILE` of the service account. A service profile lies under the Windows folder and
  gives `no user profile`, as the hourly snapshot does. The LC-06 text and BC-2102 list `wsl.config` among the facts
  that Refresh reads again; for the installed service it stays `no user profile` *(unverified on the service; the
  console host reads the invoking user's file)*. The D4 WSL step therefore cannot clear on Refresh in the service.
- Fix: none needed for security; correct BC-2102 or read the file through the agent (separate review).

### N3L-F08 A refresh that cannot form a valid snapshot silently returns the old one (Info)

- Status: open (Info, left as is by request).
- Location: `perfy-model/src/inventory.rs:167` (`unwrap_or_else(|_| self.clone())`), `perfy-collect/src/inventory.rs:942-950`.
- Finding: `refresh_volatile` passes `facts.items()` without the `MAX_ITEMS` (4096) truncation that
  `Facts::into_snapshot` applies. A machine PATH of more than 1000 entries (4 items each, `path_items`) fails
  `Snapshot::new` and returns the previous snapshot with its old `taken_at`. Only an administrator can set the machine
  PATH; the item's "inventory taken" evidence shows the old time, so the advice is not misleading.
- Fix: truncate as `into_snapshot` does, and keep `path.*` out of the failure.

### N3L-F09 Threat model not updated for the new in-service read and write path (Info)

- Status: fixed in the commit that records this report (TM-90 part (b) with the bounds and tests of F01 to F07;
  this review in §12.7).
- Finding: the diff touches advisor.md and bug-classes.md but not threat-model.md. TM-90 still describes a timed
  `Advice` as a costly pool read; the refresh reads (registry, SCM, DACLs, driver image up to 16 MiB, `.wslconfig` hash),
  the client-triggered store write and the adoption of a timed result as the kept result are not recorded.
- Fix: extend TM-90 with the refresh, its bounds (after F01 to F05) and the tests; list this review in section 12.7.

### N3L-F10 The RAM figure depends on one sample (Info)

- Status: open (Info, left as is by request).
- Location: `advice_cmd.rs:768-776`.
- Finding: LC-07 takes the latest finite positive `mem.total` of the window. One wrong positive sample at the end of
  the window (the source is the OS, but section 15 assumes any source can be wrong) changes the RAM size used by D4 (pagefile
  size from peak commit minus RAM) and D12 until the next sample. The previous maximum was robust to low outliers.
- Fix: the median of the last N valid samples, or skip a value below half of the window median.

## 3. Checked, no finding

| Question | Result | Evidence |
|---|---|---|
| New privilege or process | None. `refresh_volatile` calls the functions the hourly `snapshot()` calls (same service token, same sources); no `Command::new`, `CreateProcess` or `LoadLibrary` in them. | `inventory.rs:913-950`, `inventory_platform.rs:405-540` |
| User-writable path executed or trusted | None. `.wslconfig` is opened without following links, read within 5 s and 1 MiB (`MAX_WSLCONFIG`), and only hashed (`sha256:<hex>`); PATH comes from HKLM and is checked as ACLs; network and device paths are not opened (BC-74); the driver image path comes from the SCM (administrator-controlled), read up to 16 MiB. | `inventory.rs:495-570`, `inventory_platform.rs:482-515` |
| PATH, `.wslconfig` values as data | Sanitized: control characters replaced, 1024-byte cap, lower-case key grammar (`Facts::put`, `Item::new`); user names redacted (`redact_profile`). | `inventory.rs:85-97` |
| Panic in a reader | The thread panic ends only that thread; `recv_timeout` returns an error and the stored snapshot is used; the evaluation thread has `catch_unwind` (`advice_bg.rs:672-678`). No `panic = "abort"` in the profiles. | probe and `advice_refresh` test `a_reading_that_hangs_or_panics_leaves_the_stored_snapshot` |
| Hang bound | One evaluation waits at most 4 s for the read (`READ_WAIT`); the thread-count bound is missing (F01). | `advice_refresh.rs:50` |
| `Advice { at }` range | `check_at` limits to 2000-2200 UTC before the worker; `is_live` (`saturating_sub`, `unsigned_abs`) limits the refresh to within 300 s of now; work per request is one evaluation (F03 for repetition). | `advice_wire.rs:377`, `advice_bg.rs:238-241` |
| Adoption of a timed result | Only when live and not older than the kept result (`kept.at <= reply.at`); the result is a function of the store, so a reader cannot inject content. A future `at` (up to +5 min) is replaced by the next kept evaluation. | `advice_bg.rs:635-641` |
| Agent facts | Merged from `AgentHub::facts()` through `FactsCarry`, the same path as the inventory thread (TM-29); a reader cannot supply them. | `advice_refresh.rs:51-54` |
| Fresh facts steered by a reader | Only `power.plan` is changeable by a standard user, and it is the user's real setting. | `inventory_platform.rs:405-430` |
| LC-08 titles | Titles are compiled-in `&'static str` (`Item::title`, `RuleId::title`), cut by `line()` on the wire and escaped on the client (`sanitize::text`, `sanitize::markdown`); `title_of` falls back to the escaped id. No item data enters a title. | `advice/mod.rs:108-130,371`, `advice_wire.rs:67,121`, `ui/pages/advice.rs:361`, `cli/report.rs:92-99` |
| Event consistency when a fact flaps | One transaction per snapshot, events only for differing keys, no event for placeholders; consistent, but not paced (F02). | `perfy-store/src/inventory.rs:182-234` |

## 4. Actions

1. Fix F01 (one refresh read in flight, minimum interval) and F02 (pace or drop the refresh store write): both are small and
   local to `advice_refresh.rs`.
2. Fix F04 with a non-blocking `try_inventory`, and F05 by merging the volatile facts in the writer transaction.
3. Add a minimum gap and result reuse for live timed evaluations (F03).
4. Change `settle_steps` to demote advised items only (F06); keep the golden assertion.
5. Update TM-90 and the review table (F09); correct BC-2102 for `.wslconfig` in the service (F07).
6. Re-review the delta of items 1 to 4 only.

Status of the actions (2026-10-16): 1 to 5 done on `wt/n24-refresh` (see each finding's Status line); 6 open.

## 5. Open questions

1. Should Refresh store its snapshot at all? Option A: evaluate with the fresh snapshot in memory and leave storage to the
   inventory thread (simplest, removes F02 and F05, no new change events from Refresh). Option B: keep storing, paced.
   Recommendation: A.
   Answered by the fix request: B (paced as the inventory thread, merged in the writer, non-blocking: F02, F05, F04).
2. F03: reuse recent timed results (recommended) or accept the shared slot in writing for a single-user machine.
   Answered: reuse (10 s) for times within `LIVE_WITHIN`; the slot of other times stays shared (TM-90 residual).

## 6. Service decision

May it run as a service on this machine: yes for privilege and crash safety (no new privilege, process or executed
user-writable path; faults degrade to the stored snapshot). F01 and F02 should be fixed first; if the build is
installed before, the user must accept them in writing. They require a hung source or a hostile reader plus a flapping
fact on a single-user machine.
