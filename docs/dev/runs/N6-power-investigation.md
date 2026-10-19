# N6 Estimated power views: why they move while the data does not

This report covers the "Power (estimated)" card on Now, the History power section and the Sessions energy (DEC-144,
commits PWR-1 to PWR-7) on 0.1.327. It lists what makes their values or shape change when the inputs are steady, or
makes them wrong. Each finding has a demonstrating test in the worktree's `crates/perfy/src/ui/power.rs`, in the
module `n6` (uncommitted).

Status: investigation, 2026-10-14. No product code changed. Worktree `..\Perfy-wt-n6-pinv`, branch `wt/n6-pinv`.

Run: `cargo nextest run -p perfy --locked -E 'test(/n6_/)' --no-capture` (7 tests, all pass, each prints its
trace). PSU used in the traces: be quiet! Dark Power 13 1000 W, which uses the Titanium points as a stand-in.

Note: in 0.1.327, Now has no power graph. The card shows only text: the live value, the DC split, the efficiency, and
the mean, maximum and energy of the 15-minute ring. The only drawn power graph is the History plot.

## Ranking

| # | Finding | Where | Severity |
|---|---|---|---|
| F1 | The rest-of-PC allowance flips 40 W / 60 W at 10 % load: +21.6 W wall (+21 %) steps with steady power inputs | `perfy-model/src/power.rs:223-230`, used by `ui/power.rs:128-139` | High |
| F2 | Gaps of both CPU series (PPT and the package fallback) are subtracted from the covered time, even when the column's value comes from the other series | `ui/power.rs:390-418` | Medium-High (energy) |
| F3 | Ranges read from the minute tier with columns under 60 s: 1 column in 2 to 6 has data, no line is drawn, the energy is 1/2 to 1/6 of the true value | `ui/power.rs:282` + `perfy-store/src/query.rs:146-160` + `history/power.rs:188-195` | Medium-High (only for ranges and sessions older than 30 days) |
| F4 | Now: the live value is per-second and unsmoothed. When PPT stops, the stale PPT value is kept for 2.5 s, then the package power is used. The ring has no fallback and drops those ticks | `ui/power.rs:142-151`, `174-205` | Medium |
| F5 | The "mean" on History and Sessions is the plain mean of the column values, not energy / covered time | `history/power.rs:164`, `sessions.rs:400-417` | Low-Medium |
| F6 | Edge columns: the first column starts up to one width before the range and counts in full. The live last column is a partial mean, kept until the next column boundary | `ui/power.rs:295-320`, `history/power.rs:106-113` | Low |
| F7 | Day columns (86 400 s, ranges over about 42 days) start at UTC midnight, not local midnight. The source comment says otherwise | `ui/power.rs:278-282`, `308` | Low |
| F8 | The "below the curve's lowest point" note appears and disappears as DC crosses 100 W. The wall value is continuous there | `perfy-model/src/power.rs:161-171`, `now/power_card.rs:56-62` | Low |
| F9 | (Not demonstrated, conditional) Raw-tier gaps span the whole interval between ticks. Above 1 024 gaps, `merge_gaps` turns the shortest data stretches into gaps | `perfy-store/src/query.rs:216-228`, `perfy-collector/src/ipc/handlers.rs:556` | Low unless ticks are often skipped |

Checked and not a cause:
- The History column grid is aligned to the column width in UTC. In live follow, complete columns keep the same
  bounds from query to query, so the data is not re-binned. A new query is sent once per column width, when `from`
  crosses a column boundary.
- Raw and minute buckets line up with the columns for every width of 60 s or more.
- Ticks are whole multiples of the lane period (`perfy-collect/src/schedule.rs:3`). Matching the CPU and GPU in the
  ring (`at`, within 1.5 s) pairs samples of the same tick. `period_us` (the minimum interval between samples) stays
  at 1 s.
- The W/kWh text switch (`energy_text`, Wh below 1 kWh) is a display choice, not a source of instability.

## F1 The allowance flips at 10 % load (High)

