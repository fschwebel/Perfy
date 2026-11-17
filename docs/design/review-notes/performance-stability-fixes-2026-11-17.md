# Fixes after the performance and stability audit of 0.2.4, 2026-11-17

What was changed after the [audit of 2026-11-15](performance-stability-audit-0.2.4-2026-11-15.md) (items 254 to
265 of [PROGRESS.md](../../dev/PROGRESS.md)), what was measured, what a security review of the changes found, and
what stays open. 57 commits between 2026-11-15 and 2026-11-17 in three series; 13 of them fix findings of
the three security reviews. Sections 2 to 4 describe the first series (34 commits), section 7 the second
(16) and section 8 the third (7).

Status: on main; `cargo xtask check --full` passes (6 458 tests). Not yet in a release package and not yet run as
the installed service. Open parts: section 5.

## 1. Scope and constraints

- Changed: everything of the audit's recommendations and actions that needs no decision, no other hardware and no
  elevated run. Decision Q1 (the Advice schedule) was taken as recommended (DEC-215).
- Not changed, by decision (DEC-216): no sensor is read less often and no healthy source is paused, so the longer
  disk-health periods (Q6), the pause of GPU reads while the session is locked or the display is off (part of Q5)
  and the installer default of "Hardware sensors" (Q4) stay as they were. A source is left alone only after a slow
  or failed read.
- No change of the wire format, of a DACL, of the installer, of the dependencies or of hardware access; no new
  `unsafe` outside `perfy-win`.

## 2. Changes

"Calculated" is the audit's figure (its section 4); "measured" was measured on the development PC while other
builds ran, on release builds unless stated. ms/s is CPU time per second of wall time.

### 2.1 Performance

| Rec. | Change | Commits | Calculated | Measured or verified |
|---|---|---|---|---|
| 1 | The kept Advice is evaluated when a client asks and its inputs changed, 60 minutes after the last evaluation at the latest, never without a client (DEC-215); the window says when it is computed | 4d8e1176, 6f36c552 | -4.0 ms/s mean in the collector (143 runs a day of 3.3 s) | From 143 runs a day to none without a client and at most 6 an hour with one, by the schedule's tests on a simulated clock; not measured live |
| 2 | The evaluation reads the headroom, the SoC voltage and D4 one UTC day at a time | 9e8530a5 | Private-bytes peak from +88 to +119 MB to +10 to +25 MB | Debug build, per read: headroom over 30 days +18 MiB against +343 MiB, in 2.1 s against 4.1 s; SoC voltage +6 MiB against +193 MiB; D4 over 7 days +97 MiB against +155 MiB. The peak of a whole evaluation on stored data is not measured |
| 4 | Collector threads wait for an event or their next deadline: lanes, supervisor, host loop, relabel worker, broker client, the accept thread of each pipe | dc5a3213, 8de99c1e, 41548f58, d6622c3a | -2.9 ms/s without a client | -2.3 ms/s in the threads that only waited (section 3) |
| 8 | The window draws one pass per second of live data: the 1 s timer and the 5 s refresh no longer add passes | 02e265bf | Window process to an estimated 5.6 ms/s | Pass-count tests (10 batches give 10 passes, 11 before); the live process cost is not measured on this tree |
| 10, in part | The model's facts (CPU facts, device names, hardware support) and two text sizes are kept between passes; two tables of Now keep their layout | bde01cea, eb95f9b3 | First pass of a second -1.2 ms, repeated pass -2.1 ms | `slow_bench_pass_cost_per_page`, 174 series: Now 3.11 to 3.14 ms for the first pass of a second, 2.51 to 2.56 ms for the next; no measurement without the change on the same tree |
| 11 | One totals scan for Diagnostics and the Settings profile | 47279d0a, 6b96013b | -0.7 ms/s (-283 MB read per 10 min) | One walk of the chunk table per round instead of three; `slow_bench_totals` on 3 000 chunk rows: 8.8 ms, the removed walk 7.6 ms |
| 12 | One `GPU Engine` collection per tick for both providers | 27084413 | -0.5 to -0.8 ms/s | Benchmark: 1.07 and 1.23 ms per tick against 1.25 and 1.56; live: the fast lane -0.55 ms/s (section 3, with 19) |
| 16, in part | The Inventory reply is kept until the store holds another snapshot | 1d5dde79 | -0.55 ms/s per window with the Catalog part | 1.21 to 1.23 ms per request against 2.03 to 2.06 (test profile) |
| 17 | No sealed read when the range starts inside the open block | 205fe4bd | -0.25 to -0.35 ms per series and request | 0.029 ms per query against 0.269 to 0.273 |
| 18 | The sealed part of a day without a stored rollup is kept for the readers | 59ea0a6a | -50 ms per 30-series chart | 30 series over 7 days: 3.0 ms per round after the first (72.8 to 73.9 ms), against 78.4 to 79.3 ms each |
| 19, in part | Thread baselines of the process provider per process instance | 15894f6d | -0.2 to -0.6 ms/s of -0.7 to -1.4 | 62 to 67 us per tick against 192 to 207 us (about 6 200 threads): -0.13 ms/s |
| 21 | A seal decodes each column once; the daily job runs in passes of 200 ms; the blob rewrite after an upgrade holds one blob at a time | 489a1b81, 42e531eb, 3ddcd303 | -0.1 to -0.5 s per seal; no frame behind a 2.6 s job; rewrite peak from 250 to 370 MB to one blob | Seal of a 4 h block 140 and 169 ms against 241 and 256 ms; the job ends equal to an unbudgeted run; the rewrite's peak is not measured |

