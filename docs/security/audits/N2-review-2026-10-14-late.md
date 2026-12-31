# N2 security review, 2026-10-14 (late): ADVICE-PARTS, POWER-COVERAGE C1/C2/C5, SG6D-F02

Read-only review of the ADVICE-PARTS series, POWER-COVERAGE C1, C2 and C5, and the collector commits of 2026-10-14
named by SG6D-F02 (H1, H3 and H4 series). Diffs and the code around them were read; nothing was built, run or edited.
Result: no Critical, High or Medium findings; one Low (L1) and two Info items.

Status: done, 2026-10-14; review of `main` at 21df38e1. Closes the review part of SG6D-F02: L1 is fixed (N3L-F03 and
0914ddea).

## 1. Scope

| Item | Commits |
|---|---|
| A. ADVICE-PARTS | 0c85db3e (cross scan reads), 919058c6 (minimum gap, status record), c8d686c7 (`Worker::timed`) |
| B. POWER-COVERAGE | 99500b5d (C1 store counts, period), b81a4ad2 (C2 protocol 6), 2fd5cd7c (C5 dev-dependency) |
| C. SG6D-F02, H1 | d20eca9b, 4de62eda, b3fb8b92, a7b6983c, 1c558459, e2ba79c8 (collector parts: 4de62eda, b3fb8b92; the others change `perfy-analyze` only, scanned for panic patterns) |
| C. SG6D-F02, H3 | 5f25582d (H3-01/02), e21a9fd9 (H3-07), e03ba19d (H3-06), ec95f02e (H3-04); 79c83676, a46fef9f, 8919c9d7 are UI-only |
| C. SG6D-F02, H4 | e3521d7e (H4-03/04), 8a2e174e (H4-01/02) |

## 2. Checks

| Check | Result |
|---|---|
| One Advice evaluation at a time | Yes. `control_loop` (advice_bg.rs:505) runs one `run_one` at a time; a timed request only writes the single `timed` slot (advice_bg.rs:416) and wakes the control thread. No pool thread or per-SID slot is used when the worker exists (session.rs:376-392). |
| Below-normal priority, deadline, interrupt | Yes. `run_one` (advice_bg.rs:634) sets below-normal on its own thread, interrupts at 60 s or on stop, repeated every 50 ms (advice_bg.rs:662-676); a panic is caught (advice_bg.rs:637). |
| Memory bounded per request | Yes. Worker state holds one kept `AdviceReply` and one timed slot (one `AdviceReply`); the reply is cloned per answer. The cross scan holds at most 4 h of labels (`SCAN_BLOCK_US`, workload_cmd.rs) and 4 h of process rows (`STRESS_BLOCK_HOURS`, advice_cmd.rs:325). |
| Time bounds of `Advice { at }` | Checked before the slot (`check_at`, 2000-2200 UTC, advice_wire.rs; session.rs:382). |
| Minimum gap after a run (919058c6) | Correct: a due time earlier than `end + min_gap` is moved to it (advice_bg.rs:528-533); timed runs do not change `last_end`. |
| C1 counts | `count = weight.max(1)`, summed with `saturating_add` (m4.rs); `period_us` from the series metadata. No migration. |
| C2 decode bounds | `CountEnvelope::decode` refuses a period outside 1 µs to 1 h, more than 8192 columns, non-increasing indexes, more than 1024 gaps; `CountColumn::decode` refuses 0 samples; the reply holds at most 64 envelopes. Truncated input returns `DecodeError` through the shared `Reader`. Tag 0x15/0x92 added to the request and reply decoders and to the campaign (tests/campaign.rs:25). |
| C2 encode on the service side | Cannot fail on stored data: period `u64::try_from(..).unwrap_or(1).clamp(1, MAX_PERIOD_US)`, samples `u32::try_from(..).unwrap_or(u32::MAX).max(1)` (handlers.rs, `query_coverage`). |
| C2 reply within the 16 MiB frame | Inferred: 64 envelopes x (8192 columns x 26 B + 1024 gaps x 17 B) = 14.75 MB, below 16 777 216 B; the cap fixture encodes it (perfy-wire/tests/v3.rs:221) *(not run in this review)*. |
| C2 pool and per-SID budget | `QuerySeriesCoverage` goes through `check_query` and `on_pool_capped` like `QuerySeriesMeans` (session.rs:473-481); `QuerySeries` and `QuerySeriesMeans` are now projections of the same read (handlers.rs:479-497). |
| C2 window fallback | The window sends tag 0x15 only when the negotiated protocol is 6 or more, else `QuerySeriesMeans` through `request_v3` (ui/source/pipe.rs:330-339); `PREVIOUS_PROTO_VERSION` is 5. The UI multiplies `count x period` with `saturating_mul` and clamps to the column width (ui/power.rs:667-672). |
| C5 dev-dependency | `perfy-store` is under `[dev-dependencies]` of `crates/perfy` without features (no `failpoints`); `src/` has no `perfy_store` use (doc comments and a test image name only). The `perfy` graph policy checks `normal,build` edges and does not list `perfy-store` (xtask/src/graph.rs:103-114), so a normal edge would fail the gate. No new third-party crate (Cargo.lock adds one first-party edge). |
| No panic on stored or external data | No new `unwrap`, `expect`, indexing or unchecked arithmetic in shipped code of the reviewed diffs. `f64 as u64` casts saturate (workload_cmd.rs, `proc_gpu_peak`); `clamp(0.0, ram.max(0.0))` cannot get invalid bounds (advice_cmd.rs, H1-15); `merge_gaps` subtracts only when `len > max`; `coalesce` divides by `width.max(1)` and doubles at most about 63 times; `keep_newest` drains only above the cap. |
| Caps of H1/H3 lists | Background VRAM holders: at most 8 PIDs per session (`OTHER_PIDS`) over at most `GAME_VRAM_SESSIONS` sessions, images cut to 64 characters. Timeline runs merged to `MAX_RUNS` then cut; episodes and sessions kept newest within `MAX_EPISODES`; events capped at `wa::MAX_EVENTS` with a left-out count; `RESERVED_RUNS` 32. |
| Identifiers in replies | No new path, SID or serial number. New texts name only `perfy.db`, `perfy.v0.db`, classifier versions, durations, counts and process images that earlier replies already carried. Compare's store errors (ec95f02e) change code from `BadRequest` to `Internal` with the same detail text. |
| H4 classifier versions | `rules_version` and `difference_cause` only compare and format stored `u32` versions. |
| H4-01/02 store name | Read-only file presence checks (`legacy_store_pending`); doctor creates nothing (tested). The new exit cause `rename` maps to the same part `host-store`. |

