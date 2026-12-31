# N3 review, 2026-10-15: fixes of the CPU advice review (N3A-F01 to N3A-F09)

Read-only incremental diff review of the fixes of [N3-review-2026-10-15-advice.md](N3-review-2026-10-15-advice.md) on
branch `wt/n17-advfix` (advice code that runs inside the collector service). Work in progress: this file is rewritten
after each reviewed commit.

Status: done, 2026-10-15. Reviewed: the nine commits of `wt/n17-advfix` (93c2012d F09, 13ecc1e1 F06, ccaabe9c F05,
0a4935ab F04, 805621f6 F01, 9bdbdc35 F07, cba8e681 F02, a6835523 F03, 31a9af70 F08) and cae17276 ADVICE-BADGE of
`wt/n19-actfilter`; the F04 commit of `wt/n19-socket` was dropped and not reviewed. The integration on `main`
(fab2c994..b59dd95b, 78c603db) differs only in the N3K-F01 `since` parameter of `episode_references` in
`workload_cmd.rs`; the merged clock-read block keeps F03's `None` on a clock read error (read on `main`, not re-run).
Result: 1 Medium, 4 Low, 5 Info. The code may run as a service on this machine.

## 1. Scope and method

Commits are read with `git show`; the surrounding code is read in a `git archive` copy of `cba8e681` in the session
scratch folder (deleted after the review). Specification read first: AGENTS.md §15, the advice review above,
[report-style.md](../../dev/report-style.md). Commands on the copy (2026-10-15, `CARGO_BUILD_JOBS=12`):

- `cargo test -p perfy-analyze --locked --offline`: all suites pass (lib 457, advice 20, workload_advice 25, others
  unchanged).
- `cargo test -p perfy-collector --locked --offline --bin perfy-collector workload_cmd`: 29 of 30 pass in parallel;
  `slow_the_advice_of_a_heavy_gamer_under_constant_memory_pressure_stays_under_2_s` took 2.24 s (bound 2 s, debug
  build). Alone, three runs: 2.11 s (failed), pass, pass. The branch's merge base (7d4956ca) in the same session, alone,
  three runs: 2.17 s (failed), pass, pass. So no regression measured; other builds ran on the machine. The service
  runs a release build against the 60 s deadline: no concern.
- Scratch demonstrations (not committed, copy deleted): `words::problems` on 20 phrasings (D1) and a plateau-rule
  run with Tctl and no known limit (D2).

## 2. Checks