Done before this batch and recorded in the audit's section 4.1: recommendations 8 (the delayed repaint request),
9 (the feed and its queue) and 15.

### 2.2 Stability

| Finding | Change | Commits | Verified by |
|---|---|---|---|
| S-F01, collector side | After a D3DKMT call that is slow (a temperature read over 100 ms, an enumeration over 2 s) or an enumeration that fails, no GPU call for a settle time of 10 s, doubled up to 60 s; a read that fails quickly settles its own GPU only; the healthy 1 s period is unchanged | f94da234, 262138af | The settle and temperature tests with a scripted source (error, slow, hang, panic, garbage values, device changes, two GPUs with offset failures) |
| S-F06 | A failed seal or stage commit starts one episode with bounded memory, a back-off of 5 to 60 s and a report with the reason and the dropped frames; every step of the daily job runs when an earlier one fails | 72ae8dd3, 6e781b8a, 962ea2ac, 903ee8e5, b86a0d02 | Injected commit errors: two hours of a lasting error give at most 260 attempts (6 955 before), nothing lost once commits succeed |
| S-F08, without the longer periods | Each disk-health read has a deadline (NVMe 5 s, ATA 20 s, 40 s per call) and is cancelled when it hangs; a powered-down NVMe device is not queried; a burst of device changes is one event | cf9154ca, 04f73f61 | Tests with scripted disks (a drive that does not answer, a read that panics, a powered-down device, a disk that leaves and returns) |
| BC-2944 | The lanes' queue to the supervisor (4 096 messages), the supervisor's intake and the inventory thread's triggers are bounded | 3d531aa7, bac4b17b | A sink that takes no frame stops the sampling at the bound; 560 consecutive runs under load |
| BC-2975 | See recommendation 4: the threads react to a stop at once instead of after their time-out | as above | Wait tests on a real clock and on real pipes |

## 3. Measured result

Console host (`perfy-collector --console`, native sources, non-elevated, no client connected), the build before the
batch (046dd4d9) and the build with it, started together and measured over the same 303 s with
`QueryThreadCycleTime`; other builds ran on the PC.

| Thread | Before, ms/s | After, ms/s |
|---|---|---|
| Whole process | 12.72 | 9.90 |
| Fast lane (process and GPU providers) | 8.80 | 8.25 |
| Assembler (supervisor) | 1.08 | 0.34 |
| Six slow lanes (power, battery, NVMe, volume, thermal zone, ATA) | 1.08 | 0.11 |
| EMI lane | 0.48 | 0.33 |
| Main | 0.52 | 0.31 |
| Relabel worker and pipe accept | 0.23 | below 0.002 |
| Writer | 0.34 | 0.35 |
| Analytics | 0.18 | 0.19 |