## 3. Findings

### L1 (Low): requests for different times displace each other in the one timed slot and starve the kept result

- Location: crates/perfy-collector/src/ipc/advice_bg.rs:397-422 (`Worker::timed`), 476-483 (`next`), 591-601
  (`settle`); session.rs:382-384.
- Scenario: two UI-role clients, for example two `perfy report --at` runs with different times, or one client
  alternating times. Client 1 asks A: the slot holds A and the worker starts it. Client 2 asks B: the slot is
  replaced by B (Pending); A keeps running to its end (it is not interrupted, contrary to the doc comment at
  advice_bg.rs:393-394 and the commit message, "a running one for the old time ends and is dropped") and its
  result is dropped by `settle`. The worker starts B; client 1 re-asks A after its 2 s pause (report.rs:442) and
  replaces B. With an evaluation of about 2 s (measured 2.05-2.22 s in 0c85db3e) or longer, neither client gets a
  result before its 150 s wait ends. During that time `next` always prefers a pending timed run, so the due
  evaluation of the kept result does not run: the Advice page keeps a stale result, or "being prepared" if none is
  kept yet. The worker thread is busy for the whole time.
- Bounds hold: one evaluation at a time, below-normal priority, 60 s deadline, memory of one evaluation. The impact
  is the availability of Advice for local authorised clients; it can also arise without intent.
- Fix: do not replace a slot whose evaluation runs; answer a request for another time with the busy refusal
  (`Unavailable`, "another time is being prepared") until it ends, or keep a small map of 2-4 times with their
  results. Run a due kept evaluation before a second consecutive timed one. If replacement stays, interrupt the
  replaced evaluation (`s.interrupt`) so that it ends as documented. Add a test with two alternating times that
  asserts both are answered and the kept result is refreshed.

### I1 (Info): a failing time is evaluated again at every retry

- Location: advice_bg.rs:409-413.
- A `Failed` slot is returned once and cleared; the next request for the same time is a new evaluation. A client
  that keeps asking a time that fails at the deadline keeps the worker thread busy up to 60 s per request. Bounded
  (one thread, below-normal) and within DEC-149 (no rate limit). No change needed; noted for the threat model.

### I2 (Info): gap merging works on the full gap list of the read

- Location: crates/perfy-collector/src/ipc/handlers.rs:574-612 (`merge_gaps`).
- Memory and sort time follow the number of gaps the store read returns, which was already collected before
  e03ba19d (then refused with `TooLarge`). The store's tier choice bounds that number per column. No change.

## 4. Not reviewed

- Client-kind checks of `Advice`, `Compare` and `QuerySeriesCoverage` (unchanged code in session setup).
- The `perfy-analyze` advice rules beyond the panic-pattern scan of the added lines (text content only).
- Nothing was built or run; statements on tests are from reading them.