- **What the user sees:** with a steady CPU at about 40 W and the card at 12 W, the wall value alternates between
  about 102 W and 124 W. The DC split alternates between "rest of the PC 40 W (idle)" and "60 W (under load)". In
  History, neighbouring columns differ by the same step whenever the column mean of `cpu.busy` sits around 10 %. On
  a lightly used desktop it often does: the user's PPT of 38 W points to a low load, with spikes to 184 W.
- **Cause:** `power::activity` (`perfy-model/src/power.rs:223-230`) is a hard threshold: idle only when both the
  CPU load and the busiest card load are known and under `IDLE_BELOW` = 0.10. The allowance steps by 20 W. The
  efficiency then moves in the same direction: 92 W DC is below the 10 % point (0.900), 112 W DC is inside (0.9048).
  So the step at the wall is 21.6 W, about 21 %. Now's ring applies this per tick (`ui/power.rs:200`), and History
  and Sessions apply it per column mean (`ui/power.rs:423`).
- **Evidence:** `n6_allowance_flaps_at_the_10_percent_threshold`. CPU 40 W, card 12 W, card load 4 %, CPU load
  alternating 9 % / 11 % every 3 s:
  ```
  N6-F1 ring walls: [102.2, 102.2, 102.2, 123.8, 123.8, 123.8, 102.2, ...]
  N6-F1 min 102.2 max 123.8 step 21.6 W
  N6-F1 busy 0.099: Idle dc 92 eff 0.9000 BelowFirst wall 102.2
  N6-F1 busy 0.101: Load dc 112 eff 0.9048 Inside wall 123.8
  ```
- **Fix (design choice, options):**
  1. *Recommended:* a continuous allowance: `rest = 40 + 20 * clamp((load - 0.05) / 0.20, 0, 1)`, with `load` the
     larger of the CPU load and the busiest card load. It keeps no state, so Now, History and Sessions give the same
     value for the same means, and a change of 1 % in load moves the wall value by about 1 W.
  2. Hysteresis: enter idle below 8 %, leave above 12 %, with a hold time. This needs state per view, and History
     column means cannot carry it consistently.
  3. A fixed 50 W allowance: simplest, with an error of at most 10 W.

  Regression test: a steady input with the load sweeping 9 % to 11 % moves the wall value by less than 3 W.

## F2 Gaps of the CPU series not used cut the energy (Medium-High)

- **What the user sees:** "Energy over the range", the energy per day and the Sessions energy are too low, and
  "covers ..." is shorter than the range. The plot itself is right. If PPT (rmsdk) is absent for part of the range,
  for example while the broker is down or before rmsdk delivered values, those columns are drawn from the package
  power but add no energy. A gap in the package power while PPT is complete cuts the energy too.
- **Cause:** `derive` puts the gaps of every series in `power_ids()` into one merged list. `power_ids()` holds both
  CPU series and the cards (`ui/power.rs:390-403`). Each column subtracts all of them (`ui/power.rs:417-418`), but its
  CPU value comes from only the first CPU series that has one (`ui/power.rs:412`).
- **Evidence:** `n6_gaps_of_the_unused_cpu_series_cut_the_energy`, with six 60 s columns:
  ```
  N6-F2a points 6 covered 0 s energy 0.0 J        (PPT absent over the range, package complete)
  N6-F2b points 6 covered 180 s of 360 s          (PPT complete, package missing half of it)
  ```
- **Fix:** for each column, subtract only the gaps of the CPU series that supplied that column's value, plus the
  cards' gaps. Keep the gap lists per series instead of one merged list, and merge per column. The n6 test is the
  regression test: (a) gives 360 s covered, (b) gives 360 s. Bug class to search for: "gaps or coverage taken from
  a fallback input that was not used". The same pattern may exist wherever a preferred and a fallback series feed
  one value.

## F3 Minute-tier answers on columns under 60 s (Medium-High where it applies)

- **What the user sees:** after moving Earlier past the raw retention (30 days, `perfy-store/src/jobs.rs:73`), a
  range up to about 8.5 h gets 10 s, 15 s or 30 s columns. Its power plot is empty, apart from the mean and maximum
  text, and its energy is 1/6, 1/4 or 1/2 of the true value. The Sessions energy of a session older than 30 days and
  shorter than about 8.5 h is too low by the same factor.