| Check | Result |
|---|---|
| No panic on stored data | Yes for all eight commits: new code uses `saturating_*`, `get`, `checked_sub`, `max(1)`, guarded divisions; `+=` counters are bounded by the labels read; float to integer casts use `round() as u64` on non-negative values. `words.rs` slices only on char boundaries it found itself. |
| Bounded work within the 60 s deadline | Yes. The scan still reads at most 48 hours (`MAX_SCAN_HOURS`); the added per-bucket work (`bucket_power`, `bucket_thermal_power`, `unread_buckets`, `active_seconds`) is linear in the L1 buckets of 30 days (at most 43 200) with a few scans of short tag lists. No new store read. |
| Counts never above 100 % | Yes: X.power's share is `min(1.0)`; X.vrm unchanged; `Agg::share` clamps. The X.power evidence line prints `limited` of `cpu_on` without a cap; both come from the same CPU_ALL-gated seconds, so no excess was found. |
| Never double counting | PL1 and PL2 (N3A-F01), PPT and EDC in the cooling bound (N3A-F07): fixed; "PPT and the inferred tag never hold in one second, nor with PL1 or PL2" holds in `tags.rs:317-397` (inferred only without the SDK's PPT value; PL1 and PL2 only from the Intel MSR throttle bits, vendor-exclusive). Stress seconds: left out of both sides in scanned hours (N3A-F02); kept on both sides in unread hours (documented). |
| Wording factual, SI units | Yes, with N3V-F03 and N3V-F06. |
| No value for PL1, PL2, PBO, Curve Optimizer, voltages | Holds for every text added (X.power: "A higher power limit", "a cooler that removes more heat", no number). The test-only check has gaps (N3V-F01). |
| Never-say checks cover every text path | Improved: queued titles, purchase status and evidence lines are read (N3A-F05). The checks run in tests only; no runtime caller. |

## 3. Findings

### N3V-F05 X.power calls the inferred limit a power limit when a temperature was read but the plateau rule had no limit to compare it with (Medium)

- Status: fixed in 89a9d91c
- Location: `crates/perfy-collector/src/workload_cmd.rs` `CrossCount::hour` (`probable_temp`, a6835523);
  `crates/perfy-analyze/src/tags.rs:215-234` and `:364-366` (`package_temperature`, the plateau rule's `cool` test);
  `crates/perfy-analyze/src/advice/workload_cpu.rs` (`temperature_read`)
- Finding: the new count asks whether a package temperature exists in the second. The plateau rule needs the
  temperature and its limit: `cool` is `true` when either is missing (`_ => true`). The limit comes from the Intel MSR
  limit, the SDK's cHTC limit, or the CPU facts table's TjMax (`inv.cpu.tjmax_c`, table rows only). An AMD processor
  outside the table, with PawnIO's `cpu.tctl` and without the SDK, has a temperature and no limit: the rule ignores the
  temperature, the scan counts it as read, and X.power says "the processor probably held a power limit ... its
  temperature stayed below its limit" at Medium confidence, the text N3A-F03 removed.
- Evidence: D2 (§5): Tctl 94 °C, power steady, clock 12 % below the first seconds, 120 s: with TjMax 95 °C the rule
  sets `probable_power_limit` in 0 seconds; with `tjmax_c = None` it sets it in 91 seconds. `probable_temp` would
  count all 91.
- Impact: an install with PawnIO but not the SDK on a Ryzen outside the table (for example Ryzen 5 5600X, 5800X, 3700X)
  held at its boost temperature is told that a power limit, not the temperature, set the clock, and that a higher power
  limit would help. Narrower than N3A-F03, same wrong advice.
- Fix: count a second as having a temperature only when the temperature and its limit were both available to the rule:
  the scan needs the limit series (`cpu.temp.limit`, the cHTC limit) or the inventory's TjMax (`probable_temp` only when
  `inv.cpu.tjmax_c` or a limit series exists), or export the rule's `cool` verdict as a tag-side count. Add a test with
  a Tctl series, no limit and a CPU outside the table: expected "a power or temperature limit".

### N3V-F01 The value check misses modal, gerund and description-opened phrasings (Low)

- Status: fixed in 331aa5bc
- Location: `crates/perfy-analyze/src/advice/words.rs` (`setting_values`, `SETTING_VERBS`, `VERB_LEADS`,
  `DESCRIPTIONS`) at 13ecc1e1
- Finding: an instruction counts only when its verb opens the clause or follows `, `, `and `, `or `, `then `, `first `
  or `also `, and the clause does not open with an article, "it", "its", "this", "perfy" and similar. A clause that
  opens as a description and continues with an instruction, a modal ("you may raise"), a gerund ("setting",
  "raising"), "consider setting", "a PL1 of 300 W would help" and "Perfy suggests a PL1 of 300 W" pass.
- Evidence: D1 (§5). Passed: "You may raise PL1 to 300 W.", "Consider setting PL1 to 253 W.", "Raising the long-term
  limit to 253 W helps.", "The processor is held at its limit, so raise PL1 to 300 W.", "A PL1 of 300 W would help.",
  "Perfy suggests a PL1 of 300 W.", "You can set the power limit to 125 W.", "Set Precision Boost Overdrive to Enabled
  and Curve Optimizer to All Cores, Negative, 20.". Found: "Set PL1 to 253 W in the BIOS.", "Set the long-term limit
  (PL1) to 125 W.", "Change the core voltage to 1.25 V.", "Lower the PPT to 142 W.", "Try a Curve Optimizer value of
  -20.", "Use an undervolt of 50 mV.".
- Impact: none today (test-only check, no shipped text gives a value). A future text in these phrasings passes the
  gate that cpu-support.md §7.1 relies on. N3A-F06 is fixed for the phrasings it listed, not for the class "a value
  next to a setting name".
- Fix: drop the description exemption for a clause that names a setting and holds a number with a unit unless it holds
  a reviewed description verb ("is", "are", "sets", "reported", "reached", "ran"); add modals and gerunds to the verb
  list; add the phrasings above to the test.

### N3V-F04 Power-limit seconds now rank the scan's hours, so routine hours can push short stress-tool hours out of the 48-hour scan (Low)

- Status: fixed in 5f289a77
- Location: `crates/perfy-collector/src/workload_cmd.rs` `scan_hours` (`n = on + thermal + bucket_power`), 805621f6
- Finding: hours are ranked by MEM ON + COMMIT ON + thermal seconds + (new) power-limit seconds, the top 48 are read.
  On a processor that sits at its power limit during long builds, a build hour weighs up to 3 600; a 10-minute stress
  test weighs about 600 to 1 200. With more than 48 heavier hours in 30 days, the stress hour is not read, its stress
  seconds stay in X.memory, X.commit and X.cooling denominators and, since cba8e681, on both sides of X.power.
- Evidence: reasoning from the code (inferred, not demonstrated on a replayed store). The scan note in the Inputs
  paragraph reports "N of M hours ... not checked".
- Impact: stress-tool hours are left out less reliably on power-limited machines. Shares are lowered or, for X.power,
  raised, with a note that names only the hours not checked.
- Fix: rank stress-relevant weight (MEM and COMMIT ON, thermal) before power-limit weight, or read power-only hours
  after the others (a second pass limited to the remaining budget).

### N3V-F06 "its temperature was not read" is stated when the scan could not say (Info)

- Status: fixed in e65c43e2
- Location: `workload_cpu.rs` `cross_power` (`unknown_cause`); `workload_cmd.rs` `cross_scan`
- Finding: with no collector rows (scan failed or no scanned hour with inferred seconds), `temperature_read` is false
  and the item states that the temperature "was not read", although it may have been. `finish` computes the item's
  score with the Medium-capped confidence before the item is forced to Low, so its rank is that of a Medium item.
- Fix: word the no-scan case "whether its temperature was read could not be checked"; set the score after the
  confidence override.

### N3V-F07 Inferred X.power ceilings on Intel still name a higher power limit without knowing the board's limit (Low)

- Status: fixed in 18109091
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs` `cross_power` (`unknown_cause` and `inferred` ceilings),
  31a9af70
- Finding: N3A-F08 limits the measured ceiling to a limit below Intel's figure for the model. The inferred ceilings
  ("A higher power limit would let long all-core work run faster", "If a power limit held the clock, a higher one
  would ...") are unchanged and shown on Intel too. The inferred limit appears on Intel only without the broker's
  reads (`tags.rs` `None if msr_limits => false`), so the board's PL1 is unknown and may already be at Intel's default
  profile; the commit lists "X.power's AMD and inferred ceilings" under "Kept".
- Impact: same class as N3A-F08 (BC-1650), for Intel installs without PawnIO; mitigated by the Intel note next to it
  ("Intel's default profile ... is the upper bound Perfy describes").
- Fix: on Intel, word the inferred ceiling "If a power limit held the clock, a limit above Intel's default profile for
  the model would be needed, which Perfy does not describe; if the temperature limit held it, a cooler that removes more
  heat would", or reuse `intel_ceiling` when a reading exists.

### N3V-F10 The Advice page and the side-bar badge count early signals; the report and the collector's text still do not (Low)

- Status: fixed in fe460184
- Location: `crates/perfy/src/cli/report.rs:205-211` (`acting`: Alert or Advised) and the Summary line at `:256`;
  `crates/perfy-analyze/src/advice/mod.rs:237` (`State::fires`: Alert or Advised) used by `Advice::render` ("N items,
  M to act on"); `crates/perfy/src/ui/pages/advice.rs:6` (module comment) on `wt/n19-actfilter` at cae17276
- Finding: the commit makes the page's "To act on (n)", the Day-0 summary and the badge use one predicate (Alert,
  Advised, Early signal) and states that `counts_in_badge` was the only second predicate. Two more remain: the report's
  Summary ("Summary: 1 item to act on (0 alerts): BUILD.cpu") and the collector's text header count Alert and Advised
  only. The same advice then reads "To act on (6)" in the window and "5 items to act on" in `perfy report` (goldens
  `report-documents.md`, `report-replayed-week.md`, unchanged by the commit). The module comment still says the filter
  shows "Alert, Advised".
- Impact: inconsistent counts of the same notion between the window and the exported report; no advice text or
  collector behaviour changes. Window code only: nothing here runs in the collector service.
- Fix: one predicate in `perfy-analyze` (`State::fires` or a new `State::to_act_on`, early signals as a phase) used by
  the window, the report and the text render, or word the report's count "items to act on, early signals excluded";
  update the module comment. Bug class: a second predicate for the same count (the commit searched only the window).

### N3V-F08 The branch adds a second copy of the advice review (Info)

- Status: closed at the integration: `main` holds one copy of the review.
- Location: `docs/security/audits/N3-review-2026-10-15-advice.md` in 31a9af70 (new file, 336 lines)
- Finding: the file already exists on `main`; the branch adds it as a new file, so merging gives an add/add conflict
  at that path. The commit message says the copy is "for the orchestrator to reconcile".
- Fix: drop the file from the branch before the merge, or keep the main version at the merge.

### N3V-F09 Intel ceiling on rows without a default profile, and PL2 wording (Info)

- Status: fixed in 0a6dca82
- Location: `workload_cpu.rs` `intel_ceiling`, 31a9af70
- Finding: on 12th generation and Core Ultra rows the figure is the maximum turbo power (241 W, 250 W), which is the
  PL2 figure of the row, and PL1 is told it may rise "up to" it; the reading is the broker's latest summary, not the
  window of the item. When PL2 is the limit that held, the text says a higher PL2 would let long all-core work run up
  to the clock of its first seconds, which a short-term limit does not sustain. No value is given in either case.
- Fix: none required; if changed, word the PL2 case without "long all-core work".

### N3V-F02 The doubled-word check ignores a doubled word with punctuation or a leading bracket (Info)

- Status: fixed in 550e0d59
- Location: `words.rs` `doubled_words` at 93c2012d
- Finding: the first word must be purely alphanumeric and only the trailing punctuation of the second is trimmed, so
  "the (the" and "to, to" are not found. No false positive was found on the goldens.
- Fix: none required.

### N3V-F03 BUILD.cpu says "no processor with more cores fits this board" as a fact of an unverified table (Info)

- Status: fixed in 4739e4e2
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs` `build_purchase` at 0a4935ab
- Finding: the basis is Perfy's compiled table (offline knowledge, unverified, as of 2026-10-15), named in the item's
  sources but not in the note. The category purchase on LGA1700 can lead a 12th generation owner to 13th and 14th
  generation parts, which cpu-support.md treats as subject to the voltage-instability fix (D1).
- Fix: "Perfy's table lists no processor with more cores for this socket".

## 4. Commits reviewed

| Commit | Item | Result |
|---|---|---|
| 93c2012d | N3A-F09 | D2 step correct on both vendors, goldens for both; doubled-word check; N3V-F02 |
| 13ecc1e1 | N3A-F06 | the review's phrasings found; N3V-F01 |
| ccaabe9c | N3A-F05 | one `family_title`; X.power evidence per vendor; queued titles and evidence in the never-say tests; no finding |
| 0a4935ab | N3A-F04 | socket per table row; no purchase without a larger part; no panic; N3V-F03 |
| 805621f6 | N3A-F01 | a second at several limits counted once in the scan, in the unread-hour bound and in the day test; VRAM and network `on_max`; N3V-F04 |
| 9bdbdc35 | N3A-F07 | the cooling bound subtracts once and within the thermal seconds (an upper bound of the overlap, which keeps the "never blame the cooler for a power limit" direction); no finding |
| cba8e681 | N3A-F02 | stress seconds leave the power tags and the union count in scanned hours; no finding beyond N3V-F04 |
| a6835523 | N3A-F03 | "power or temperature" wording, Low confidence, texts per vendor; N3V-F05, N3V-F06 |
| cae17276 (`wt/n19-actfilter`) | ADVICE-BADGE | page filter, count and Day-0 summary use the badge's predicate; tests on fixtures and 30 seeded random results; window only; N3V-F10 |
| 31a9af70 | N3A-F08 | ceiling only below Intel's figure for the model; stability clause only on rows with a default profile; reading passed from `cpu_read`; no panic (`?`, `filter`, `map_or`); N3V-F07, N3V-F08, N3V-F09 |

## 5. Evidence

- D1: scratch test `tests/review_n3v.rs` in the copy of `cba8e681`, `words::problems` on 20 phrasings (results in
  N3V-F01).
- D2: scratch unit test in `tags.rs` of the copy: `N3V tjmax 95: 0 probable seconds; tjmax none: 91`.
