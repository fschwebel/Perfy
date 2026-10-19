# N3 review, 2026-10-15: CPU advice rules (CS-C4 to CS-C6, N3C-F03, N3C-F12)

Read-only diff review of the advice-worker changes 8b27c3c3..9244e80a that run inside the collector service: GAME.ecores,
X.power, X.vrm, the family wording of X.cooling, GAME.cpu1t, BUILD.cpu and the day-0 items, the never-say checks, and
the fixes of N3C-F03 and N3C-F12. No panic path on stored data or facts and no unbounded work were found; N3C-F03 and
N3C-F12 are fixed. Result: four Medium findings (X.power double-counts PL1 and PL2 seconds, counts stress-tool seconds,
and claims a temperature it did not read; BUILD.cpu advises more cores on sockets that have none), five Low, three Info.
The code may run as a service on this machine.

Status: done, 2026-10-15 (N3A-F01 to N3A-F09 fixed on `wt/n17-advfix` the same day, F10-F12 open); review of `main` at
9244e80a against 8b27c3c3. Nothing in the repository was built, run or committed. A `git archive` copy of 9244e80a in
the session scratch folder ran the `perfy-analyze` tests, the `perfy-collector` `workload_cmd` tests and six scratch
demonstrations (D1-D6, §6); the copy is deleted after the review. Severity uses the scale the review was asked for
(High, Medium, Low, Info), calibrated as in [N3-review-2026-10-15-classifier.md](N3-review-2026-10-15-classifier.md):
High and Medium correspond to Major and Minor-with-wrong-advice in
[report-style.md](../../dev/report-style.md#6-findings-and-severity).

## 1. Scope and method

| Commit | Change | Files (at 9244e80a) |
|---|---|---|
| 056d9d2c CS-C4 | GAME.ecores | `advice/workload_cpu.rs` (new), `workload_rules.rs` (`RuleKey`), `workload_history.rs`, `cpu_rules.rs` (two helpers made `pub(crate)`) |
| 4d6ec950 N3C-F03 | thermal-limit seconds at a measured power or current limit leave X.cooling | `workload_rules.rs` (`MEASURED_POWER_LIMITS`, `cross_days`), `crates/perfy-collector/src/workload_cmd.rs` (`CrossCount::hour`, `ScanRead::power_held`, `notes_lines`) |
| 7b383bce N3C-F12 | X.cooling cool-start wording, DEC-152 example | `workload_rules.rs` (`cross`), `docs/decisions.md` |
| 1baea8c4 CS-C5 | X.power, X.vrm, X.cooling notes, GAME.cpu1t hook, BUILD.cpu category | `workload_cpu.rs`, `workload_rules.rs` |
| 9244e80a CS-C6 | `words::problems` value check, `Item::family_title`, XMP wording on Intel, D5 without V-Cache | `words.rs`, `mod.rs`, `rules.rs`, `slots.rs`, `watch.rs` |

Specification read first: AGENTS.md §15; [cpu-support.md](../../design/cpu-support.md) §3, §4.1, §7; [advisor.md](../../design/advisor.md)
§6.1, §6.2 and the diffed parts of §3, §11, §12.2b; N3C-F03 and N3C-F12 of the classifier review. Surrounding code read
for each path: `tags.rs` (`evaluate`, `package_temperature`, `infer_power_limit`, the plateau rule),
`workload_cmd.rs` (`scan_hours`, `cross_scan`, the rollup day aggregates), `workload_rules.rs` (`Agg`, `finish`,
`recurrence`, `cross`, `ai`, `build`, `render_item`, `user_texts`), `ipc/advice_wire.rs`, the window's
`ui/pages/advice.rs` and the report's `cli/report.rs`.

Commands on the scratch copy (2026-10-15, `CARGO_BUILD_JOBS=12`):

- `cargo test -p perfy-analyze --locked --offline`: all suites pass (lib 455, advice 19, ai_inference 16, cpu_support 7,
  explain 7, fixtures 31, frame_inputs 5, game_focus 4, game_lowfps 6, game_spin_cap 8, properties 10,
  workload_advice 19, plus the scratch `review_n3a`).
- `cargo test -p perfy-collector --locked --offline --bin perfy-collector workload_cmd`: 25 of 26 pass in parallel;
  `slow_the_advice_of_a_heavy_gamer_under_constant_memory_pressure_stays_under_2_s` failed under the parallel load
  and passed alone (1.67 s in a debug build, bound 2 s; its documented condition is "when it runs alone").

## 2. Checks

| Check | Result |
|---|---|
| No panic on stored data or facts (AGENTS.md §15) | Yes. The added shipped code has no `unwrap`, `expect`, indexing or `panic!`. Counts use `saturating_add`/`saturating_sub`; shares are guarded (`cpu_on == 0` and `limited == 0` return, `total == 0` gives 0, `Agg::share` returns 0 for 0 seconds and clamps to 0-1); `words::pct` maps NaN to 0 %. `CrossCount::hour` uses `+= 1` (workload_cmd.rs:781), bounded by the labels read (at most 48 h × 3600 s), as its neighbours. `setting_values` slices only through `get` and works on the lower-cased copy it indexes. |
| NaN, missing facts, absurd shares | Tag counts are integers from rollups; an absurd count (above the CPU_ALL seconds) gives a share capped at 100 % (X.power `.min(1.0)`, X.vrm `.min(1.0)`), not a panic. Missing `cpu.vendor` and `cpu.name`: no family title, no family note, BUILD.cpu purchase `None`, AMD wording kept. A CPU outside the facts table: Intel note without a model name, no AMD note. |
| Bounded reads and work within the 60 s deadline | No new store read. Per scanned second the cross scan adds one test of six tag bits; X.power and X.vrm are linear in the days of the window. Heavy-gamer bound test: 1.67 s alone in a debug build (§1). |
| N3C-F03 scanned path | Correct. A `thermal_limit` second without a stress tool and with any of `ppt_limit`, `tdc_limit`, `edc_limit`, `pl1_limit`, `pl2_limit`, `current_limit` goes to `power_held` before the deficit arm (workload_cmd.rs:775-782), so it never counts against the per-run or the learned reference, and it stays in `thermal_read`, so the rollup remainder does not count it again. Stress seconds are matched first and stay stress. |
| N3C-F03 rollup path | Correct in direction, not tight: `min(thermal_unread, deficit) − power` never exceeds the unread thermal seconds without a power limit, so no power-limited second is blamed on the cooler; `power` sums the six tags over the whole day, so the bound over-subtracts (N3A-F07). |
| N3C-F12 | Fixed: "From a cool start it reaches about 5.4 GHz (the 90th percentile of 12 all-core runs that started cool over 30 days); held at 95 °C, it ran at 4.8 GHz." The parenthesis names the statistic; DEC-152's example matches. |
| Thresholds and evidence minima (cpu-support.md §7.3, advisor.md §6.1) | GAME.ecores ≥ 5 % of GAME time, GAME minimum, confidence capped at Medium: as specified. X.power ≥ 20 % of CPU_ALL ON time, ≥ 3 days of ≥ 10 min, else early signal; inferred capped at Medium: as specified, but the share is a sum of overlapping tags (N3A-F01) and keeps stress seconds (N3A-F02). X.vrm ≥ 60 s, ≥ 2 days, else early signal: as specified. X.cooling unchanged (≥ 20 %, ≥ 3 days). GAME.cpu1t CCD note: share of gaming time, not of main-thread-limited time, no minimum (N3A-F10). |
| No value for PL1, PL2, PBO, Curve Optimizer, voltages | Holds for every text the five commits add (read in full): D14 and the X.power Intel note describe the board's values and Intel's default profile; X.power names no value to set. The X.power ceiling describes a higher PL1 also where PL1 is already at Intel's default (N3A-F08). |
| `words::problems` enforcement | The check runs in tests only (no runtime caller), on `Item::user_texts` (title through `Item::title`, so family titles included) and `TelemetryItem::user_texts` (rule title, summary, data period, steps, purchase text, ceiling, notes). Not covered: the purchase status and the evidence lines (N3A-F05). The value heuristic misses common phrasings (N3A-F06). |
| `Item::family_title` across window, wire and report | Consistent. The wire carries `Item::title()` (advice_wire.rs:67); the window shows the wire title (ui/pages/advice.rs:457); the report writes the wire title (cli/report.rs:83-84); the collector's text render uses `item.title()` (mod.rs:467). No client maps rule codes to titles (no `RuleId` or `"D<n>"` literal in `crates/perfy/src`), so an older window or report shows the title it receives; no wire format change. One stale title: AI.membw's purchase queue on Intel (N3A-F05). |
| SI units and wording | °C, W, GHz, min, h with a space; no "overheating" or "throttling" for designed limits; TVB described as by design; placement worded as inferred. |

## 3. What changes on this machine (9950X3D)

Inferred from the code and the batch-3 readings of [capabilities.md](../../hardware/capabilities.md) §5 (20 s of
32-thread load: Tctl mean 93.7 °C, max 95.3 °C; SDK PPT mean 186.2 W, max 198.7 W of 200 W; TDC max 136.8 of
160 A; EDC max 149 of 225 A). Not measured on the stored data. The goldens of the this-machine fixtures, the
collector's `advice.txt` and the replayed-week report are unchanged in the range.

| Item | Change | Expected effect |
|---|---|---|
| Day-0 items | None: titles and texts change only on Intel or without an X3D model; D2 keeps the UCLK step and the SoC note on AMD; D5 keeps the X3D path | None |
| GAME.cpu1t | None: the family hook runs only when the X3D steps do not apply | None |
| GAME.ecores, X.vrm | Cannot fire: every EfficiencyClass 0, no PROCHOT source on AMD | None |
| BUILD.cpu | None while the 9950X3D line-up fact exists; when it expires the note says so and no purchase is given (unchanged branch) | None |
| AI.membw | Step text built with `profile_name`: "EXPO" on AMD, identical text | None |
| X.cooling | Thermal seconds at `ppt_limit` (SDK PPT ≥ 194 W), `tdc_limit` or `edc_limit` leave the count; new Inputs line; F12 wording when the learned clock applies | Few seconds: TDC and EDC stayed below 0.97 × their limits and PPT reached 194 W only at peaks while Tctl was at 95 °C *(inferred from 20 s of load)* |
| X.power | New item when `ppt_limit` (or `probable_power_limit` in seconds without the SDK's PPT value) covers ≥ 20 % of CPU_ALL ON time on ≥ 3 days | Unlikely from normal loads (PPT load mean 93 % of the limit); likely after stress-tool runs at the thermal limit, through N3A-F02 |

## 4. Findings

### N3A-F01 X.power adds PL1 and PL2 seconds that hold in the same second (Medium)

- Status: fixed, 805621f6 (2026-10-15): a second at several limits counts once (scan per second, per-minute bound for
  the hours not read); the class search also fixed the VRAM and network ON-seconds (BC-1600)
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs:256-275` (`limited = pl1 + pl2 + ppt + probable`),
  `:285-289` (days, same sum); `crates/perfy-analyze/src/tags.rs:889-910` (`infer_power_limit` sets both bits)
- Finding: X.power uses the sum of the per-tag second counts as the number of seconds at a power limit. When PL1 equals
  PL2 (Intel's 2024 profile for the i7 and i9 rows is 253 W for both, cpu-support.md §3.3) a second at the limit gets
  `pl1_limit` and `pl2_limit`, so it counts twice in the share, in the evidence and in the day test.
- Evidence: D1 (§6): six days with 450 s at the limit of 2600 s with all cores busy (true share 17.3 %, 450 s a day,
  under the 20 % threshold and the 600 s day minimum) gives "In 35 % of the 4.3 h ... long-term limit (PL1)",
  Advised, confidence High, "6 days with at least 10 min at a power limit".
- Impact: on boards that follow Intel's default profile, X.power fires from about 10 % of all-core time and states
  twice the measured share. Wrong advice under a common Intel configuration.
- Fix: count a second once. The rollups hold per-tag counts only, so either store a count of seconds with any power
  limit (the classifier or the rollup adds it), or use a lower bound of the union: Intel `max(pl1, pl2)` (exact when
  PL1 = PL2), AMD `ppt + probable` (exclusive by construction: `probable_power_limit` is evaluated only without the
  SDK's PPT value). Same for the day test.
- Regression test: PL1 and PL2 at 450 s a day each over six days of 2600 s gives no X.power item.
  Bug class (new): a sum of per-tag second counts used as the count of seconds with any of the tags; other instance
  N3A-F07.

### N3A-F02 X.power keeps stress-tool seconds in its numerator while its denominator drops them (Medium)

- Status: fixed, cba8e681 (2026-10-15): the scan reads power-limit hours and leaves stress seconds out of the
  numerator and the per-limit counts (BC-990)
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs:256-267`; `crates/perfy-analyze/src/advice/workload_rules.rs:897`
  (`take_on` removes the stress CPU_ALL ON seconds from `on`), `:905-908` (only `thermal_limit` is rebuilt from the
  scan); `crates/perfy-collector/src/workload_cmd.rs:763-772` (the scan counts no stress power-limit seconds)
- Finding: `cross_days` removes the CPU_ALL ON seconds in which a stress tool ran (H1-04, BC-990), but not their
  `ppt_limit`, `pl1_limit`, `pl2_limit` or `probable_power_limit` seconds. X.power divides the latter by the former.
- Evidence: D2 (§6): six days of 1500 s of a stress tool at PPT and 1500 s of builds that never reach PPT give "In
  100 % of the 2.5 h during which all its cores were busy, the processor ran at its power allowance (PPT)", Advised,
  with the note "2.5 h with a stress tool running (prime95.exe) left out".
- Impact: a stress test reaches the power limit by design; its seconds raise X.power up to 100 % of the remaining
  all-core time, and the item's own note says they were left out. Applies to this machine when a stress tool runs at
  95 °C (its hours are scanned, so its CPU_ALL seconds are removed). Wrong advice under a specific condition.
- Fix: the cross scan counts the power-limit seconds of stress seconds per day (`stress_power` next to
  `stress_thermal`) and `cross_days` takes them off each power tag; hours with power-limit seconds but no thermal or
  memory pressure are not scanned, so add them to `scan_hours` or leave both numerator and denominator raw for those
  days.
- Regression test: the D2 scenario gives no X.power item. Bug class: BC-990 (stress seconds in one side of a share).

### N3A-F03 X.power says the temperature stayed below its limit when no temperature was read (Medium)

- Status: fixed, a6835523 (2026-10-15), option (a) by user decision: "a power or temperature limit probably held the
  all-core clock", confidence Low, below 90 % [P] of the inferred seconds with a temperature reading (BC-1610)
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs:296-299` (inferred summary), `:380` (reason "inferred
  from power, clock and temperature"), `:333-335` (ceiling); `crates/perfy-analyze/src/tags.rs:357-361` (an unknown
  temperature counts as cool), `:215-234` (`package_temperature`: Intel only from the broker's MSR reads, AMD only
  from the Ryzen Master SDK)
- Finding: the plateau rule sets `probable_power_limit` without a temperature condition when no temperature is read.
  X.power's inferred summary then states "its temperature stayed below its limit" and the ceiling names only a higher
  power limit.
- Evidence: code path above; the classifier review's D6 showed the tag set on a plateau without a temperature reading
  (N3C-F09, open question 2 of that review). On an AMD part without the SDK and an Intel part without PawnIO (both
  optional, DEC-151) no temperature is read, so `thermal_limit` cannot be set and X.cooling cannot fire either.
- Impact: a Zen 4 or Zen 5 part held at its designed 95 °C (steady power, clock below the first seconds) on an install
  without the SDK is told that a power limit, not the temperature, set the clock, and that a higher power limit (PBO)
  would make long all-core work faster. Wrong advice on the default AMD and Intel installs.
- Fix: carry whether a temperature was read into the advice (per-day count of `probable_power_limit` seconds with a
  temperature reading, or the coverage of the temperature source); without one, word it "a power or temperature limit
  probably held ... the temperature was not read", confidence Low, and name both a higher power limit and more cooling
  in the ceiling. This is option (a) of the classifier review's open question 2 applied to the advice. The SDK-limit
  variant of the tag (`tags.rs:368-380`, package power ≥ 0.97 × the SDK's PPT limit) is a measured limit, not a
  plateau, and gets the plateau wording as well (N3A-F11).
- Regression test: an AMD fixture without SDK data and with `probable_power_limit` ≥ 20 % gives no "temperature stayed
  below" text.

### N3A-F04 BUILD.cpu advises "a processor with more cores" where the socket has none (Medium)

- Status: fixed, 0a4935ab (2026-10-15), option (a) by user decision: a socket per row (and the Ryzen 9 5950X for AM4),
  a purchase only with a larger part on the same socket (BC-1620)
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs:176-192` (`build_purchase`),
  `crates/perfy-analyze/src/advice/workload_rules.rs:2148-2152`; golden
  `crates/perfy-analyze/tests/golden/workload-advice-ryzen-9-7950x-week.txt:35`; specification cpu-support.md §7.3
  (BUILD.cpu row)
- Finding: without a CPU line-up fact, BUILD.cpu names "a processor with more cores on the same socket" for every AMD
  part and "a processor with more cores" for every Intel part. The facts table's AM5 rows have at most 16 cores
  (cpu-support.md §7.5, as of 2026-10-15, unverified product facts), so for a Ryzen 9 7950X, 9950X or 7950X3D (no
  line-up fact) no such processor exists; the i9-13900K and 14900K (24 cores) and the Core Ultra 9 285K (24) have the
  most cores of their sockets, so "more cores" means another platform.
- Evidence: the committed golden for the Ryzen 9 7950X (16 cores) holds "Purchase (only if the limit remains after the
  free fixes, cost high): a processor with more cores on the same socket"; the i9-13900K golden
  (`workload-advice-intel-hybrid-week.txt:49`) holds "a processor with more cores (E-cores also speed up builds)".
- Impact: a purchase that cannot be made on the user's socket, shown once the free fixes and the evidence minimum are
  met. Wrong advice for the top part of each socket.
- Fix: give the category only when the facts table has a row of the same vendor and socket with more cores (add a
  socket group per row); otherwise no purchase and a note such as "No processor with more cores exists for this socket
  in Perfy's table: wait for the next generation." Change cpu-support.md §7.3 the same way.
- Regression test: the 7950X and i9-13900K weeks give no CPU purchase; a Ryzen 7 7700X week gives the AMD category.

### N3A-F05 Two shown texts escape the family wording and the never-say tests (Low)

- Status: fixed, ccaabe9c (2026-10-15): `advice::family_title`, the vendor's limits in X.power's evidence, the queued
  titles in `user_texts`, the evidence in the never-say tests (BC-1630)
- Location: `crates/perfy-analyze/src/advice/workload_rules.rs:2320-2322` (`RuleId::D2.title()` in the purchase queue),
  `:3569` (`PurchaseStatus::text`), `crates/perfy-collector/src/ipc/advice_wire.rs:140-142`;
  `workload_rules.rs:3651-3666` (`TelemetryItem::user_texts` leaves out the purchase status and the evidence);
  `workload_cpu.rs:321-332` (X.power evidence)
- Finding: (1) AI.membw queues its purchase behind the rule title of D2, which is the AMD title, so on Intel the
  window, the wire and the report show "queued behind Memory profile (EXPO)" while the card is titled "Memory profile
  (XMP)". (2) The X.power evidence names "PL1 0 s, PL2 0 s" on AMD and "PPT 0 s" on Intel. Neither text is in
  `user_texts`, so `wording_problems` and the never-say tests do not see them.
- Evidence: D3 (§6): i9-13900K fixture, D2 advised, AI time limited by memory bandwidth: render line "Purchase (queued
  behind Memory profile (EXPO), cost high)", `wording_problems()` empty. Golden
  `workload-advice-ryzen-9-7950x-week.txt` holds the X.power evidence "(PL1 0 s, PL2 0 s, PPT 40 min, inferred 0 s)".