- **Cause:** `Grid::of` picks the width from the span only (`ui/power.rs:295-306`). The store reads from the minute
  tier when `from` is before the raw retention mark (`perfy-store/src/query.rs:154-155`). Each 60 s bucket lands in
  the one column that holds its start (`query.rs:285-291`), so the other columns are empty. `derive` skips them and
  credits each filled column with only `width_us` (`ui/power.rs:414-418`). `draw` joins two points only when they
  are at most one width apart (`history/power.rs:191`), so every point is a one-point line, and egui_plot draws
  nothing for it. Without retention, widths of 60 s or more always use the minute tier, and widths under 60 s the
  raw tier (50 points per column, `query.rs:34`), so this happens only through retention.
- **Evidence:** `n6_minute_buckets_on_ten_second_columns`, a 15-minute range answered from minute buckets:
  ```
  N6-F3 width 10 s px 90 points 15 segments [1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1] covered 150 s of 900 s
  ```
- **Fix:** when the answer's `data.tier` is coarser than the grid width (Minute and width under 60 s, Hour and
  width under 3 600 s), query again with `width_us` raised to the tier's bucket. This costs one extra round trip,
  only for old ranges. Alternatives: let `derive` credit each bucket with the bucket's length and let `draw` join
  points up to one bucket apart. Regression test: a minute-tier answer on a 10 s grid gives full coverage and
  connected segments.

## F4 Now: unsmoothed live value and inconsistent CPU fallback (Medium)

- **What the user sees:** the "About N W at the wall" value follows the per-second CPU power, which in the user's
  data swings between 38 W and 184 W from one second to the next. The value therefore jumps by up to about 160 W a
  second. This is faithful to the data but hard to read. When PPT stops, the stale PPT value is shown for 2.5 s, then
  the package power is used (in the test, a +21 W step). The ring meanwhile drops those seconds, so its mean, maximum
  and energy no longer match the live value.
- **Cause:** `live` takes `find_map(recent_value)` over the CPU series (`ui/power.rs:146`). `recent_value` keeps the
  last value for 2.5 periods (`model.rs:824-848`). `ring` uses the first CPU series that has a non-empty ring and
  never falls back per tick (`ui/power.rs:180-187`), while History falls back per column (`ui/power.rs:412`).
- **Evidence:** `n6_live_switches_cpu_input_ring_does_not`, with PPT 40 W missing at ticks 5-7 and package 60 W:
  ```
  N6-F5 now +5: live cpu 40 wall 123.8      (stale PPT)
  N6-F5 now +6: live cpu 40 wall 123.8      (stale PPT)
  N6-F5 now +7: live cpu 60 wall 144.6      (package)
  N6-F5 ring ticks: [0, 1, 2, 3, 4, 8, 9]   (5-7 dropped)
  ```
- **Fix:**
  - In `ring`, fall back per tick to the package power, as `derive` does per column, so the ring has the same source
    rule as History.
  - Smoothing the live value is a design choice. Recommended: show the mean of the last 5 s of the ring as the
    headline value and keep the per-second value in the hover text. Alternatives: no smoothing (as now), or an
    exponential moving average.

## F5 The mean shown is not energy / time (Low-Medium)

- **What the user sees:** the History "Wall power: mean" and the Sessions "mean ... at the wall" disagree with the
  energy divided by the time covered whenever columns are partly in gaps.
- **Cause:** `RingStats::of(d.points...)` averages column values with equal weight (`history/power.rs:164`,
  `sessions.rs:400`), while the energy weights each column by its covered time.
- **Evidence:** `n6_mean_is_unweighted`. Column 1 is 400 W DC with 54 of its 60 s in a gap, column 2 is 40 W:
  ```
  N6-F9 shown mean 295.8 W, energy/covered 144.7 W
  ```
- **Fix:** show `total.joules / covered_s` as the mean. Keep `RingStats` for the maximum only.

## F6 Edge columns (Low)