The process uses 2.8 ms/s less (-22 %); the audit calculated -2.9 ms/s for the waits alone in this case. No Advice
evaluation ran in the window (the old build evaluates every 10 minutes, the new one not without a client), so the
gain of recommendation 1 is not in these figures. The installed service with the window, the agent and the broker
was not measured: it needs a release package and an installation.

## 4. Security review

Method: two independent reviewers read the diff of the service code (046dd4d9..29615305 in `perfy-collector`,
`perfy-win`, `perfy-collect` and `perfy-store`, and the accept thread of `perfy-ipc`) without building it. They
looked for memory-safety defects in the new `unsafe` of `perfy-win`, lost wake-ups and waits without an end, what an
unprivileged pipe client or local user can cause, panics on external input, data loss in the store, and any change
of the wire format, a DACL, logging, file paths, dependencies or hardware access. Each finding was then confirmed
by a test that fails without its fix. The window changes (UI only) and the eight fixes themselves were not
reviewed again.

Result: no high finding, 1 medium, 7 low. All are fixed. No change of the wire format, a DACL, the dependencies
or hardware access was found; the `SAFETY` comments of the new overlapped I/O and cancellation code were found
accurate.

| # | Severity | Finding | Fix |
|---|---|---|---|
| 1 | Medium | Two GPUs whose settle times start one tick apart blocked the adapter enumeration for good after a driver reset; both temperatures stayed in error until a service restart (BC-2978) | 262138af |
| 2 | Low | A request made while the back-off of a failed Advice evaluation held the next one was refused as "being prepared" for up to 60 minutes although a kept result existed (BC-2977) | 6471aee5 |
| 3 | Low | A COMMIT that failed left its transaction open, so every later commit of the writer failed until a restart (BC-2980; two real instances) | 903ee8e5 |
| 4 | Low | The memory bound of a commit-failure episode counted only unstaged samples and ended at the first stage commit that succeeded while the seal still failed: memory grew on a nearly full disk | 962ea2ac |
| 5 | Low | A daily job that failed dropped the corrupt rows its later steps had found, so they were never quarantined (BC-2509) | b86a0d02 |
| 6 | Low | The drain of the writer's queue before a timed pass had no bound, so maintenance and retention never ran while frames arrived as fast as they were handled (BC-2981) | efebfc69 |
| 7 | Low | A `GPU Engine` collection that hung kept the shared query's lock: the other provider had no engine data until a restart (BC-2979) | e6c08277 |
| 8 | Low | The disk-health reads and the rebuild for a new disk each had a budget, together above the lane's hang limit (BC-2982); a hung disk that left and returned got a second read thread each time (BC-2201) | 04f73f61 |

Noted without a change: the kept Inventory reply is identified by the count and the newest time of the snapshot
rows, which holds while snapshots are never deleted; a retention of snapshots must key it on the newest row ID.

## 5. Not done

