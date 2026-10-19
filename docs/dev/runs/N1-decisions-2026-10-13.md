# Decisions waiting for the user after the N1 run, 2026-10-13

One list of every decision the N1 night run (2026-10-12 to 13) left for the user, so that they can be answered in
one sitting. Answer by number ("D3 A, D9 as recommended, ..."). Nothing listed here is implemented beyond what each
line says; decisions marked "taken by default" are implemented and only need a confirmation or a change.

Status: answered by the user on 2026-10-13: all recommendations taken, D1 approved (DEC-133 to DEC-137); D32 without the confirming capture.
were still running). Waiting for the user's answers.

## How to read it

- **Soak** column: **blocks** = must be answered before the soak release is built (it changes the store format, or
  the [N2 plan](N2-2026-10-13.md) puts it before the release); **code** = the recommended option changes service,
  agent, wire or store code, so an answer after the release ships after the soak; **-** = window only
  (`perfy.exe` is not part of the soak) or no change.
- **Detail**: the proposals are in [proposals-2026-10-12.md](../proposals-2026-10-12.md) (P1-P6) and the freeze
  decisions in [M2c-capture.md](M2c-capture.md) §7.1. The other decisions come from the tracks' progress files
  (`..\Perfy-wt-n1-<track>\docs\dev\runs\N1-<track>.md`). These files are untracked and are deleted with the
  worktrees (N2 item 10), so each such line names its options here.
- Track progress files read: round 1 t1, t2, t3, t4, t5, p; round 2 s, c, b, u; round 3 b3, c3, f3, l, x (b3, c3
  and x held no proposed decision when read).

## Storage format freeze

| ID | Question | Recommendation | Soak | Detail |
|---|---|---|---|---|
| D1 | Approve storage format v1: the freeze branch `wt/n1-freeze` (freeze commit 3461c68, T4-F07 test c98afa0, T4-F01 in-process migration at service start 3a8784e) and the round-3 follow-ups on `wt/n1-f3` | approve once D2-D9 are answered and the security review of 3a8784e (service start path) has passed | blocks | M2c-capture.md §7; N1 log, round 2 |
| D2 | FZ-1: does the resolution table (storage.md §9) stay for v1? A keep; B clock to 10 MHz; C finer table | A: the default meets the three targets at the service's 402 series (about 30 MB/day, 2.0-2.2 GB after a year) | blocks | M2c-capture.md §7.1 |
| D3 | FZ-2: does idle thinning (process rows on the 10 s grid while IDLE) stay? A keep; B keep every row | A: B adds 1.19 MB/day for seconds the idle gate called idle | blocks | M2c-capture.md §7.1 |
| D4 | FZ-3: is pco measured before the freeze? A no; B yes | A: the projection (2.0-2.2 GB/year) is under the 5 GB threshold; a new C dependency in the service needs a gain the targets do not call for | blocks | M2c-capture.md §7.1 |
| D5 | FZ-4: is a 4.0-day capture enough (the plan asks for 5 days)? A accept; B capture 3 more days | A: the per-sample figures barely moved between 19.6 h and 95.7 h; B delays the freeze by about 4 days | blocks | M2c-capture.md §7.1 |
| D6 | FZ-5: is process blob version 3 (PROC-CODEC, 612a628) the v1 reference? A yes; B freeze v2, add v3 later; C drop v3 | A: -31.8 % of the process bytes, faster decode; B costs a second migration | blocks | M2c-capture.md §7.1 |
| D7 | FZ-6: when does the file become `perfy.db`? A follow-up commit after integration; B keep `perfy.v0.db`; C rename in the freeze commits | A: the rename crosses 29 files in three crates | blocks | M2c-capture.md §7.1 |
| D8 | T2 PD-3: store the session target (game exe, model name) in the session rows, so that VRAM peaks are per game or model? A keep per main process (done); B store it (store change, before the freeze); C collect per-process GPU memory | A now; B only if per-model peaks are wanted, and then before the freeze | blocks | track t2 |
| D9 | f3 follow-up 5: should the quarantine table get a CHECK constraint (a schema change) after a skipped session summary? | no recommendation yet: f3 was still running and lists it as a proposed decision | blocks | track f3 (round 3) |

## UI and UX