- **What the user sees:** "Energy over the range" covers up to one column width more than the range, which can be
  2 min on a 24 h range. In live follow, the energy line and the right-hand point change only once per column width:
  the last column is a partial mean, recomputed when the next column boundary sends a new query.
- **Cause:** `Grid::of` rounds `from` down to a whole column and the query covers the full grid
  (`ui/power.rs:308`, `341`). Each column credits `width - gaps` (`ui/power.rs:418`). The time after now is a
  raw-tier gap, so the right edge is not over-counted, but the part before `from` is counted. The query is sent
  again only when the grid changes (`history/power.rs:107-113`).
- **Evidence:** `n6_grid_edges`:
  ```
  N6-F7 range [3, 903) s -> grid [0, 910) s, width 10 s, px 91
  N6-F7 range [86401, 172801) s -> grid [86320, 172840) s, width 120 s, px 721
  ```
- **Fix:** clip each column's covered time to `[from, to)` (scale it by the overlap) for the totals. Optionally
  draw the last, partial column in a lighter colour. A new query every few seconds while following is not needed.

## F7 Day columns are UTC days (Low)

- **What the user sees:** on ranges longer than about 42 days, the energy per day is the energy from 02:00 to 02:00
  local time (CEST), or 01:00 to 01:00 (CET), labelled with the local date.
- **Cause:** with 86 400 s columns aligned on the Unix epoch (`ui/power.rs:308`), a column starts at UTC midnight
  and is labelled with the local date of its start (`ui/power.rs:429`). The comment at `ui/power.rs:278-281` says
  every width up to 900 s starts on local midnight. That holds for the narrower widths, but not for 86 400 s.
- **Evidence:** `n6_grid_edges`: `N6-F8 60-day range: width 86400 s, column start mod 86400 = 0 (UTC midnight)`.
- **Fix:** drop 86 400 from `WIDTHS_S` and allow up to `MAX_QUERY_PX` (8 192) columns of 3 600 s. Those align on
  local midnight in every zone with a whole-hour offset, and 8 192 columns cover 341 days. Also correct the comment.

## F8 The "below the lowest point" note flickers (Low)

- **What the user sees:** around 100 W DC on a 1000 W unit (idle with the 40 W allowance), the efficiency line gains
  and loses "; below the curve's lowest point the supply is less efficient, so the estimate is low" from second to
  second.
- **Cause:** `Bound::BelowFirst` for any load under 0.10 (`perfy-model/src/power.rs:161-171`), shown per frame
  (`now/power_card.rs:56-62`). The wall value is continuous across the point:
  ```
  N6-F6 dc 99 eff 0.9000 BelowFirst wall 110.00
  N6-F6 dc 100 eff 0.9000 Inside wall 111.11
  N6-F6 dc 101 eff 0.9004 Inside wall 112.17
  ```
- **Fix:** show the note from the ring's share of ticks below the point (for example "below the curve's lowest point
  for most of the last 15 min") rather than from the latest tick, or show it in the hover text only.

## F9 Gap length and gap merging (conditional, not demonstrated)

- Raw-tier gaps run from the previous group tick to the next one when they are more than 1.5 periods apart
  (`perfy-store/src/query.rs:216-221`). One skipped tick therefore removes 2 s of covered time where 1 s is missing.
  Samples without a value (STALE) create no gap, so this applies only to skipped ticks (a late lane, suspend).
- With more than 1 024 gaps per series in one answer, `merge_gaps` (`perfy-collector/src/ipc/handlers.rs:556`)
  joins the shortest data stretches into gaps. On a long raw range with frequent skipped ticks, this would turn data
  time into gap time and cut the energy further.
- Whether this matters depends on how many ticks are skipped on the installed machine. The collector counts them
  (`schedule.rs`). Check that count before acting on it.
- **Fix if it matters:** let the energy use its own coverage, the sample count times the period per column, instead
  of the wire's merged gaps.

## Suggested order of work

1. F1: the allowance rule (design choice, recommendation 1).
2. F2: per-column coverage from the inputs actually used.
3. F3: query again on a coarser tier.
4. F4: per-tick fallback in the ring; smoothing of the live value (design choice).
5. F5 to F8: grouped, small.