| Item | Part | Reason |
|---|---|---|
| 254 | Recommendation 3 (stress-tool hours kept across runs, label series by column) | Its gain shrank with recommendation 1; needs a cache that the daily job and retention invalidate |
| 255 | Recommendation 6 (the broker's accept loop and its helpers); the console host's stop flag; the agent's cooler drain | The broker is privileged code and needs a staged run; the rest is small (section 7 did the connection threads and the agent) |
| 256 | No pass while the window is fully covered; Now's tiles and the power estimate kept until the next data second | Needs a visibility probe; not started |
| 257 | Super I/O reads (Q2) | Option A needs a staged hardware run; option B a decision |
| 258 | Recommendations 13 and 14 | They change what each commit writes to the store: design first |
| 259 | Recommendation 20 (agent sources) | Not started |
| 260 | Recommendations 23 (per-answer page caches, started and parked), 24 (thin LTO), 25 (the window's memory limit, Q3) | Not started; 24 and 25 are decisions |
| 261 | The agent's side (ADLX, ADL, NVML), vendor sessions at suspend, the crash budget of the agent worker | Not started (section 7 did the collector's remaining enumerations) |
| 262 | Broker: board and chassis check, helpers at suspend, stop before kill, no restart loop | Privileged code: hardware-safety review and a staged run; the default stays (DEC-216) |
| 263 | Display-off and standby hold | Needs a Modern Standby laptop |
| 264 | Bounded start failures (action 30), the free-space floor, delayed start (a visible change), one deadline for the stop (action 34); the 60 s retry of a failed daily job has no back-off | Not started |
| 265 | Longer disk-health periods | DEC-216; the 10-minute ATA read still keeps a hard disk from its idle time-out |
| 266, 267 | Frame-capture opt-out, HID filter, installer checks, start-failure message; the reporter's answers | Not started; 267 waits for the reporter |

## 6. What a person using Perfy notices

- Advice is no longer computed in the background while no window is open. A window opened after a pause with
  changes shows "Advice is being prepared" for one evaluation (seconds); the header warns about an old answer after
  75 minutes instead of 60.
- The columns of Now's process tables no longer move when the rows change.
- After a display driver reset or a GPU that stops answering, GPU temperatures show as unavailable for 10 to 60 s
  and come back without a restart.
- A disk that stops answering shows as a source error for that disk only.
- On a full or failing data volume the log names the reason and the dropped frames, memory stays bounded, and
  recording resumes without a restart.
- The console host reacts to Ctrl+C within 250 ms.

## 7. Second series, 2026-11-17

16 commits after the first report: the waits of the agent and of the connection threads (recommendation 5 and the
rest of 4), the collector's remaining D3DKMT enumerations behind the settle gate, and the fixes of a second
security review. `cargo xtask check --full` passes on the series.

| Item | Change | Commits | Measured or verified |
|---|---|---|---|
| 255, rec. 5 | Each agent source sleeps until its next due time; the worker, the supervisor and the link's retry wait end on a stop event; the supervisor waits on its worker's process handle | 55ef521c, d604a79d, 32ec412c, 2dcdbcd7 | A source due every 300 ms: 5 wake-ups in 1.5 s against 15; a stop ends a source that waits for an hour at once. The audit calculated -1.2 to -1.3 ms/s of the agent's 3.0; not measured live |
| 255, rec. 4 | The connection threads of the collector (window and agent pipes), the broker client's connected read and the agent's link wait for a frame, a wake-up from whoever has something to push, or the stop; the window's single-instance stand-in waits without a time-out | 679e6a67, 1bf52313, b1e3e9f7, 78658f87, c7d5aca7, b603ab89 | Loop turns of an idle connection over 1.5 s: 0 against about 30 (window pipe), 7 (broker client) and 15 (agent link); pushed frames arrive in order; the audit calculated 0.20 to 0.03 ms/s per connection |
| 259, rec. 19 | The self-cost takes its thread count from the process provider's snapshot row of the same tick | a6eb1a2c | 0.011 to 0.012 ms per reading against 0.075 to 0.084 (-0.07 ms/s; the audit estimated 0.15 to 0.2) |
| 261 | Every D3DKMT enumeration of the collector goes through the settle gate: the GPU providers at construction, the inventory's GPU part, the reference of the agent's GPU cross-check, the check of an agent's GPU declaration; a GPU whose read fails at a device change is retried | 2055087d, 1ae192bd, 91f821a1 | Tests with scripted sources; each new test of a fault fails on the code before |

Security review of the second series (one independent reviewer, the 12 commits up to b603ab89, read without
building): no high finding and no defect in the new `unsafe` waits of `perfy-win`, in the wake-up and stop paths or
in what a pipe client can cause; no change of the wire format, a DACL, logging, dependencies or hardware access.

| # | Severity | Finding | Fix |
|---|---|---|---|
| 9 | Medium | An inventory snapshot taken during a settle time was stored without its GPU facts; the store records that as every GPU fact removed (markers in Timeline, Sessions & events and Compare), and on a PC whose GPU read is slow every time the facts stayed missing | 5720eb12 |
| 10 | Low | The retry of that snapshot had no bound: a whole snapshot every 12 to 62 s while the GPU part could not be read | 5720eb12 |
| 11 | Medium, found while integrating | The cross-check of the agent's GPU values ended an exclusion whenever its D3DKMT reference was missing, which since 1ae192bd includes every settle time (BC-2983) | 72f01142 |

Not reviewed by the second reviewer: 5720eb12, 1ae192bd, 91f821a1 and 72f01142, which came after its
range; the third review (section 8) covered them. 91f821a1 and 72f01142 change two controls of the agent pipe (SG3A, SG3a-03): the declaration check
accepts a GPU of the last successful enumeration while enumerations fail and never one that no enumeration listed;
the cross-check keeps its verdict for 120 ticks without a reference. Both are to be confirmed at the next security
gate before a release.

What a person using Perfy notices from the second series: nothing in normal use. After a display driver reset or a
busy driver at logon, the GPU values from the agent and the GPU part of the inventory come back by themselves
within 10 to 60 s, without false "GPU removed" markers.

## 8. Third series, 2026-11-17

7 commits: the last parts of recommendations 16, 19 and 22, and the fixes of a third security review.
`cargo xtask check --full` passes on the series.

| Item | Change | Commits | Measured |
|---|---|---|---|
| 259, rec. 19 | PDH array reads fill a buffer kept by the query (one PDH call per read; growth capped at 16 MiB) and an array with every instance name in one string; the fast lane's providers use them | f91e5769, bdfe21b6 | `GPU Engine` with 454 instances: 109 to 110 us per read against 298 to 304; the GPU provider 0.73 to 0.92 ms per sample against 1.27 to 1.32, the per-process GPU reads 0.73 to 0.83 against 0.91 to 1.11: about 0.3 to 0.5 ms/s (the audit estimated 0.3 to 0.6) |
| 258, rec. 16 | The `Catalog` reply is kept while the writer's catalogue revision is unchanged | da941962 | 0.1 us for a kept reply against 1.17 ms per request (test profile, 300 series) |
| 260, rec. 22 | A relabel plan decodes each input block once (32 MiB per plan) | 34e30199 | The reads of a compacted day at 200 series: 0.99 s against 10.8 s; of 4 h blocks 0.63 s against 1.54 s; the rewrite is identical |
| 255 | Measurement of the second series' connection threads | | Console host with one subscribed client, both builds side by side over 303 s: the connection thread 0.054 ms/s against 0.221, 2.0 context switches a second against 16.0 (the audit calculated 0.20 to 0.03) |

The whole batch, measured as in section 3 (console host without a client, the build before the batch, 046dd4d9,
and the build of the third series side by side over 302 s, other builds running): the process 10.10 ms/s against
13.03 (-22 %); the fast lane 8.46 against 9.22; the assembler 0.35 against 1.14; the six slow lanes 0.12 against
0.93; the EMI lane 0.33 against 0.46; main 0.33 against 0.55; the relabel worker and the accept thread below 0.002
against 0.25. The process provider's snapshot stays the largest cost. Not measured: the installed service with the
window, the agent and the broker, and the Advice evaluations, which no longer run without a client.

Third security review (one independent reviewer, read without building): the four commits of section 7 that the
second review had not covered and the four commits above. No high or medium finding; no defect in the changed
`unsafe` calls of `perfy-win` (`pdh.rs`), in the PDH parser on hostile buffers, in the kept Catalog reply or in
the kept relabel blocks; an agent cannot influence the 120-tick hold of the cross-check nor cause more D3DKMT
calls than the settle gate allows; no change of the wire format, a DACL, logging, dependencies or hardware access.

| # | Severity | Finding | Fix |
|---|---|---|---|
| 12 | Low | A GPU accepted from an older enumeration while none could be made was final for the connection, also when the GPU was removed since (SG3A) | 8f89f222 |
| 13 | Low | A panic inside the disk provider's sample left its arrays moved out: every disk series a source error until a restart | ec4cc3df |
| 14 | Low | GPU facts kept during a failure were stored without any sign that they were stale when the failure lasted | 2006e4b0 |

The three fixes were not reviewed again. State of the two controls of the agent pipe after them: the declaration
check makes no acceptance final without an enumeration made for that declaration; while none can be made (a
settle time of 10 to 60 s), a GPU of the last successful enumeration is accepted for now and withdrawn by the
next one if it is gone, which the check before item 261 did not allow. The cross-check keeps an exclusion for 120
ticks without a reference, where it ended at once before. Both are to be confirmed at the next security gate
before a release, as section 7 says.