| ID | Question | Recommendation | Soak | Detail |
|---|---|---|---|---|
| D10 | P1: how should History offer built-in graphs? | B: a View row with Overview and six views, each named by its question | - | proposals P1 |
| D11 | P2: how should Compare rank and name its changes, and how is the 256-event cap fixed? | A with cap fix (i): settings first, named by field and value; minor changes hidden; the collector keeps every setting and device change of the 30 days (collector change, security review) | code | proposals P2 |
| D12 | P3a (Y-04): chart colour 2 is close to the warning colour | (a) re-derive colour 2 until a test against the warning colour passes | - | proposals P3a |
| D13 | P3b (Y-05): the no-agent banner | (b) yellow on the Now banner only; the Sensors Agent card neutral | - | proposals P3b |
| D14 | P3c (Y-10): headroom bar thresholds | (b) neutral bars for the CPU limits and VRAM; colour only for memory and commit | - | proposals P3c |
| D15 | P6: what does the Components page show, and from which data? | B: one section per component, headed by the inventory facts moved from Sensors, with live values and health; no wire change | - | proposals P6 |
| D16 | P5: window placement for future live UI captures: (a) off screen, (b) on screen at the bottom of the z-order, (c) on screen with the session locked | (a), as the audit recommended (no recommendation of the night run itself) | - | proposals P5 |
| D17 | T2 PD-2: an exact History range per Advice item: A a `range` field on the wire's AdviceItem; B a range inside the evidence; C keep the reply's 30-day window (done) | A in the next wire version, after the freeze | code | track t2 |
| D18 | BUSY-1 (taken by default): a query time-out shows "The service is busy (a query timed out)" with a countdown and "Try again now", 3 retries on the 1-30 s backoff, and the service is declared lost after 120 s without an answer | confirm (constants in `session.rs`) | - | track t1 |
| D19 | UIFAULT-1 (taken by default): a page that panics is drawn again after 1 s, doubling to 30 s, and on "Try again now"; alternative: only on "Try again now" or a page switch | confirm | - | track u |
| D20 | UIFAULT-2 (taken by default): pipe times are clamped to ±2^60 µs when they arrive, instead of saturating arithmetic at every site | confirm | - | track u |
| D21 | TILE-1 (taken by default): a tile text that does not fit is cut with an ellipsis (full text on hover and for AccessKit); alternative: tiles wrap and change height | confirm | - | track u |

## Advice and classification

| ID | Question | Recommendation | Soak | Detail |
|---|---|---|---|---|
| D22 | P4a: the AI `generate` rule without the compute bound | (a) keep the rule as built; S4 checks it | blocks | proposals P4a |
| D23 | P4b: VRAM or MEM_BW as dominant on an AI spill | (c) VRAM dominant, MEM_BW marked `caused_by=VRAM` | blocks | proposals P4b |
| D24 | P4c: raise CLASSIFIER_VERSION | (a) raise it to 2 in the integration commit, once with D23 | blocks | proposals P4c |
| D25 | T2 PD-1: how does Advice get a headroom trend? A per-day medians from the collector's `workload_cmd::headroom` (about 30 lines, no store or wire change); B a per-day median in the label rollups (store change); C none | A, by the owner of `workload_cmd.rs` | code | track t2 |
| D26 | T2 PD-4 (taken by default): the SoC voltage alert (peak > 1.30 V) is a Warning only while the last 24 h is not shown within the limit; a 24 h without samples keeps the Warning. Alternatives: 7 days, or the whole 30-day window | confirm | code | track t2 |

## Service behaviour

| ID | Question | Recommendation | Soak | Detail |
|---|---|---|---|---|
| D27 | T3 PD-1: the store writer thread's priority under load: (a) keep normal; (b) above normal (the patch `N1-t3-writer-priority.patch`; the maintenance pass and the daily job would then also compete with the user's programs) | (a); revisit if the soak or a stress run shows stage commits lagging | - | track t3 |
| D28 | T3 PD-2: keep the 2 s hello time-out under load? | keep; the N1 stress test (13 rounds, 32 busy threads plus memory load) passed on main with it | - | track t3; N1 log, phase 2 |
| D29 | T3 PD-3: keep the 5 s query time-out (`perfy-collector/src/ipc/mod.rs:158`) now that the query threads run above normal and a timed-out read is interrupted (T3-F01)? | keep (no recommendation in the track file; the stress test passed on main with 5 s) | - | N1 log, phase 1 table |
| D30 | PD-C1: the reason code for a host part (runtime, store) that keeps failing: (a) keep CrashLoop ("the helper process keeps crashing"); (b) a new `ReasonCode::PartRestarting` = 24, "a part of the collector keeps failing; it is retried about every 20 minutes" (wire change, security review); (c) reuse Panicked | (b) | code (wire) | track c |
| D31 | LINT-1: deny `clippy::indexing_slicing` in shipped crates: (a) now, 138 fixes in five crates; (b) now in perfy-gpu-amd (0), perfy-analyze (6), perfy-model (10), perfy-probe (14), and per UI page after the UI tracks settle; (c) all at a later milestone | (b) | code | track l (round 3) |

## Privileged (broker, agent, devices)

| ID | Question | Recommendation | Soak | Detail |
|---|---|---|---|---|
| D32 | T5-F06: decode the Kraken pump and fan speed 0xFFFF and duty 0xFF as absent? (a) yes, all-ones = no reading (BC-08 rule, as for NCT6687D and SPD5118); (b) keep as read, flagged IMPLAUSIBLE (DEC-125); (c) wait for a capture with a fan unplugged | (a); a read-only capture with the fan header unplugged (user) would confirm it | code (agent) | track b |

## Order for the answers

1. D1-D9 and D22-D24 first: they block the soak release (N2 items 3, 4 and 7).
2. D11, D25, D26, D30-D32 next if their changes should be in the soaked build; otherwise they ship after the soak.
3. The window decisions (D10, D12-D21) at any time; they do not change the soaked processes.

Not in this list: the older open decisions of PROGRESS.md "Pending user actions" (search indexer, ASRock and EVGA
boards, S6 write cap, frame-verdict thresholds, stable identity keys, advice code wire field, Timeline colours), and
the calibration run A and U-next bootstrap confirmations of the N2 plan.