- Impact: EXPO named on Intel and a title that matches no card; Intel limit names on AMD. No wrong step.
- Fix: one function of the inventory gives D2's and D3's family title, used by `evaluate_with` and by the workload
  rules (or the queue holds codes and the client shows the day-0 item's title); the X.power evidence lists only the
  vendor's tags; add the purchase status to `TelemetryItem::user_texts` and the evidence lines to the never-say tests.

### N3A-F06 The value check finds only a verb followed by a setting name (Low)

- Status: fixed, 13ecc1e1 (2026-10-15): the value check reads a clause for a setting by any name, a number with a unit
  or a sign and an imperative verb (BC-1640)
- Location: `crates/perfy-analyze/src/advice/words.rs:116-182` (`SETTINGS`, `SETTING_VERBS`, `VALUE_AFTER`,
  `setting_values`)
- Finding: a value is found when one of eight verbs is followed by a setting name (optionally after "the" or "a") and a
  digit in the same clause, or when Curve Optimizer, PBO or "voltage offset" is followed by a digit within six
  characters. Other common phrasings pass. The check runs only in tests, over fixture scenarios.
- Evidence: D4 (§6): flagged "Set PL1 to 253 W in the BIOS." and "Apply a negative voltage offset of 30 mV."; passed
  "Set the long-term limit (PL1) to 125 W.", "Set the power limit to 125 W.", "Undervolt the processor by 50 mV.",
  "Enable PBO and add 200 MHz.", "Configure Curve Optimizer at negative 20." and "Lower the core voltage to 1.25 V.".
- Impact: none today (no shipped text gives a value); a future text in another phrasing passes the gate that
  cpu-support.md §7.1 relies on.
- Fix: flag a clause that names a setting (add "power limit", "core voltage", "voltage", "offset", "undervolt" as a
  verb, "Precision Boost Overdrive") and holds a number with a unit (W, A, V, mV, MHz, s) or a signed number, unless its
  subject is a description ("The board", "Intel's default", "The processor"); keep the current good and bad lists and
  add the D4 cases.

### N3A-F07 The rollup bound of X.cooling subtracts each power tag and every power-limit second of the day (Low)

- Status: fixed, 9bdbdc35 (2026-10-15): per minute bucket of the hours not read, min(thermal, deficit, largest single
  limit); the Inputs line names the time (BC-1600)
- Location: `crates/perfy-analyze/src/advice/workload_rules.rs:884-903` (`cross_days`)
- Finding: for the hours the cross scan did not read, `power` is the sum of the six tags over the whole day: a second at
  PPT and EDC counts twice, and seconds without the thermal limit and seconds of the scanned hours (already left out
  there) are subtracted as well. The bound never counts a power-limited second as cooling, as intended, but it can
  remove every unread thermal second.
- Evidence: D5 (§6): 700 s a day of thermal limit with lost clock speed on three days gives X.cooling at 26.9 %; adding
  the same 300 s a day at PPT and EDC removes the item.
- Impact: X.cooling under-reports on days the scan did not read: more than 48 hours with memory or thermal pressure in
  the window (`MAX_SCAN_HOURS`), or unreadable hours. The Inputs paragraph names only the scanned power-limit seconds,
  so the rollup subtraction is not visible.
- Fix: subtract the largest of the six tag counts (a lower bound of their union) and only for the unread hours (the L1
  buckets carry tags per bucket; `scan_hours` already walks them); add the subtracted time to the Inputs line.
  Bug class: the new class of N3A-F01.

### N3A-F08 X.power's ceiling names a higher PL1 also when PL1 is already at Intel's default (Low)

- Status: fixed by the commit N3A-F08 of `wt/n17-advfix` (2026-10-15): the ceiling only below Intel's figure for the
  model with the broker's reading; the stability clause on rows with a default profile (BC-1650)
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs:333-342` (ceiling), `:345-361` (Intel note)
- Finding: "A higher PL1 would let long all-core work run up to the clock of its first seconds" is shown whatever the
  board's PL1. On a board at Intel's 2024 profile (PL1 = PL2 = 253 W on the i7 and i9 rows) the gain it names is
  reachable only above the profile that the note next to it calls "the upper bound Perfy describes"; cpu-support.md
  §7.1 says Perfy never advises Intel limits above the default profile. The note's clause "on 13th and 14th generation
  processors staying within it is Intel's advice for stability" is also shown on 12th generation and Core Ultra parts.
- Impact: an implied step above Intel's profile on 13th and 14th generation parts, the generation the stability advice
  concerns. Not a step and no value.
- Fix: pass the measured PL1 and PL2 (`CpuTelemetry::power_limits`) to the workload rules; at or above the profile's
  PL1, the ceiling says PL1 is already at Intel's default and that Perfy describes nothing above it; show the stability
  clause only on rows with a default profile.

### N3A-F09 D2 says "Enable the the rated (EXPO or XMP) profile", also on Intel (Low)

- Status: fixed, 93c2012d (2026-10-15): "the modules' rated profile (XMP)" on Intel, "(EXPO or XMP)" on AMD;
  `words::problems` reports doubled short words (BC-1660); present at 8b27c3c3, outside the reviewed range
- Location: `crates/perfy-analyze/src/advice/rules.rs:742` (`profile_text` "the rated (EXPO or XMP)") and `:780-781`
  ("Enable the {profile_text} profile")
- Finding: a kit whose profile kind the decoder does not know (`Profile::Unknown`, for example G.Skill
  `F5-6000J2836G16GX2-XY9Q`) gets a doubled article and names EXPO on Intel. No golden covers the branch.
- Evidence: D6 (§6): i9-13900K fixture with two such modules at 4800 MT/s: D2 "Memory profile (XMP)" advised, step
  "Enable the the rated (EXPO or XMP) profile in the BIOS."
- Fix: "Enable the modules' rated profile (XMP)" on Intel and "(EXPO or XMP)" on AMD; add a golden for an unknown
  profile kind on each vendor.

### N3A-F10 The CCD-split note uses the gaming time and has no minimum (Info)

- Status: open (Info; left by user decision 2026-10-15)
- Location: `crates/perfy-analyze/src/advice/workload_cpu.rs:157-173`
- Finding: cpu-support.md §7.3 gives the share of the main-thread-limited time; the note gives the share of the gaming
  time, and any `ccd_split_game` second adds it ("In under 0.1 % of the gaming time ..."). The note says "Confidence
  low" inside an item rated High.
- Fix: the share of the CPU_1T-dominant seconds, a minimum (for example 5 % [P]), or change the specification.

### N3A-F11 The SDK-limit variant of `probable_power_limit` is a measured limit treated as inferred (Info)

- Status: open (Info; left by user decision 2026-10-15)
- Location: `crates/perfy-analyze/src/tags.rs:368-380`; `workload_rules.rs:859-866` (`MEASURED_POWER_LIMITS`)
- Finding: in seconds with the SDK's PPT limit but without its PPT value, the tag compares package power with 0.97 ×
  that limit, a measured comparison. Such seconds stay in X.cooling's count (not in `MEASURED_POWER_LIMITS`) and get
  X.power's plateau wording. It needs the SDK running without its PPT value, which batch 3 did not show.
- Fix: none required now; if it occurs, a separate tag for the SDK-limit variant.

### N3A-F12 Family texts that differ from cpu-support.md §7.3 by documented choice (Info)

- Status: open (Info; left by user decision 2026-10-15)
- Location: `crates/perfy-analyze/src/advice/workload_rules.rs:3151-3159` (X.cooling summary), `workload_cpu.rs:128-132`
  (GAME.ecores ceiling)
- Finding: X.cooling keeps one summary for every family ("the cooler could not remove the heat fast enough") and adds a
  family note; cpu-support.md §7.3 words the Intel summary as the processor slowing itself at TjMax and the X3D text
  with the SDK's limit. GAME.ecores names no clock difference (the per-group clocks are not in `WorkloadTelemetry`).
  advisor.md and the run record state both choices.
- Fix: update cpu-support.md §7.3 to the implemented wording, or implement the per-family summaries.

## 5. Not found

- No hardware access, wire format change, new dependency or `unsafe` in the range.
- No text names V-Cache, X3D, CCD, EXPO or Smart Access Memory on the Intel fixtures, or E-cores, P-cores, Intel PTT or
  VT-x on the AMD fixtures, apart from N3A-F05 and N3A-F09.
- GAME.cpu1t's hook runs only when the X3D steps do not apply, so this machine's GAME texts are unchanged.

## 6. Evidence: scratch demonstrations

Scratch test file `crates/perfy-analyze/tests/review_n3a.rs` in the copy of 9244e80a, run with
`cargo test -p perfy-analyze --locked --offline --test review_n3a -- --nocapture` on 2026-10-15; all six passed
(they print, they do not assert).

| Test | Output |
|---|---|
| D1 `d1_pl1_and_pl2_in_the_same_seconds_double_the_power_share` | true share 17.3 %; X.power Advised, High, "In 35 % of the 4.3 h ...", evidence "PL1 45 min, PL2 45 min" |
| D2 `d2_stress_tool_seconds_stay_in_the_power_share` | X.power Advised, "In 100 % of the 2.5 h ... power allowance (PPT)", note "2.5 h with a stress tool running (prime95.exe) left out" |
| D3 `d3_ai_membw_purchase_on_intel_is_queued_behind_the_amd_title` | step "(XMP, see Memory profile)"; "Purchase (queued behind Memory profile (EXPO), cost high)"; `wording_problems` empty |
| D4 `d4_setting_values_the_check_does_not_find` | 2 of 8 instructions flagged (§4, N3A-F06) |
| D5 `d5_the_rollup_bound_subtracts_each_tag_and_seconds_outside_the_thermal_ones` | X.cooling share 0.269 without power tags; no item with 300 s a day at PPT and EDC |
| D6 `d6_d2_with_an_unknown_profile_kind` | D2 "Memory profile (XMP)" Advised, "Enable the the rated (EXPO or XMP) profile in the BIOS. ..." |

## 7. Verdict

The changes may run as a service on this machine. No finding is a crash, a hang, unbounded work or a hardware access,
and the wire format is unchanged. On the 9950X3D only X.cooling's count and wording and a possible X.power item change
(§3); N3A-F02 is the one Medium finding that can reach this machine, through stress-tool runs. N3A-F01, N3A-F03 and
N3A-F04 concern Intel parts, installs without the SDK or PawnIO, and non-X3D Ryzen parts, and should be fixed before
testers on those families rely on the advice.

## 8. Actions

1. Fix N3A-F01 and N3A-F07 together: count power-limit seconds once (union or lower bound) in X.power and in the
   X.cooling rollup bound, with the D1 and D5 cases as regression tests.
2. Fix N3A-F02: stress-tool power-limit seconds per day from the cross scan, removed from X.power's numerator.
3. Fix N3A-F03 with the temperature-read flag and the "power or temperature" wording (see open question 1).
4. Fix N3A-F04 with a socket group in the CPU facts table and the matching change of cpu-support.md §7.3.
5. Fix N3A-F05 and N3A-F09 (family title function, purchase status and evidence in the never-say tests, D2 unknown
   profile text) and widen the value check of N3A-F06.
6. Decide N3A-F08's ceiling with the measured limits once `CpuTelemetry` reaches the workload rules.
7. Align cpu-support.md §7.3 with N3A-F10 and N3A-F12, or the code with the specification.

## 9. Open questions

1. N3A-F03: without a temperature reading, (a) keep X.power from `probable_power_limit` and word it "a power or
   temperature limit probably held", confidence Low, or (b) give no X.power item from the plateau rule without a
   temperature reading. Recommendation: (a), the same choice the classifier review recommends for its Explain line,
   so that installs without the optional parts still see the clock loss.
2. N3A-F04: (a) a socket group per row of the facts table and a purchase only when a row with more cores exists, or (b)
   no CPU purchase without a line-up fact. Recommendation: (a), because the AMD category stays useful for 6-core and
   8-core owners.
